use anyhow::{Context, Result};
use ramshield::{Config, Engine, dashboard};
use std::sync::Arc;
use tracing::info; // Add debug
use tracing_subscriber::EnvFilter;

/// CLI contract: `--config <path>` and a bare positional `<path>` both select
/// the config file. Unknown flags and missing values are FATAL — the old
/// parser silently dropped unrecognized arguments, so `./ramshield config.toml`
/// (positional) booted on compiled-in defaults with the file ignored.
#[allow(clippy::type_complexity)]
fn parse_args(args: &[String]) -> Result<(Option<String>, bool, bool, bool, Option<String>)> {
    let mut config_path: Option<String> = None;
    let mut no_xdp = false;
    let mut doctor = false;
    let mut subsystem: Option<String> = None;
    let mut validate = false;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--config" | "-c" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| anyhow::anyhow!("--config requires a path"))?;
                if config_path.is_some() {
                    anyhow::bail!("multiple config paths given");
                }
                config_path = Some(v.clone());
                i += 2;
            }
            "--no-xdp" => {
                no_xdp = true;
                i += 1;
            }
            "doctor" => {
                doctor = true;
                i += 1;
            }
            "--subsystem" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| anyhow::anyhow!("--subsystem requires a name"))?;
                if subsystem.is_some() {
                    anyhow::bail!("multiple doctor subsystems given");
                }
                subsystem = Some(v.clone());
                i += 2;
            }
            "--validate" => {
                validate = true;
                i += 1;
            }
            s if s.starts_with('-') && s.len() > 1 => {
                anyhow::bail!("unknown argument: {s}");
            }
            _ => {
                if config_path.is_some() {
                    anyhow::bail!("multiple config paths given");
                }
                config_path = Some(args[i].clone());
                i += 1;
            }
        }
    }
    if subsystem.is_some() && !doctor {
        anyhow::bail!("--subsystem requires the doctor command");
    }
    Ok((config_path, no_xdp, doctor, validate, subsystem))
}

/// Doctor defaults to the canonical baseline profile. An explicit CLI config
/// remains authoritative and carries any test-specific overrides.
fn doctor_config_path(config_path: Option<String>, doctor: bool) -> Option<String> {
    if doctor && config_path.is_none() {
        Some("config.baseline.toml".into())
    } else {
        config_path
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    ramshield::install_panic_hook();
    // Atomic P0: --version flag (BACKLOG #8) — checked before tracing init
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("ramshield {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    let env_filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("ramshield=info"));

    tracing_subscriber::fmt().with_env_filter(env_filter).init();

    let (config_path, no_xdp, doctor, validate, subsystem) = parse_args(&args)?;
    let config_path = doctor_config_path(config_path, doctor);

    if doctor {
        let path = config_path.as_deref().map(std::path::Path::new);
        std::process::exit(ramshield::doctor::run(path, subsystem.as_deref()));
    }

    // --validate: pre-flight hook for systemd `ExecStartPre`. Load + validate
    // the service config, print the verdict, exit 0/1. Does not start the engine.
    if validate {
        let path = match config_path.clone() {
            Some(p) => p,
            None => {
                if std::path::Path::new("/etc/ramshield/config.toml").exists() {
                    "/etc/ramshield/config.toml".into()
                } else {
                    eprintln!(
                        "config validation failed: no config path given and /etc/ramshield/config.toml not found"
                    );
                    std::process::exit(1);
                }
            }
        };
        match Config::load(&path) {
            Ok(cfg) => match cfg.validate() {
                Ok(()) => {
                    println!("config validation passed: {path}");
                    return Ok(());
                }
                Err(e) => {
                    eprintln!("config validation failed: {e:#}");
                    std::process::exit(1);
                }
            },
            Err(e) => {
                eprintln!("config load failed: {e:#}");
                std::process::exit(1);
            }
        }
    }

    let mut config = match config_path {
        Some(path) => {
            let absolute_path = std::fs::canonicalize(&path)
                .map_err(|e| anyhow::anyhow!("Error canonicalizing path {}: {}", path, e))?;
            eprintln!(
                "Attempting to load config from absolute path: {:?}",
                absolute_path
            );
            Config::load(
                absolute_path
                    .to_str()
                    .context("config path contains non-UTF-8 characters")?,
            )?
        }
        None => {
            // Still honor env overrides in no-config mode (dashboard auth etc).
            let mut c = Config::default();
            c.apply_env_overrides()?;
            // P1 fix (same class as Config::load): env overrides could set a
            // public bind with no secrets; the fail-closed guard must run on
            // the FINAL config here too, not just on the file path.
            c.validate()?;
            c
        }
    };
    // --no-xdp: run the detect/block pipeline without attaching the XDP program.
    if no_xdp {
        config.xdp.enabled = false;
    }
    // ponytail: Config::load() already calls apply_env_overrides() once
    // internally. A second call here was harmless (idempotent) but wasteful
    // and confusing — removed.
    // ponytail: Debug on Config leaks auth_keys. Print summary, not raw.
    info!(
        "Loaded config: ipc.auth_keys={}, dashboard.bind={}",
        config.ipc.auth_keys.len(),
        config.dashboard.http_addr
    );
    // P1-7: no TLS in the stack — surface any public-bind exposure at boot.
    for w in config.exposure_warnings() {
        tracing::warn!("{w}");
    }

    // Start RamShield normally
    let store = Arc::new(ramshield::storage::Store::new(config.engine.shard_count));
    store.traffic.ram_limit_mb.store(
        config.engine.ram_limit_mb,
        std::sync::atomic::Ordering::Relaxed,
    );
    // Store created_at for uptime tracking
    store
        .traffic
        .uptime_secs
        .store(1, std::sync::atomic::Ordering::Relaxed); // mark non-zero
    let metrics = Arc::new(ramshield::metrics::Metrics::with_block_log(
        config.dashboard.block_log_size,
    ));
    let engine = Arc::new(Engine::new(config.clone(), store.clone(), metrics.clone()));
    // F-18: the engine thread is intentionally detached — process exit covers
    // it; shutdown joins only the detection workers.
    let engine_handle = engine
        .clone()
        .start_async()
        .context("failed to start engine pipeline")?;

    // Await pipeline readiness or failure.
    // If boot_pipeline returned Err (WAL corruption, XDP hard fail, etc),
    // this propagates and the process exits with non-zero status.
    engine
        .clone()
        .wait_startup()
        .await
        .context("engine pipeline failed to start")?;

    // Periodic uptime updater (every second). F-17: exits on shutdown instead
    // of living until process exit.
    {
        let started = std::time::Instant::now();
        let traffic = store.traffic.clone();
        let mut shutdown = engine.shutdown_rx();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(tokio::time::Duration::from_secs(1)) => {
                        traffic.uptime_secs.store(
                            started.elapsed().as_secs(),
                            std::sync::atomic::Ordering::Relaxed,
                        );
                    }
                    _ = shutdown.changed() => break,
                }
            }
        });
    }

    // Start dashboard if enabled — dedicated OS thread + tokio runtime
    // to guarantee responsiveness under detection load.
    let eng_clone = engine.clone();
    let dashboard_config = config.dashboard.clone();
    let config_clone = config.clone();
    if dashboard_config.enabled {
        let _dashboard_handle = std::thread::Builder::new()
            .name("rs-dashboard".into())
            .spawn(move || -> Result<()> {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_io()
                    .enable_time()
                    .build()
                    .context("failed to build dashboard runtime")?;
                rt.block_on(async move {
                    if let Err(e) =
                        dashboard::serve(eng_clone, &dashboard_config.http_addr, &config_clone)
                            .await
                    {
                        tracing::error!("Dashboard server error: {}", e);
                    }
                });
                Ok(())
            })
            .context("failed to spawn dashboard thread")?;
    }

    info!("RamShield running — Ctrl+C to stop");

    // Graceful shutdown trap: SIGINT (Ctrl+C), SIGTERM (systemd stop/kill
    // default), SIGHUP (terminal hangup / reload request). Any of the three
    // starts the same drain: engine.shutdown() → worker joins → enforcement
    // task exits → AyaXdpApplier dropped → Ebpf closed → kernel unbinds the
    // XDP program (RAII detach restores default stack forwarding).
    let mut sigint = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut sighup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())?;
    tokio::select! {
        _ = sigint.recv() => info!("Received SIGINT; initiating graceful shutdown"),
        _ = sigterm.recv() => info!("Received SIGTERM; initiating graceful shutdown"),
        _ = sighup.recv() => info!("Received SIGHUP; initiating graceful shutdown"),
    }

    // Initiate graceful shutdown
    engine.shutdown();

    // F9: real joins (workers final-flush pre_aggs on exit) with a 5s grace,
    // instead of a fixed spin that neither guaranteed completion nor early-exit.
    // Blocking joins go through spawn_blocking — must not park the RT.
    let eng = engine.clone();
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(6),
        tokio::task::spawn_blocking(move || eng.join_workers(std::time::Duration::from_secs(5))),
    )
    .await;
    // F-027: await the engine thread before process exit.
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(6),
        tokio::task::spawn_blocking(move || engine_handle.join()),
    )
    .await;

    info!("Shutdown complete.");
    Ok(())
}

#[cfg(test)]
fn command_succeeded(command: &mut std::process::Command) -> bool {
    command.output().is_ok_and(|output| output.status.success())
}

#[cfg(test)]
mod cli_tests {
    use super::parse_args;

    fn args(v: &[&str]) -> Vec<String> {
        std::iter::once("ramshield".to_string())
            .chain(v.iter().map(|s| s.to_string()))
            .collect()
    }

    fn cfg(v: &[&str]) -> Option<String> {
        parse_args(&args(v)).unwrap().0
    }

    #[test]
    fn command_succeeded_requires_zero_exit_status() {
        // Full truth table for the exit-status contract, not a mirror of the
        // one-liner (chat-audit batch 0): zero succeeds; non-zero codes,
        // signal death, and spawn failure must all fail.
        let sh = |script: &str| {
            let mut c = std::process::Command::new("sh");
            c.args(["-c", script]);
            super::command_succeeded(&mut c)
        };
        assert!(sh("exit 0"));
        assert!(!sh("exit 1"), "non-zero status must fail");
        assert!(!sh("exit 3"), "any non-zero status must fail, not just 1");
        assert!(
            !sh("kill -9 $$"),
            "a signal-killed child is not a success, even though sh exits"
        );
        let mut missing = std::process::Command::new("definitely-not-a-binary-9x7q");
        assert!(
            !super::command_succeeded(&mut missing),
            "a spawn failure (io::Error) must read as failure, not panic"
        );
    }

    #[test]
    fn doctor_without_explicit_config_uses_canonical_baseline() {
        assert_eq!(
            super::doctor_config_path(None, true),
            Some("config.baseline.toml".into())
        );
    }

    #[test]
    fn doctor_preserves_explicit_test_config() {
        assert_eq!(
            super::doctor_config_path(Some("target/test-config.toml".into()), true),
            Some("target/test-config.toml".into())
        );
    }

    #[test]
    fn non_doctor_without_config_keeps_builtin_default_path() {
        assert_eq!(super::doctor_config_path(None, false), None);
    }

    #[test]
    fn config_flag_selects_path() {
        assert_eq!(cfg(&["--config", "a.toml"]), Some("a.toml".into()));
        assert_eq!(cfg(&["-c", "a.toml"]), Some("a.toml".into()));
    }

    #[test]
    fn positional_path_selects_config() {
        // Regression: the old parser silently dropped this — the file was
        // never loaded and the process booted on compiled-in defaults.
        assert_eq!(cfg(&["config.toml"]), Some("config.toml".into()));
    }

    #[test]
    fn no_xdp_flag_is_recognized() {
        // prod_smoke.sh boots with --no-xdp; the parser must not reject it.
        let (path, no_xdp, _doctor, _validate, _subsystem) =
            parse_args(&args(&["--no-xdp", "--config", "a.toml"])).unwrap();
        assert!(no_xdp);
        assert_eq!(path, Some("a.toml".into()));
        assert!(!parse_args(&args(&["--config", "a.toml"])).unwrap().1);
    }

    #[test]
    fn unknown_flag_is_fatal() {
        // Fail-closed: a typo'd flag must not boot with an ignored argument.
        assert!(parse_args(&args(&["--confg", "a.toml"])).is_err());
        assert!(parse_args(&args(&["--x"])).is_err());
    }

    #[test]
    fn missing_flag_value_is_fatal() {
        assert!(parse_args(&args(&["--config"])).is_err());
    }

    #[test]
    fn duplicate_config_path_is_fatal() {
        assert!(parse_args(&args(&["--config", "a.toml", "b.toml"])).is_err());
        assert!(parse_args(&args(&["a.toml", "--config", "b.toml"])).is_err());
    }

    #[test]
    fn empty_is_none() {
        assert_eq!(parse_args(&args(&[])).unwrap().0, None);
    }

    #[test]
    fn doctor_subsystem_is_routed() {
        let parsed = parse_args(&args(&["doctor", "--subsystem", "xdp"])).unwrap();
        assert!(parsed.2);
        assert_eq!(parsed.4.as_deref(), Some("xdp"));
    }

    #[test]
    fn subsystem_requires_doctor() {
        assert!(parse_args(&args(&["--subsystem", "xdp"])).is_err());
    }

    #[test]
    fn duplicate_subsystem_is_fatal() {
        assert!(
            parse_args(&args(&[
                "doctor",
                "--subsystem",
                "xdp",
                "--subsystem",
                "maps"
            ]))
            .is_err()
        );
    }
}

use crate::config::Config;
use crate::metrics::Metrics;
use serde::Serialize;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};
use tracing::{debug, info, warn};

#[derive(Debug, Serialize)]
struct SaturationSignal {
    event: &'static str,
    interface: String,
    observed_bps: u64,
    observed_rps: u64,
    utilization_pct: u8,
    threshold_pct: u8,
    timestamp_ms: u64,
}

/// A-006: is a webhook signal due? `None` (no signal yet) is always
/// eligible and needs no earlier Instant, so startup cannot panic on hosts
/// with uptime below the configured cooldown.
fn cooldown_elapsed(last_signal: Option<Instant>, now: Instant, cooldown: Duration) -> bool {
    match last_signal {
        None => true,
        Some(t) => now.saturating_duration_since(t) >= cooldown,
    }
}

pub async fn run(
    config: Arc<Config>,
    metrics: Arc<Metrics>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let cfg = config.upstream.clone();
    if !cfg.enabled {
        return;
    }
    if !cfg
        .webhook_url
        .as_deref()
        .is_some_and(|u| u.starts_with("http://"))
    {
        warn!(
            "upstream mitigation enabled without an http:// webhook; saturation will be detected and logged only"
        );
    }
    let mut tick = tokio::time::interval(Duration::from_millis(cfg.poll_ms.max(250)));
    let mut previous = read_rx_bytes(&cfg.interface);
    let mut previous_ts = Instant::now();
    let mut previous_events = metrics
        .events_ingested
        .load(std::sync::atomic::Ordering::Relaxed);
    // A-006: never fabricate a pre-boot Instant by subtracting the cooldown
    // from now (panics on a freshly booted host when uptime < cooldown).
    // None = no signal yet; initial eligibility is unconditional.
    let mut last_signal: Option<Instant> = None;
    let mut bgp_announced = false;

    loop {
        tokio::select! {
            _ = tick.tick() => {
                let now = Instant::now();
                let events = metrics.events_ingested.load(std::sync::atomic::Ordering::Relaxed);
                let current = match read_rx_bytes(&cfg.interface) {
                    Some(bytes) => bytes,
                    None => {
                        warn!(interface=%cfg.interface, "upstream RX byte counter unavailable; skipping sample");
                        previous = None;
                        previous_events = events;
                        previous_ts = now;
                        continue;
                    }
                };
                let Some(previous_bytes) = previous.replace(current) else {
                    // Establish a fresh baseline after startup or a counter-read
                    // failure; never interpret missing stats as a zero-byte sample.
                    previous_events = events;
                    previous_ts = now;
                    continue;
                };
                let elapsed = now.duration_since(previous_ts).as_secs_f64().max(0.001);
                let rx_bps = current.saturating_sub(previous_bytes) as f64 * 8.0 / elapsed;
                let rps = events.saturating_sub(previous_events) as f64 / elapsed;
                previous_events = events;
                previous_ts = now;
                let capacity_bps = cfg.link_capacity_mbps as f64 * 1_000_000.0;
                if capacity_bps == 0.0 { continue; }
                let utilization = (rx_bps / capacity_bps * 100.0).min(100.0);
                if utilization < (cfg.saturation_pct.saturating_sub(5)) as f64 && bgp_announced {
                    if let Err(e) = bgp_withdraw(&cfg) { warn!(error=%e, "BGP mitigation withdrawal failed"); } else { bgp_announced = false; }
                }
                // Physical saturation is itself the trigger. A low-packet-rate
                // high-byte flood must not wait for an L7/RPS detector that may
                // never fire before the carrier queue is full.
                if utilization >= cfg.saturation_pct as f64 {
                    let now_ms = crate::metrics::now_ms();
                    let signal = SaturationSignal {
                        event: "uplink_saturation",
                        interface: cfg.interface.clone(),
                        observed_bps: rx_bps.max(0.0) as u64,
                        observed_rps: rps.max(0.0) as u64,
                        utilization_pct: utilization as u8,
                        threshold_pct: cfg.saturation_pct,
                        timestamp_ms: now_ms,
                    };
                    warn!(interface=%signal.interface, utilization_pct=signal.utilization_pct, observed_rps=signal.observed_rps, "upstream saturation detected; local mitigation cannot reclaim an already saturated uplink");
                    if cfg.bgp_mode != "none" && !bgp_announced {
                        match bgp_announce(&cfg) { Ok(()) => { bgp_announced = true; info!(mode=%cfg.bgp_mode, "upstream BGP mitigation announced"); }, Err(e) => warn!(error=%e, "upstream BGP mitigation failed") }
                    }
                    if let Some(url) = &cfg.webhook_url
                        && cooldown_elapsed(
                            last_signal,
                            now,
                            Duration::from_secs(cfg.cooldown_secs),
                        )
                    {
                        // F-026: bound connect, write and read together so a
                        // stalled webhook cannot pin the saturation loop.
                        match tokio::time::timeout(
                            Duration::from_secs(5),
                            post_webhook(url, &signal),
                        )
                        .await
                        {
                            Ok(Ok(())) => {
                                last_signal = Some(now);
                                debug!("upstream mitigation webhook delivered");
                            }
                            Ok(Err(e)) => warn!(error=%e, "upstream mitigation webhook failed"),
                            Err(_) => warn!("upstream mitigation webhook timed out"),
                        }
                    }
                }
            }
            _ = shutdown.changed() => {
                if *shutdown.borrow() {
                    // Do not leave an upstream RTBH/FlowSpec blackhole active
                    // after the daemon stops: withdraw if we announced one.
                    if bgp_announced
                        && let Err(e) = bgp_withdraw(&cfg)
                    {
                        warn!(error=%e, "upstream BGP mitigation withdrawal on shutdown failed — route may remain active upstream");
                    }
                    break;
                }
            }
        }
    }
}

fn read_rx_bytes(interface: &str) -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let path = format!("/sys/class/net/{interface}/statistics/rx_bytes");
        std::fs::read_to_string(path)
            .ok()
            .and_then(|contents| parse_rx_bytes(&contents))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = interface;
        None
    }
}

fn parse_rx_bytes(contents: &str) -> Option<u64> {
    contents.trim().parse().ok()
}

/// F-71: webhook authority parse. Strips userinfo, handles bracketed IPv6
/// literals, and FAILS on a malformed/invalid port instead of silently
/// defaulting to 80 (a wrong silent port hides the notification path).
/// Returns the host without brackets (TcpStream::connect resolves the bare
/// v6 literal) and the explicit-or-default port.
fn parse_webhook_authority(authority: &str) -> Result<(String, u16), String> {
    // userinfo (user[:pass]@) — strip; credentials in a plaintext http URL
    // are a deployment mistake but must not corrupt host parsing.
    let hostport = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    let (host, port) = if let Some(rest) = hostport.strip_prefix('[') {
        // IPv6 literal: [xx::yy] or [xx::yy]:port
        let close = rest.find(']').ok_or_else(|| {
            format!("webhook authority has unterminated IPv6 literal: {authority}")
        })?;
        let host = &rest[..close];
        let after = &rest[close + 1..];
        let port = match after.strip_prefix(':') {
            Some(p) => p
                .parse::<u16>()
                .map_err(|_| format!("webhook authority has invalid port in {authority}"))?,
            None if after.is_empty() => 80,
            None => {
                return Err(format!(
                    "webhook authority has trailing junk after IPv6 literal: {authority}"
                ));
            }
        };
        (host.to_string(), port)
    } else {
        match hostport.rsplit_once(':') {
            None => (hostport.to_string(), 80),
            Some((h, p)) => {
                // bare v4/hostname — but an unbracketed v6 literal (two ':')
                // must not be mis-split into a garbage port.
                if h.contains(':') {
                    (hostport.to_string(), 80)
                } else {
                    let port = p.parse::<u16>().map_err(|_| {
                        format!("webhook authority has invalid port in {authority}")
                    })?;
                    (h.to_string(), port)
                }
            }
        }
    };
    if host.is_empty() {
        return Err(format!("webhook authority has empty host: {authority}"));
    }
    Ok((host, port))
}

async fn post_webhook(url: &str, signal: &SaturationSignal) -> Result<(), String> {
    let raw = url.strip_prefix("http://").ok_or_else(|| {
        "upstream webhook currently requires http://; terminate TLS in the deployment proxy"
            .to_string()
    })?;
    let (authority, path) = if let Some((a, p)) = raw.split_once('/') {
        (a, format!("/{p}"))
    } else {
        (raw, "/".to_string())
    };
    let (host, port) = parse_webhook_authority(authority)?;
    let body = serde_json::to_vec(signal).map_err(|e| e.to_string())?;
    let mut stream = TcpStream::connect((host.as_str(), port))
        .await
        .map_err(|e| e.to_string())?;
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    stream.write_all(&body).await.map_err(|e| e.to_string())?;
    // F-72: the status line may arrive split across TCP segments — a single
    // read can see a partial "HTTP/1." and fail a valid 2xx. Read until the
    // status line terminates (LF) or the bounded buffer fills.
    let mut response = [0u8; 256];
    let mut used = 0usize;
    loop {
        if used == response.len() {
            break;
        }
        let n = stream
            .read(&mut response[used..])
            .await
            .map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        used += n;
        if response[..used].contains(&b'\n') {
            break;
        }
    }
    let status = &response[..used];
    if used == 0 || !(status.starts_with(b"HTTP/1.1 2") || status.starts_with(b"HTTP/1.0 2")) {
        return Err("upstream webhook returned a non-2xx response".into());
    }
    Ok(())
}

fn bgp_announce(cfg: &ramshield_config::UpstreamConfig) -> Result<(), String> {
    let fifo = cfg.bgp_fifo.as_deref().ok_or("bgp_fifo missing")?;
    let prefix = cfg
        .protected_prefix
        .as_deref()
        .ok_or("protected_prefix missing")?;
    let command = match cfg.bgp_mode.as_str() {
        "flowspec" => format!(
            "announce flow route {{ match {{ destination {prefix}; }} then {{ discard; }} }}\n"
        ),
        "rtbh" => format!(
            "announce route {prefix} next-hop self community [{}]\n",
            cfg.bgp_community
                .as_deref()
                .ok_or("bgp_community missing")?
        ),
        _ => return Ok(()),
    };
    write_bgp_fifo(fifo, command.as_bytes())
}

fn bgp_withdraw(cfg: &ramshield_config::UpstreamConfig) -> Result<(), String> {
    let fifo = cfg.bgp_fifo.as_deref().ok_or("bgp_fifo missing")?;
    let prefix = cfg
        .protected_prefix
        .as_deref()
        .ok_or("protected_prefix missing")?;
    let command = match cfg.bgp_mode.as_str() {
        "flowspec" => format!("withdraw flow route {{ match {{ destination {prefix}; }} }}\n"),
        "rtbh" => format!("withdraw route {prefix}\n"),
        _ => return Ok(()),
    };
    write_bgp_fifo(fifo, command.as_bytes())
}

fn write_bgp_fifo(path: &str, bytes: &[u8]) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        let c = std::ffi::CString::new(path).map_err(|_| "bgp_fifo contains NUL".to_string())?;
        // SAFETY: `c` is a NUL-terminated CString that outlives the call; the flags
        // are constants.
        let fd = unsafe {
            libc::open(
                c.as_ptr(),
                libc::O_WRONLY | libc::O_NONBLOCK | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(format!(
                "open BGP FIFO: {}",
                std::io::Error::last_os_error()
            ));
        }
        // SAFETY: `bytes` is a valid readable slice for `bytes.len()` bytes and `fd`
        // is the descriptor opened above.
        let rc = unsafe { libc::write(fd, bytes.as_ptr().cast(), bytes.len()) };
        // SAFETY: `fd` was opened above and is closed exactly once here.
        let close_rc = unsafe { libc::close(fd) };
        if rc < 0 {
            return Err(format!(
                "write BGP FIFO: {}",
                std::io::Error::last_os_error()
            ));
        }
        if close_rc < 0 {
            return Err(format!(
                "close BGP FIFO: {}",
                std::io::Error::last_os_error()
            ));
        }
        if rc as usize != bytes.len() {
            return Err("partial BGP FIFO write".into());
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (path, bytes);
        Err("BGP FIFO integration requires Linux".into())
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_rx_bytes, parse_webhook_authority};

    #[test]
    fn rx_byte_counter_parses_trimmed_decimal_values() {
        assert_eq!(parse_rx_bytes(" 12345\n"), Some(12345));
    }

    #[test]
    fn rx_byte_counter_rejects_empty_and_malformed_values() {
        assert_eq!(parse_rx_bytes(""), None);
        assert_eq!(parse_rx_bytes("not-a-counter"), None);
        assert_eq!(parse_rx_bytes("-1"), None);
    }

    // F-71: authority parse discriminates the old rsplit_once(':') failure
    // classes — these asserts fail against the old parser.
    #[test]
    fn webhook_authority_parses_host_port_userinfo_and_v6() {
        assert_eq!(
            parse_webhook_authority("collector.example.com:8080"),
            Ok(("collector.example.com".into(), 8080))
        );
        assert_eq!(
            parse_webhook_authority("collector.example.com"),
            Ok(("collector.example.com".into(), 80))
        );
        // userinfo with a ':' used to corrupt the host
        assert_eq!(
            parse_webhook_authority("user:pass@collector.example.com:9999"),
            Ok(("collector.example.com".into(), 9999))
        );
        // bracketed v6 literal used to split at the first ':'
        assert_eq!(
            parse_webhook_authority("[2001:db8::1]:8443"),
            Ok(("2001:db8::1".into(), 8443))
        );
        assert_eq!(
            parse_webhook_authority("[2001:db8::1]"),
            Ok(("2001:db8::1".into(), 80))
        );
        // unbracketed v6 must not mis-split
        assert_eq!(
            parse_webhook_authority("2001:db8::1"),
            Ok(("2001:db8::1".into(), 80))
        );
    }

    #[test]
    fn webhook_authority_fails_closed_on_malformed_input() {
        // old parser silently mapped these to port 80
        assert!(parse_webhook_authority("collector.example.com:notaport").is_err());
        assert!(parse_webhook_authority("collector.example.com:99999").is_err());
        assert!(parse_webhook_authority("[2001:db8::1:8443").is_err()); // unterminated
        assert!(parse_webhook_authority(":80").is_err()); // empty host
    }

    use super::cooldown_elapsed;
    use std::time::{Duration, Instant};

    const MAX_COOLDOWN_SECS: u64 = 86_400;

    /// A-006: every valid cooldown starts eligible with no prior signal,
    /// including the max config value — no Instant arithmetic happens.
    #[test]
    fn first_signal_is_eligible_regardless_of_uptime_or_cooldown() {
        let now = Instant::now();
        assert!(cooldown_elapsed(None, now, Duration::from_secs(60)));
        assert!(cooldown_elapsed(
            None,
            now,
            Duration::from_secs(MAX_COOLDOWN_SECS)
        ));
    }

    #[test]
    fn cooldown_boundary_is_monotonic() {
        let base = Instant::now();
        let cooldown = Duration::from_secs(60);
        assert!(!cooldown_elapsed(Some(base), base, cooldown));
        let before = base.checked_add(Duration::from_secs(59)).expect("+59s");
        assert!(!cooldown_elapsed(Some(base), before, cooldown));
        let at = base.checked_add(cooldown).expect("+60s");
        assert!(cooldown_elapsed(Some(base), at, cooldown));
        let after = base.checked_add(Duration::from_secs(61)).expect("+61s");
        assert!(cooldown_elapsed(Some(base), after, cooldown));
        // Max cooldown boundary still works after a real prior signal.
        let max = Duration::from_secs(MAX_COOLDOWN_SECS);
        let below_max = base
            .checked_add(Duration::from_secs(MAX_COOLDOWN_SECS - 1))
            .expect("+86399s");
        let at_max = base.checked_add(max).expect("+86400s");
        assert!(!cooldown_elapsed(Some(base), below_max, max));
        assert!(cooldown_elapsed(Some(base), at_max, max));
        // Clock-regression guard: now before last signal is not elapsed.
        assert!(!cooldown_elapsed(Some(at), base, cooldown));
    }
}

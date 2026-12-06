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
    let mut last_signal = Instant::now() - Duration::from_secs(cfg.cooldown_secs);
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
                        && last_signal.elapsed() >= Duration::from_secs(cfg.cooldown_secs)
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
                                last_signal = now;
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
    let (host, port) = authority
        .rsplit_once(':')
        .map_or((authority, 80u16), |(h, p)| (h, p.parse().unwrap_or(80)));
    let body = serde_json::to_vec(signal).map_err(|e| e.to_string())?;
    let mut stream = TcpStream::connect((host, port))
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
    let mut response = [0u8; 256];
    let n = stream
        .read(&mut response)
        .await
        .map_err(|e| e.to_string())?;
    if n == 0 || !response.starts_with(b"HTTP/1.1 2") && !response.starts_with(b"HTTP/1.0 2") {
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
    use super::parse_rx_bytes;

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
}

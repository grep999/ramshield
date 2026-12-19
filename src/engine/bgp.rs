//! BGP RTBH egress speaker (feature `bgp`, config `[bgp]`).
//!
//! A background task that maintains one eBGP session to an upstream peer and
//! reconciles the store's blocked IPv4 set into RTBH announcements: an RTBH
//! /32 with the BLACKHOLE + NO_EXPORT communities for every blocked address,
//! withdrawn when the block clears. It never imports routes or touches the FIB.
//!
//! Gated off by default (`bgp.enabled=false`); disabled or feature-off = no task,
//! no socket. This module is compiled only with `--features bgp`.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use ramshield_bgp::BgpSession;
use ramshield_bgp::config::BgpConfig;
use ramshield_bgp::messages::BgpMessage;
use ramshield_bgp::rtbh::{announce_rtbh, withdraw_rtbh};
use ramshield_config::BgpSection;
use ramshield_metrics::Metrics;
use ramshield_storage::Store;
use tokio::sync::watch;
use tracing::{info, warn};

/// Bounded reconnect backoff ceiling.
const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// Translate the `[bgp]` config section into a validated `BgpConfig`.
fn build_config(section: &BgpSection) -> Result<BgpConfig, String> {
    let peer_ip: IpAddr = section
        .peer_ip
        .parse()
        .map_err(|e| format!("bgp.peer_ip '{}': {e}", section.peer_ip))?;
    let router_id: Ipv4Addr = section
        .router_id
        .parse()
        .map_err(|e| format!("bgp.router_id '{}': {e}", section.router_id))?;
    let mut cfg = BgpConfig::new(section.local_asn, section.peer_asn, peer_ip);
    cfg.peer_port = section.peer_port;
    cfg.router_id = u32::from(router_id);
    cfg.hold_time = section.hold_time;
    cfg.rtbh_next_hop = section
        .rtbh_next_hop
        .parse::<std::net::Ipv4Addr>()
        .map_err(|e| format!("bgp.rtbh_next_hop '{}': {e}", section.rtbh_next_hop))?;
    cfg.keepalive_time = if section.keepalive_time == 0 {
        section.hold_time / 3
    } else {
        section.keepalive_time
    };
    cfg.validate().map_err(|e| e.to_string())?;
    Ok(cfg)
}

fn set_last_error(metrics: &Metrics, err: &str) {
    if let Ok(mut slot) = metrics.bgp_last_error.lock() {
        *slot = err.to_string();
    }
}

/// Spawn the RTBH speaker task. Detached; it exits when `shutdown` flips true.
pub fn spawn(
    store: Arc<Store>,
    metrics: Arc<Metrics>,
    section: BgpSection,
    shutdown: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move { run(store, metrics, section, shutdown).await })
}

async fn run(
    store: Arc<Store>,
    metrics: Arc<Metrics>,
    section: BgpSection,
    mut shutdown: watch::Receiver<bool>,
) {
    let cfg = match build_config(&section) {
        Ok(c) => c,
        Err(e) => {
            warn!(error = %e, "bgp: invalid [bgp] config; speaker NOT started");
            set_last_error(&metrics, &e);
            return;
        }
    };
    info!(peer = %cfg.peer_ip, asn = cfg.local_asn, "bgp: RTBH speaker starting");
    let mut announced: HashSet<Ipv4Addr> = HashSet::new();
    let mut backoff = Duration::from_secs(1);

    while !*shutdown.borrow() {
        let mut session = BgpSession::from_config(&cfg);
        match establish(&mut session, &cfg).await {
            Ok(()) => {
                metrics.bgp_session_established.store(1, Ordering::Relaxed);
                backoff = Duration::from_secs(1);
                info!(peer = %cfg.peer_ip, "bgp: session established");
                // A transport reset makes the peer withdraw our routes, so drop
                // the local record and re-announce on the next session.
                announced.clear();
                let reason = session_loop(
                    &mut session,
                    &cfg,
                    &store,
                    &metrics,
                    &section,
                    &mut announced,
                    &mut shutdown,
                )
                .await;
                metrics.bgp_session_established.store(0, Ordering::Relaxed);
                session.close().await;
                if let Err(e) = reason {
                    warn!(error = %e, "bgp: session ended");
                    set_last_error(&metrics, &e);
                }
            }
            Err(e) => {
                warn!(error = %e, peer = %cfg.peer_ip, "bgp: connect/handshake failed");
                set_last_error(&metrics, &e);
            }
        }
        // Backoff, but stay responsive to shutdown.
        tokio::select! {
            _ = tokio::time::sleep(backoff) => {}
            _ = shutdown.changed() => {}
        }
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
    info!("bgp: speaker stopped");
}

/// TCP connect + OPEN exchange. Returns once the session is Established-ready.
async fn establish(session: &mut BgpSession, cfg: &BgpConfig) -> Result<(), String> {
    session.retry_connect().await.map_err(|e| e.to_string())?;
    session
        .send_open(4, cfg.hold_time)
        .await
        .map_err(|e| e.to_string())?;
    match session.read_message().await {
        Ok(BgpMessage::Open(open)) => {
            session
                .validate_open(&open)
                .await
                .map_err(|e| e.to_string())?;
            session.send_keepalive().await.map_err(|e| e.to_string())?;
            Ok(())
        }
        // A NOTIFICATION before OPEN means the peer rejected us.
        Ok(BgpMessage::Notification(_)) => Err("peer sent NOTIFICATION during OPEN".into()),
        // RFC 4271 §8.2.2: any message other than OPEN in OpenSent is an FSM
        // error. Ignoring it let a peer hold the session open indefinitely by
        // resending KEEPALIVE without ever sending OPEN.
        Ok(_) => Err("unexpected BGP message before OPEN (FSM error)".into()),
        Err(e) => Err(e.to_string()),
    }
}

/// Established-state loop: reconcile blocked set → RTBH, keep the session alive.
/// Sequential reads/writes on one `&mut` (no async aliasing, no mid-frame cancel).
async fn session_loop(
    session: &mut BgpSession,
    cfg: &BgpConfig,
    store: &Store,
    metrics: &Metrics,
    section: &BgpSection,
    announced: &mut HashSet<Ipv4Addr>,
    shutdown: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    // F-024 / RS-AUD-014: the keepalive ticker is created ONCE for the
    // established session, outside the message loop. Recreating it per
    // iteration let a peer sending frequent messages starve outbound
    // KEEPALIVEs indefinitely.
    let keepalive = session.negotiated_keepalive();
    // PERF-04: bound peer-triggered reconcile work to one pass per interval
    // instead of a full blocked-set rescan per inbound message (KEEPALIVE
    // included). ponytail: no change-signal channel exists, so this is a clock
    // bound; move reconcile to a watch(changed()) branch if convergence latency
    // ever matters.
    const ANNOUNCE_RECONCILE_INTERVAL: std::time::Duration = std::time::Duration::from_millis(1000);
    let mut last_sync = tokio::time::Instant::now();
    let mut ticker = if keepalive == 0 {
        None
    } else {
        let mut t = tokio::time::interval(std::time::Duration::from_secs(keepalive as u64));
        t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        t.tick().await; // consume the immediate first tick
        Some(t)
    };
    loop {
        if *shutdown.borrow() {
            let _ = session.send_notification(6, 0).await; // Cease
            return Ok(());
        }
        if section.announce_blocks && last_sync.elapsed() >= ANNOUNCE_RECONCILE_INTERVAL {
            reconcile(session, cfg, store, metrics, announced).await?;
            last_sync = tokio::time::Instant::now();
        }
        // A zero negotiated keepalive disables periodic sends
        // (RFC 4271 §4.2/§6.2) instead of substituting a 90 s read timeout.
        // Only `read_message` borrows the session inside the select; the handlers
        // touch no session state, so the mutable borrows never overlap.
        // F-027: the ticker/shutdown arm CAN cancel `read_message` mid-PDU —
        // safe since the reader keeps its bytes in `BgpSession::rx_buf`
        // (incremental `read_buf`, not `read_exact`).
        let mut stop = false;
        tokio::select! {
            biased;
            _ = shutdown.changed() => { stop = true; }
            _ = async { match ticker.as_mut() { Some(t) => t.tick().await, None => std::future::pending().await } } => {
                session.send_keepalive().await.map_err(|e| e.to_string())?;
            }
            res = session.read_message() => match res {
                Ok(BgpMessage::Keepalive) => {}
                Ok(BgpMessage::Notification(_)) => stop = true,
                Ok(_) => {}                 // UPDATE/OPEN: not consumed here
                Err(e) => return Err(e.to_string()),
            },
        }
        if stop {
            let _ = session.send_notification(6, 0).await; // Cease
            return Ok(());
        }
    }
}

/// Diff the store's blocked IPv4 set against what we have announced and emit the
/// RTBH announces/withdraws needed to converge. IPv6 blocks are ignored (RTBH
/// here is IPv4-only; the crate rejects v6 prefixes).
async fn reconcile(
    session: &mut BgpSession,
    cfg: &BgpConfig,
    store: &Store,
    metrics: &Metrics,
    announced: &mut HashSet<Ipv4Addr>,
) -> Result<(), String> {
    let current: HashSet<Ipv4Addr> = store
        .get_all_blocked_ips()
        .into_iter()
        .filter_map(|ip| match ip {
            IpAddr::V4(v4) => Some(v4),
            IpAddr::V6(_) => None,
        })
        .collect();

    for ip in &current {
        if announced.contains(ip) {
            continue;
        }
        let buf = announce_rtbh(
            &ip.to_string(),
            cfg.local_asn,
            cfg.peer_asn,
            cfg.rtbh_next_hop,
        )
        .map_err(|e| e.to_string())?;
        session.send_bytes(&buf).await.map_err(|e| e.to_string())?;
        metrics.bgp_announce_total.fetch_add(1, Ordering::Relaxed);
        announced.insert(*ip);
    }
    let stale: Vec<Ipv4Addr> = announced.difference(&current).copied().collect();
    for ip in stale {
        let buf = withdraw_rtbh(&ip.to_string(), cfg.local_asn, cfg.peer_asn)
            .map_err(|e| e.to_string())?;
        session.send_bytes(&buf).await.map_err(|e| e.to_string())?;
        metrics.bgp_withdraw_total.fetch_add(1, Ordering::Relaxed);
        announced.remove(&ip);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn section() -> BgpSection {
        BgpSection {
            enabled: true,
            local_asn: 65001,
            peer_asn: 65002,
            peer_ip: "192.0.2.9".into(),
            peer_port: 179,
            router_id: "192.0.2.1".into(),
            hold_time: 90,
            keepalive_time: 30,
            announce_blocks: true,
            rtbh_next_hop: "0.0.0.0".into(),
        }
    }

    #[test]
    fn build_config_maps_section_and_validates() {
        let cfg = build_config(&section()).expect("valid section");
        assert_eq!(cfg.local_asn, 65001);
        assert_eq!(cfg.peer_asn, 65002);
        assert_eq!(cfg.peer_port, 179);
        assert_eq!(cfg.router_id, u32::from(Ipv4Addr::new(192, 0, 2, 1)));
        assert_eq!(cfg.keepalive_time, 30);
    }

    #[test]
    fn build_config_rejects_missing_router_id_and_zero_asn() {
        let mut s = section();
        s.router_id = "0.0.0.0".into();
        assert!(build_config(&s).is_err(), "unspecified router_id must fail");
        let mut z = section();
        z.local_asn = 0;
        assert!(build_config(&z).is_err(), "ASN 0 must fail");
    }
}

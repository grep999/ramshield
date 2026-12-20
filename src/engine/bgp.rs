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
    // F-008: RTBH is opt-in per authorized prefix; an unparsable prefix is a
    // config error, never a silently ignored entry.
    cfg.rtbh_authorized_prefixes = section
        .announce_prefixes
        .iter()
        .map(|p| {
            let net = p
                .parse::<ramshield_types::IpNetwork>()
                .map_err(|e| format!("bgp.announce_prefixes '{p}': {e}"))?;
            // F-008 (review): RTBH here is IPv4-only; a v6 prefix would be
            // silently inert, so refuse it instead of pretending it authorizes.
            if matches!(net.addr(), IpAddr::V6(_)) {
                return Err(format!(
                    "bgp.announce_prefixes '{p}': IPv6 is not supported (RTBH here is IPv4-only)"
                ));
            }
            Ok(net)
        })
        .collect::<Result<Vec<_>, String>>()?;
    cfg.max_rtbh_announcements = section.max_rtbh_announcements;
    if cfg.max_rtbh_announcements == 0 && section.announce_blocks {
        return Err(
            "bgp.max_rtbh_announcements = 0 would silently disable every announcement".to_string(),
        );
    }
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
    let blocked: HashSet<Ipv4Addr> = store
        .get_all_blocked_ips()
        .into_iter()
        .filter_map(|ip| match ip {
            IpAddr::V4(v4) => Some(v4),
            IpAddr::V6(_) => None,
        })
        .collect();
    // F-008: only operator-authorized prefixes may be blackholed. A blocked
    // SOURCE address is not, by itself, authorization to tell the upstream to
    // discard traffic DESTINED to it; an empty list announces nothing.
    let current = authorized_rtbh_addrs(&blocked, &cfg.rtbh_authorized_prefixes);
    let candidates = rtbh_announce_candidates(&current, cfg.max_rtbh_announcements, announced);
    let suppressed = current
        .len()
        .saturating_sub(announced.len() + candidates.len());
    if suppressed > 0 {
        tracing::warn!(
            suppressed,
            cap = cfg.max_rtbh_announcements,
            "RTBH announcement cap reached; blocked IPs beyond the cap are not announced"
        );
    }
    for ip in &candidates {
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
    // F-008 (review): honour a REDUCED cap — announced entries beyond the cap
    // are still authorized, but must not stay announced past the operator's
    // limit. Deterministic withdrawal keeps converge idempotent.
    if announced.len() > cfg.max_rtbh_announcements {
        let mut over: Vec<Ipv4Addr> = announced.iter().copied().collect();
        over.sort_unstable();
        for ip in over.into_iter().skip(cfg.max_rtbh_announcements) {
            let buf = withdraw_rtbh(&ip.to_string(), cfg.local_asn, cfg.peer_asn)
                .map_err(|e| e.to_string())?;
            session.send_bytes(&buf).await.map_err(|e| e.to_string())?;
            metrics.bgp_withdraw_total.fetch_add(1, Ordering::Relaxed);
            announced.remove(&ip);
        }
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

/// F-008: the opt-in prefix gate itself, extracted so a mutation (dropping the
/// filter) reddens a test — feeds `rtbh_announce_candidates`.
fn authorized_rtbh_addrs(
    blocked: &HashSet<Ipv4Addr>,
    authorized_prefixes: &[ramshield_types::IpNetwork],
) -> HashSet<Ipv4Addr> {
    blocked
        .iter()
        .copied()
        .filter(|v4| {
            authorized_prefixes
                .iter()
                .any(|net| net.contains(IpAddr::V4(*v4)))
        })
        .collect()
}

/// F-008: which blocked addresses may be announced right now — pristine pure
/// helper so the opt-in prefix gate and the simultaneous-announcement cap are
/// testable without a BGP session.
fn rtbh_announce_candidates(
    authorized_current: &HashSet<Ipv4Addr>,
    cap: usize,
    announced: &HashSet<Ipv4Addr>,
) -> Vec<Ipv4Addr> {
    let mut out: Vec<Ipv4Addr> = authorized_current
        .iter()
        .filter(|ip| !announced.contains(ip))
        .copied()
        .collect();
    // Deterministic order (HashSet iteration is arbitrary) and a hard cap.
    out.sort_unstable();
    out.truncate(cap.saturating_sub(announced.len()));
    out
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
            announce_prefixes: vec!["203.0.113.0/24".into()],
            max_rtbh_announcements: 16,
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

    /// F-008: announcements are opt-in per authorized prefix and hard-capped.
    /// The filter runs through `authorized_rtbh_addrs` itself (the helper
    /// reconcile calls) so deleting the filter reddens this test.
    #[test]
    fn rtbh_candidates_are_prefix_authorized_and_capped() {
        let authorized: Vec<ramshield_types::IpNetwork> = vec!["203.0.113.0/24".parse().unwrap()];
        let blocked: HashSet<Ipv4Addr> = [
            Ipv4Addr::new(203, 0, 113, 5),
            Ipv4Addr::new(203, 0, 113, 6),
            Ipv4Addr::new(198, 51, 100, 9),
        ]
        .into_iter()
        .collect();
        let current = authorized_rtbh_addrs(&blocked, &authorized);
        assert_eq!(
            current.len(),
            2,
            "198.51.100.9 is outside the authorized prefix"
        );
        assert!(current.contains(&Ipv4Addr::new(203, 0, 113, 5)));

        let none = HashSet::new();
        let all = rtbh_announce_candidates(&current, 16, &none);
        assert_eq!(all.len(), 2);

        // Cap of 1 admits exactly one, deterministically.
        let capped = rtbh_announce_candidates(&current, 1, &none);
        assert_eq!(capped, vec![Ipv4Addr::new(203, 0, 113, 5)]);
        // Already-announced addresses never re-announce and count toward the cap.
        let mut announced = HashSet::new();
        announced.insert(Ipv4Addr::new(203, 0, 113, 5));
        assert!(rtbh_announce_candidates(&current, 1, &announced).is_empty());
        // Empty authorization list filters every blocked IP out.
        assert!(
            authorized_rtbh_addrs(&blocked, &[]).is_empty(),
            "no authorized prefixes -> announce nothing"
        );
    }

    /// F-008 (review): a v6 prefix is inert for IPv4 RTBH — config error.
    #[test]
    fn build_config_rejects_v6_announce_prefix() {
        let mut s = section();
        s.announce_prefixes = vec!["2001:db8::/32".into()];
        assert!(build_config(&s).is_err());
    }

    /// F-008 (review): a zero announcement cap with announce_blocks on would
    /// silently disable announcements — config error, not tick spam.
    #[test]
    fn build_config_rejects_zero_announcement_cap() {
        let mut s = section();
        s.max_rtbh_announcements = 0;
        assert!(build_config(&s).is_err());
    }

    /// F-008: an unparsable authorized prefix is a config error, not silence.
    #[test]
    fn build_config_rejects_invalid_announce_prefix() {
        let mut s = section();
        s.announce_prefixes = vec!["not-a-cidr".into()];
        assert!(build_config(&s).is_err());
    }

    /// F-008: the parsed config carries the opt-in list and the cap.
    #[test]
    fn build_config_maps_rtbh_authorization() {
        let cfg = build_config(&section()).expect("valid section");
        assert_eq!(cfg.rtbh_authorized_prefixes.len(), 1);
        assert!(cfg.rtbh_authorized_prefixes[0].contains("203.0.113.5".parse().unwrap()));
        assert_eq!(cfg.max_rtbh_announcements, 16);
    }

    /// F-INT-07 / Q-001: live peer disconnect during an established session
    /// must clear the local announced set and re-announce the still-blocked
    /// RTBH prefix on the reconnect, without any manual intervention.
    #[tokio::test]
    async fn live_peer_disconnect_reconnects_and_reannounces() {
        use ramshield_storage::{BlockState, Store};
        use std::net::Ipv4Addr;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::{TcpListener, TcpStream};

        async fn read_frame(s: &mut TcpStream) -> std::io::Result<Vec<u8>> {
            let mut hdr = [0u8; 19];
            s.read_exact(&mut hdr).await?;
            let len = u16::from_be_bytes([hdr[16], hdr[17]]) as usize;
            let mut rest = vec![0u8; len.saturating_sub(19)];
            s.read_exact(&mut rest).await?;
            let mut frame = hdr.to_vec();
            frame.extend_from_slice(&rest);
            Ok(frame)
        }
        fn open_pdu(asn: u16, id: Ipv4Addr, hold: u16) -> Vec<u8> {
            let mut f = vec![0xFFu8; 16];
            f.extend_from_slice(&29u16.to_be_bytes());
            f.push(1); // OPEN
            f.push(4); // version
            f.extend_from_slice(&asn.to_be_bytes());
            f.extend_from_slice(&hold.to_be_bytes());
            f.extend_from_slice(&u32::from(id).to_be_bytes());
            f.push(0); // opt len
            f
        }
        fn keepalive() -> Vec<u8> {
            let mut f = vec![0xFFu8; 16];
            f.extend_from_slice(&19u16.to_be_bytes());
            f.push(4);
            f
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let peer_updates = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let peer_updates_task = Arc::clone(&peer_updates);
        let peer = tokio::spawn(async move {
            for _round in 0..2 {
                let (mut sock, _) = listener.accept().await.expect("accept");
                let first = read_frame(&mut sock).await.expect("client OPEN");
                assert_eq!(first[18], 1, "client must send OPEN");
                sock.write_all(&open_pdu(65002, Ipv4Addr::new(192, 0, 2, 2), 90))
                    .await
                    .expect("peer OPEN");
                // Drain client KEEPALIVE after OPEN validation.
                let ka = read_frame(&mut sock).await.expect("client KEEPALIVE");
                assert_eq!(ka[18], 4, "client must send KEEPALIVE after OPEN");
                // Wait past the 1s reconcile interval, then send a KEEPALIVE so
                // the session loop's read returns and reconcile runs.
                tokio::time::sleep(Duration::from_millis(1100)).await;
                sock.write_all(&keepalive()).await.expect("peer KEEPALIVE");
                // Read until an UPDATE arrives (skip any client KEEPALIVEs).
                loop {
                    let f = read_frame(&mut sock).await.expect("update frame");
                    if f[18] == 2 {
                        // UPDATE marker+type; RTBH /32 prefix 203.0.113.5 appears
                        // in the withdrawn/NLRI bytes; assert end-to-end presence.
                        let has_prefix = f.ends_with(&[32, 203, 0, 113, 5]);
                        assert!(has_prefix, "RTBH /32 for 203.0.113.5 must be announced");
                        peer_updates_task.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        break;
                    }
                }
                // Simulate peer disconnect: close transport. Second round only.
                drop(sock);
            }
        });

        let store = Arc::new(Store::new(8));
        let target: IpAddr = "203.0.113.5".parse().expect("ip");
        assert!(store.update_block_state(
            target,
            BlockState::Blocked {
                reason: ramshield_types::BlockReason::HighRps,
                since_ns: 0,
            },
            64 * 1024 * 1024
        ));
        let metrics = Arc::new(Metrics::new());
        let mut cfg = section();
        cfg.peer_ip = "127.0.0.1".into();
        cfg.peer_port = port;
        cfg.router_id = "192.0.2.1".into();
        cfg.announce_prefixes = vec!["203.0.113.0/24".into()];
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let speaker = spawn(Arc::clone(&store), Arc::clone(&metrics), cfg, shutdown_rx);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
        while peer_updates.load(std::sync::atomic::Ordering::SeqCst) < 2
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let _ = shutdown_tx.send(true);
        let _ = peer.await;
        let _ = speaker.await;
        assert_eq!(
            peer_updates.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "peer must see the RTBH announcement on both the original and reconnected sessions"
        );
    }
}

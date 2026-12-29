use bytes::BytesMut;
use crossbeam_channel::Sender;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::mpsc;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    time::{Duration, Instant, timeout},
};
use tracing::{debug, error, info, trace, warn};
use uuid::Uuid;

use super::{Request, Response};
use crate::engine::Engine;
use crate::storage::Store;
use ramshield_config::{ConfigHandle, KeyRole};
use ramshield_types::ConnectionEvent;
use ramshield_types::{EnforceAction, EnforceCommand, IpNetwork};

mod auth;
mod connection;
mod handlers;

pub use handlers::{is_low_signal, should_shed};

use auth::{authorize, parse_ipc_keys, verify_frame_auth};
use connection::handle_connection;
use handlers::process_request;

/// Demo-only replay cap override. Invalid input preserves the fixed 256 cap.
fn parse_replay_cap_override(value: Option<String>) -> usize {
    match value {
        None => 1_048_576, // must match the global default: a real producer signs
        // every frame under ONE key, so the per-key ceiling is
        // the effective one (2026-12-21 load finding: 4096
        // re-armed the capacity wall at ~63 frames/s/key)
        Some(v) => match v.parse::<usize>() {
            // F-64: a typo'd or zero override previously fell back to the
            // demo cap silently, contradicting the config crate's rule that
            // invalid typed overrides are fatal. A wrong replay ceiling is a
            // replay-protection change, so refuse to start.
            Ok(cap) if (1..=(1 << 20)).contains(&cap) => cap,
            other => panic!(
                "RAMSHIELD_REPLAY_PER_KEY_CAP invalid (got {other:?}); must be an integer in 1..=1048576"
            ),
        },
    }
}

/// F-16: global replay-marker ceiling. Config-driven (`[ipc] replay_global_cap`),
/// `RAMSHIELD_REPLAY_GLOBAL_CAP` override is read once at bind (not reloadable),
/// same contract as `RAMSHIELD_REPLAY_PER_KEY_CAP`. The store
/// rejects a fresh nonce at capacity, so this bounds authenticated frames per
/// 65 s TTL across all keys; it must be tunable without a rebuild.
// 2026-12-21 remote-host load finding: a streaming telemetry producer at a
// modest 20 frames/s saturated the old 1024/65 s ceiling in under a minute
// (rejections class `capacity`, silent data loss for the operator). 16384
// entries of 32-byte digests is ~32MB and sustains ~15k frames/s single-key;
// smaller embeds override via config or env.
const DEFAULT_REPLAY_GLOBAL_CAP: usize = 1_048_576;

fn replay_global_cap(config: &crate::config::Config) -> usize {
    if let Ok(raw) = std::env::var("RAMSHIELD_REPLAY_GLOBAL_CAP")
        && let Ok(n) = raw.parse::<usize>()
        && n > 0
    {
        return n;
    }
    config
        .ipc
        .replay_global_cap
        .unwrap_or(DEFAULT_REPLAY_GLOBAL_CAP)
        .max(1)
}

/// Authenticated principal resolved from the IPC auth envelope. Carries the
/// key identity and role so enforcement commands are attributed to the real
/// caller and authorization can be enforced (P2).
#[derive(Clone, Debug)]
struct Principal {
    key_id: String,
    role: KeyRole,
}

/// Connection handling configuration
#[derive(Clone)]
struct ConnectionConfig {
    max_bytes: usize,
    read_timeout: Duration,
    write_timeout: Duration,
    idle_timeout: Duration,
    max_line_length: usize,
    config: ConfigHandle,
    /// Per-key nonce store. Bounded capacity + 65s TTL; lives for the
    /// server's lifetime. Shared by every connection via Arc.
    replay_store: Arc<ramshield_protocol::auth::ReplayStore>,
}

// Tunable constants or defaults (can be moved to config.rs)
const DEFAULT_MAX_CONNECTION_BYTES: usize = 1_048_576; // 1MB per connection
const DEFAULT_READ_TIMEOUT_MS: u64 = 5000;
const DEFAULT_WRITE_TIMEOUT_MS: u64 = 5000;
/// Upper bound on a block TTL. 1 year in seconds — the panic class here is
/// `Instant::now() + Duration::from_secs(u64::MAX)` overflowing; the clamp
/// keeps every TTL arithmetic in the enforcement task well inside range.
const MAX_TTL_SECS: u64 = 31_536_000;

/// Clamp a block TTL to a sane ceiling. `u64::MAX` used to reach
/// `Instant::now() + Duration` and overflow-panic the enforcement task —
/// the single writer for blocks/expiries. Returns the clamped value.
fn sanitize_ttl(ttl: Option<u64>) -> Result<u64, String> {
    match ttl {
        Some(t) if t > MAX_TTL_SECS => {
            Err(format!("ttl_secs {t} exceeds max {MAX_TTL_SECS} (1 year)"))
        }
        Some(t) => Ok(t),
        None => Ok(0),
    }
}

// Ingest channel capacity — single source of truth: the detection engine's
// bounded channel (64k ConnectionEvents, ~4MB; fills in ~64ms at 1M eps).
pub use ramshield_detection::CHANNEL_CAPACITY;
/// Upper bound on a single line (batch reports). Equals DEFAULT_MAX_CONNECTION_BYTES
/// (1 MB) so a single JSON frame can never allocate beyond the per-connection
/// budget before HMAC auth gates the frame. Prevents OOM-before-auth.
const MAX_LINE_LENGTH: usize = DEFAULT_MAX_CONNECTION_BYTES; // 1 MB
const CONNECTION_IDLE_TIMEOUT_MS: u64 = 30_000; // 30s idle

pub struct IpcServer {
    listener: TcpListener,
    engine: Arc<Engine>,
    /// Live config handle — auth_keys are resolved per-connection (hot-reload).
    config: ConfigHandle,
    event_tx: Sender<ConnectionEvent>,
    store: Arc<Store>,
    enforcement_tx: mpsc::Sender<EnforceCommand>,
    semaphore: Arc<Semaphore>,
    max_connections: usize,
    max_connection_bytes: usize,
    read_timeout_ms: u64,
    write_timeout_ms: u64,
    connection_idle_timeout_ms: u64,
    max_line_length: usize,
    total_connections: Arc<AtomicU64>,
    active_connections: Arc<AtomicU64>,
    rejected_connections: Arc<AtomicU64>,
    dropped_events: Arc<AtomicU64>,
    /// Nonce store for replay protection. 16384 entries globally, 4096 per
    /// key, entries expire after 65s. Sized to sustain streaming telemetry
    /// (~250 frames/s global). Saturation REJECTS a new nonce rather than
    /// evicting a live one, so capacity pressure cannot reopen a replay
    /// window — there is no eviction hole here.
    replay_store: Arc<ramshield_protocol::auth::ReplayStore>,
}

impl IpcServer {
    pub async fn bind(
        config: ConfigHandle,
        engine: Arc<Engine>,
        event_tx: Sender<ConnectionEvent>,
        store: Arc<Store>,
        enforcement_tx: mpsc::Sender<EnforceCommand>,
    ) -> std::io::Result<Self> {
        {
            let cfg = config.load();
            cfg.validate().map_err(std::io::Error::other)?;
        }
        let (
            addr,
            max_connections,
            max_connection_bytes,
            read_timeout_ms,
            write_timeout_ms,
            connection_idle_timeout_ms,
            max_line_length,
        ) = {
            let cfg = config.load();
            let addr = cfg.ipc.tcp_addr.clone();
            info!("IPC server binding to {}", addr);
            // Fail closed: malformed keys must not silently disable auth.
            let keys = match parse_ipc_keys(&cfg) {
                Ok(k) => k,
                Err(e) => {
                    return Err(std::io::Error::other(format!(
                        "IPC auth key parse failed at bind: {e}"
                    )));
                }
            };
            let _auth_enabled = !keys.is_empty() || cfg.ipc.require_auth;
            if cfg.ipc.require_auth && keys.is_empty() {
                return Err(std::io::Error::other(
                    "ipc.require_auth=true but no usable auth_keys after parse",
                ));
            }
            if !keys.is_empty() {
                info!("IPC HMAC auth ENABLED ({} keys)", keys.len());
            } else {
                info!("IPC HMAC auth disabled (loopback / no keys)");
            }
            (
                addr,
                cfg.ipc.max_connections.max(1),
                cfg.ipc
                    .max_connection_bytes
                    .unwrap_or(DEFAULT_MAX_CONNECTION_BYTES),
                cfg.ipc.read_timeout_ms.unwrap_or(DEFAULT_READ_TIMEOUT_MS),
                cfg.ipc.write_timeout_ms.unwrap_or(DEFAULT_WRITE_TIMEOUT_MS),
                cfg.ipc
                    .connection_idle_timeout_ms
                    .unwrap_or(CONNECTION_IDLE_TIMEOUT_MS),
                cfg.ipc.max_line_length.unwrap_or(MAX_LINE_LENGTH),
            )
        };
        let listener = TcpListener::bind(&addr).await?;
        let bound_addr = listener.local_addr()?;
        engine.set_ipc_bound_addr(bound_addr);
        info!("IPC server bound to {}", bound_addr);

        let per_key_cap =
            parse_replay_cap_override(std::env::var("RAMSHIELD_REPLAY_PER_KEY_CAP").ok());
        info!("IPC replay per-key cap: {}", per_key_cap);
        let global_cap = replay_global_cap(&config.load());
        info!("IPC replay global cap: {}", global_cap);
        // F-61: capture the shared gauge BEFORE `engine` moves into Self.
        let active_connections = Arc::clone(&engine.metrics.ipc_active_connections);

        Ok(Self {
            listener,
            engine,
            config,
            event_tx,
            store,
            enforcement_tx,
            semaphore: Arc::new(Semaphore::new(max_connections)),
            max_connections,
            max_connection_bytes,
            read_timeout_ms,
            write_timeout_ms,
            connection_idle_timeout_ms,
            max_line_length,
            total_connections: Arc::new(AtomicU64::new(0)),
            // F-61: shared Metrics gauge — the dashboard SSE stream reports
            // live IPC connection counts instead of a hardcoded 0.
            active_connections,
            rejected_connections: Arc::new(AtomicU64::new(0)),
            dropped_events: Arc::new(AtomicU64::new(0)),
            // Bounded memory, and long enough to cover the clock-skew window
            // with room to spare: a frame whose signer clock is fast stays
            // replayable until the store entry expires, so the TTL has to
            // exceed the skew window or a captured frame can be replayed in
            // the gap between the two.
            //
            // The cap is global as well as per-key, because the store is
            // shared across keys. 1024 entries of 32-byte digests is ~33KB.
            // At saturation the store REJECTS a new nonce rather than
            // evicting a live one, so capacity pressure cannot reopen a
            // replay window.
            replay_store: Arc::new(ramshield_protocol::auth::ReplayStore::with_per_key_cap(
                global_cap,
                per_key_cap,
                Duration::from_secs(65),
            )),
        })
    }

    pub async fn start(&self) {
        info!(
            "IPC server listening (max_connections={}, max_bytes/conn={})",
            self.max_connections, self.max_connection_bytes
        );
        let mut backoff = Duration::from_millis(100);
        loop {
            if self.engine.is_shutting_down() {
                info!("IPC server initiating graceful shutdown");
                self.drain_connections().await;
                info!("IPC server shut down complete");
                break;
            }
            let accept = timeout(Duration::from_secs(1), self.listener.accept()).await;
            let (mut socket, remote) = match accept {
                Ok(Ok((socket, remote))) => {
                    if let Err(e) = socket.set_nodelay(true) {
                        debug!("tcp_nodelay on {remote} failed: {e}");
                    }
                    (socket, remote)
                }
                Ok(Err(e)) => {
                    error!("accept error: {}", e);
                    backoff = Duration::from_secs(1).min(backoff * 2);
                    tokio::time::sleep(backoff).await;
                    continue;
                }
                Err(_) => continue,
            };
            backoff = Duration::from_millis(100);

            let permit = match self.semaphore.clone().try_acquire_owned() {
                Ok(p) => p,
                Err(_) => {
                    self.rejected_connections.fetch_add(1, Ordering::Relaxed);
                    self.engine.metrics.inc_rejected(1);
                    self.engine.metrics.inc_ipc_rejected_connections(1);
                    warn!(
                        "Connection rejected from {}: semaphore exhausted ({})",
                        remote, self.max_connections
                    );
                    let _ = socket.shutdown().await;
                    continue;
                }
            };

            self.total_connections.fetch_add(1, Ordering::Relaxed);
            self.active_connections.fetch_add(1, Ordering::Relaxed);

            let engine = self.engine.clone();
            let event_tx = self.event_tx.clone();
            let store = self.store.clone();
            let enforcement_tx = self.enforcement_tx.clone();
            let config = ConnectionConfig::from_server(self);
            let active = self.active_connections.clone();
            let dropped = self.dropped_events.clone();

            tokio::spawn(async move {
                let _permit = permit;
                if let Err(e) = handle_connection(
                    socket,
                    engine,
                    event_tx,
                    store,
                    enforcement_tx,
                    config,
                    dropped,
                )
                .await
                {
                    // Connection churn is expected under attack (one line per
                    // close is a flood vector): keep every close at TRACE and
                    // sample DEBUG 1/256.
                    static CLOSE_SEQ: AtomicU64 = AtomicU64::new(0);
                    let seq = CLOSE_SEQ.fetch_add(1, Ordering::Relaxed);
                    trace!(remote = %remote, error = %e, close_seq = seq, "connection closed");
                    if seq.is_multiple_of(256) {
                        debug!(remote = %remote, error = %e, close_seq = seq, "connection closed (sampled)");
                    }
                }
                active.fetch_sub(1, Ordering::Relaxed);
            });
        }
    }

    pub(crate) async fn drain_connections(&self) {
        let start = Instant::now();
        while self.active_connections.load(Ordering::Relaxed) > 0 {
            if start.elapsed() > Duration::from_secs(30) {
                warn!(
                    "Shutdown timeout: {} connections still active",
                    self.active_connections.load(Ordering::Relaxed)
                );
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    pub fn stats(&self) -> IpcServerStats {
        IpcServerStats {
            total_connections: self.total_connections.load(Ordering::Relaxed),
            active_connections: self.active_connections.load(Ordering::Relaxed),
            rejected_connections: self.rejected_connections.load(Ordering::Relaxed),
            max_connections: self.max_connections as u64,
            dropped_events: self.dropped_events.load(Ordering::Relaxed),
            channel_capacity: self.engine.channel_capacity() as u64,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcServerStats {
    pub total_connections: u64,
    pub active_connections: u64,
    pub rejected_connections: u64,
    pub max_connections: u64,
    pub dropped_events: u64,
    /// Bounded channel capacity for connection-event ingest. Equal to the
    /// cap set on the crossbeam channel in DetectionEngine::try_new (64k).
    /// Dashboard can compute utilization = accepted / channel_capacity.
    pub channel_capacity: u64,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(test)]
mod tests;

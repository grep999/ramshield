use super::*;

impl ConnectionConfig {
    pub(crate) fn from_server(server: &IpcServer) -> Self {
        Self {
            max_bytes: server.max_connection_bytes,
            read_timeout: Duration::from_millis(server.read_timeout_ms),
            write_timeout: Duration::from_millis(server.write_timeout_ms),
            idle_timeout: Duration::from_millis(server.connection_idle_timeout_ms),
            max_line_length: server.max_line_length,
            config: server.config.clone(),
            replay_store: server.replay_store.clone(),
        }
    }
}

/// F-012: true when an unauthenticated connection has held a permit past the
/// first-frame deadline without ever delivering a complete frame.
fn first_frame_expired(first_frame: bool, accepted_elapsed: Duration, deadline: Duration) -> bool {
    first_frame && accepted_elapsed > deadline
}

/// F-012: absolute deadline to receive the first complete (newline-terminated)
/// frame, measured from accept. A peer that trickles bytes below the per-read
/// timeout otherwise holds a connection permit indefinitely, pre-auth.
const FIRST_FRAME_DEADLINE: Duration = Duration::from_secs(10);

/// F-02: true when a post-first-frame connection has an unterminated frame
/// assembling past its budget. `in_progress` is false when no partial frame is
/// buffered (idle), so an idle keep-alive is never expired here — the idle
/// timeout governs that. Extracted for a deterministic unit test.
fn frame_expired(
    first_frame: bool,
    in_progress: bool,
    frame_elapsed: Duration,
    budget: Duration,
) -> bool {
    !first_frame && in_progress && frame_elapsed > budget
}

pub(crate) async fn handle_connection(
    mut socket: TcpStream,
    engine: Arc<Engine>,
    event_tx: Sender<ConnectionEvent>,
    store: Arc<Store>,
    enforcement_tx: mpsc::Sender<EnforceCommand>,
    config: ConnectionConfig,
    dropped_events: Arc<AtomicU64>,
) -> Result<(), std::io::Error> {
    let mut buf = BytesMut::with_capacity(8192);
    let mut chunk = [0u8; 8192];
    let mut total_bytes_read = 0usize;
    let mut last_activity = Instant::now();
    let accepted = Instant::now();
    let mut first_frame = true;
    // F-02: absolute budget to assemble ONE unterminated frame. `last_activity`
    // resets on every read, so a client trickling below read_timeout can keep a
    // post-auth connection slot alive forever after the first frame. This tracks
    // when the current (partial) frame started assembling and bounds it.
    let mut frame_started: Option<Instant> = None;

    // Parse auth keys once per connection. Config is validated before storage (api_set_config),
    // so parse never fails here. Clients reconnect to pick up rotated keys.
    // P2: resolve key roles once per connection. Keys not listed default to
    // Telemetry (least privilege) — explicit config always wins over naming.
    // Initial resolve is required for the compiler; every request re-resolves
    // below, so the initial bindings are deliberately overwritten.
    #[allow(unused_assignments)]
    let ResolvedIpcAuth {
        keys: mut live_keys,
        roles: mut role_map,
    } = match resolve_live_auth(&config) {
        Ok(auth) => auth,
        Err(e) => {
            error!(error = %e, "IPC auth keys invalid in live config — closing connection");
            let resp = Response::Error {
                code: 500,
                message: "internal configuration error: invalid auth state".into(),
            };
            let _ = timeout(config.write_timeout, write_resp(&mut socket, &resp)).await;
            return Err(std::io::Error::other(format!(
                "invalid runtime auth keys: {e}"
            )));
        }
    };
    let mut auth_enforced;

    loop {
        if last_activity.elapsed() > config.idle_timeout {
            debug!("Connection idle timeout");
            return Ok(());
        }

        // F-012: absolute cap on first-frame assembly. A trickle client that
        // sends a byte below the per-read timeout never trips the idle check;
        // this bounds the pre-auth permit hold.
        if first_frame_expired(first_frame, accepted.elapsed(), FIRST_FRAME_DEADLINE) {
            debug!("First-frame deadline exceeded");
            let resp = Response::Error {
                code: 408,
                message: format!(
                    "first frame not received within {}s",
                    FIRST_FRAME_DEADLINE.as_secs()
                ),
            };
            let _ = timeout(config.write_timeout, write_resp(&mut socket, &resp)).await;
            return Ok(());
        }

        // F-02: absolute budget to assemble one unterminated frame, checked
        // only after the first frame (pre-auth keeps its own FIRST_FRAME_DEADLINE
        // rule above). Floor at FIRST_FRAME_DEADLINE so a short idle_timeout
        // cannot newly cap a legitimately slow frame. `last_activity` and this
        // both being bounded means a sub-read_timeout trickle cannot hold the
        // connection slot indefinitely.
        let frame_budget = config.idle_timeout.max(FIRST_FRAME_DEADLINE);
        let in_progress = frame_started.is_some();
        let frame_elapsed = frame_started.map(|s| s.elapsed()).unwrap_or_default();
        if frame_expired(first_frame, in_progress, frame_elapsed, frame_budget) {
            debug!("Frame assembly deadline exceeded");
            let resp = Response::Error {
                code: 408,
                message: format!("frame not completed within {frame_budget:?}"),
            };
            let _ = timeout(config.write_timeout, write_resp(&mut socket, &resp)).await;
            return Ok(());
        }

        if total_bytes_read >= config.max_bytes {
            debug!("Connection exceeded max bytes ({})", config.max_bytes);
            // F4: tell the client WHY instead of a bare TCP reset. Best-effort —
            // client may already be gone; do not read past the cap to find a newline.
            let resp = Response::Error {
                code: 413,
                message: format!(
                    "connection exceeded max_connection_bytes ({})",
                    config.max_bytes
                ),
            };
            let _ = timeout(config.write_timeout, write_resp(&mut socket, &resp)).await;
            return Ok(());
        }

        // 2 MiB ceiling per read(): a hostile peer streaming without newline
        // cannot make one read() hand us more than 2 MiB. Reborrow — Take<&mut
        // TcpStream> borrows for this expression only; socket stays owned for
        // the write_resp calls below (take(self) would move it).
        let n = match read_chunk(&mut socket, &mut chunk, &config).await? {
            Some(n) => n,
            // F-35: a per-read timeout is NOT the idle semantics — the
            // idle_timeout check at the top of the loop owns closing idle
            // connections. Returning here made read_timeout_ms the effective
            // idle cap and silently dropped >read_timeout producers.
            None => continue,
        };

        if n == 0 {
            return Ok(());
        }

        total_bytes_read += n;
        last_activity = Instant::now();
        buf.extend_from_slice(&chunk[..n]);
        // F-02: mark when a partial frame first starts assembling. Kept until
        // the buffer drains (below) so pipelined tail stays bounded by the same
        // start, which is stricter than resetting per completed frame.
        if frame_started.is_none() {
            frame_started = Some(Instant::now());
        }

        while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            if pos > config.max_line_length {
                warn!(
                    "Line exceeds max length ({}), dropping connection",
                    config.max_line_length
                );
                return Ok(());
            }
            // P2 fix: was `buf.drain(..=pos).collect()` — drain shifts the
            // unread tail left, O(bytes-buffered) per line; a client that
            // pipelines a batch pays quadratically in the buffered bytes.
            // BytesMut::split_to is O(1) (advances the start pointer).
            let frame = buf.split_to(pos + 1);
            first_frame = false;
            // F-02: buffer fully drained → the next partial frame gets a fresh
            // budget. A pipelined remainder leaves frame_started intact (stricter).
            if buf.is_empty() {
                frame_started = None;
            }
            // F-014: re-resolve keys/roles per request so rotation and
            // revocation take effect on live connections, not only reconnects.
            match resolve_live_auth(&config) {
                Ok(auth) => {
                    live_keys = auth.keys;
                    role_map = auth.roles;
                    auth_enforced = !live_keys.is_empty();
                }
                Err(e) => {
                    error!(error = %e, "IPC auth keys invalid in live config — closing connection");
                    let resp = Response::Error {
                        code: 500,
                        message: "internal configuration error: invalid auth state".into(),
                    };
                    let _ = timeout(config.write_timeout, write_resp(&mut socket, &resp)).await;
                    return Err(std::io::Error::other(format!(
                        "invalid runtime auth keys: {e}"
                    )));
                }
            }
            // P1/P2: both branches yield (Request, Option<Principal>). Auth path
            // supplies the authenticated key_id and its configured role; open-
            // loopback path has none, so enforcement attribution falls back
            // (see process_request).
            let parsed = parse_frame(
                &frame,
                auth_enforced,
                &live_keys,
                &role_map,
                &config,
                &engine,
                &mut socket,
            )
            .await;
            let (req, principal) = match parsed {
                Ok(Some(request)) => request,
                Ok(None) => continue,
                Err(()) => return Ok(()),
            };

            engine.metrics.inc_requests();
            let resp = process_request(
                req,
                principal.as_ref(),
                &engine,
                &event_tx,
                &store,
                &enforcement_tx,
                dropped_events.clone(),
            );
            if timeout(config.write_timeout, write_resp(&mut socket, &resp))
                .await
                .is_err()
            {
                debug!("Write timeout");
                return Ok(());
            }
        }

        // The tail still waiting for its newline is a line that has not ended
        // yet, so it is subject to the line limit — and it is the only part
        // of the buffer that is.
        //
        // Checking the WHOLE buffer would be wrong: the buffer can hold
        // several complete pipelined frames, so its length is not the length
        // of any one line. After the loop above every complete line has been
        // split off, so what remains IS the unterminated tail.
        //
        // The check only applies when the line limit is the TIGHTER of the
        // two bounds. By default `max_line_length` equals
        // `max_connection_bytes` (both 1 MiB), and the connection byte budget
        // is then the binding constraint: it is checked at the top of the
        // loop and the client is told the byte budget was exceeded, which is
        // the accurate answer and the one the oversize-connection test pins.
        // With a line limit configured below the byte budget, this check is
        // what stops an unterminated line from buffering past its limit.
        if config.max_line_length < config.max_bytes && buf.len() > config.max_line_length {
            warn!(
                "Unterminated line exceeds max length ({}), dropping connection",
                config.max_line_length
            );
            let resp = Response::Error {
                code: 413,
                message: format!("line exceeds max_line_length ({})", config.max_line_length),
            };
            let _ = timeout(config.write_timeout, write_resp(&mut socket, &resp)).await;
            return Ok(());
        }

        // Buffer-bloat guard: split_to advances the start pointer but the
        // capacity stays at the high-water mark for the connection's lifetime.
        // Once the drain loop has emptied the buffer, hand the big allocation
        // back instead of holding it against a connection that idles — a
        // client that once pipelined 1 MiB must not pin ~1-2 MiB of capacity
        // for its remaining lifetime. Re-arm at the initial 8 KiB.
        if buf.is_empty() && buf.capacity() > 8192 {
            buf = BytesMut::with_capacity(8192);
        }
    }
}

/// Snapshot the configured authentication keys and role assignments once per connection.
/// Clients reconnect to pick up rotated keys; a key with no role entry is
/// fail-closed (rejected at connection setup, and now at config validation).
struct ResolvedIpcAuth {
    keys: Vec<(String, Vec<u8>)>,
    roles: HashMap<String, KeyRole>,
}

fn resolve_live_auth(config: &ConnectionConfig) -> Result<ResolvedIpcAuth, String> {
    let cfg = config.config.load();
    let keys = parse_ipc_keys(&cfg)?;
    let roles: HashMap<String, KeyRole> = cfg
        .ipc
        .key_roles
        .iter()
        .map(|key_role| (key_role.key_id.clone(), key_role.role))
        .collect();
    // A-02: a key with no role entry used to resolve to Telemetry at the
    // request site. That is fail-closed for mutations but silently grants
    // telemetry ingest to an unlisted key; reject the config instead so the
    // operator sees the mistake (connection closes, no frame is accepted).
    for (key_id, _) in &keys {
        if !roles.contains_key(key_id) {
            return Err(format!(
                "ipc.auth key {key_id} has no [[ipc.key_roles]] entry; every key needs an explicit role"
            ));
        }
    }
    Ok(ResolvedIpcAuth { keys, roles })
}

/// Authenticate and deserialize a frame. A rejected frame is `Ok(None)` when its
/// error response was written; `Err(())` means the response write timed out.
async fn parse_frame(
    frame: &[u8],
    auth_enforced: bool,
    live_keys: &[(String, Vec<u8>)],
    role_map: &HashMap<String, KeyRole>,
    config: &ConnectionConfig,
    engine: &Engine,
    socket: &mut TcpStream,
) -> Result<Option<(Request, Option<Principal>)>, ()> {
    if !auth_enforced {
        return match serde_json::from_slice(frame) {
            Ok(request) => Ok(Some((request, None))),
            Err(error) => {
                trace!(error = %error, frame_bytes = frame.len(), "frame rejected: unparseable Request");
                engine.metrics.inc_frames_rejected();
                let response = Response::Error {
                    code: 1,
                    message: format!("parse: {error}"),
                };
                if timeout(config.write_timeout, write_resp(socket, &response))
                    .await
                    .is_err()
                {
                    debug!("Write timeout on error response");
                    Err(())
                } else {
                    Ok(None)
                }
            }
        };
    }

    // The authentication object remains outside Request so its wire contract is unchanged.
    match verify_frame_auth(live_keys, frame, &config.replay_store) {
        Ok((value, key_id)) => match serde_json::from_value::<Request>(value) {
            Ok(request) => {
                let role = role_map.get(&key_id).copied().unwrap_or(KeyRole::Telemetry);
                Ok(Some((request, Some(Principal { key_id, role }))))
            }
            Err(error) => {
                trace!(error = %error, frame_bytes = frame.len(), "frame rejected: auth-stripped payload does not match Request");
                engine.metrics.inc_frames_rejected();
                let response = Response::Error {
                    code: 1,
                    message: format!("parse: {error}"),
                };
                if timeout(config.write_timeout, write_resp(socket, &response))
                    .await
                    .is_err()
                {
                    Err(())
                } else {
                    Ok(None)
                }
            }
        },
        Err(reason) => {
            warn!("IPC auth rejected: {}", reason);
            engine.metrics.inc_rejected(1);
            engine.metrics.inc_ipc_auth_rejections(1);
            let response = Response::Error {
                code: 401,
                message: format!("unauthorized: {}", reason),
            };
            if timeout(config.write_timeout, write_resp(socket, &response))
                .await
                .is_err()
            {
                Err(())
            } else {
                Ok(None)
            }
        }
    }
}

/// Read at most 2 MiB at a time, preserving the connection's configured read timeout.
/// `None` means the read timed out; EOF remains `Some(0)` for the caller to handle.
async fn read_chunk(
    socket: &mut TcpStream,
    chunk: &mut [u8],
    config: &ConnectionConfig,
) -> Result<Option<usize>, std::io::Error> {
    match timeout(
        config.read_timeout,
        (&mut *socket).take(2 * 1024 * 1024).read(chunk),
    )
    .await
    {
        Ok(Ok(n)) => Ok(Some(n)),
        Ok(Err(error)) => Err(error),
        Err(_) => {
            debug!("Read timeout");
            Ok(None)
        }
    }
}

async fn write_resp(socket: &mut TcpStream, resp: &Response) -> Result<(), std::io::Error> {
    let bytes = serde_json::to_vec(resp)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    socket.write_all(&bytes).await?;
    socket.write_all(b"\n").await?;
    Ok(())
}

#[cfg(test)]
mod first_frame_deadline_tests {
    use super::{FIRST_FRAME_DEADLINE, first_frame_expired, frame_expired};
    use std::time::Duration;

    #[test]
    fn trickle_past_deadline_expires_but_completed_frame_does_not() {
        let over = FIRST_FRAME_DEADLINE + Duration::from_secs(1);
        // Cause: no complete frame yet + past deadline → hold must be released.
        assert!(first_frame_expired(true, over, FIRST_FRAME_DEADLINE));
        // A connection that already delivered a frame is exempt (long-lived).
        assert!(!first_frame_expired(false, over, FIRST_FRAME_DEADLINE));
        // Within the deadline a slow-but-progressing peer is kept.
        assert!(!first_frame_expired(
            true,
            FIRST_FRAME_DEADLINE - Duration::from_secs(1),
            FIRST_FRAME_DEADLINE
        ));
    }

    /// F-02: after the first frame, an unterminated frame must not be allowed
    /// to assemble past its budget on a sub-read_timeout trickle. An idle
    /// connection (no partial frame) is NOT expired here — idle_timeout owns it.
    #[test]
    fn frame_deadline_bounds_assembly_after_first_frame() {
        let budget = FIRST_FRAME_DEADLINE;
        let over = budget + Duration::from_secs(1);
        let under = budget - Duration::from_secs(1);
        // Post-first-frame, partial frame assembling past budget → expire.
        assert!(frame_expired(false, true, over, budget));
        // Partial frame within budget → keep.
        assert!(!frame_expired(false, true, under, budget));
        // Idle (no partial frame) even past budget → NOT expired by this rule.
        assert!(!frame_expired(false, false, over, budget));
        // Pre-first-frame: this rule is inert (first-frame deadline owns it).
        assert!(!frame_expired(true, true, over, budget));
    }
}

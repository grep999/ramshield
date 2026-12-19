//! Dashboard session auth. Single admin, Argon2 password, in-process session
//! store. Enabled by `[dashboard] admin_password_hash`; without it the
//! dashboard stays open (dev/loopback default).
use axum::{
    Form, Router,
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::Next,
    response::{Html, IntoResponse, Json, Response},
    routing::get,
};
use dashmap::DashMap;
use rand::RngCore;
use serde::Deserialize;
use std::{
    net::{IpAddr, Ipv6Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;
use tracing::warn;

pub(crate) const COOKIE_NAME: &str = "rs_session";

/// Build the Set-Cookie value for a session token. Pure so unit tests can
/// assert HttpOnly / SameSite / Secure / Path / Max-Age without the full
/// login handler.
pub(crate) fn session_cookie_value(token: &str, ttl_secs: u64, secure: bool) -> String {
    let secure_flag = if secure { "; Secure" } else { "" };
    format!(
        "{COOKIE_NAME}={token}; HttpOnly; SameSite=Lax{secure_flag}; Path=/; Max-Age={ttl_secs}"
    )
}

#[derive(Clone)]
pub struct AuthState {
    /// Argon2 PHC string from config. RwLock so a hot-reloaded config can
    /// swap it without restarting the dashboard server (D4 audit fix).
    password_hash: Arc<std::sync::RwLock<Option<String>>>,
    /// Monotonic epoch bumped on every password change. A login captures it
    /// before Argon2 verification and refuses to register a session if it
    /// changed meanwhile — closes the verify/register race where an old
    /// password could mint a session after sessions were cleared.
    pub(crate) auth_generation: Arc<AtomicU64>,
    /// Serializes password changes and session registration so that
    /// a generation check and session insert cannot interleave with a
    /// concurrent password rotation.
    auth_lock: Arc<std::sync::Mutex<()>>,
    ttl: Duration,
    sessions: Arc<DashMap<String, Instant, ahash::RandomState>>,
    max_login_attempts: u32,
    max_password_length: usize,
    /// Reverse proxies trusted to send `X-Forwarded-For` (CWE-307 fix).
    /// Empty = trust no proxy; lockout key = direct TCP peer address.
    trusted_proxies: Arc<Vec<String>>,
    /// Per-IP failed-login counters. A global counter let any host lock out
    /// every admin with 50 garbage POSTs (process-wide DoS). Windowed per IP:
    /// failures older than LOCKOUT_WINDOW decay and the slot is reclaimed.
    failures: Arc<DashMap<IpAddr, FailureWindow, ahash::RandomState>>,
    /// Serializes failure-window admission so unique-source floods cannot race
    /// past the hard entry cap.
    failure_lock: Arc<std::sync::Mutex<()>>,
    /// Last time the session store was swept. Used by validate() to throttle
    /// the O(n) retain to once per SWEEP_INTERVAL instead of every request.
    last_sweep: Arc<std::sync::atomic::AtomicI64>,
    /// Whether to stamp the Secure flag on session cookies. Browsers drop
    /// Secure cookies on non-trustworthy origins (non-loopback plain HTTP)
    /// which silently breaks login. ponytail: true by default; serve() sets
    /// it based on the bind address at startup.
    secure_cookie: bool,
    /// Metrics handle for dashboard auth counters.
    pub(crate) metrics: Arc<ramshield_metrics::Metrics>,
    /// Max concurrent Argon2 hash operations (default 4). Prevents a flood of
    /// bad logins from saturating the blocking pool with 100ms CPU-bound hashes.
    /// Constructor inputs below 1 are clamped to 1; zero never disables the bound.
    argon2_parallelism: u32,
    /// B-8: ceiling on distinct source IPs tracked for lockout (config:
    /// `dashboard.max_tracked_failures`). Hard-capped at 10_000.
    max_tracked_failures: usize,
    /// Semaphore to limit Argon2 concurrent operations.
    argon2_semaphore: Arc<Semaphore>,
}

/// Rolling failure window for one client IP.
#[derive(Clone)]
struct FailureWindow {
    count: u32,
    first_fail: Instant,
}

/// Compute the lockout key for an IP address, keying IPv6 by /64 so that
/// an attacker cannot rotate the host bits of their IPv6 address to obtain
/// fresh lockout buckets. IPv4 addresses are used as-is.
fn lockout_key(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(v6) => {
            let mut octets = v6.octets();
            octets[8..].fill(0);
            IpAddr::V6(Ipv6Addr::from(octets))
        }
    }
}

/// Failed attempts older than this decay to zero — transient brute force
/// stops locking the IP after a cool-down instead of until restart.
const LOCKOUT_WINDOW: Duration = Duration::from_secs(15 * 60);

/// HTML-escape user-controlled strings before template substitution (SEC-10,
/// reflected XSS). Only markup-significant chars need escaping; everything
/// passes through unchanged.
fn sanitize_html(input: &str) -> String {
    let mut escaped = String::with_capacity(input.len());
    for c in input.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#x27;"),
            _ => escaped.push(c),
        }
    }
    escaped
}
/// Sweep interval for the session store. Rather than scanning all
/// sessions on every authenticated request (O(n)), we sweep at most
/// once per SWEEP_INTERVAL. Entries that outlive the TTL are still
/// reclaimed lazily on access; the sweep is only to bound the map size.
const SWEEP_INTERVAL: Duration = Duration::from_secs(60);

/// F-70: monotonic anchor for the session sweep throttle. Instant has no
/// epoch; a process-start anchor keeps all callers on one comparable scale.
static PROCESS_START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

impl AuthState {
    // ponytail: too_many_arguments suppressed intentionally — builder pattern
    // adds ceremony without clarity for a constructor called once at startup.
    // collapsible_if is suppressed to keep the PHC validation below readable
    // instead of folding it into a let-chain.
    #[allow(clippy::too_many_arguments, clippy::collapsible_if)]
    pub fn new(
        password_hash: Option<String>,
        ttl_secs: u64,
        max_login_attempts: u32,
        max_password_length: usize,
        trusted_proxies: Vec<String>,
        secure_cookie: bool,
        metrics: Arc<ramshield_metrics::Metrics>,
        argon2_parallelism: u32,
    ) -> Self {
        // P3 fix: an unparseable PHC hash made verify_password() return
        // None forever — indistinguishable from a wrong password, i.e. a
        // silently un-loginable dashboard. Fail loudly at startup instead.
        if let Some(h) = password_hash.as_deref() {
            if argon2::PasswordHash::new(h).is_err() {
                tracing::error!(
                    "dashboard.admin_password_hash is not a valid PHC string — logins WILL fail until fixed"
                );
            }
        }
        let parallelism = argon2_parallelism.max(1);
        // Production floors at 60s. Tests allow 1s to prove expiry without long sleeps.
        #[cfg(not(test))]
        let min_ttl = 60u64;
        #[cfg(test)]
        let min_ttl = 1u64;
        Self {
            password_hash: Arc::new(std::sync::RwLock::new(password_hash)),
            auth_generation: Arc::new(AtomicU64::new(0)),
            auth_lock: Arc::new(std::sync::Mutex::new(())),
            ttl: Duration::from_secs(ttl_secs.max(min_ttl)),
            sessions: Arc::new(DashMap::with_hasher(ahash::RandomState::new())),
            max_login_attempts,
            max_password_length,
            trusted_proxies: Arc::new(trusted_proxies),
            failures: Arc::new(DashMap::with_hasher(ahash::RandomState::new())),
            failure_lock: Arc::new(std::sync::Mutex::new(())),
            // F-014: 0 ms on the PROCESS_START monotonic anchor (the same
            // domain `validate` compares against) — "swept at process
            // start". Wall-clock seconds here stalled the first sweep for
            // ~20.8 days because `now_mono_ms - last` went negative.
            last_sweep: Arc::new(std::sync::atomic::AtomicI64::new(0)),
            secure_cookie,
            metrics,
            argon2_parallelism: parallelism,
            max_tracked_failures: 10_000,
            argon2_semaphore: Arc::new(Semaphore::new(parallelism as usize)),
        }
    }

    /// B-8: set the lockout-table ceiling from config (clamped at use).
    pub fn set_max_tracked_failures(&mut self, n: usize) {
        self.max_tracked_failures = n;
    }

    pub fn enabled(&self) -> bool {
        self.password_hash
            .read()
            .map(|guard| guard.is_some())
            .unwrap_or(true) // Poisoned state must never disable authentication.
    }

    /// Hot-swap the password hash without restarting the dashboard.
    /// Callers must have already validated the new PHC string.
    ///
    /// A poisoned lock remains fail-closed until this explicit replacement.
    /// The replacement is written while holding the recovered write guard,
    /// then poison is cleared so readers can resume with the known-good value.
    pub fn set_password_hash(&self, new_hash: Option<String>) {
        // Hold the auth lock across the epoch bump, hash swap and session
        // clear so a concurrent register_session() cannot slip a stale
        // session in between the generation check and the clear.
        // Recover a poisoned lock (unwind builds only; release is panic=abort).
        // `Mutex<()>` carries no data — recovering and completing the rotation
        // is fail-closed repair; failing here would leave the old password live.
        let _guard = self
            .auth_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // Bump the epoch BEFORE swapping the hash so any in-flight login that
        // verified against the old hash cannot register a session afterwards.
        self.auth_generation.fetch_add(1, Ordering::AcqRel);
        match self.password_hash.write() {
            Ok(mut guard) => *guard = new_hash,
            Err(poisoned) => {
                let mut guard = poisoned.into_inner();
                *guard = new_hash;
                self.password_hash.clear_poison();
            }
        }
        // A stolen session must not survive a password change.
        self.sessions.clear();

        // Release poison so subsequent reads are not permanently fail-closed;
        // the replacement hash is now the known-good state.
        self.auth_lock.clear_poison();
    }

    /// True when this IP is currently locked out. Entries for IPs whose
    /// window has fully decayed are removed here (opportunistic sweep —
    /// the map is bounded by distinct IPs that actually POST /login).
    fn is_locked(&self, ip: IpAddr) -> bool {
        let key = lockout_key(ip);
        let expired = match self.failures.get(&key) {
            None => return false,
            Some(e) => e.first_fail.elapsed() >= LOCKOUT_WINDOW,
        };
        if expired {
            self.failures.remove(&key);
            return false;
        }
        self.failures
            .get(&key)
            .is_some_and(|e| e.count >= self.max_login_attempts)
    }

    fn note_failure(&self, ip: IpAddr) {
        // The write lock makes capacity admission atomic across concurrent
        // login handlers. Existing IPs keep their window; new IPs at capacity
        // evict one tracked slot rather than growing memory or scanning the
        // whole map on every attacker-controlled source address.
        const MAX_TRACKED_FAILURE_IPS: usize = 10_000;
        let max_tracked = self.max_tracked_failures.min(MAX_TRACKED_FAILURE_IPS);
        let _guard = self
            .failure_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let key = lockout_key(ip);

        if let Some(mut window) = self.failures.get_mut(&key) {
            if window.first_fail.elapsed() >= LOCKOUT_WINDOW {
                window.count = 1;
                window.first_fail = Instant::now();
            } else {
                window.count = window.count.saturating_add(1);
            }
            return;
        }

        // F-73: evict the OLDEST window, not an arbitrary DashMap shard
        // entry. iter().next() handed a flood of fresh sources a live
        // lockout victim at random, weakening the CWE-307 protection under
        // distributed brute force. Bounded memory stays (B-8).
        let victim = self
            .failures
            .iter()
            .min_by_key(|entry| entry.value().first_fail)
            .map(|entry| *entry.key());
        if self.failures.len() >= max_tracked
            && let Some(victim) = victim
        {
            // Drop the DashMap iterator/ref before removing the key; otherwise
            // a shard read guard can be held while remove waits for that shard.
            self.failures.remove(&victim);
        }
        self.failures.insert(
            key,
            FailureWindow {
                count: 1,
                first_fail: Instant::now(),
            },
        );
    }

    /// Test-only convenience: snapshot then verify. Production login uses
    /// `snapshot_auth` + `verify_password_with_hash` explicitly so it can
    /// register with the same generation it verified under.
    #[cfg(test)]
    fn verify_password(&self, password: &str) -> Option<String> {
        let (_, hash) = self.snapshot_auth()?;
        self.verify_password_with_hash(password, &hash)
    }

    /// Capture a consistent `(generation, password_hash)` snapshot under the
    /// auth lock. A login must verify against *this* hash and later register
    /// with *this* generation; otherwise a rotation that increments the epoch
    /// before swapping the hash lets an old password verify and then register
    /// against the new epoch. Returns None when auth is disabled/unreadable.
    fn snapshot_auth(&self) -> Option<(u64, String)> {
        // Fail closed on poisoned lock — a torn (generation, hash) pair
        // could reopen the F1 stale-session race. Return None ⇒ login 401.
        let _guard = self.auth_lock.lock().ok()?;
        let generation = self.auth_generation.load(Ordering::Acquire);
        let hash = self.password_hash.read().ok()?.as_ref()?.clone();
        Some((generation, hash))
    }

    /// Pure password verification against a captured hash — no shared state,
    /// safe to run on a blocking thread. Argon2 verify burns ~50-100ms of CPU;
    /// calling it inline on an async handler blocks the Tokio worker.
    fn verify_password_with_hash(&self, password: &str, hash: &str) -> Option<String> {
        let parsed = argon2::PasswordHash::new(hash).ok()?;
        // Constant-time verify inside argon2; cap work on garbage input.
        if password.len() > self.max_password_length {
            return None;
        }
        let ok = {
            use argon2::password_hash::PasswordVerifier;
            argon2::Argon2::default()
                .verify_password(password.as_bytes(), &parsed)
                .is_ok()
        };
        if !ok {
            return None;
        }
        let mut token = [0u8; 32];
        rand::rng().fill_bytes(&mut token);
        Some(hex::encode(token))
    }

    /// Record a verified token as an active session iff the auth epoch
    /// hasn't changed since verification started. If the epoch changed
    /// (password was rotated), the session is discarded — closes the
    /// verify/register race where an old password could mint a session
    /// after set_password_hash cleared the map.
    /// This method is thread-safe: it acquires the auth mutex before
    /// checking the generation and inserting the session, so no
    /// interleaving with set_password_hash() can produce a stale session.
    /// Returns true when the session was registered; false when the epoch
    /// changed (password rotated) and the session was rejected.
    pub(crate) fn register_session(&self, token: &str, expected_gen: u64) -> bool {
        // Fail closed on poisoned lock: the generation check cannot be
        // trusted, so refuse the session rather than risk a stale insert.
        let _guard = match self.auth_lock.lock() {
            Ok(guard) => guard,
            Err(_) => return false,
        };
        if self.auth_generation.load(Ordering::Acquire) != expected_gen {
            return false;
        }
        self.sessions.insert(token.to_string(), Instant::now());
        true
    }

    fn validate(&self, token: &str) -> bool {
        if token.len() != 64 {
            return false;
        }
        // ponytail: throttle the O(n) retain sweep to once per SWEEP_INTERVAL
        // (memory bound only). Expiry itself is enforced exactly below via a
        // per-token TTL check — a throttled sweep alone would let an expired
        // session authenticate for up to SWEEP_INTERVAL past its TTL.
        // F-70: throttle on the MONOTONIC clock (Instant anchored at first
        // use). The wall-clock version went negative on an NTP step
        // backwards, stalling the O(n) sweep until wall time caught up and
        // letting the map grow past its cap.
        let anchor = *PROCESS_START.get_or_init(std::time::Instant::now);
        let now_mono_ms = anchor.elapsed().as_millis() as i64;
        let last = self.last_sweep.load(std::sync::atomic::Ordering::Relaxed);
        if now_mono_ms - last >= SWEEP_INTERVAL.as_millis() as i64 {
            self.sessions.retain(|_, t| t.elapsed() < self.ttl);
            self.last_sweep
                .store(now_mono_ms, std::sync::atomic::Ordering::Relaxed);
        }
        self.sessions
            .get(token)
            .is_some_and(|t| t.elapsed() < self.ttl)
    }
}

/// Validate the session cookie on a request, independently of whether the
/// dashboard has a password configured.
///
/// The `require_auth` middleware gates every route when authentication is
/// enabled. This is the same check, exposed for a route that must require a
/// session even in the no-credentials configuration — `POST /api/config`,
/// which changes the running daemon's behaviour. One implementation, so the
/// cookie parsing cannot drift between the middleware and the route gate.
pub fn session_valid(auth: &AuthState, headers: &HeaderMap) -> bool {
    headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|cookies| {
            cookies.split(';').find_map(|c| {
                let c = c.trim();
                c.strip_prefix(COOKIE_NAME)
                    .and_then(|rest| rest.strip_prefix('='))
            })
        })
        .map(|tok| auth.validate(tok))
        .unwrap_or(false)
}

/// Middleware: gate every request unless auth disabled or path exempted.
pub async fn require_auth(
    State(state): State<crate::dashboard::AppState>,
    req: Request,
    next: Next,
) -> Response {
    let auth = &state.auth;
    if !auth.enabled() {
        return next.run(req).await;
    }
    let path = req.uri().path();
    // ponytail: /static/ is dead — nothing serves it (the HUD is inlined via
    // include_str! in mod.rs). Leaving the prefix exemption is a latent
    // unauthenticated surface the moment a static mount is added. Drop it.
    // /metrics is NOT exempt (F-48): the exporter's operational counters are
    // not public on a port the network policy opens to other namespaces.
    // A scraper that needs it unauthenticated must go through a session
    // or a dedicated port.
    if path == "/healthz" || path == "/livez" || path == "/login" {
        return next.run(req).await;
    }
    if session_valid(auth, req.headers()) {
        return next.run(req).await;
    }
    if path.starts_with("/api/") {
        (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({"error":"unauthorized"})),
        )
            .into_response()
    } else {
        // ponytail: build() can only fail on invalid header values. The
        // inputs here (SEE_OTHER status code, "/login" path) are constants
        // http::HeaderValue always accepts — this match is belt-and-suspenders.
        // Upgrade to axum::response::Redirect when the target becomes
        // user-supplied; the typed builder eliminates the runtime path entirely.
        match Response::builder()
            .status(StatusCode::SEE_OTHER)
            .header(header::LOCATION, "/login")
            .body(axum::body::Body::empty())
        {
            Ok(r) => r,
            Err(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "redirect builder failed (hard-coded inputs — should be unreachable)",
            )
                .into_response(),
        }
    }
}

async fn login_page(State(auth): State<AuthState>) -> Response {
    if !auth.enabled() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "<html><body><p>Auth disabled — set [dashboard] admin_password_hash.</p></body></html>",
        )
            .into_response();
    }
    Html(include_str!("login.html").replace("{{ERR}}", "")).into_response() // static "" — no user input
}

#[derive(Deserialize)]
struct LoginForm {
    password: String,
}

async fn login_submit(
    State(auth): State<AuthState>,
    addr: Option<ConnectInfo<SocketAddr>>,
    headers: axum::http::header::HeaderMap,
    Form(form): Form<LoginForm>,
) -> Response {
    // Per-IP lockout: one hostile host can no longer lock every admin out.
    // Option extractor: absent ConnectInfo (unit tests) falls back to ::,
    // which still rate-limits the un-identified path.
    //
    // CWE-307 fix: behind a trusted reverse proxy, extract the real client IP
    // from X-Forwarded-For. If the peer is NOT a trusted proxy, fall back to
    // the direct TCP peer address so a shared proxy IP doesn't collapse every
    // admin into one lockout bucket.
    let ip = if let Some(c) = addr {
        let peer = c.0.ip();
        if ramshield_config::peer_is_trusted_proxy(peer, &auth.trusted_proxies) {
            // Trusted proxy — use X-Forwarded-For client IP. Walk right-to-left,
            // skipping trusted proxies, so a client-supplied leftmost value
            // cannot rotate its way into a fresh lockout bucket.
            let xff_name = axum::http::header::HeaderName::from_static("x-forwarded-for");
            // A proxy may append a new header line instead of extending the
            // client's line. `get()` would return only the first line (the
            // client-controlled one), so join every line before walking.
            let xff = headers
                .get_all(&xff_name)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .collect::<Vec<_>>()
                .join(", ");
            ramshield_config::xff_client(Some(&xff), &auth.trusted_proxies).unwrap_or(peer)
        } else {
            // Untrusted peer — key by direct TCP address only
            peer
        }
    } else {
        // No ConnectInfo — unit test path, use placeholder
        IpAddr::from([0, 0, 0, 0])
    };
    if auth.is_locked(ip) {
        warn!(
            "dashboard login locked out from {ip} ({}+ failures)",
            auth.max_login_attempts
        );
        auth.metrics.inc_auth_lockout();
        return (StatusCode::TOO_MANY_REQUESTS, "locked").into_response();
    }
    // Argon2 verify burns ~50-100 ms of CPU. Inline on an async handler it
    // blocks the Tokio worker — 20 concurrent bad logins stall every route
    // on those workers. Run it on the blocking pool, bounded by semaphore.
    let argon2_permit = if auth.argon2_parallelism > 0 {
        // Await acquisition — yield the worker while waiting. This is safe
        // because the Semaphore never blocks a worker for the full hash
        // time; it only gates admission to spawn_blocking.
        let p = auth.argon2_semaphore.acquire().await;
        p.ok()
    } else {
        None
    };
    // F-013: requests admitted before the threshold queued on the semaphore
    // must not verify passwords after the lockout trips. Recheck under the
    // permit; the loser returns 429 without burning Argon2 CPU.
    if auth.is_locked(ip) {
        warn!(
            "dashboard login locked out from {ip} ({}+ failures)",
            auth.max_login_attempts
        );
        auth.metrics.inc_auth_lockout();
        return (StatusCode::TOO_MANY_REQUESTS, "locked").into_response();
    }
    // Qual metric: time the Argon2 verify to surface overload (auth_verification_wait_ms).
    let verify_start = Instant::now();
    // Capture a consistent (generation, password_hash) snapshot under the
    // auth lock. If auth is disabled/unreadable, reject.
    let snapshot = match auth.snapshot_auth() {
        Some(s) => s,
        None => {
            auth.note_failure(ip);
            let page = include_str!("login.html").replace(
                "{{ERR}}",
                &format!(
                    r#"<p class="err">{}</p>"#,
                    sanitize_html("Authentication unavailable.")
                ),
            );
            return (StatusCode::UNAUTHORIZED, Html(page)).into_response();
        }
    };
    let verified_gen = snapshot.0;
    let password_hash_snapshot = snapshot.1;
    let blocking_auth = auth.clone();
    let password = form.password.clone();
    let verified = tokio::task::spawn_blocking(move || {
        let _ = argon2_permit; // hold permit through blocking work
        blocking_auth.verify_password_with_hash(&password, &password_hash_snapshot)
    })
    .await
    .unwrap_or(None);
    let elapsed = verify_start.elapsed();
    auth.metrics
        .set_auth_verification_wait_ms(elapsed.as_millis() as u64);
    match verified {
        Some(token) => {
            let registered = auth.register_session(&token, verified_gen);
            if !registered {
                // Generation changed during verification — reject to prevent
                // stale-password session after rotation.
                auth.note_failure(ip);
                let page = include_str!("login.html").replace(
                    "{{ERR}}",
                    &format!(
                        r#"<p class="err">{}</p>"#,
                        sanitize_html("Invalid credentials.")
                    ),
                );
                return (StatusCode::UNAUTHORIZED, Html(page)).into_response();
            }
            let cookie = session_cookie_value(&token, auth.ttl.as_secs(), auth.secure_cookie);
            // ponytail: cookie value is a hex token (header::HeaderValue::from_str
            // accepts it); attrs are ASCII constants. The match is
            // belt-and-suspenders. If the cookie ever embeds user-supplied bytes,
            // swap to typed Set-Cookie helpers in axum-extra.
            match Response::builder()
                .status(StatusCode::SEE_OTHER)
                .header(header::SET_COOKIE, cookie)
                .header(header::LOCATION, "/")
                .body(axum::body::Body::empty())
            {
                Ok(r) => r,
                Err(_) => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "login response builder failed (controlled inputs — should be unreachable)",
                )
                    .into_response(),
            }
        }
        None => {
            auth.note_failure(ip);
            // Same page, inline error — no context-switch to a bare HTML stub.
            // SEC-10: error text passes through sanitize_html before template
            // substitution — static today, safe if the message ever becomes
            // caller-influenced (lockout reason, IP echo, etc).
            let page = include_str!("login.html").replace(
                "{{ERR}}",
                &format!(
                    r#"<p class="err">{}</p>"#,
                    sanitize_html("Invalid credentials.")
                ),
            );
            (StatusCode::UNAUTHORIZED, Html(page)).into_response()
        }
    }
}

pub fn router() -> Router<AuthState> {
    Router::new().route("/login", get(login_page).post(login_submit))
}

pub use require_auth as middleware;

#[cfg(test)]
mod tests {
    use super::*;

    /// B-8: the lockout table ceiling is config-driven and enforced at use.
    #[test]
    fn max_tracked_failures_caps_the_lockout_table() {
        let mut auth = AuthState::new(
            Some(hash_of("pw")),
            3_600,
            50,
            1_024,
            vec![],
            false,
            Arc::new(ramshield_metrics::Metrics::new()),
            4,
        );
        auth.set_max_tracked_failures(3);
        for i in 0..10u8 {
            auth.note_failure(IpAddr::V4(std::net::Ipv4Addr::new(198, 51, 100, i + 1)));
        }
        assert!(
            auth.failures.len() <= 3,
            "lockout table must not exceed the configured ceiling, got {}",
            auth.failures.len()
        );
    }

    fn hash_of(pw: &str) -> String {
        use argon2::password_hash::{PasswordHasher, SaltString, rand_core::OsRng};
        let salt = SaltString::generate(&mut OsRng);
        argon2::Argon2::default()
            .hash_password(pw.as_bytes(), &salt)
            .unwrap()
            .to_string()
    }

    /// Helper mirroring what login_submit does: verify on (here: inline),
    /// then register.
    fn login(a: &AuthState, pw: &str) -> Option<String> {
        let generation = a.auth_generation.load(Ordering::Acquire);
        let tok = a.verify_password(pw)?;
        a.register_session(&tok, generation);
        Some(tok)
    }

    #[test]
    fn login_sets_session_and_validates() {
        let a = AuthState::new(
            Some(hash_of("hunter2")),
            3600,
            50,
            1024,
            vec![],
            true,
            Arc::new(ramshield_metrics::Metrics::new()),
            4,
        );
        assert!(a.enabled());
        assert!(login(&a, "wrong").is_none());
        let tok = login(&a, "hunter2").expect("good pw logs in");
        assert!(a.validate(&tok));
        assert!(!a.validate("deadbeef"));
    }

    /// F-014: `last_sweep` must be seeded on the same monotonic-millisecond
    /// anchor `validate` compares against. Seeded from wall-clock SECONDS it
    /// reads ~1.8e12 higher than `now_mono_ms`, so `now_mono_ms - last` stays
    /// negative and the first sweep never fires for ~20.8 days.
    /// Mutation: restore the SystemTime init and this assertion fails.
    #[test]
    fn sweep_throttle_is_seeded_on_the_monotonic_anchor() {
        let a = AuthState::new(
            Some(hash_of("hunter2")),
            3600,
            50,
            1024,
            vec![],
            true,
            Arc::new(ramshield_metrics::Metrics::new()),
            4,
        );
        assert_eq!(
            a.last_sweep.load(std::sync::atomic::Ordering::Relaxed),
            0,
            "last_sweep must start at t=0 of the PROCESS_START monotonic anchor, not wall clock"
        );
    }

    #[test]
    fn zero_argon2_parallelism_is_clamped_to_one() {
        let auth = AuthState::new(
            None,
            3600,
            50,
            1024,
            vec![],
            true,
            Arc::new(ramshield_metrics::Metrics::new()),
            0,
        );
        assert_eq!(auth.argon2_parallelism, 1);
        assert_eq!(auth.argon2_semaphore.available_permits(), 1);
    }

    #[test]
    fn disabled_auth_has_no_sessions() {
        let a = AuthState::new(
            None,
            3600,
            50,
            1024,
            vec![],
            true,
            Arc::new(ramshield_metrics::Metrics::new()),
            4,
        );
        assert!(!a.enabled());
        assert!(login(&a, "x").is_none()); // no hash → nothing validates
    }

    #[test]
    fn lockout_is_per_ip_not_global() {
        let a = AuthState::new(
            Some(hash_of("hunter2")),
            3600,
            3,
            1024,
            vec![],
            true,
            Arc::new(ramshield_metrics::Metrics::new()),
            4,
        );
        let attacker = IpAddr::from([1, 2, 3, 4]);
        let admin = IpAddr::from([5, 6, 7, 8]);
        for _ in 0..4 {
            a.note_failure(attacker);
        }
        assert!(a.is_locked(attacker));
        // Attacker burning attempts must NOT lock out a different IP.
        assert!(!a.is_locked(admin));
        // Same Arc-shared state seen through a clone.
        let b = a.clone();
        assert!(b.is_locked(attacker));
    }

    #[test]
    fn failure_tracking_is_hard_bounded_under_unique_ip_flood() {
        const WORKERS: u32 = 8;
        const IPS_PER_WORKER: u32 = 2_000;
        let a = AuthState::new(
            Some("not-a-valid-phc-hash".into()),
            3600,
            3,
            1024,
            vec![],
            true,
            Arc::new(ramshield_metrics::Metrics::new()),
            4,
        );

        let workers: Vec<_> = (0..WORKERS)
            .map(|worker| {
                let auth = a.clone();
                std::thread::spawn(move || {
                    for i in 0..IPS_PER_WORKER {
                        let ip = IpAddr::from([
                            10,
                            worker as u8,
                            ((i >> 8) & 0xff) as u8,
                            (i & 0xff) as u8,
                        ]);
                        auth.note_failure(ip);
                    }
                })
            })
            .collect();
        for worker in workers {
            worker.join().expect("failure-tracking worker");
        }

        assert!(
            a.failures.len() <= 10_000,
            "unique-source login flood exceeded hard cap: {}",
            a.failures.len()
        );
        assert_eq!(
            a.failures.len(),
            10_000,
            "the map should fill to, but never exceed, its configured cap"
        );
    }

    #[test]
    fn session_expires_after_ttl() {
        let a = AuthState::new(
            Some(hash_of("hunter2")),
            1,
            50,
            1024,
            vec![],
            true,
            Arc::new(ramshield_metrics::Metrics::new()),
            4,
        );
        let tok = login(&a, "hunter2").expect("login");
        assert!(a.validate(&tok));
        std::thread::sleep(Duration::from_millis(1100));
        assert!(!a.validate(&tok), "session must expire after TTL");
    }

    #[test]
    fn cookie_flags_http_only_samesite_secure_and_path() {
        let c = session_cookie_value("abc123", 3600, true);
        assert!(c.contains("HttpOnly"), "{c}");
        assert!(c.contains("SameSite=Lax"), "{c}");
        assert!(c.contains("Secure"), "{c}");
        assert!(c.contains("Path=/"), "{c}");
        assert!(c.contains("Max-Age=3600"), "{c}");
        assert!(c.starts_with("rs_session=abc123"), "{c}");
        let plain = session_cookie_value("tok", 60, false);
        assert!(!plain.contains("Secure"), "{plain}");
        assert!(
            plain.contains("HttpOnly") && plain.contains("SameSite=Lax"),
            "{plain}"
        );
    }

    #[test]
    fn login_lockout_blocks_after_max_attempts() {
        let a = AuthState::new(
            Some(hash_of("hunter2")),
            3600,
            3,
            1024,
            vec![],
            true,
            Arc::new(ramshield_metrics::Metrics::new()),
            4,
        );
        let ip = IpAddr::from([9, 9, 9, 9]);
        for _ in 0..3 {
            a.note_failure(ip);
        }
        assert!(a.is_locked(ip));
        assert!(!a.is_locked(IpAddr::from([8, 8, 8, 8])));
    }

    #[test]
    fn invalid_phc_hash_never_authenticates() {
        let a = AuthState::new(
            Some("not-a-valid-phc-hash".into()),
            3600,
            50,
            1024,
            vec![],
            true,
            Arc::new(ramshield_metrics::Metrics::new()),
            4,
        );
        assert!(a.enabled());
        assert!(login(&a, "anything").is_none());
    }

    #[test]
    fn poisoned_auth_fails_closed_until_valid_hash_replacement() {
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let a = AuthState::new(
            Some(hash_of("old-password")),
            3600,
            50,
            1024,
            vec![],
            true,
            Arc::new(ramshield_metrics::Metrics::new()),
            4,
        );

        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _guard = a.password_hash.write().unwrap();
            panic!("simulate panic while mutating auth state");
        }));

        assert!(a.enabled(), "poisoned state must keep auth enabled");
        assert!(
            a.verify_password("old-password").is_none(),
            "poisoned state must deny login"
        );

        a.set_password_hash(Some(hash_of("new-password")));
        assert!(a.enabled());
        assert!(a.verify_password("old-password").is_none());
        assert!(
            a.verify_password("new-password").is_some(),
            "explicit replacement should clear poison and restore login"
        );
    }

    #[test]
    fn auth_lock_poison_is_fail_closed() {
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let a = AuthState::new(
            Some(hash_of("old-password")),
            3600,
            50,
            1024,
            vec![],
            true,
            Arc::new(ramshield_metrics::Metrics::new()),
            4,
        );

        // Poison auth_lock by panicking while holding the guard.
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _guard = a.auth_lock.lock().unwrap();
            panic!("simulate panic while holding auth lock");
        }));

        // Readers fail closed while poisoned.
        assert!(a.snapshot_auth().is_none());
        assert!(!a.register_session("tok", 0));

        // Explicit replacement repairs the lock (recover + clear_poison).
        a.set_password_hash(Some(hash_of("new-password")));
        assert!(a.snapshot_auth().is_some());
        assert!(a.verify_password("new-password").is_some());
    }

    #[test]
    fn password_change_aborts_in_flight_session_registration() {
        let a = AuthState::new(
            Some(hash_of("old-password")),
            3600,
            50,
            1024,
            vec![],
            true,
            Arc::new(ramshield_metrics::Metrics::new()),
            4,
        );

        // Verify against old password — captures generation 0.
        let generation = a.auth_generation.load(Ordering::Acquire);
        assert_eq!(generation, 0);
        assert!(a.verify_password("old-password").is_some());

        // Rotate password — bumps generation to 1 and clears sessions.
        a.set_password_hash(Some(hash_of("new-password")));
        assert_eq!(a.auth_generation.load(Ordering::Acquire), 1);
        assert!(a.verify_password("old-password").is_none());
        assert_eq!(a.sessions.len(), 0);

        // Registering with the stale generation must be rejected.
        let fake_token = hex::encode([0u8; 32]);
        a.register_session(&fake_token, generation);
        assert_eq!(
            a.sessions.len(),
            0,
            "stale-generation session must not survive"
        );

        // Fresh-generation registrations still work.
        let new_gen = a.auth_generation.load(Ordering::Acquire);
        let fresh = a.verify_password("new-password").unwrap();
        a.register_session(&fresh, new_gen);
        assert_eq!(a.sessions.len(), 1);
    }

    #[test]
    fn login_snapshot_rejects_rotation_between_verify_and_register() {
        let a = AuthState::new(
            Some(hash_of("old-password")),
            3600,
            50,
            1024,
            vec![],
            true,
            Arc::new(ramshield_metrics::Metrics::new()),
            4,
        );
        // Step 1: login captures (generation=0, old hash) atomically.
        let (generation, hash) = a.snapshot_auth().unwrap();
        assert_eq!(generation, 0);
        // Step 2: password rotation happens while login verifies.
        a.set_password_hash(Some(hash_of("new-password")));
        // Step 3: login verifies old password against the captured old hash —
        // succeeds, because the snapshot is self-consistent.
        let token = a
            .verify_password_with_hash("old-password", &hash)
            .expect("old password must verify against captured hash");
        // Step 4: registration with the stale generation must be rejected.
        let registered = a.register_session(&token, generation);
        assert!(!registered, "stale-generation registration must fail");
        assert_eq!(a.sessions.len(), 0, "no stale session may be inserted");
    }

    #[test]
    fn password_change_serializes_with_session_registration() {
        use std::sync::{Arc, Barrier, atomic::Ordering};
        use std::thread;

        let a = AuthState::new(
            Some(hash_of("old-password")),
            3600,
            50,
            1024,
            vec![],
            true,
            Arc::new(ramshield_metrics::Metrics::new()),
            4,
        );

        // Capture generation 0 before any rotation.
        let generation = a.auth_generation.load(Ordering::Acquire);

        // Barrier so the concurrent workers and the reader start together.
        let barrier = Arc::new(Barrier::new(3));
        let a_clone1 = a.clone();
        let a_clone2 = a.clone();
        let a_clone3 = a.clone();
        let barrier1 = barrier.clone();
        let barrier2 = barrier.clone();

        // Worker 1: continuously rotate the password (gen increments each time).
        let worker1 = thread::spawn(move || {
            barrier1.wait();
            for i in 0..10 {
                a_clone1.set_password_hash(Some(hash_of(if i % 2 == 0 {
                    "pass-a"
                } else {
                    "pass-b"
                })));
            }
        });

        // Worker 2: continuously register sessions with the stale generation 0.
        let worker2 = thread::spawn(move || {
            barrier2.wait();
            for _ in 0..10 {
                let fake_token = format!("{:x}", rand::random::<u64>());
                a_clone2.register_session(&fake_token, generation);
            }
        });

        let _ = barrier.wait();
        worker1.join().unwrap();
        worker2.join().unwrap();

        // No session from the stale generation may survive concurrent rotations.
        // All registrations with generation 0 must have been rejected.
        assert_eq!(
            a_clone3.sessions.len(),
            0,
            "concurrent password rotations must not leave a stale session"
        );
    }

    #[test]
    fn oversized_password_is_rejected() {
        let a = AuthState::new(
            Some(hash_of("hunter2")),
            3600,
            50,
            16,
            vec![],
            true,
            Arc::new(ramshield_metrics::Metrics::new()),
            4,
        );
        assert!(a.verify_password(&"x".repeat(32)).is_none());
    }

    #[test]
    fn sanitize_html_neutralizes_markup() {
        let s = sanitize_html(r#"<script>alert(1)</script>&""#);
        assert!(!s.contains('<') && !s.contains('>'), "{s}");
        assert!(s.contains("&amp;"), "{s}");
    }

    #[test]
    fn deployment_defaults_are_loopback_with_finite_ttl_and_lockout() {
        let d = ramshield_config::DashboardConfig::default();
        assert!(
            d.http_addr.starts_with("127.0.0.1"),
            "default bind must be loopback: {}",
            d.http_addr
        );
        assert_eq!(d.session_ttl_secs, 28_800);
        assert_eq!(d.max_login_attempts, 50);
        assert!(d.admin_password_hash.is_none());
        assert_eq!(d.cookie_secure, None);
    }
}

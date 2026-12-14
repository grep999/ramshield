# Native TLS 1.3 — Implementation Specification

Status: design baseline; implementation not yet complete
Target branch: `feat/native-tls13`
Scope: native TLS termination for RamShield IPC, dashboard, and mesh TCP transports.

## 1. Objective

Add native TLS 1.3 to every RamShield TCP listener that can carry credentials, administrative commands, telemetry, or replicated security state. TLS is a transport boundary; it must not replace the existing application authentication and authorization mechanisms.

Use Rustls with TLS 1.3 only. Do not silently fall back to TLS 1.2 or plaintext when TLS is configured as required.

## 2. Current architecture (verified against master)

- IPC: `src/ipc/server.rs` accepts `tokio::net::TcpStream`; `src/ipc/server/connection.rs` owns newline-delimited JSON framing, HMAC verification, replay checks, role authorization, and response writes.
- Dashboard: `src/dashboard/mod.rs` builds an Axum router and serves it directly with `axum::serve(TcpListener, ...)`.
- Mesh: `crates/ramshield-mesh/src/transport.rs` implements authenticated TCP replication using per-node Ed25519 signatures. Its wire helpers already use async I/O abstractions in portions of the transport, but listener/dial paths must be audited before wrapping.
- IPC `behind_tls_proxy` and dashboard `tls_enabled` are currently assertions for externally terminated TLS. They do not enable encryption in RamShield.
- Existing HMAC IPC authentication, dashboard session authentication, and mesh Ed25519 signatures remain mandatory and independent of TLS.

## 3. Dependencies

Use maintained Rustls ecosystem crates with compatible pinned/minimum versions selected by the repository's MSRV and lockfile policy:

- `rustls` with TLS 1.3 protocol version support.
- `tokio-rustls` for Tokio TCP streams.
- `rustls-pemfile` for PEM certificate/private-key loading.
- For Axum dashboard serving, either a maintained Axum-compatible Rustls listener adapter or a small Hyper-util accept loop. Do not implement TLS record parsing or cryptography manually.

Resolve the dependency graph and advisory database before choosing exact versions. Keep one coherent Rustls version across the workspace. Do not introduce a second crypto provider accidentally. Select and explicitly install the ring or aws-lc-rs provider once at process startup; fail with a clear error if provider initialization fails.

## 4. Configuration model

Add a shared TLS configuration section, preferably `[tls]`, rather than duplicating certificate paths and policy in three sections.

Proposed fields:

```toml
[tls]
enabled = false
cert_file = "/etc/ramshield/tls/fullchain.pem"
key_file = "/etc/ramshield/tls/privkey.pem"
client_ca_file = ""
client_auth = "none" # none | optional | required
min_version = "1.3"  # only accepted value
reload_interval_secs = 0 # 0 = restart required; hot reload is a later feature
```

Per-listener controls:

```toml
[ipc]
tcp_addr = "127.0.0.1:7890"
tls = true
# Existing auth_keys, key_roles, require_auth remain in force.

[dashboard]
http_addr = "127.0.0.1:9999"
tls = true
# Existing dashboard session/auth controls remain in force.

[mesh]
listen_addr = "127.0.0.1:7900"
tls = true
# Existing Ed25519 identity/signatures remain in force.
```

The exact schema can be normalized during implementation, but it must distinguish:
- TLS disabled on a loopback-only listener;
- native TLS enabled;
- externally terminated TLS explicitly asserted for a private backend listener;
- mTLS required for a listener.

Never interpret the legacy `behind_tls_proxy` or `tls_enabled` booleans as proof that RamShield itself is encrypting traffic.

### Validation invariants

1. A non-loopback IPC listener must use native TLS or an explicit external-terminator mode; no implicit plaintext exception.
2. A non-loopback dashboard listener must use native TLS or an explicit external-terminator mode.
3. A non-loopback mesh listener should require TLS, preferably mutual TLS, unless a documented trusted-network exception is explicitly enabled.
4. `client_auth = "required"` requires a readable CA bundle.
5. Native TLS requires readable certificate and private-key files.
6. Certificate and key must parse and form a valid matching identity before the listener binds.
7. Unsupported protocol versions must fail validation. TLS 1.2 fallback is prohibited.
8. Private key paths must not be exposed through dashboard config serialization or logs.
9. TLS listener configuration changes require restart until atomic certificate reload is implemented and tested.
10. A configured TLS failure must fail startup; never fall back to plaintext.

## 5. TLS context and certificate loading

Create a shared module, e.g. `src/tls.rs`, exposing:
- validated server configuration construction;
- TLS 1.3-only protocol version list;
- PEM certificate loading;
- PKCS#8 / supported private-key loading;
- optional client CA root loading;
- client certificate verifier construction;
- certificate/key consistency validation;
- safe error types that never print private key contents.

Build one immutable `Arc<rustls::ServerConfig>` per listener policy. Avoid reparsing certificates for each connection.

Use a separate trust configuration for mesh mTLS if mesh peers require identity-to-node binding. A generic CA-valid certificate is not sufficient by itself to authorize a mesh node; bind the authenticated certificate identity (SAN or configured fingerprint) to the configured peer node ID.

## 6. IPC integration

Refactor the IPC connection path from concrete `TcpStream` to a bounded async stream abstraction:

```rust
trait IpcIo: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
impl<T> IpcIo for T where
    T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
```

Make `handle_connection`, `read_chunk`, `parse_frame`, and `write_resp` generic over that stream (or use a boxed trait object if it materially simplifies ownership). Preserve all existing frame-size, byte-budget, first-frame, per-frame, idle, and write deadlines.

In `IpcServer::start`:
1. accept TCP;
2. if native TLS is configured, perform `TlsAcceptor::accept` under a strict handshake timeout;
3. count handshake failures separately from application/auth failures;
4. only after a successful handshake acquire/retain the normal application connection permit as designed;
5. pass the resulting TLS stream to the unchanged application protocol.

Do not let unauthenticated TLS handshakes consume unbounded tasks or memory. Bound concurrent handshakes separately, set a deadline, and close on timeout.

Keep HMAC verification, nonce replay protection, principal resolution, and role authorization exactly in the application layer. TLS must not turn a client certificate into an Admin role implicitly.

## 7. Dashboard integration

Keep the existing Axum router and middleware unchanged. Change only the serving boundary.

Use a maintained Axum/Hyper Rustls integration or an explicit Hyper HTTP/1.1 + HTTP/2 server connection loop over accepted `TlsStream<TcpStream>`.

Requirements:
- TLS 1.3 only.
- HTTP/1.1 and HTTP/2 ALPN as supported by the selected Hyper stack.
- Preserve `ConnectInfo<SocketAddr>` semantics so login lockout and trusted-proxy logic continue to see the actual TCP peer.
- Preserve graceful shutdown.
- Bound TLS handshakes.
- No plaintext fallback when native TLS is selected.
- Emit `https://` in startup logs for native TLS and `http://` only for an explicitly private external-terminator backend.
- `cookie_secure` must be true for native TLS; reject an explicit false override when native TLS is active.
- Keep session authentication, CSRF, CORS, and trusted-proxy policy independent.

## 8. Mesh integration

Mesh already signs protocol messages and ACKs with per-node Ed25519 keys. TLS adds confidentiality and an additional transport-authentication layer; it does not replace those signatures.

Requirements:
- TLS 1.3 only.
- Prefer mTLS for peer links.
- Validate the client certificate against the configured CA or pinned certificate.
- Bind certificate SAN/fingerprint to the configured peer node ID and expected address policy.
- Validate the server certificate identity against the configured peer identity.
- Preserve the Ed25519 message transcript, recipient binding, replay sequence, durable ACK, and recovery semantics.
- Do not silently retry plaintext after TLS handshake failure.
- Keep mesh disabled by default.
- Support explicit staged migration only if old and new transports cannot create a downgrade path. Prefer coordinated all-peer TLS enablement.

## 9. Certificate operations

Document:
- Production CA-issued certificate deployment.
- Private CA deployment for internal mesh.
- SAN requirements for DNS names and IP addresses.
- File ownership and permissions (private key readable only by the RamShield service identity; typically mode 0600).
- Certificate renewal and restart procedure.
- Expiry monitoring.
- Revocation/rotation procedure.
- Client certificate provisioning for mTLS.
- Clock synchronization requirements.

Do not ship a shared private key, development certificate, or private CA key in the repository. Development certificates must be generated locally and excluded from version control.

## 10. Tests and acceptance gates

### TLS unit tests
- TLS 1.3 handshake succeeds.
- TLS 1.2 handshake is rejected.
- Wrong CA is rejected.
- Expired certificate is rejected.
- Missing certificate/key fails startup.
- Malformed PEM fails startup.
- Mismatched certificate/private key fails startup.
- Required client certificate rejects clients without one.
- Wrong client CA is rejected.
- Private key material never appears in error messages or logs.

### IPC integration tests
- Existing plaintext loopback tests remain valid when TLS is disabled.
- TLS client completes the existing JSON/HMAC request-response protocol.
- TLS 1.2 client cannot connect.
- Invalid client certificate rejected when mTLS required.
- Existing HMAC and role checks still reject unauthorized frames over valid TLS.
- Slow TLS handshake is bounded.
- Flooded handshake attempts are bounded.
- Connection and frame deadlines remain effective after handshake.
- Graceful shutdown drains TLS connections.

### Dashboard integration tests
- Existing routes and middleware work over TLS.
- HTTP/2 and HTTP/1.1 ALPN behave as configured.
- Session cookie has Secure set under native TLS.
- Login lockout still keys the actual remote peer.
- CSRF and trusted-proxy tests remain valid.
- No plaintext listener is opened when native TLS is enabled.

### Mesh integration tests
- Valid mTLS peer + valid Ed25519 signature accepted.
- Valid TLS peer + invalid Ed25519 signature rejected.
- Wrong certificate-to-node binding rejected.
- TLS 1.2 rejected.
- Plaintext downgrade rejected.
- Existing replay, durable ACK and recovery tests remain green.

### Workspace gates
- `cargo fmt --all -- --check`
- `cargo clippy --workspace --all-targets --all-features -- -D warnings`
- `cargo test --workspace --all-features`
- `cargo deny check` (or repository's current dependency audit command)
- Build the default, `full`, `mesh`, `xdp`, and combined feature configurations.
- Verify the repository's declared MSRV.
- Run a real client/server handshake against the built release binary.

No TLS feature is production-ready based only on mocked handshakes.

## 11. Rollout and compatibility

- Preserve loopback plaintext defaults for existing local development only.
- Non-loopback listeners must fail closed unless native TLS or a deliberately configured external terminator is present.
- Do not silently reinterpret old `tls_enabled` / `behind_tls_proxy` settings as native TLS. Provide a migration warning and explicit new fields.
- Existing IPC JSON/HMAC wire format must remain byte-for-byte unchanged inside TLS.
- Existing dashboard routes and session semantics must remain unchanged.
- Mesh TLS rollout must be coordinated across peers; no automatic plaintext fallback.

## 12. Completion criteria

The implementation is complete only when:
1. IPC, dashboard, and mesh listener/dial paths have an explicit TLS 1.3 policy.
2. Every TLS-enabled path rejects TLS 1.2 and plaintext downgrade.
3. Public listener validation fails closed.
4. Existing application authentication and authorization remain enforced.
5. mTLS identity is bound to the configured mesh peer identity.
6. Handshake resource limits and shutdown are tested.
7. All supported feature combinations build and test.
8. Documentation, baseline config, service deployment, and migration guide agree with the code.
9. Real release-binary handshake evidence is retained.

Until all criteria pass, describe the feature as experimental or partially implemented, not production-ready.

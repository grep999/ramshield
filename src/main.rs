# src/main.rs — Process Invariants

**Meaning:** process entrypoint owns CLI/config selection, signals and process lifecycle; it does not duplicate domain policy.

1. Resolve arguments/config path before services.
2. Load, merge and validate final config before listeners or privileged integrations.
3. Do not serve until Engine startup handshake succeeds.
4. Startup errors are visible and non-zero; no silent empty-state startup.
5. Signals converge on one shutdown path.
6. Shutdown is bounded and joins Engine/workers; no blind sleep instead of lifecycle synchronization.
7. Exit status reflects startup/runtime failure.
8. Process privileges/systemd sandbox must permit configured XDP/SYNPROXY operations.
9. Never log secrets.
10. Entrypoint never mutates Store/XDP directly.

Transition: CLI -> config -> Engine -> startup handshake -> serve -> signal -> Engine shutdown -> joins -> exit.

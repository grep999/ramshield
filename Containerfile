# Containerfile for RamShield.
# Two-stage build; final image contains the glibc-linked release binary on a minimal distroless runtime.
#
#   docker build -t ghcr.io/grep999/ramshield:${RAMSHIELD_VERSION} .
#   docker push ghcr.io/grep999/ramshield:${RAMSHIELD_VERSION}
#
# The image is non-root (uid 65532), read-only rootfs friendly, and exposes
# only the IPC and dashboard ports declared in deploy/k8s/deployment.yaml.

# ---- builder ----
# rust:nightly is required because the workspace uses edition = "2024"
# (unstable).  Pin to a specific nightly date in CI to avoid regressions.
FROM rustlang/rust:nightly-2026-08-29 AS builder
ARG RAMSHIELD_VERSION
WORKDIR /build

# ramshield-xdp/build.rs panics without bpf-linker (no placeholder ELF is
# written), so the builder needs it before any cargo invocation — including the
# dependency-cache layer below. Archive pinned by SHA-256 and verified before
# extraction, same pin as .github/workflows/release.yml.
RUN apt-get update \
    && apt-get install -y --no-install-recommends curl zstd ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && curl -fsSL -o /tmp/bpf-linker.tar.zst \
         https://github.com/aya-rs/bpf-linker/releases/download/v0.11.1/bpf-linker-x86_64-unknown-linux-musl.tar.zst \
    && echo "e058a6aecc9e65fa4c977b298a8e4b738424d7629769fd352eed409fb57e16e8  /tmp/bpf-linker.tar.zst" \
         | sha256sum -c - \
    && tar --zstd -xf /tmp/bpf-linker.tar.zst -C /tmp \
    && mv /tmp/bpf-linker /usr/local/bin/ \
    && rm /tmp/bpf-linker.tar.zst \
    && bpf-linker --version
RUN rustup component add rust-src

# Cache dep layer first. rust-toolchain.toml travels with the source so rustup
# enforces the pinned nightly rather than trusting the base image tag alone.
COPY rust-toolchain.toml Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN mkdir -p src \
    && echo "fn main() {}" > src/main.rs \
    && echo "fn main() {}" > src/cli.rs \
    && echo "" > src/lib.rs \
    && cargo build --release --locked -F full \
    && rm -rf src

# Now copy the real source and rebuild (deps cached).
COPY src ./src
# Touch every source file so the lib crate doesn't think the cached (empty
# dummy) lib.rs is still current.
RUN find src crates -name "*.rs" -exec touch {} + && \
    cargo build --release --locked -F full && \
    strip target/release/ramshield && \
    mkdir -p /build/state/wal

# ---- runtime ----
# cc-debian12 (not static): cargo --release in the builder produces a glibc-linked
# binary (libgcc_s, libm, libc). static-debian12 has no libc → runtime fail.
# ponytail: switch to musl (`--target x86_64-unknown-linux-musl` + musl-tools)
# when we want a fully static image.
FROM gcr.io/distroless/cc-debian12:nonroot
ARG RAMSHIELD_VERSION
# distroless has no shell, so the WAL dir must exist in the image; a fresh named
# volume inherits this dir's ownership, letting uid 65532 create wal/.
COPY --from=builder --chown=65532:65532 /build/target/release/ramshield /usr/local/bin/ramshield
COPY --from=builder --chown=65532:65532 /build/state /var/lib/ramshield
USER 65532:65532
EXPOSE 7890 9999
ENTRYPOINT ["/usr/local/bin/ramshield"]

LABEL org.opencontainers.image.title="RamShield" \
      org.opencontainers.image.description="Self-hosted Linux ingress defense daemon" \
      org.opencontainers.image.version="${RAMSHIELD_VERSION}" \
      org.opencontainers.image.source="https://github.com/grep999/ramshield" \
      org.opencontainers.image.licenses="MIT"

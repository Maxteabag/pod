# Multi-stage self-hosted build for pod-org-host and pod-bridge-mcp.
# Build from the repository root:
#   docker build -f org-rs/deploy/Dockerfile -t pod-org-host:latest .

FROM rust:1.99.1-bookworm AS builder

WORKDIR /src/org-rs

# The portable validator is shared with the Host and needs no Host runtime.
COPY contract/pod-ui-v1 /src/contract/pod-ui-v1
COPY org-rs/Cargo.toml org-rs/Cargo.lock ./
COPY org-rs/crates ./crates

RUN cargo build --locked --release --bin pod-org-host --bin pod-bridge-mcp && \
    strip target/release/pod-org-host target/release/pod-bridge-mcp

FROM debian:bookworm-slim AS runtime

RUN apt-get update && \
    apt-get install -y --no-install-recommends ca-certificates curl && \
    rm -rf /var/lib/apt/lists/* && \
    groupadd --system podorg && \
    useradd --system --gid podorg --home-dir /var/lib/pod-org-host --create-home podorg

COPY --from=builder /src/org-rs/target/release/pod-org-host /usr/local/bin/pod-org-host
COPY --from=builder /src/org-rs/target/release/pod-bridge-mcp /usr/local/bin/pod-bridge-mcp

VOLUME ["/var/lib/pod-org-host"]
EXPOSE 8787

USER podorg
WORKDIR /var/lib/pod-org-host

HEALTHCHECK --interval=15s --timeout=3s --start-period=5s --retries=3 \
    CMD curl -fsS http://127.0.0.1:8787/healthz || exit 1

ENTRYPOINT ["/usr/local/bin/pod-org-host"]
CMD ["serve", "--data", "/var/lib/pod-org-host", "--listen", "0.0.0.0:8787"]

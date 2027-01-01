# Multi-stage self-hosted build for pod-org-host and pod-bridge-mcp.
# Build from the repository root, with BuildKit:
#   docker build -f org-rs/deploy/Dockerfile -t pod-org-host:latest .

FROM rust:1.101.0-bookworm AS builder

WORKDIR /src/org-rs

# The validator and the protocol types are shared with the Host and need no Host runtime.
# The protocol crate takes its version and dependencies from the Host's workspace manifest.
COPY contract/pod-ui-v1 /src/contract/pod-ui-v1
COPY server-rs/Cargo.toml /src/server-rs/
COPY server-rs/crates/clarp-protocol /src/server-rs/crates/clarp-protocol
COPY org-rs/Cargo.toml org-rs/Cargo.lock ./
COPY org-rs/crates ./crates

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/org-rs/target \
    cargo build --locked --release --bin pod-org-host --bin pod-bridge-mcp && \
    mkdir /out && \
    cp target/release/pod-org-host target/release/pod-bridge-mcp /out/ && \
    strip /out/pod-org-host /out/pod-bridge-mcp

FROM debian:bookworm-slim AS runtime

# The ids are fixed so that a volume keeps its owner when the image is rebuilt.
RUN apt-get update && \
    apt-get install -y --no-install-recommends ca-certificates curl && \
    rm -rf /var/lib/apt/lists/* && \
    groupadd --system --gid 999 podorg && \
    useradd --system --uid 999 --gid podorg --home-dir /data --no-create-home podorg && \
    install -d -o podorg -g podorg -m 0700 /data

COPY --from=builder /out/ /usr/local/bin/

# SQLite with its write-ahead log, the signing key and media files. Keep it on a
# local disk: a network or object-store mount cannot give SQLite the locks it needs.
VOLUME ["/data"]
ENV POD_ORG_DATA=/data \
    POD_ORG_LISTEN=0.0.0.0:8789
EXPOSE 8789

USER podorg
WORKDIR /data

HEALTHCHECK --interval=30s --timeout=3s --start-period=5s --retries=3 \
    CMD curl -fsS "http://127.0.0.1:${POD_ORG_LISTEN##*:}/healthz" || exit 1

ENTRYPOINT ["/usr/local/bin/pod-org-host"]
CMD ["serve"]

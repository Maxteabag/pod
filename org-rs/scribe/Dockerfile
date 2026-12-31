# The transcriber of calls. Build from the repository root, with BuildKit:
#   docker build -f org-rs/scribe/Dockerfile --target scribe -t pod-org-scribe:local .
# The simulated caller of the tests is the target `sim`.

FROM rust:1.99.1-slim-bookworm AS tools

# The native library that carries the sound of a call wants a newer clang than Debian has.
RUN apt-get update && \
    apt-get install -y --no-install-recommends \
        ca-certificates curl libglib2.0-dev libjpeg62-turbo-dev make pkg-config unzip && \
    curl -fsSL https://apt.llvm.org/llvm-snapshot.gpg.key -o /etc/apt/trusted.gpg.d/llvm.asc && \
    echo "deb http://apt.llvm.org/bookworm/ llvm-toolchain-bookworm-21 main" \
        > /etc/apt/sources.list.d/llvm.list && \
    apt-get update && \
    apt-get install -y --no-install-recommends \
        clang-21 libc++-21-dev libc++abi-21-dev libclang-21-dev lld-21 && \
    rm -rf /var/lib/apt/lists/*
ENV CC=clang-21 CXX=clang++-21 LIBCLANG_PATH=/usr/lib/llvm-21/lib
WORKDIR /src/org-rs/scribe

FROM tools AS builder
COPY org-rs/scribe/Cargo.toml org-rs/scribe/Cargo.lock ./
COPY org-rs/scribe/src ./src
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/org-rs/scribe/target \
    cargo build --locked --release --bin pod-org-scribe && \
    install -D -s target/release/pod-org-scribe /out/pod-org-scribe

FROM builder AS sim-builder
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/org-rs/scribe/target \
    cargo build --locked --release --bin pod-call-sim && \
    install -D -s target/release/pod-call-sim /sim/pod-call-sim

FROM debian:bookworm-slim AS runtime
# The ids are those of the organization server, which deletes the recordings too.
RUN apt-get update && \
    apt-get install -y --no-install-recommends ca-certificates && \
    rm -rf /var/lib/apt/lists/* && \
    groupadd --system --gid 999 podorg && \
    useradd --system --uid 999 --gid podorg --home-dir / --no-create-home podorg
USER podorg

FROM runtime AS sim
COPY --from=sim-builder /sim/ /usr/local/bin/
ENTRYPOINT ["/usr/local/bin/pod-call-sim"]

FROM runtime AS scribe
COPY --from=builder /out/ /usr/local/bin/
ENTRYPOINT ["/usr/local/bin/pod-org-scribe"]

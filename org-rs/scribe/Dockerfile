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

# The library itself. Cargo.lock says nothing of it, and the crate that needs it would fetch
# whatever is at this address.
ARG TARGETARCH
RUN case "$TARGETARCH" in \
        amd64) arch=x64; sum=f132b5744dc5b3d0a4a5cf5e06b8331a0a71fc955e73901cacb9f0ca027031fa ;; \
        arm64) arch=arm64; sum=a64d2f14e125e51ceb7a855527401df0d3fce21772c67e2aef95afff0caebdf3 ;; \
        *) echo "there is no such library for $TARGETARCH" >&2; exit 1 ;; \
    esac && \
    curl -fsSL -o /tmp/webrtc.zip "https://github.com/livekit/rust-sdks/releases/download/webrtc-a6e4448/webrtc-linux-$arch-release.zip" && \
    echo "$sum  /tmp/webrtc.zip" | sha256sum -c - && \
    unzip -q /tmp/webrtc.zip -d /opt && \
    mv "/opt/linux-$arch-release" /opt/webrtc && \
    rm /tmp/webrtc.zip
ENV LK_CUSTOM_WEBRTC=/opt/webrtc
WORKDIR /src/org-rs/scribe

FROM tools AS builder
COPY org-rs/scribe/Cargo.toml org-rs/scribe/Cargo.lock ./
# Another version of this crate may want another library: the one that its WEBRTC_TAG names.
RUN grep -A1 '^name = "webrtc-sys-build"$' Cargo.lock | grep -qx 'version = "0.3.22"'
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

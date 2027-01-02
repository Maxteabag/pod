# What the sandbox of calls_pair.py needs besides the real servers: the stand-ins for the speech
# service of a member and for the push relay, the machine in front, and the tools that break a
# network.
FROM debian:bookworm-slim
RUN apt-get update && \
    apt-get install -y --no-install-recommends \
        iproute2 iptables python3 python3-numpy python3-soundfile && \
    rm -rf /var/lib/apt/lists/*
COPY listener.py push.py front.sh /

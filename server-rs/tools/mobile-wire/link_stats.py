"""Interface counters for the disposable, single-reader Linux workload."""

import os
import socket
import struct
import time
from pathlib import Path

from pages import Reader, page_if_current
from wire import require

FIELDS = ("bytes", "packets", "ActiveOpens", "PassiveOpens", "InSegs", "OutSegs", "RetransSegs")


def received(sock):
    # Linux tcp_info through tcpi_bytes_received. Eight initial octets,
    # 24 u32 fields, then pacing, max pacing, bytes acked and bytes received.
    layout = struct.Struct("=8x24I4Q")
    info = sock.getsockopt(socket.IPPROTO_TCP, socket.TCP_INFO, layout.size)
    require(len(info) == layout.size, "missing TCP receive counter")
    return layout.unpack(info)[-1]


def counters(origin, stream):
    require(
        os.getuid() == os.getgid() == 65534
        and os.getcwd() == "/world"
        and Path("/.dockerenv").is_file()
        and socket.if_nameindex() == [(1, "lo")],
        "expected an unprivileged private loopback",
    )
    begin = time.monotonic() - origin
    stream_bytes = received(stream)
    devices = Path("/proc/net/dev").read_text().splitlines()[2:]
    require(len(devices) == 1 and devices[0].strip().startswith("lo:"), "unexpected interface")
    numbers = [int(v) for v in devices[0].split(":")[1].split()]
    # Both directions cross this interface. Adding RX and TX would double count them.
    require(
        len(numbers) == 16
        and numbers[:2] == numbers[8:10]
        and not any(numbers[i] for i in (2, 3, 10, 11)),
        "incomplete loopback sample",
    )
    header, values = [
        line.split()[1:]
        for line in Path("/proc/net/snmp").read_text().splitlines()
        if line.startswith("Tcp:")
    ]
    tcp = dict(zip(header, map(int, values)))
    require(received(stream) == stream_bytes, "stream changed while sampling")
    return {
        "begin": begin,
        "end": time.monotonic() - origin,
        "stream_bytes": stream_bytes,
        "bytes": numbers[8],
        "packets": numbers[9],
        "rx_bytes": numbers[0],
        "rx_packets": numbers[1],
        **{k: tcp[k] for k in FIELDS[2:]},
    }


class LinkMeter:
    """Verify event-assisted reads without a second reader on the measured interface."""

    def __init__(self, wire, session, transcript, pages):
        self.wire = wire
        self.session = session
        self.transcript = transcript
        roster = wire.get("/agents/snapshot")["agents"]
        self.agent = next(a["agent_id"] for a in roster if a["session"] == session)
        self.reader = Reader(wire, pages)
        self.stream = None
        self.stream_options = {
            "pages": pages,
            "observed": self.reader.observed,
            "opened": self.opened,
        }
        self.previous = None
        self.turns = []
        self.page_ids = []
        self.samples = []

    def opened(self, stream):
        self.stream = stream

    def sample(self):
        self.samples.append(counters(self.wire.start, self.stream))

    def read(self, revision):
        event, _ = self.reader.latest_update() or (None, None)
        page = page_if_current(event, self.previous, self.session, self.agent)
        self.page_ids.append(event["event_id"] if page is not None else None)
        if page is None:
            path = self.transcript(self.session, revision) + "&coordination=auto"
            if self.previous:
                path += "&coordination_read=" + self.previous["coordination"]["visibility"]
            page = self.wire.get(path, conditional=True)
        require(
            page["latest_revision"] > revision
            and not page["has_more"]
            and not page["replace_required"],
            "cursor unavailable",
        )
        self.turns.extend(page["turns"])
        self.previous = page
        return page

    def verify(self):
        def canonical(rows):
            return [(r["id"], r["revision"], r["role"], r.get("text")) for r in rows]

        # Checking the final page after the clock stops keeps reference GETs
        # out of the interval. The paired workload checks each full page.
        path = self.transcript(self.session) + "&coordination=auto"
        current = self.wire.get(path)
        require(
            canonical(self.turns) == canonical(current["turns"])
            and self.previous["latest_revision"] == current["latest_revision"]
            and self.previous["conversation_id"] == current["conversation_id"]
            and self.previous["coordination"]["visibility"]
            == current["coordination"]["visibility"],
            "history or cursor differs from full GET",
        )
        require(not self.reader.wants_pages or any(self.page_ids), "no complete page observed")
        return {"page_ids": self.page_ids, "counters": self.samples}

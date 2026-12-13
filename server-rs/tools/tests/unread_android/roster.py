"""Reorder private Host responses and replay SSE into one fresh Android installation."""
import contextlib
import json
from pathlib import Path
import secrets
import tempfile
import threading
from urllib.parse import parse_qs, parse_qsl, urlencode, urlsplit

from bridge import Bridge, Forward
from unread_push_loopback import Client, Relay, Stream, assert_cursor, check, emit, launch, require
from verify import Android, wait


class Hold:
    """Pause one real HTTP reply after the Host has committed its status and body."""

    def __init__(self, path, session=None):
        self.path, self.session = path, session
        self.arrived = threading.Event()
        self.release = threading.Event()
        self.status = None

    def capture(self, target, path, status):
        if target != self.path or self.arrived.is_set():
            return
        if self.session and parse_qs(urlsplit(path).query).get("session") != [self.session]:
            return
        self.status = status
        self.arrived.set()
        require(self.release.wait(60), "unreleased test response")

    def expect(self, status):
        require(self.arrived.wait(40), "no request for " + self.path)
        check(self.status, status, "captured response status")


class RosterForward(Forward):
    def upstream_path(self, target, headers):
        if target != "/events":
            return self.path
        # Keep viewport negotiation and the real stream ID. Reordering
        # individual frames here requires the uncompressed transport.
        for name in list(headers):
            if name.lower() == "accept-encoding":
                headers.pop(name)
        headers["Accept-Encoding"] = "identity"
        params = parse_qsl(urlsplit(self.path).query, keep_blank_values=True)
        self.server.previews = ("chat_previews", "1") in params
        return "/events?" + urlencode([(k, v) for k, v in params if k != "gzip"])

    def forwarded(self, target, status):
        if self.command == "GET" and target == "/agents/snapshot" and status == 200:
            if "include_archived" not in parse_qs(urlsplit(self.path).query):
                self.server.full_lists += 1
        if self.command == "GET" and target == "/agents/archived" and status == 200:
            self.server.archive_pages += 1

    def intercept(self, target, response):
        if self.command != "GET":
            return False
        if target == "/agents/snapshot":
            self.server.snapshots += 1
        elif target == "/agents/spruce":
            self.server.spruce_reads += 1
        hold = self.server.holds.get(target)
        if hold:
            hold.capture(target, self.path, response.status)
        if target != "/events" or response.status != 200:
            return False
        require(not response.getheader("Content-Encoding"), "expected uncompressed event stream")
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Connection", "close")
        self.end_headers()
        packet = bytearray()
        for line in response:
            packet.extend(line)
            if line.strip():
                continue
            data = next((l[5:] for l in packet.splitlines() if l.startswith(b"data:")), None)
            kind = json.loads(data).get("type") if data else None
            with self.server.lock:
                self.server.sink = self.wfile
                if not self.server.controlled or kind in (None, "stream", "live-changed"):
                    self.wfile.write(packet)
            packet.clear()
        return True


class RosterBridge(Bridge):
    handler = RosterForward

    def __init__(self, host):
        super().__init__(host)
        self.lock = threading.Lock()
        self.sink = None
        self.holds = {}
        self.archive_pages = 0
        self.snapshots = 0
        self.full_lists = self.spruce_reads = 0
        self.controlled = self.previews = False

    def send(self, event):
        with self.lock:
            require(self.controlled and self.sink is not None, "missing controlled stream")
            self.sink.write(b"data: " + json.dumps(event).encode() + b"\n\n")

    def roster(self):
        self.send({"type": "agent-roster", "kind": "updated"})

    @contextlib.contextmanager
    def delay(self, path, session=None):
        require(path not in self.holds, "only one held response per endpoint")
        self.holds[path] = barrier = Hold(path, session)
        try:
            yield barrier
        finally:
            barrier.release.set()
            del self.holds[path]


def races(ui, host, relay, bridge, desk, live):
    def create(session, name):
        row = host.request("/agents", {"session": session, "name": name, "backend": "scripted"})
        check(row["session"], session, "requested name")
        return desk.row(session)

    def reply(session, key):
        event = desk.notice(live, session, key)
        assert_cursor(event, 1, 0)
        return event

    def text():
        return "\n".join(label for label, _, _ in ui.last)

    def log_has(*patterns):
        # Only the application tags in the disposable emulator. Do not
        # copy logcat, the pairing or the user notification into the report.
        rows = ui.adb("logcat", "-d", "-v", "raw", "-s", "HostModel:I", "Conversation:I")
        return any(pattern.encode() in rows for pattern in patterns)

    def marker(label):
        bridge.send({"type": "agent-roster", "kind": "preview", "session": "cedar",
                     "agent_id": anchor["agent_id"], "fields": {"last_message": label}})
        ui.labels(label, [label])

    anchor = create("cedar", "Cedar")
    old = create("maple", "Maple Original")
    create("willow", "Willow Original")
    reply("willow", "willow-before")
    desk.mark("willow")
    ui.pair(host, relay, bridge)
    ui.labels("three", ["Maple Original", "Willow Original", "Cedar"], ["unread"])
    wait("viewport stream", lambda: bridge.sink is not None and bridge.previews)
    bridge.controlled = True
    marker("Stream barrier")
    emit("roster-connected", controls="manual SSE ordering", real_http=True, previews=True)

    # A portrait lookup returns 404 after deletion, but its response
    # reaches Android only after the list has admitted the replacement.
    host.request("/agents/maple", method="DELETE")
    with bridge.delay("/agents/maple") as missing:
        bridge.send({"type": "agent-roster", "kind": "portrait-selected", "session": "maple",
                     "agent_id": old["agent_id"]})
        missing.expect(404)
        create("maple", "Maple Second")
        reply("maple", "maple-second")
        bridge.roster()
        ui.labels("second-owner", ["Maple Second", "Chats, 1 unread"])
    wait("old 404 consumed", lambda: log_has("maple: the Host has no such agent", "maple: stale row absence"))
    marker("After missing row")
    kept = "Maple Second" in text() and "Chats, 1 unread" in text()
    ui.save("late-404")
    emit("roster-404", new_row_and_badge=kept)
    desk.mark("maple")
    bridge.roster()
    ui.labels("cleared", ["Maple Second", "Cedar"], ["unread"])

    # Capture the new owner's empty snapshot. Give Android the counted
    # reply and list preview while it still displays the previous owner.
    host.request("/agents/maple", method="DELETE")
    create("maple", "Maple Third")
    with bridge.delay("/agents/snapshot") as stale:
        bridge.roster()
        stale.expect(200)
        before = bridge.snapshots
        event = reply("maple", "maple-third")
        row = desk.row("maple")
        bridge.send(event)
        keys = ("conversation_id", "head_revision", "last_message_id", "last_message",
                "latest_state", "latest_state_ts", "busy", "status_text", "last_activity")
        bridge.send({"type": "agent-roster", "kind": "preview", "session": "maple",
                     "agent_id": row["agent_id"], "fields": {k: row[k] for k in keys if k in row}})
        marker("Before stale list")
        require("Maple Second" in text(), "the replacement list had already arrived")
    ui.labels("third", ["Maple Third", "reply maple-third"])
    badge = "Chats, 1 unread" in text()
    ui.save("first-badge")
    emit("roster-conflict", new_badge=badge, refreshes=bridge.snapshots-before)
    assert_cursor(desk.row("maple"), 1, 0)
    desk.mark("maple")
    bridge.roster()
    ui.labels("no-badge", ["Maple Third", "Willow Original"], ["unread"])

    # Close a loading chat. The list admits B before lifecycle events
    # are delivered and A's response still contains A's own last line.
    with bridge.delay("/log", "willow") as earlier:
        ui.tap("Willow Original")
        earlier.expect(200)
        ui.shell("input", "keyevent", "KEYCODE_BACK")
        ui.labels("closed", ["Willow Original", "Cedar"])
        host.request("/agents/willow", method="DELETE")
        create("willow", "Willow New")
        reply("willow", "willow-after")
        bridge.roster()
        ui.labels("new-line", ["Willow New", "reply willow-after", "Chats, 1 unread"])
    wait("old transcript consumed", lambda: log_has("willow: page loaded", "willow: stale transcript"))
    marker("After old transcript")
    line = "reply willow-after" in text() and "reply willow-before" not in text()
    ui.save("old-log")
    emit("roster-log", replacement_line=line, new_badge="Chats, 1 unread" in text())
    assert_cursor(desk.row("willow"), 1, 0)
    require(not bridge.reads, "a hidden chat was read")
    require(kept and badge and line and "Chats, 1 unread" in text(), "stale roster projection")
    emit("roster-complete", checks=3, automatic_reads=0, owner_changes=3)

    # Removing an agent from the active list can also mean archive.
    # Keep its original chat visible while the first tail is in flight.
    desk.mark("willow")
    spruce = create("spruce", "Spruce")
    reply("spruce", "spruce-visible")
    desk.mark("spruce")
    bridge.roster()
    ui.labels("spruce-ready", ["Spruce", "reply spruce-visible", "Willow New"], ["unread"])
    with bridge.delay("/log", "spruce") as existing:
        ui.tap("Spruce")
        existing.expect(200)
        before = bridge.snapshots
        lists = bridge.full_lists
        host.request("/agent-archive", {"session": "spruce", "archived": True})
        bridge.send({"type": "agent-roster", "kind": "archive-changed", "session": "spruce",
                     "agent_id": spruce["agent_id"]})
        wait("active list without Spruce", lambda: bridge.snapshots > before)
        wait("complete list verifying Spruce while its tail is still held", lambda: bridge.full_lists > lists)
        ui.labels("archive-before-tail", ["Back to Chats", "Open Spruce profile"], ["Conversation unavailable"],
                  timeout=15)
        probes = bridge.spruce_reads
        # Send exactly one marker after the full response and a rendered
        # frame. Repeated mute events would invalidate the snapshot under test.
        bridge.send({"type": "agent-roster", "kind": "mute-changed", "session": "spruce",
                     "agent_id": spruce["agent_id"], "fields": {"muted": False}})
        try:
            wait("the phone omitted Spruce from the active list",
                 lambda: bridge.spruce_reads > probes, timeout=15)
        finally:
            emit("archive-barrier", snapshots=bridge.snapshots-before, complete_lists=bridge.full_lists-lists,
                 lookups=bridge.spruce_reads-probes,
                 superseded=log_has("agent list read overtaken by a newer roster change"))
    ui.labels("archived-during-open", ["Back to Chats", "reply spruce-visible"])
    ui.save("open-archive")
    current = desk.row("spruce")
    require(bridge.full_lists > lists, "no complete list verification of the missing owner")
    require(current.get("archived_at") is not None, "opening restored an archived chat")
    check(current["agent_id"], spruce["agent_id"], "archive owner")
    assert_cursor(current, 1, 1)
    require(not bridge.reads, "a read was sent for the already read archive")
    emit("roster-archive", verified=True, visible=True, restored=False, automatic_reads=0)

    # The same handoff with an unread position must yield exactly one
    # conditional read when the reply actually enters the viewport.
    ui.shell("input", "keyevent", "KEYCODE_BACK")
    ui.labels("active-again", ["Cedar", "Willow New"], ["Back to Chats", "Spruce"])
    birch = create("birch", "Birch")
    reply("birch", "birch-unread")
    bridge.roster()
    ui.labels("unread-before-archive", ["Birch", "Chats, 1 unread", "Tools"])
    pages = bridge.archive_pages
    with bridge.delay("/agents/archived") as page:
        ui.tap("Tools")
        ui.labels("tools", ["Archived chats"])
        ui.tap("Archived chats")
        page.expect(200)
        # The search field is conditional on a loaded page. The heading
        # and reload control are already accessible while the first waits.
        ui.labels("old-archive", ["Archived", "Read the archive again"], timeout=10)
        ui.shell("input", "keyevent", "KEYCODE_BACK")
        ui.labels("active-birch", ["Birch", "Cedar", "Chats, 1 unread"])
        with bridge.delay("/log", "birch") as incoming:
            ui.tap("Birch")
            incoming.expect(200)
            before = bridge.full_lists
            host.request("/agent-archive", {"session": "birch", "archived": True})
            bridge.send({"type": "agent-roster", "kind": "archive-changed", "session": "birch",
                         "agent_id": birch["agent_id"]})
            wait("complete list verifying Birch", lambda: bridge.full_lists > before)
            ui.labels("unread-archive-loading", ["Back to Chats", "Open Birch profile"],
                      ["Conversation unavailable", "reply birch-unread"])
            require(not bridge.reads, "archiving alone read an unseen reply")
            assert_cursor(desk.row("birch"), 1, 0)
        ui.labels("unread-archive-displayed", ["Back to Chats", "reply birch-unread"])
        # A subsequent Host read is an ordering barrier independent of
        # whether this app was able to create the displayed read.
        try:
            wait("guarded mobile read of the archived reply", lambda: bool(bridge.reads), timeout=12)
        finally:
            emit("archive-tail", reads=len(bridge.reads), visible=True,
                 through=desk.row("birch")["chat_cursor"]["read_through"])
        require([r[1:] for r in bridge.reads] == [("birch", 1, birch["agent_id"])],
                "the archived read must name only the displayed owner and revision")
        wait("receipt of archived read", lambda: desk.row("birch")["chat_cursor"]["read_through"] == 1)
        require(desk.row("birch").get("archived_at") is not None, "read restored the chat")
    wait("an older page was followed by a fresh archive read", lambda: bridge.archive_pages >= pages+2)
    ui.labels("archive-page-behind", ["Back to Chats", "Open Birch profile", "reply birch-unread"],
              ["Conversation unavailable"])
    ui.save("after-earlier-page")
    emit("archive-page", stale=1, refreshed=bridge.archive_pages-pages-1, visible=True)

    # Delete and archive a replacement at the same name before the next
    # active snapshot. Its archive count alone cannot identify the old owner.
    old_count = sum(row.get("archived_at") is not None for row in desk.request("/agents/snapshot")["agents"])
    host.request("/agents/birch", method="DELETE")
    next_owner = create("birch", "New Birch")
    require(next_owner["agent_id"] != birch["agent_id"], "same name must have a new owner")
    reply("birch", "another-owner")
    host.request("/agent-archive", {"session": "birch", "archived": True})
    new_count = sum(row.get("archived_at") is not None for row in desk.request("/agents/snapshot")["agents"])
    check(new_count, old_count, "constant archive size")
    before = bridge.full_lists
    bridge.send({"type": "agent-roster", "kind": "deleted", "session": "birch", "agent_id": birch["agent_id"]})
    bridge.send({"type": "agent-roster", "kind": "created", "session": "birch",
                 "agent_id": next_owner["agent_id"]})
    bridge.send({"type": "agent-roster", "kind": "archive-changed", "session": "birch",
                 "agent_id": next_owner["agent_id"]})
    wait("owner check despite an unchanged archive count", lambda: bridge.full_lists > before)
    ui.labels("retire-old-archive", ["Conversation unavailable", "Return to Chats"],
              ["reply another-owner", "reply birch-unread", "Open Birch profile"])
    ui.save("archive-replacement")
    assert_cursor(desk.row("birch"), 1, 0)
    check(len(bridge.reads), 1, "a previous visit cannot consume the replacement")
    emit("archive-replacement", unchanged_total=new_count, new_unread=1, extra_reads=0)


def exercise(stage, adb, shell, out):
    check(stage, "roster", "scenario")
    ui = Android(adb, shell, out)
    with tempfile.TemporaryDirectory() as tmp, Relay() as relay:
        worker = threading.Thread(target=relay.serve_forever, daemon=True)
        worker.start()
        try:
            with launch(Path("/binlab/clarp-host"), Path(tmp), secrets.token_hex(24), relay) as host:
                desk = Client(host.port, host.pair("Desktop"))
                with RosterBridge(host) as bridge, contextlib.closing(Stream(desk)) as live:
                    races(ui, host, relay, bridge, desk, live)
        finally:
            relay.shutdown()
            worker.join(6)

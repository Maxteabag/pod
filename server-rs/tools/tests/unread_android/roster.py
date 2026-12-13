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
        if target != self.path or (self.arrived.is_set() and target != "/artifacts"):
            return
        key = "agent_id" if target == "/artifacts" else "session"
        if self.session and parse_qs(urlsplit(path).query).get(key) != [self.session]:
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
        with self.server.lock:
            self.server.sink = self.wfile
            self.server.streams += 1
        packet = bytearray()
        for line in response:
            packet.extend(line)
            if line.strip():
                continue
            data = next((l[5:] for l in packet.splitlines() if l.startswith(b"data:")), None)
            kind = json.loads(data).get("type") if data else None
            with self.server.lock:
                if self.server.sink is not self.wfile:
                    return True
                if not self.server.controlled or kind in (None, "stream", "live-changed"):
                    self.wfile.write(packet)
                else:
                    # A manually withheld event still counts as activity.
                    # Preserve the connection with an SSE comment, without
                    # forwarding its event ID, payload or position.
                    self.wfile.write(b": held\n\n")
            packet.clear()
        return True


class RosterBridge(Bridge):
    handler = RosterForward

    def __init__(self, host):
        super().__init__(host)
        self.lock = threading.Lock()
        self.sink = None
        self.streams = 0
        self.holds = {}
        self.archive_pages = 0
        self.snapshots = 0
        self.full_lists = 0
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


def races(ui, host, relay, bridge, desk, live, stage):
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
    if stage == "card-owner":
        return card_owner(ui, host, bridge, desk, create, reply, old)
    if stage != "roster":
        return archive_races(ui, host, bridge, desk, create, reply,
                             page_first=stage in ("page-first", "page-early"),
                             open_early=stage == "page-early")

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

    desk.mark("willow")
    archive_races(ui, host, bridge, desk, create, reply)


def card_owner(ui, host, bridge, desk, create, reply, old):
    """A replacement log may arrive before its pending decisions."""
    def ask(question):
        return host.request("/decisions", {
            "session": "maple", "title": question, "question": question,
            "response_type": "approval", "blocks_progress": True,
            "priority_reason": "The next test step needs a decision",
        }, expected=(201,))["artifact"]["decision"]

    reply("maple", "original")
    desk.mark("maple")
    first = ask("Review the first orchard")
    bridge.roster()
    ui.labels("original-ready", ["Maple Original", "reply original"])
    ui.tap("Maple Original")
    ui.labels("original-decision", ["Open Maple Original profile", "Review the first orchard"])
    ui.save("original-card")
    ui.shell("input", "keyevent", "KEYCODE_BACK")
    ui.labels("back-before-replacement", ["Maple Original", "Cedar"], ["Back to Chats"])
    require(not bridge.reads, "opening an already read reply sent a read")
    host.request("/agents/maple", method="DELETE")
    owner = create("maple", "Maple Second")
    require(owner["agent_id"] != old["agent_id"], "card owner did not change")
    reply("maple", "replacement")
    second = ask("Review the second orchard")
    require(second["decision_id"] != first["decision_id"], "a replacement must have its own decision")
    bridge.roster()
    ui.labels("ready-before-card", ["Maple Second", "reply replacement", "Chats, 1 unread"])
    with bridge.delay("/artifacts", owner["agent_id"]) as current:
        ui.tap("Maple Second")
        current.expect(200)
        shown = ui.labels("replacement-before-card", ["Open Maple Second profile", "reply replacement"], timeout=25)
        ui.save("before-card")
        text = "\n".join(label for label, _, _ in shown)
        stale = "Review the first orchard" in text
        emit("android-held-card", stale=stale, previous_reply="reply original" in text,
             early_card="Review the second orchard" in text)
        require(not stale and "reply original" not in text, "a previous owner's decision or reply is still visible")
        require("Review the second orchard" not in text, "the replacement card was not held")
    ui.labels("replacement-after-card", ["Open Maple Second profile", "Review the second orchard"],
              ["Review the first orchard", "reply original"])
    ui.save("after-card")
    wait("guarded read for the new owner", lambda: desk.row("maple")["chat_cursor"]["read_through"] == 1)
    check([row[1:] for row in bridge.reads], [("maple", 1, owner["agent_id"])], "receipt for new owner only")
    emit("android-card-owner", reads=1, owner_changed=True, earlier_card_visible=False)


def archive_races(ui, host, bridge, desk, create, reply, page_first=False, open_early=False):
    def replace_in_archive():
        def count():
            return sum(r.get("archived_at") is not None for r in desk.request("/agents/snapshot")["agents"])

        old_count = count()
        host.request("/agents/birch", method="DELETE")
        replacement = create("birch", "Aspen")
        require(replacement["agent_id"] != birch["agent_id"], "same name must have a new owner")
        reply("birch", "another-owner")
        host.request("/agent-archive", {"session": "birch", "archived": True})
        check(count(), old_count, "constant archive size")
        return replacement, old_count

    # Keep the original chat visible while the first tail is in flight.
    spruce = create("spruce", "Spruce")
    reply("spruce", "spruce-visible")
    desk.mark("spruce")
    bridge.roster()
    ui.labels("spruce-ready", ["Spruce", "reply spruce-visible", "Cedar"], ["unread"])
    with bridge.delay("/log", "spruce") as existing:
        ui.tap("Spruce")
        existing.expect(200)
        before = bridge.snapshots
        lists = bridge.full_lists
        # Withhold the rename event. Only the archived row in the full
        # snapshot can supply this new name to the open conversation.
        host.request("/agent-rename", {"session": "spruce", "name": "Pine"})
        host.request("/agent-archive", {"session": "spruce", "archived": True})
        bridge.send({"type": "agent-roster", "kind": "archive-changed", "session": "spruce",
                     "agent_id": spruce["agent_id"]})
        wait("active list without Spruce", lambda: bridge.snapshots > before)
        wait("complete list verifying Spruce while its tail is still held", lambda: bridge.full_lists > lists)
        ui.labels("archive-before-tail", ["Back to Chats", "Open Pine profile"],
                  ["Conversation unavailable", "Open Spruce profile", "reply spruce-visible"], timeout=15)
        emit("archive-barrier", snapshots=bridge.snapshots-before, complete_lists=bridge.full_lists-lists,
             updated_profile=True, tail_held=True)
    ui.labels("archived-during-open", ["Back to Chats", "Open Pine profile", "reply spruce-visible"])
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
    ui.labels("active-again", ["Cedar", "Willow"], ["Back to Chats", "Spruce", "Pine"])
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
            host.request("/agent-rename", {"session": "birch", "name": "Linden"})
            host.request("/agent-archive", {"session": "birch", "archived": True})
            bridge.send({"type": "agent-roster", "kind": "archive-changed", "session": "birch",
                         "agent_id": birch["agent_id"]})
            wait("complete list verifying Birch", lambda: bridge.full_lists > before)
            ui.labels("unread-archive-loading", ["Back to Chats", "Open Linden profile"],
                      ["Conversation unavailable", "Open Birch profile", "reply birch-unread"], timeout=15)
            require(not bridge.reads, "archiving alone read an unseen reply")
            assert_cursor(desk.row("birch"), 1, 0)
        ui.labels("unread-archive-displayed", ["Back to Chats", "Open Linden profile", "reply birch-unread"])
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
        if page_first:
            next_owner, new_count = replace_in_archive()
    wait("an older page was followed by a fresh archive read", lambda: bridge.archive_pages >= pages+2)
    if page_first:
        # The refreshed page already contains the replacement. Its lifecycle
        # events have not yet reached the phone.
        def reacted():
            words = [value for value, _, _ in ui.read()]
            return words if "Conversation unavailable" in words or "Open Aspen profile" in words else None

        shown = wait("the fresh archive page reached the open conversation", reacted)
        ui.save("page-before-events")
        retired = "Conversation unavailable" in shown and "Return to Chats" in shown
        emit("archive-page-first", retired=retired, wrong_header="Open Aspen profile" in shown,
             old_reply="reply birch-unread" in shown, extra_reads=len(bridge.reads)-1)
        require(retired and "Open Aspen profile" not in shown and "reply birch-unread" not in shown,
                "the open visit changed owners before any lifecycle event")
        assert_cursor(desk.row("birch"), 1, 0)
    else:
        ui.labels("archive-page-behind", ["Back to Chats", "Open Linden profile", "reply birch-unread"],
                  ["Conversation unavailable"])
        ui.save("after-earlier-page")
        emit("archive-page", stale=1, refreshed=bridge.archive_pages-pages-1, visible=True)
        next_owner, new_count = replace_in_archive()

    def deliver_replacement():
        before = bridge.full_lists
        sessions_before = bridge.snapshots
        for kind, owner in (("deleted", birch), ("created", next_owner), ("archive-changed", next_owner)):
            bridge.send({"type": "agent-roster", "kind": kind, "session": "birch",
                         "agent_id": owner["agent_id"]})
        if page_first:
            wait("active list after lifecycle delivery", lambda: bridge.snapshots > sessions_before)
            bridge.send({"type": "transcript-updated", "session": "birch", "agent_id": next_owner["agent_id"]})
        else:
            wait("owner check despite an unchanged archive count", lambda: bridge.full_lists > before)

    if not open_early:
        deliver_replacement()
    ui.labels("retire-old-archive", ["Conversation unavailable", "Return to Chats"],
              ["reply another-owner", "reply birch-unread", "Open Linden profile", "Open Aspen profile"])
    ui.save("archive-replacement")
    assert_cursor(desk.row("birch"), 1, 0)
    check(len(bridge.reads), 1, "a previous visit cannot consume the replacement")
    emit("archive-replacement", unchanged_total=new_count, new_unread=1, extra_reads=0,
         streams=bridge.streams)

    if page_first:
        # Only a deliberate new visit may take ownership of the replacement.
        # It must also start without the previous visit's in-memory transcript.
        ui.tap("Return to Chats")
        ui.labels("after-retirement", ["Cedar", "Tools"], ["Return to Chats"])
        ui.tap("Tools")
        ui.labels("archive-tools", ["Archived chats"])
        ui.tap("Archived chats")
        ui.labels("replacement-row", ["Archived", "Aspen", "Read the archive again"])
        with bridge.delay("/log", "birch") as current:
            ui.tap("Aspen")
            current.expect(200)
            loading = ui.labels("reopen-aspen", ["Open Aspen profile"], ["Conversation unavailable"], timeout=15)
            ui.save("reopen-before-tail")
            inherited = any("reply birch-unread" in label for label, _, _ in loading)
            emit("archive-reopen", old_reply=inherited, reads_before_release=len(bridge.reads)-1,
                 lifecycle_pending=open_early, prefetched=any("reply another-owner" in row[0] for row in loading))
            require(not inherited, "a fresh visit showed the previous owner's cached reply")
            assert_cursor(desk.row("birch"), 1, 0)
            check(len(bridge.reads), 1, "opening the replacement read a held response")
        ui.labels("replacement-displayed", ["Open Aspen profile", "reply another-owner"],
                  ["reply birch-unread", "Open Linden profile"])
        ui.save("reopen-after-tail")
        wait("replacement read receipt", lambda: desk.row("birch")["chat_cursor"]["read_through"] == 1)
        if open_early:
            deliver_replacement()
            ui.labels("lifecycle-after-display", ["Open Aspen profile", "reply another-owner"],
                      ["Conversation unavailable", "reply birch-unread"])
        check([row[1:] for row in bridge.reads],
              [("birch", 1, birch["agent_id"]), ("birch", 1, next_owner["agent_id"])],
              "one displayed read per owner")
        require(desk.row("birch").get("archived_at") is not None, "new visit restored the replacement")
        emit("archive-reopened", replies=2, owners=2, automatic_reads=2, restored=False)


def exercise(stage, adb, shell, out):
    require(stage in ("roster", "card-owner", "archive", "page-first", "page-early"), "unrecognized roster scenario")
    ui = Android(adb, shell, out)
    with tempfile.TemporaryDirectory() as tmp, Relay() as relay:
        worker = threading.Thread(target=relay.serve_forever, daemon=True)
        worker.start()
        try:
            with launch(Path("/binlab/clarp-host"), Path(tmp), secrets.token_hex(24), relay) as host:
                desk = Client(host.port, host.pair("Desktop"))
                with RosterBridge(host) as bridge, contextlib.closing(Stream(desk)) as live:
                    races(ui, host, relay, bridge, desk, live, stage)
        finally:
            relay.shutdown()
            worker.join(6)

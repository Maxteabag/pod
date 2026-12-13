"""Read the accessibility tree of the debug app paired to a fresh Host."""

import contextlib
import json
import re
import secrets
import shlex
import tempfile
import threading
import time
import xml.etree.ElementTree as ET
from pathlib import Path
from urllib.parse import urlencode

from bridge import Bridge
from unread_push_fcm import Fcm
from unread_push_loopback import Client, Relay, Stream, check, emit, launch, require

APP = "com.maxteabag.clarp"
MAIN = APP + "/.MainActivity"
RECEIVER = APP + "/.push.DebugPushReceiver"
LOCAL = "http://10.0.2.2:"
LANG = {
    "en": ("2 unread replies", "Chats, 1 unread"),
    "nb": ("2 uleste svar", "Chatter, 1 ulest"),
    "es": ("2 respuestas sin leer", "Chats, 1 sin leer"),
    "fr": ("2 réponses non lues", "Discussions, 1 non lu"),
    "hi": ("2 जवाब पढ़ने बाकी", "चैट, 1 पढ़ना बाकी"),
    "zh-Hans": ("2 条未读回复", "聊天，1 条未读"),
}


class Android:
    def __init__(self, adb, shell, out):
        self.adb = adb
        self.shell = shell
        self.out = out
        self.last = []
        self.private = []
        self.screen_count = 0

    def read(self):
        raw = self.adb("exec-out", "uiautomator", "dump", "/dev/tty").decode(errors="replace")
        if "<?xml" not in raw or "</hierarchy>" not in raw:
            return []
        xml = raw[raw.index("<?xml") : raw.rindex("</hierarchy>") + 12]
        nodes = []
        for node in ET.fromstring(xml).iter("node"):
            if node.get("package") not in (
                APP,
                "com.android.permissioncontroller",
                "android",
                "com.android.systemui",
            ):
                continue
            bounds = [int(n) for n in re.findall(r"-?\d+", node.get("bounds", ""))]
            if len(bounds) != 4:
                continue
            for field in ("text", "content-desc"):
                label = node.get(field, "").strip()
                if label:
                    nodes.append((label, bounds, field))
        self.last = nodes
        return nodes

    def save(self, label, *, screenshot=True):
        output = json.dumps(self.last, ensure_ascii=False, indent=2)
        for token in self.private:
            output = output.replace(token, "redacted")
        (self.out / (label + ".json")).write_text(output)
        if screenshot and not any(any(k in l for k in self.private) for l, _, _ in self.last):
            png = self.adb("exec-out", "screencap", "-p", timeout=25)
            require(png.startswith(b"\x89PNG"), "screenshot failed")
            (self.out / (label + ".png")).write_bytes(png)
            self.screen_count += 1

    def labels(self, what, expected=(), forbidden=(), timeout=80):
        end = time.monotonic() + timeout
        waited_for_system = False
        while time.monotonic() < end:
            tree = self.read()
            lines = "\n".join(l for l, _, _ in tree)
            # A newly booted AOSP image can have an outstanding system
            # dialog on a loaded VM. Only allow the framework's own Wait
            # button during setup. An app hang must still fail the run.
            if (
                what == "pair"
                and not waited_for_system
                and [t for t, _, _ in tree] == ["Process system isn't responding", "Close app", "Wait"]
            ):
                self.save("framework-dialog", screenshot=False)
                emit("android-framework-wait", before_pairing=True)
                self.tap("Wait")
                waited_for_system = True
                continue
            if tree and all(x in lines for x in expected) and not any(x in lines for x in forbidden):
                return tree
            time.sleep(0.5)
        self.save("failed-" + what, screenshot=what != "pair")
        raise AssertionError("missing UI stage " + what)

    def tap(self, label):
        row = next((node for node in self.last if label == node[0]), None)
        if row is None:
            row = next((node for node in self.last if label in node[0]), None)
        require(row is not None, "button missing")
        x1, y1, x2, y2 = row[1]
        self.shell("input", "tap", str((x1 + x2) // 2), str((y1 + y2) // 2))

    def link(self, route, **fields):
        url = "clarp://" + route + "?" + urlencode(fields)
        text = self.shell(
            "am", "start", "-W", "-a", "android.intent.action.VIEW", "-n", MAIN, "-d", shlex.quote(url)
        )
        require("Error" not in text, "intent failed")

    def pair(self, host, relay, bridge):
        url = LOCAL + str(bridge.server_port)
        code = host.request("/pairing/issue", {"scope": "full", "device_name": "Emulator", "url": url})["code"]
        self.private.extend([code])
        self.link("pair", name="Test Pod", url=url, code=code, server_id=relay.host)
        self.labels("pair", ["Add Server"])
        self.tap("Add Server")

    def inject(self, data):
        args = ["am", "broadcast", "-n", RECEIVER, "-a", APP + ".debug.PUSH"]
        for name, value in data.items():
            require(isinstance(value, str) and re.fullmatch("[a-z0-9_]+", name), "invalid FCM data")
            args += ["--es", name, shlex.quote(value)]
        reply = self.shell(*args)
        require("Broadcast completed" in reply, "debug FCM delivery")

    def delivered(self, session):
        reply = self.shell(
            "am", "broadcast", "-n", RECEIVER, "-a", APP + ".debug.READ_DELIVERED", "--es", "session", session
        )
        marker = 'data="'
        if marker not in reply:
            raise AssertionError("missing debug delivery proof")
        return json.loads(reply.split(marker, 1)[1].rsplit('"', 1)[0])

    def locale(self, lang):
        result = self.shell("cmd", "locale", "set-app-locales", APP, "--user", "0", "--locales", lang)
        require(not any(t in result for t in ("Exception", "Unknown", "Error")), "app locale change")
        answer = self.shell("cmd", "locale", "get-app-locales", APP, "--user", "0")
        require(lang.lower().replace("-", "_") in answer.lower().replace("-", "_"), "language not applied")


def wait(what, predicate, timeout=50):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result = predicate()
        if result:
            return result
        time.sleep(0.3)
    raise AssertionError("timeout waiting for " + what)


def paired(stage, ui, host, relay, fcm, bridge, root=None):
    desktop = Client(host.port, host.pair("Desktop"))
    transport = Client(host.port, host.pair("Disposable Android transport"))
    token = "emulator-android-transport-001"
    fcm.register(transport, token)
    name = host.request("/agents", {"backend": "scripted", "name": "Maple"})["session"]
    secondary = host.request("/agents", {"backend": "scripted", "name": "Cedar"})["session"]
    ui.pair(host, relay, bridge)
    ui.labels("roster", ["Maple", "Cedar"], ["Add Pod Server?", "Adding Server"])
    ui.save("paired")
    emit("android-pair", roster=True, host="disposable", activity="debug", loopback=True)

    def row():
        return desktop.row(name)["chat_cursor"]

    with contextlib.closing(Stream(desktop)) as live:

        def reply(key, agent=name):
            event = desktop.notice(live, agent, key)
            return fcm.wait(token, event)[2]

        if stage == "cold":
            return cold_mark(ui, bridge, name, row, reply)
        if stage == "priority":
            return priority(ui, host, relay, fcm, token, desktop, live, name, root)
        if stage == "open-card":
            return open_only(ui, host, relay, fcm, token, desktop, live, name)
        if stage in ("visit-cover", "visit-tap"):
            return visit_lifetime(ui, host, desktop, bridge, name, reply, cover=stage == "visit-cover")
        if stage == "send-owner":
            return failed_send(ui, host, desktop, bridge, name, reply)
        if stage == "badge":
            def read(agent):
                ui.inject(fcm.wait(token, desktop.mark(agent))[2])

            return launcher_numbers(ui, name, secondary, reply, read)
        first = reply("alpha")
        second = reply("beta")
        ui.labels("two", LANG["en"])
        ui.save("two")
        check(row(), {"latest": 2, "read_through": 0}, "unopened list")
        host.request("/agent-mute", {"session": name, "muted": True})
        hidden = desktop.notice(live, name, "muted")
        check(hidden["unread"], False, "muted turn")
        check(hidden["push"], False, "muted alert")
        ui.labels("mute", ["Maple", "reply muted"])
        was_hidden = not any("2 unread replies" in text or "Chats, 1 unread" in text for text, _, _ in ui.last)
        ui.save("muted")
        check(row(), {"latest": 2, "read_through": 0}, "mute cannot acknowledge earlier replies")
        host.request("/agent-mute", {"session": name, "muted": False})
        ui.labels("unmute", LANG["en"])
        emit("android-mute", hidden=was_hidden, earlier_replies=2, new_unread=0)
        ui.inject(first)
        ui.inject(second)
        ui.inject(second)
        ui.labels("replay", LANG["en"])
        seen = ui.delivered(name)
        (ui.out / "notifications.json").write_text(json.dumps(seen, ensure_ascii=False))
        emit(
            "android-badge",
            replies=2,
            chats=1,
            replay=True,
            children=len(seen),
            messages=sum(len(n["messages"]) for n in seen),
        )
        if stage == "all":
            ui.shell("settings", "put", "system", "font_scale", "1.8")
            check(ui.shell("settings", "get", "system", "font_scale"), "1.8", "Android font scale")
            for language, texts in LANG.items():
                ui.locale(language)
                tree = ui.labels("count-" + language, texts)
                ui.save("large-" + language)
                labels = [t for t in tree if t[2] == "content-desc"]
                count_visible = all(any(msg in t[0] for t in labels) for msg in texts)
                require(count_visible, "missing semantic count for " + language)
                emit("android-locale", language=language, font_scale=1.8, descriptions=True)
            ui.locale("en")
            ui.labels("locale-reset", LANG["en"])
            ui.shell("cmd", "uimode", "night", "yes")
            ui.labels("dark", LANG["en"])
            ui.save("dark")
            ui.shell("cmd", "uimode", "night", "no")
            ui.labels("light", LANG["en"])
        boundary = desktop.mark(name)
        silent = fcm.wait(token, boundary)[2]
        ui.inject(silent)
        ui.labels("remote-read", ["Maple"], ["unread"])
        ui.save("remote-read")
        check(row(), {"latest": 2, "read_through": 2}, "read on Desktop")
        ui.inject(first)
        ui.labels("late", ["Maple"], ["unread"])
        require(not ui.delivered(name), "reply appeared after its read")
        emit("android-clear", late_alerts=0, unread=0)
        if stage != "all":
            return
        ui.shell("settings", "put", "system", "font_scale", "1.0")
        ui.link("chat", session=secondary, server_instance_id=relay.host)
        ui.labels("second-chat", ["Cedar"])
        current = reply("keyboard")
        bridge.reject = (name, 3)
        ui.shell("input", "keycombination", "KEYCODE_CTRL_LEFT", "KEYCODE_TAB")
        wait("keyboard opens and reads the current chat", lambda: row() == {"latest": 3, "read_through": 3})
        ui.labels("keyboard-chat", ["Maple"])
        bridge.check_retry(name, 3, current["agent_id"])
        ui.save("keyboard-chat")
        ui.inject(current)
        require(not ui.delivered(name), "foreground notification")
        emit("android-keyboard", shortcut="Ctrl+Tab", guarded_read=True, foreground_alerts=0)
        for i in range(13):
            reply("history-" + str(i))
        wait("following read", lambda: row() == {"latest": 16, "read_through": 16})
        for _ in range(2):
            ui.shell("input", "swipe", "380", "450", "380", "1250", "560")
        ui.labels("history", ["Maple"])
        ui.save("history")
        later = reply("above-tail")
        ui.inject(later)
        ui.labels("above-tail", ["Maple"])
        ui.save("above-tail")
        check(row(), {"latest": 17, "read_through": 16}, "scroll position")
        count = len(ui.delivered(name))
        emit("android-scrolled", unread=1, foreground_alerts=count)
        check(count, 0, "foreground scrolled-up chat buzzed")
        for _ in range(6):
            ui.shell("input", "swipe", "380", "1150", "380", "260", "300")
            if row()["read_through"] == 17:
                break
        wait("returned to bottom", lambda: row()["read_through"] == 17)
        ui.labels("tail", ["Maple", "above-tail"])
        ui.save("tail")
        emit("android-tail", unread=0, read_through=17)
        require(was_hidden, "a muted row retained its badge")
        require(len(seen) == 1 and len(seen[0]["messages"]) == 2, "duplicate or missed system notification")


def failed_send(ui, host, desk, bridge, session, reply):
    """An unfiled user message belongs to the original agent."""
    initial_id = desk.row(session)["agent_id"]
    bridge.refuse_send = True
    ui.tap("Maple")
    ui.labels("before-failure", ["Open Maple profile", "Message"])
    ui.tap("Message")
    ui.shell("input", "text", "OriginalOnly")
    ui.labels("before-submit", ["OriginalOnly", "Send"])
    ui.tap("Send")
    wait("one mobile send", lambda: bridge.refused_sends)
    check(bridge.refused_sends, [(session, "OriginalOnly")], "captured the original text once")
    ui.labels("unfiled", ["Open Maple profile", "OriginalOnly", "Message"])
    ui.save("unfiled")
    ui.tap("Back to Chats")
    ui.labels("before-remove", ["Maple", "Cedar"], ["Back to Chats"])
    host.request("/agents/" + session, method="DELETE")
    ui.labels("removed", ["Cedar"], ["Maple"])
    host.request("/agents", {"session": session, "name": "Oak", "backend": "scripted"})
    fresh = reply("new-oak")
    require(initial_id != fresh["agent_id"], "same owner in failed send test")
    ui.labels("new-unread", ["Oak", "reply new-oak", "Chats, 1 unread"])
    ui.tap("Oak")
    shown = ui.labels("other-chat", ["Open Oak profile", "reply new-oak"])
    ui.save("other-chat")
    inherited = any("OriginalOnly" in label for label, _, _ in shown)
    emit("android-outbox", inherited=inherited, attempts=len(bridge.refused_sends), reads=len(bridge.reads))
    require(not inherited, "the previous agent's failed text was displayed")
    wait("new chat read", lambda: desk.row(session)["chat_cursor"]["read_through"] == 1)
    check([r[1:] for r in bridge.reads], [(session, 1, fresh["agent_id"])], "only the replacement read")
    check(bridge.refused_sends, [(session, "OriginalOnly")], "replacement did not retry the previous send")


def visit_lifetime(ui, host, desk, bridge, session, reply, *, cover):
    """A temporary cover preserves the visit. A fresh notification tap starts another."""
    original = reply("original-maple")
    desk.mark(session)
    ui.labels("maple-ready", ["Maple", "reply original-maple"], ["unread"])
    ui.tap("Maple")
    ui.labels("old-visit", ["Open Maple profile", "reply original-maple"])
    host.request("/agents/" + session, method="DELETE")
    ui.labels("old-removed", ["Conversation unavailable", "Return to Chats"])
    host.request("/agents", {"session": session, "name": "Oak", "backend": "scripted"})
    current = reply("new-oak")
    require(current["agent_id"] != original["agent_id"], "replacement needs a distinct owner")
    check(current["session"], session, "reused name")

    # Use the app's real notification and its Android PendingIntent. The
    # iPhone and Google transports are not contacted by this runner.
    ui.inject(current)
    banner, = wait("the new owner's Android notice", lambda: ui.delivered(session))
    check(banner["messages"], ["reply new-oak"], "unread replacement")
    ui.labels("old-visit-retired", ["Conversation unavailable", "Return to Chats"])
    check(desk.row(session)["chat_cursor"], {"latest": 1, "read_through": 0}, "before any user choice")
    if cover:
        # The temporary heads-up banner covers the chooser's Cancel
        # button while the accessibility tree still reports it as visible.
        # Stow the banner in the shade without selecting or dismissing it.
        ui.shell("cmd", "statusbar", "expand-notifications")
        ui.labels("stow-banner", ["reply new-oak"])
        ui.shell("cmd", "statusbar", "collapse")
        ui.labels("before-share", ["Conversation unavailable", "Return to Chats"])
        check(len(ui.delivered(session)), 1, "stowing the banner removed it")
        ui.shell("am", "start", "-W", "-a", "android.intent.action.SEND", "-t", "text/plain",
                 "--es", "android.intent.extra.TEXT", "Temporary", "-n", MAIN)
        ui.labels("incoming-share", ["Share to a chat", "Cancel sharing", "Temporary", "Oak"])
        ui.save("temporary-share")
        ui.tap("Cancel sharing")

        def behind_cover():
            labels = [s for s, _, _ in ui.read()]
            return labels if "Return to Chats" in labels or "Open Oak profile" in labels else None

        try:
            restored = wait("previous visit after cancelling sharing", behind_cover)
        except AssertionError:
            ui.save("failed-cover")
            emit("android-cover-failure", elements=len(ui.last), reads=len(bridge.reads),
                 share_still_visible=any(s == "Cancel sharing" for s, _, _ in ui.last))
            raise
        ui.save("after-cover")
        emit("android-cover", inherited="Open Oak profile" in restored, reads=len(bridge.reads))
        require("Return to Chats" in restored and "Open Oak profile" not in restored,
                "cancelling a share implicitly selected a replacement")
        check(desk.row(session)["chat_cursor"], {"latest": 1, "read_through": 0}, "after temporary cover")
        require(not bridge.reads, "a temporary cover acknowledged the replacement")
    ui.shell("cmd", "statusbar", "expand-notifications")
    ui.labels("replacement-notice", ["reply new-oak"])
    ui.save("replacement-notice")
    ui.tap("reply new-oak")
    try:
        ui.labels("verified-visit", ["Open Oak profile", "reply new-oak"],
                  ["Conversation unavailable", "reply original-maple"], timeout=25)
    finally:
        emit("android-verified-tap", opened=any(s == "Open Oak profile" for s, _, _ in ui.last),
             reads=len(bridge.reads), cover=cover)
    ui.save("verified-visit")
    wait("displayed replacement acknowledged", lambda: desk.row(session)["chat_cursor"]["read_through"] == 1)
    check([row[1:] for row in bridge.reads], [(session, 1, current["agent_id"])], "one verified replacement read")
    wait("read notification removed", lambda: not ui.delivered(session))
    emit("android-visit-complete", reads=1, cover=cover, previous_reply=False, active_notices=0)


def open_only(ui, host, relay, fcm, token, desk, live, session):
    """A question requiring the full card has no direct answer actions."""
    from unread_push_loopback import grant

    phone = Client(host.port, host.pair("Apple test listener"))
    key = grant(relay, "d" * 64, 7)
    phone.register("d" * 64, key)
    reply = desk.notice(live, session, "keep-me")
    data = fcm.wait(token, reply)[2]
    ui.inject(data)
    wait("ordinary reply notice", lambda: ui.delivered(session))
    ui.labels("one-unread", ["Chats, 1 unread", "reply keep-me"])
    marker = "synthetic-card-context"
    question = "Allow lab-only to run fixture once?"
    asked = host.request("/decisions", {
        "session": session, "title": "Connector approval", "question": question,
        "context": json.dumps({"value": marker}), "payload": {"oauth_connector": "lab-only", "tool": "fixture"},
        "expires_at": int(time.time() * 1000) + 900_000,
        "response_type": "approval", "blocks_progress": True, "priority_reason": "Review before proceeding",
    }, expected=(201,))["artifact"]["decision"]
    card = asked["decision_id"]
    apple = relay.accepted_for(key, "decision_id", card)
    packet = fcm.wait(token, apple)[2]
    for frame in (apple, packet):
        check(frame["session"], session, "card route")
        check(frame["decision_id"], card, "card identity")
        check(int(frame["revision"]), asked["revision"], "card revision")
        require(not frame.get("options") and not frame.get("response_type") and marker not in json.dumps(frame),
                "open-only card became actionable or included its context")
    ui.inject(packet)
    ui.inject(packet)

    def notices():
        rows = ui.delivered(session)
        return rows if len(rows) == 2 else None

    both = wait("phone notice for the open-only card", notices)
    ordinary, = [n for n in both if n["messages"] == ["reply keep-me"]]
    alert, = [n for n in both if n != ordinary]
    require("Mark read" in ordinary["actions"], "reply lost its independent actions")
    check(alert["messages"], [question], "delivered question")
    check(alert["actions"], ["Open"], "the phone must open the full card")
    check(alert["wear"], ["Open"], "a watch must not offer direct approval")
    require(marker not in json.dumps(alert), "card context in the delivered alert")
    host.request("/decisions/" + card + "/withdraw", {"session": session, "expected_revision": asked["revision"]})
    clear = fcm.calls.wait(
        lambda row: row[1] == token and row[3] == 200 and row[2].get("kind") == "read"
        and row[2].get("session") == session and row[2].get("decision_id") == card, "single decision clear",
    )[2]
    ui.inject(clear)
    ui.inject(packet)
    wait("only ordinary reply left", lambda: [n["messages"] for n in ui.delivered(session)] == [["reply keep-me"]])
    check(desk.row(session)["chat_cursor"], {"latest": 1, "read_through": 0}, "unrelated unread preserved")
    ui.inject(fcm.wait(token, desk.mark(session))[2])
    wait("ordinary notification dismissed", lambda: not ui.delivered(session))
    ui.labels("cleared", ["Maple"], ["unread"])
    check(desk.row(session)["chat_cursor"], {"latest": 1, "read_through": 1}, "one explicit read")
    emit("android-open-only", direct_actions=0, preserved_other_reply=1, late_replays=0,
         watch_metadata=True, action="Open", final_unread=0)
    cold_open_card(ui, host, relay, fcm, token, session, key)


def cold_open_card(ui, host, relay, fcm, token, session, key):
    """Invoke the actual Open PendingIntent when the app is no longer running."""
    ui.shell("input", "keyevent", "KEYCODE_HOME")
    title = "Connector approval"
    question = "Allow lab-only to run local-check once?"
    detail = "single-fixture-argument"
    decision = host.request("/decisions", {
        "session": session, "title": title, "question": question, "yes_label": "Allow once", "no_label": "Deny",
        "context": json.dumps({"place": detail}), "payload": {"oauth_connector": "lab-only", "tool": "local-check"},
        "expires_at": int(time.time() * 1000) + 900_000,
        "response_type": "approval", "blocks_progress": True, "priority_reason": "Check this example",
    }, expected=(201,))["artifact"]
    card = decision["decision"]["decision_id"]
    apple = relay.accepted_for(key, "decision_id", card)
    packet = fcm.wait(token, apple)[2]
    require(detail not in json.dumps([apple, packet]), "card context entered the notification")
    ui.inject(packet)
    shown, = wait("second approval delivered to Android", lambda: ui.delivered(session))
    check((shown["messages"], shown["actions"]), ([question], ["Open"]), "second question and route")
    ui.shell("cmd", "statusbar", "expand-notifications")
    ui.labels("card-notification", [question], [detail, "Allow once", "Deny"])

    def pid():
        return ui.shell("pidof " + APP + " || true")

    previous = pid()
    require(previous.isdigit(), "expected a single process before killing the debug app")
    ui.shell("am", "kill", "--user", "0", APP)
    wait("debug app terminated", lambda: not pid())
    button = system_action(ui, question, "Open")
    ui.save("open-action")
    require(not pid(), "app returned before tapping Open")
    ui.tap(button)
    ui.labels("full-question", ["Open Maple profile", question, detail, "Allow once", "Deny"])
    ui.save("full-question")
    require(pid().isdigit() and pid() != previous, "Open did not restart the app")
    path = "/artifacts/" + decision["artifact_id"]
    check(host.request(path)["artifact"]["decision"]["status"], "pending", "Open answered the question")
    host.request("/agent-mute", {"session": session, "muted": True})
    ui.tap("Deny")
    wait("rejection reached the original question",
         lambda: host.request(path)["artifact"]["decision"]["status"] == "rejected")
    clear = fcm.calls.wait(
        lambda row: row[1] == token and row[3] == 200 and row[2].get("kind") == "read"
        and row[2].get("decision_id") == card, "answered question clear",
    )[2]
    ui.inject(clear)
    ui.inject(packet)
    wait("declined question stayed dismissed", lambda: not ui.delivered(session))
    emit("android-cold-card", process_replaced=True, full_context=True, open_answered=False, rejected=True,
         replayed_alerts=0)


def priority(ui, host, relay, fcm, token, desk, live, session, root):
    """Compare the Apple and Android wires with the app's delivered notices."""
    from unread_push_clients import exercise_coordination
    from unread_push_loopback import grant, assert_cursor

    phone = Client(host.port, host.pair("Disposable Apple listener"))
    key = grant(relay, "c" * 64, 1)
    phone.register("c" * 64, key)

    def child_messages(chat, count):
        rows = ui.delivered(chat)
        return rows if len(rows) == count else None

    def clear(chat, decision=None):
        return fcm.calls.wait(
            lambda r: r[1] == token and r[3] == 200 and r[2].get("kind") == "read"
            and r[2].get("session") == chat and (r[2].get("decision_id") or None) == decision,
            "Android clearance",
        )[2]

    def checked(event, apple, level):
        data = fcm.wait(token, event)[2]
        for field in ("agent_id", "session", "server_instance_id", "notification_id", "event"):
            check(data[field], str(apple[field]), "provider agreement on " + field)
        check(apple["aps"]["interruption-level"], level, "Apple priority")
        check(data["interruption_level"], level, "Android priority")
        return data

    alert = desk.notice(live, session, "garden")
    apple = relay.accepted_for(key, "notification_id", alert["notification_id"])
    regular = checked(alert, apple, "active")
    check(regular["event"], "reply", "normal event")
    ui.inject(regular)
    ui.labels("ordinary-unread", ["Chats, 1 unread", "reply garden"])
    original, = wait("ordinary notification", lambda: child_messages(session, 1))
    check(original["messages"], ["reply garden"], "normal text")
    require("Mark read" in original["actions"], "normal read action")

    labels = ["Orchid", "Iris", "Rose"]
    decision = host.request("/decisions", {
        "session": session, "title": "Garden", "question": "Choose a flower",
        "response_type": "single_choice", "reference_id": "garden-card",
        "options": [{"id": str(n), "label": label} for n, label in enumerate(labels, 1)],
        "urgency": "time_sensitive", "blocks_progress": True,
        "priority_reason": "The lab needs a choice to continue"
    }, expected=(201,))["artifact"]["decision"]
    card_id = decision["decision_id"]
    urgent = relay.accepted_for(key, "decision_id", card_id)
    packet = checked(urgent, urgent, "time-sensitive")
    require("chat_cursor" not in urgent and "chat_cursor" not in packet, "card advanced the chat")
    check(packet["decision_id"], card_id, "Android question route")
    check([opt["label"] for opt in urgent["options"]], labels, "Apple choices")
    ui.inject(packet)
    ui.inject(packet)
    both = wait("separate question and reply", lambda: child_messages(session, 2))
    require(any(r["messages"] == original["messages"] for r in both), "question displaced the reply")
    card, = [r for r in both if r["messages"] != original["messages"]]
    check(card["actions"][:3], labels, "phone choice buttons")
    check(card["wear"][:3], labels, "Wear choice metadata")
    assert_cursor(desk.row(session), 1, 0)
    emit("android-priority", ordinary="active", question="time-sensitive", buttons=3,
         wear_buttons=3, children=2, duplicates=0)

    start = len(relay.accepted.events)
    host.request("/decisions/" + card_id + "/withdraw", {"session": session, "expected_revision": decision["revision"]})
    apple_clear = relay.accepted_for(key, "decision_id", card_id, start)
    target = clear(session, card_id)
    for frame in (apple_clear, target):
        require(frame["kind"] == "read" and not ({"chat_cursor", "read_through_seq"} & frame.keys()),
                "withdrawing a card consumed an unrelated reply")
    ui.inject(target)
    ui.inject(packet)
    kept, = wait("just the reply after card withdrawal", lambda: child_messages(session, 1))
    check(kept["messages"], original["messages"], "withdrawal retained the reply")
    assert_cursor(desk.row(session), 1, 0)
    ui.labels("withdrawn", ["Chats, 1 unread"])
    ui.inject(fcm.wait(token, desk.mark(session))[2])
    wait("ordinary alert dismissed", lambda: not ui.delivered(session))
    emit("android-targeted", preserved=1, card_replays=0, children_after_read=0)

    def observe_note(event, payload):
        note = checked(event, payload, "active")
        check(note["event"], "update", "explicit agent note")
        ui.inject(note)
        ui.inject(note)
        shown, = wait("one explicit note", lambda: child_messages(event["session"], 1))
        require(len(shown["messages"]) == 1 and "Fixture available" in shown["messages"][0],
                "explicit note did not display exactly once")

    exercise_coordination(host, live, relay, key, root, session, observe_note)
    ui.inject(clear("willow"))
    ui.labels("coordination-done", ["Willow", "Maple"], ["unread"])
    wait("note cleared on phone", lambda: not ui.delivered("willow"))
    alerts = [d for _, t, d, status in fcm.calls.events if t == token and status == 200
              and d.get("kind") not in ("sync", "read")]
    check(len(alerts), 3, "only the normal reply, decision and explicit note")
    check(len({d["notification_id"] for d in alerts}), 3, "distinct alerts")
    emit("android-priority-complete", distinct=3, duplicates=0, implicit_coordination=0, unread=0)


def launcher_numbers(ui, primary, secondary, reply, read):
    """Inspect each delivered child number, independently of the Chats tab."""
    failed = []

    def inspect(step, expected, primary_lines, secondary_lines):
        # Posting and cancelling in the system notification service are
        # asynchronous. Record the final mismatch and finish the other orders.
        deadline = time.monotonic() + 12
        while True:
            first, other = ui.delivered(primary), ui.delivered(secondary)
            rows = first + other
            require(all("number" in row for row in rows), "debug receiver does not expose notification numbers")
            numbers = [row["number"] for row in rows]
            lines = [[line for row in group for line in row["messages"]] for group in (first, other)]
            actions = all("Mark read" in row["actions"] and "Mark read" in row["wear"] for row in rows)
            matches = numbers == expected and lines == [primary_lines, secondary_lines] and actions
            if matches or time.monotonic() >= deadline:
                break
            time.sleep(0.25)
        emit("android-number", step=step, expected=expected, numbers=numbers,
             lines=[len(group) for group in lines], actions=actions, matched=matches)
        if not matches:
            failed.append(step)

    first = reply("alpha")
    hidden = reply("cedar", secondary)
    ui.labels("two-before-delivery", ["Maple", "Cedar", "Chats, 2 unread"])
    ui.save("two-before-delivery")
    require(not ui.delivered(primary) and not ui.delivered(secondary), "unexpected early alert")
    # The second phone alert can be delayed or suppressed. The single
    # visible child must carry both chats, including after an update.
    ui.inject(first)
    lines = ["reply alpha"]
    inspect("snapshot-before-alert", [2], lines, [])
    second = reply("beta")
    ui.labels("three-before-update", ["Chats, 2 unread", "2 unread replies"])
    ui.inject(second)
    ui.inject(second)
    lines.append("reply beta")
    inspect("same-chat-update", [2], lines, [])

    # No foreground composition can help a silent clear renumber the
    # already-delivered child while the other chat has no banner.
    def home_visible():
        state = ui.shell("dumpsys", "activity", "activities")
        resumed = [line for line in state.splitlines() if "topResumedActivity=ActivityRecord" in line]
        return resumed and all(APP not in line and "launcher" in line.lower() for line in resumed)

    ui.shell("input", "keyevent", "KEYCODE_HOME")
    wait("launcher resumed", home_visible)
    read(secondary)
    ui.inject(hidden)
    inspect("background-read", [1], lines, [])
    ui.shell("am", "start", "-W", "-n", MAIN)
    ui.labels("one-after-read", ["Chats, 1 unread", "2 unread replies"])

    # A second delivered child must take over its own share of the
    # number. Updating either notice must keep the other one's actions.
    next_alert = reply("willow", secondary)
    ui.labels("two-again", ["Chats, 2 unread"])
    inspect("second-unread", [2], lines, [])
    ui.inject(next_alert)
    inspect("two-alerts", [1, 1], lines, ["reply willow"])
    read(primary)
    ui.labels("one-left", ["Chats, 1 unread"], ["2 unread replies"])
    inspect("other-chat-left", [1], [], ["reply willow"])
    read(secondary)
    ui.inject(second)
    ui.inject(next_alert)
    ui.labels("cleared", ["Maple", "Cedar"], ["unread"])
    inspect("late-replays", [], [], [])
    emit("android-numbers", checks=7, failed=failed)
    require(not failed, "incorrect notification numbers or lines at " + ", ".join(failed))


def exercise(stage, adb, shell, out):
    ui = Android(adb, shell, out)
    with tempfile.TemporaryDirectory() as tmp, Relay() as relay:
        thread = threading.Thread(target=relay.serve_forever, daemon=True)
        thread.start()
        try:
            with (
                Fcm(relay) as fcm,
                launch(Path("/binlab/clarp-host"), Path(tmp), secrets.token_hex(24), relay) as host,
            ):
                with Bridge(host) as bridge:
                    paired(stage, ui, host, relay, fcm, bridge, Path(tmp))
                emit("android-ui-complete", screens=ui.screen_count, fcm_frames=len(fcm.calls.events))
        finally:
            relay.shutdown()
            thread.join(6)


def system_action(ui, body_text, action):
    # SystemUI can reflow when the separate work status goes away. Locate
    # the reply again after termination, without starting an app receiver.
    # Never expand a different notification with the same action label.
    expanded = False

    def find_action():
        nonlocal expanded
        tree = ui.read()
        body = next((bounds for text, bounds, _ in tree if text == body_text), None)
        if not body:
            return None
        mark = next((text for text, _, _ in tree if text.lower() == action.lower()), None)
        if mark:
            return mark
        for text, (left, top, right, bottom), _ in tree:
            if (text.lower() == "expand" and left >= body[2] and top <= body[3]
                    and bottom >= body[1] and not expanded):
                ui.shell("input", "tap", str((left + right) // 2), str((top + bottom) // 2))
                expanded = True
                break
        return None

    try:
        return wait(action + " button on the selected notification", find_action, 80)
    except AssertionError:
        ui.save("failed-cold-" + action.lower().replace(" ", "-"))
        raise


def cold_mark(ui, bridge, chat, row, reply):
    # Observe the actual notification and invoke the system's PendingIntent
    # after the debug app in this disposable emulator has left memory.
    ui.shell("input", "keyevent", "KEYCODE_HOME")
    data = reply("ready")
    ui.inject(data)
    banners = wait("Android notification", lambda: ui.delivered(chat))
    require("Mark read" in banners[0]["actions"], "no phone mark action")
    require("Mark read" in banners[0]["wear"], "no watch mark action")
    check(row(), {"latest": 1, "read_through": 0}, "read before tapping")
    ui.shell("cmd", "statusbar", "expand-notifications")
    ui.labels("banner", ["reply ready"])
    ui.save("banner")

    def pid():
        return ui.shell("pidof " + APP + " || true")

    previous = pid()
    require(previous.isdigit(), "foreground process count")
    ui.shell("am", "kill", "--user", "0", APP)
    wait("release Android process", lambda: not pid())
    mark = system_action(ui, "reply ready", "Mark read")
    ui.save("actions")
    require(not pid(), "app restarted before the system action")
    count = len(bridge.buttons)
    ui.tap(mark)
    wait("read sent by a cold process", lambda: row() == {"latest": 1, "read_through": 1}, 25)
    check(bridge.buttons[count:], [(chat, data["agent_id"])], "exactly one guarded notification read")
    require(pid() != previous, "new process required")
    wait("notification gone", lambda: not ui.delivered(chat), 20)
    ui.shell("cmd", "statusbar", "collapse")
    ui.shell("am", "start", "-W", "-n", MAIN)
    ui.labels("cold-done", ["Maple"], ["unread"])
    ui.save("cold-done")
    emit(
        "android-cold-action",
        original_process_gone=True,
        phone_action=True,
        wear_action_present=True,
        guarded_posts=1,
        notification_children=0,
        unread=0,
    )

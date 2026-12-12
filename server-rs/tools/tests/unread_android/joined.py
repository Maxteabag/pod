"""Drive the desktop engine, portable phone peer and Android app against one Host."""

import contextlib
import json
import secrets
import tempfile
from pathlib import Path

from bridge import Bridge
from unread_push_clients import PairedRelay, paired_engine
from unread_push_fcm import Fcm
from unread_push_loopback import Client, check, emit, launch, require
from verify import APP, MAIN, Android, wait


class JoinedRelay(PairedRelay):
    """Compare the actual provider frames before injecting them into the clients."""

    token = "lab-android-emulator-transport"
    ui: Android
    bridge: Bridge

    def match_phone(self, apple):
        data = self.fcm.wait(self.token, apple)[2]
        check(json.loads(data["chat_cursor"]), apple["chat_cursor"], "identical phone positions")
        for key in (
            "session",
            "agent_id",
            "order_epoch",
            "server_instance_id",
            "event_seq",
            "read_through_seq",
            "chat_cursor_message_revision",
        ):
            if key in apple:
                check(data.get(key), str(apple[key]), "different routing field " + key)
        return data

    def accepted_for(self, grant, key, value):
        apple = super().accepted_for(grant, key, value)
        data = self.match_phone(apple)
        ui = self.ui
        session = apple["session"]
        latest = apple["chat_cursor"]["latest"]
        previous = len(self.alerts)
        self.alerts.append(data)
        check(latest, [1, 2, 3, 4, 1][previous], "expected paired alert")
        # The third FCM message will arrive only after its read. The
        # streaming app should still announce the unread reply on its list.
        title = "reply replacement" if previous == 4 else "Cedar"
        if previous == 4:
            # Deliver the new owner's first reply while the list and
            # stream still name its predecessor. A confirmed targeted
            # lookup must permit the alert before releasing the roster.
            try:
                ui.inject(data)
                require("/server-info" in self.bridge.probes, "missing Host identity check")
                require("/agents/" + session in self.bridge.probes, "missing replacement owner check")
                wait("new owner's first alert", lambda: len(ui.delivered(session)) == 1)
                emit("joined-replacement", roster_held=True, checked_owner=True)
            finally:
                self.bridge.updates.set()
        ui.labels(f"unread-{previous}", [title, "1 unread reply", "Chats, 1 unread"])
        if previous != 2:
            ui.inject(data)
            wait("one child notification", lambda: len(ui.delivered(session)) == 1)
            ui.inject(data)
            children = ui.delivered(session)
            check(len(children), 1, "one Android notification per chat")
            check(len(children[0]["messages"]), 1, "a replay must not append a duplicate")
        if previous == 0:
            ui.save("before-offline")
            ui.shell("input", "keyevent", "KEYCODE_HOME")
            ui.shell("am", "force-stop", APP)
            require(not ui.shell("pidof " + APP + " || true"), "Android did not disconnect")
        if previous == 4:
            require(data["agent_id"] != self.alerts[0]["agent_id"], "agent must be replaced")
            # An old owner's receipt and its delayed banner arrive after
            # the same session was assigned to someone new.
            ui.inject(self.clears[-1])
            ui.inject(self.alerts[0])
            ui.labels("replacement", [title, "1 unread reply", "Chats, 1 unread"])
            fresh = ui.delivered(session)
            check(len(fresh), 1, "a stale read removed the new owner's banner")
            check(fresh[0]["messages"], children[0]["messages"], "old words entered the new banner")
            ui.save("after-replacement")
        return apple

    def accepted_read(self, grant, receipt):
        apple = super().accepted_read(grant, receipt)
        data = self.match_phone(apple)
        ui = self.ui
        latest = len(self.clears) + 1
        self.clears.append(data)
        check(apple["chat_cursor"], {"latest": latest, "read_through": latest}, "covered position")
        if latest == 1:
            require(not ui.shell("pidof " + APP + " || true"), "Android was not offline for the read")
            ui.shell("am", "start", "-W", "-n", MAIN)
            # A genuine snapshot must repair the count before any
            # buffered FCM inputs are handed to the relaunched app.
            ui.labels("reconnected", ["Cedar", "reply before-engine"], ["unread"])
            ui.save("reconnected")
        ui.inject(data)
        ui.inject(self.alerts[-1])
        ui.labels(f"clear-{latest}", ["Cedar"], ["unread"])
        require(not ui.delivered(apple["session"]), "delayed Android alert outlived its read")
        emit("joined-read", read_through=latest, offline=latest == 1, clear_first=latest == 3)
        if latest == 4:
            self.bridge.updates.clear()
        return apple


def exercise(stage, adb, shell, out):
    with contextlib.ExitStack() as stack:
        root = Path(stack.enter_context(tempfile.TemporaryDirectory()))
        relay = JoinedRelay(Path("/worker"), stack)
        relay.alerts, relay.clears = [], []
        relay.ui = Android(adb, shell, out)
        with (
            Fcm(relay) as fcm,
            launch(Path("/binlab/clarp-host"), root, secrets.token_hex(24), relay) as host,
            Bridge(host) as bridge,
        ):
            relay.bridge = bridge
            # The scripted sender holds the stand-in FCM address. No
            # Google account, OS registration or phone is involved.
            keys = [host.pair(name) for name in ("Desktop", "Phone", "FCM transport")]
            Client(host.port, keys[1]).register("a" * 64, relay.target, "sandbox")
            fcm.register(Client(host.port, keys[2]), relay.token)
            host.request("/agents", {"name": "Elm", "backend": "scripted"})
            relay.ui.pair(host, relay, bridge)
            relay.ui.labels("paired", ["Elm"], ["Add Pod Server?", "Adding Server"])
            paired_engine(Path("/binlab/desktop"), host, relay, relay.target, keys, Path("/runner/mobile"))
            check(bridge.reads, [], "the Android list cannot acknowledge a conversation")
            check(len(fcm.calls.events), 9, "one Android submission for each signed frame")
        signed = relay.finish()
        emit(
            "joined-complete",
            apple_frames=signed,
            android_frames=len(fcm.calls.events),
            offline_snapshot=True,
            late_replays=4,
            replacement_unread=1,
            android_reads=0,
        )

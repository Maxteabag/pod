"""Run the headless Slint binary against two isolated authenticated Hosts."""
import io
import json
import wave
import os
from pathlib import Path
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from queue import Queue
import subprocess
import sys
import tempfile
from threading import Thread
import time


UNTOLD = object()


class Host(ThreadingHTTPServer):
    def __init__(self, name):
        super().__init__(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server_port}"
        self.name = name
        self.token = "secret-" + name
        self.states, self.pending, self.receipts = [], [], {}
        self.events = Queue()
        self.pairs = self.reads = self.streams = 0
        self.errors = []
        self.media = []
        self.sent = []
        Thread(target=self.serve_forever, daemon=True).start()

    def enqueue(self, ident, action, /, notify=True, by=UNTOLD, **params):
        """`by`: the agent, or None for the user. An older Host says neither."""
        cmd = dict(command_id=ident, action=action, params=params)
        if by is not UNTOLD:
            cmd["by_agent"] = by
        self.pending.append(cmd)
        if notify:
            self.events.put(cmd)

    def wait(self, condition, timeout=20):
        until = time.monotonic() + timeout
        while not condition():
            assert not self.errors, self.errors
            assert child.poll() is None, child.returncode
            assert time.monotonic() < until, (self.name, self.streams, self.reads, list(self.receipts))
            time.sleep(.05)

    def result(self, ident, expected="applied"):
        # The handler can publish the list in setdefault before appending the receipt.
        self.wait(lambda: self.receipts.get(ident))
        receipt = self.receipts[ident][-1]
        assert receipt["status"] == expected, (ident, receipt.get("error"))
        assert receipt["device_id"] == self.states[0]["device_id"]
        return receipt["state"]


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def send(self, obj):
        raw = json.dumps(obj).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def do_GET(self):
        host = self.server
        path = self.path.split("?")[0]
        data = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")
        if path in ("/artifacts", "/artifacts/episode"):
            episode = dict(
                artifact_id="episode", session="nova", agent_id="agent-nova", type="audio",
                status="ready", title="Episode", url="/media/episode", updated_at=1234,
                duration_ms=120000, chapters=[
                    dict(start_ms=0, title="Intro"),
                    dict(start_ms=30000, title="Interview"),
                    dict(start_ms=0, title="Closing", url="/media/closing", duration_ms=15000),
                ])
            if path == "/artifacts/episode":
                host.episode_requested = True
                return self.send({"artifact": episode})
            return self.send({"artifacts": [episode] if getattr(host, "episode_requested", False) else []})
        if path == "/dashboards":
            return self.send({"dashboards": [dict(id="fleet", title="Fleet")]})
        if path in ("/media/episode", "/media/closing"):
            if self.headers.get("Authorization") != "Bearer " + host.token:
                host.errors.append(("missing media bearer", path))
                return self.send_error(401)
            host.media.append(path)
            buf = io.BytesIO()
            with wave.open(buf, "wb") as wav:
                wav.setparams((1, 1, 8000, 0, "NONE", ""))
                wav.writeframes(bytes([128]) * 8000 * (120 if path.endswith("episode") else 15))
            self.send_response(200)
            self.send_header("Content-Type", "audio/wav")
            self.send_header("Content-Length", str(buf.tell()))
            self.end_headers()
            self.wfile.write(buf.getvalue())
            return
        if path == "/send":
            host.sent.append((data["text"], self.headers.get("X-Pod-Agent-Action")))
            return self.send({"ok": True})
        if path == "/pairing/exchange":
            assert data["code"] == "test-code"
            host.pairs += 1
            return self.send({"device": {"token": host.token}})
        if path.startswith("/client-control/") or path == "/server-info":
            if self.headers.get("Authorization") != "Bearer " + host.token:
                host.errors.append(("missing bearer", path))
                return self.send_error(401)
        if path == "/server-info":
            return self.send(dict(server_id=host.name, name=host.name, capabilities={"features": ["client_control", "chat_view"] + (["client_control_v2"] if host.name == "a" else [])}))
        if path == "/events":
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            events = host.events = Queue()
            host.streams += 1
            self.wfile.write(b": connected\n\n")
            while True:
                event = events.get()
                if event is None:
                    return
                event = dict(event, device_id=host.states[0]["device_id"])
                self.wfile.write(b"event: client_control.command\ndata: " + json.dumps(event).encode() + b"\n\n")
        if path.startswith("/client-control/"):
            if "secret-" in json.dumps(data) or "test-code" in json.dumps(data):
                host.errors.append("leaked credential")
            if path.endswith("/state"):
                if host.name == "a":
                    assert self.command == "POST" and path == "/client-control/state"
                else:
                    assert self.command == "PUT" and path.split("/")[-2] == data["device_id"]
                host.states.append(data)
            elif path.endswith("/pending"):
                host.reads += 1
                assert path.split("/")[-2] == host.states[0]["device_id"]
                return self.send({"commands": [dict(c, device_id=host.states[0]["device_id"]) for c in host.pending]})
            elif path.endswith("/receipt"):
                assert self.command == "POST"
                ident = path.split("/")[-2]
                host.pending[:] = [c for c in host.pending if c["command_id"] != ident]
                host.receipts.setdefault(ident, []).append(data)
            else:
                host.errors.append(path)
            return self.send({"ok": True})
        return self.send({"agents": [{"session": "nova", "persona": "Nova", "agent_id": "agent-nova"}], "messages": []})

    do_PUT = do_POST = do_GET


def playback(a, catalog):
    for name in ("play_artifact", "pause", "resume", "stop", "seek", "chapter", "status"):
        assert "audio." + name in catalog
    assert len(catalog["audio.seek"]["params_schema"]["oneOf"]) == 2
    a.enqueue("background", "audio.play_artifact", id="episode", open_player=False)
    background = a.result("background")["ui"]
    assert background["audio_playback"]["artifact_id"] == "episode"
    assert not background["artifacts_panel_open"], background
    a.enqueue("play", "audio.play_artifact", id="episode", position_sec=12.5, chapter_index=0, speed=1.25)
    ui = a.result("play")["ui"]
    assert ui["artifacts_panel_open"] and ui["active_item"] == "episode", ui
    mounted = ui["audio_playback"]
    assert mounted["artifact_id"] == "episode" and mounted["speed"] == 1.25, mounted
    a.wait(lambda: a.states[-1]["ui"]["audio_playback"]["state"] == "playing")
    assert "/media/episode" in a.media
    a.enqueue("pause", "audio.pause")
    paused = a.result("pause")["ui"]["audio_playback"]
    assert paused["state"] == "paused" and paused["position_sec"] >= 12.5, paused
    a.enqueue("pause-again", "audio.pause")
    assert a.result("pause-again")["ui"]["audio_playback"] == paused
    a.enqueue("seek", "audio.seek", position_sec=40)
    assert a.result("seek")["ui"]["audio_playback"]["chapter_index"] == 1
    a.enqueue("relative", "audio.seek", delta_sec=-20)
    assert a.result("relative")["ui"]["audio_playback"]["position_sec"] == 20
    a.enqueue("ambiguous", "audio.seek", position_sec=4, delta_sec=5)
    assert a.result("ambiguous", "failed")["ui"]["audio_playback"]["position_sec"] == 20
    a.enqueue("chapter", "audio.chapter", delta=1)
    assert a.result("chapter")["ui"]["audio_playback"]["position_sec"] == 30
    a.enqueue("chapter-button", "ui.artifactpanel.audio_chapter", arg0=0)
    assert a.result("chapter-button")["ui"]["audio_playback"]["position_sec"] == 0
    a.enqueue("other-file", "audio.chapter", index=2)
    a.result("other-file")
    a.wait(lambda: "/media/closing" in a.media and a.states[-1]["ui"]["audio_playback"]["state"] == "paused")
    a.enqueue("status", "audio.status")
    status = a.result("status")["ui"]["audio_playback"]
    assert a.receipts["status"][-1]["result"] == status
    assert a.receipts["status"][-1]["state"]["ui"]["artifacts_panel_open"]
    assert status["chapter_index"] == 2 and status["title"] == "Episode" and status["duration_sec"] == 15, status
    a.enqueue("resume", "audio.resume")
    assert a.result("resume")["ui"]["audio_playback"]["state"] == "playing"
    a.enqueue("stop", "audio.stop")
    assert a.result("stop")["ui"]["audio_playback"] == {"state": "stopped"}
    a.enqueue("no-player", "audio.seek", position_sec=1)
    a.result("no-player", "failed")


def whose_doing(a):
    """What an agent's command sends says so. What the user's own sends does not."""
    def message(text, *steps):
        for action, by, params in steps:
            ident = f"whose-{len(a.receipts)}"
            a.enqueue(ident, action, by=by, **params)
            a.result(ident)
        a.wait(lambda: any(said == text for said, _ in a.sent))
        return [mark for said, mark in a.sent if said == text]

    def composed(text, writes, sends):
        """Written by one and sent by the other, as Enter in the composer does."""
        return message(text, ("desktop.run", None, dict(action="focus-composer")),
                       ("composer.set", writes, dict(text=text)), ("window.key", sends, dict(text="\n")))

    # The player still fills the window, and another page lies over it. Both
    # go, for nothing may cover the chat or keep the keyboard from it.
    a.enqueue("whose-page", "org.account.open")
    a.result("whose-page")
    a.enqueue("whose-chat", "chat.open", session="nova")
    assert a.result("whose-chat")["ui"]["dialog"] == ""
    for text, by, mark in [("by an agent", "Nova", "1"), ("by the user", None, None), ("by nobody knows whom", UNTOLD, "1")]:
        assert message(text, ("composer.send", by, dict(text=text))) == [mark], (text, a.sent)
    assert composed("all the user's", None, None) == [None], a.sent
    assert composed("an agent presses", None, "Nova") == ["1"], a.sent
    assert composed("an agent wrote it", "Nova", None) == ["1"], a.sent
    assert composed("the user's again", None, None) == [None], a.sent


def organizations(a, first, catalog):
    # Nobody joined one here, so none is listed and no command reaches any.
    assert first["organizations"] == [] and first["organization_page"] is None
    document = dict(title="Plan", content="# Plan")
    teammate = dict(org_id="org-alpha", user_id="usr_private-code")
    for name, params, said in [
        ("switch", dict(org_id="org-alpha"), "org-alpha"),
        ("share_artifact", dict(org_id="org-alpha", **document), "org-alpha"),
        ("switch", {}, "org_id"),
        ("join", dict(link="https://org-alpha.example.test/?code=private-code"), "invitation"),
        ("profile.set", dict(org_id="org-alpha", name="alice"), "org-alpha"),
        ("dm.open", teammate, "org-alpha"),
        ("dm.send", dict(teammate, text="private-code"), "org-alpha"),
        ("dm.send", dict(text="private-code"), "org_id"),
    ]:
        assert catalog["org." + name]["available"], name
        ident = f"org-{name.replace('.', '-')}-{said}"
        a.enqueue(ident, "org." + name, **params)
        a.result(ident, "failed")
        receipt = json.dumps(a.receipts[ident])
        assert said in receipt and "private-code" not in receipt, receipt
    # The page is there without an organization too, and says how to join one.
    a.enqueue("org-account", "org.account.open")
    assert a.result("org-account")["ui"]["dialog"] == "account"
    a.enqueue("org-account-closed", "sheet.dismiss")
    assert a.result("org-account-closed")["ui"]["dialog"] == "report", "the player that it was opened over"


def exercise(a, b):
    # A cold software renderer can spend longer than a command timeout on
    # startup. Begin timing receipts after the first authenticated upload.
    a.wait(lambda: a.states, timeout=90)
    first = a.result("first")
    assert first["platform"] == "desktop" and "call.end" in first["supported_actions"]
    assert first["settings"]["appearance"]["theme"] == "orbital-rings"
    a.enqueue("bad", "setting.patch", patch={"appearance": {"theme": "sunlit-muscat"}, "voice": {"speed": "oops"}})
    assert a.result("bad", "failed")["settings"]["appearance"]["theme"] == "orbital-rings"
    a.enqueue("preset", "preset.apply", route="settings/appearance", settings={
        "appearance": {"theme": "cobalt-pool", "text_size": 120, "reduce_motion": True, "font": "serif"},
        "voice": {"muted": False, "speed": 1.25, "auto_play": False},
        "desktop": {"sidebar_open": False, "popups": "never"}})
    state = a.result("preset")
    assert state["active_route"] == "settings/appearance", state["active_route"]
    assert state["settings"]["desktop"]["sidebar_open"] is False
    assert state["settings"]["appearance"] == dict(theme="cobalt-pool", font="serif", text_size=120, reduce_motion=True)
    assert state["settings"]["voice"] == dict(muted=False, speed=1.25, auto_play=False)
    a.enqueue("tabs", "menubar.set", tabs=["chats", "settings"])
    a.enqueue("insert", "menubar.add", tab="updates", index=1)
    a.enqueue("pin", "menubar.pin_dashboard", dashboard_id="fleet")
    assert a.result("pin")["settings"]["menubar"] == dict(tabs=["chats", "updates", "settings"], pinned_dashboards=["fleet"])
    # The bar shows the dashboard when the Host has listed it, after the receipt.
    pinned = ["chats", "updates", "settings", "nav/dashboards/fleet"]
    try:
        a.wait(lambda: a.states[-1]["nav_actions"] == pinned)
    except AssertionError as late:
        raise AssertionError(a.states[-1]["nav_actions"]) from late
    a.enqueue("move", "menubar.reorder", tabs=["updates", "settings", "chats"])
    a.enqueue("unpin", "menubar.unpin_dashboard", dashboard_id="fleet")
    a.enqueue("remove", "menubar.remove", tab="updates")
    assert a.result("remove")["nav_actions"] == ["settings", "chats"]
    a.enqueue("nav", "nav.open", route="updates")
    assert a.result("nav")["active_tab"] == "updates"
    a.enqueue("chat", "chat.open", session="nova")
    assert a.result("chat")["active_route"] == "chats/nova"
    catalog = {item["id"]: item for item in first["commands"]}
    assert len(catalog) == len(first["commands"])
    assert set(first["supported_actions"]) <= catalog.keys()
    abi = Path(__file__).resolve().parents[1] / "src/control/callbacks.txt"
    for line in abi.read_text().splitlines():
        owner, name, _, _ = line.split()
        key = f"ui.{owner.removesuffix('Bridge').lower()}.{name}"
        assert catalog[key]["params_schema"]["type"] == "object"
        if owner != "PreviewWindow":
            assert catalog[key]["available"], key
    assert "Paper Mono" in catalog["setting.set"]["description"]
    a.enqueue("reading", "setting.set", key="appearance.font", value="Paper Mono")
    assert a.result("reading")["settings"]["appearance"]["font"] == "Paper Mono"
    a.enqueue("code", "setting.set", key="desktop.preferences.codefont", value="Paper Mono")
    assert a.result("code")["settings"]["desktop"]["preferences"]["codefont"] == "Paper Mono"
    playback(a, catalog)
    organizations(a, first, catalog)
    a.enqueue("draft", "composer.set", text="Wave")
    assert a.result("draft")["ui"]["composer_text"] == "Wave"
    a.enqueue("append", "composer.append", text=" 2")
    assert a.result("append")["ui"]["composer_text"] == "Wave 2"
    a.enqueue("clear", "composer.clear")
    assert a.result("clear")["ui"]["composer_text"] == ""
    whose_doing(a)
    a.enqueue("filter", "chat.filter", query="nov")
    assert a.result("filter")["ui"]["search_query"] == "nov"
    a.enqueue("reset-search", "nav.search_close")
    assert not a.result("reset-search")["ui"]["search_query"]
    a.enqueue("studio", "theme_studio.open")
    opened = a.result("studio")
    assert opened["ui"]["theme_studio_open"]
    assert next(x for x in opened["commands"] if x["id"] == "theme_studio.save")["available"]
    a.enqueue("label", "theme_studio.set_token", key="label", value="Wave Two")
    assert a.result("label")["ui"]["active_sheet"] == "theme-studio"
    a.enqueue("studio-font", "theme_studio.set_token", key="fontFamilies", value=["Paper Mono"])
    assert a.result("studio-font")["ui"]["theme_studio_open"]
    a.enqueue("close", "ui.studio.cancel")
    assert not a.result("close")["ui"]["theme_studio_open"]
    a.enqueue("bad-arg", "ui.appwindow.setting_changed", arg0="theme", arg1="not an int")
    a.result("bad-arg", "failed")
    a.enqueue("prefs", "setting.patch", patch={"appearance": {"theme": "studio-dark"},
        "language": "en", "chats": {"view": "conversation", "tool_activity": True},
        "shortcuts": {"sidebar": "Ctrl+Alt+9"}})
    prefs = a.result("prefs")["settings"]
    assert prefs["appearance"]["theme"] == "studio-dark" and prefs["language"] == "en"
    assert prefs["chats"]["tool_activity"] and prefs["chats"]["view"] == "conversation"
    assert "Ctrl+Alt+9" in json.dumps(prefs["shortcuts"]["sidebar"])
    a.enqueue("panel", "setting.set", key="desktop.artifacts_panel_open", value=True)
    assert a.result("panel")["settings"]["desktop"]["artifacts_panel_open"]
    a.enqueue("wake", "audio.mute", notify=False)
    a.events.put(None)
    assert a.result("wake")["settings"]["voice"]["muted"] and a.streams >= 2
    a.enqueue("unmute", "audio.unmute")
    assert not a.result("unmute")["settings"]["voice"]["muted"]
    a.enqueue("refresh", "state.refresh")
    receipt = a.result("refresh")
    a.wait(lambda: receipt in a.states)
    a.enqueue("pair", "host.add", url=b.url, pairing_code="test-code", activate=False, name="Side")
    assert len(a.result("pair")["hosts"]) == 2
    a.enqueue("pair", "host.add", url=b.url, pairing_code="test-code", activate=False)
    a.wait(lambda: len(a.receipts["pair"]) == 2)
    assert b.pairs == 1
    a.enqueue("switch", "host.switch", name="Side")
    assert a.result("switch")["active_host_id"] == "b"
    b.wait(lambda: b.states)
    assert b.states[0]["device_id"] == first["device_id"]
    b.enqueue("direct", "host.add", url=a.url, token=a.token)
    assert b.result("direct")["active_host_id"] == "a"
    a.wait(lambda: a.streams >= 3)
    a.enqueue("edit", "host.edit", host_id="b", name="Other")
    assert any(h["name"] == "Other" for h in a.result("edit")["hosts"])
    a.enqueue("delete", "host.remove", name="Other")
    assert len(a.result("delete")["hosts"]) == 1
    assert not a.errors and not b.errors, (a.errors, b.errors)
    print("ok client control on two simulated Hosts")


if __name__ == "__main__":
    with Host("a") as primary, Host("b") as secondary, tempfile.TemporaryDirectory() as home:
        primary.enqueue("first", "setting.set", notify=False, key="appearance.theme", value="orbital-rings")
        binary = sys.argv[1] if len(sys.argv) > 1 else "target/debug/clarp-slint"
        env = dict(os.environ, HOME=home, XDG_CONFIG_HOME=home, XDG_DATA_HOME=home, XDG_CACHE_HOME=home,
                   CLARP_BASE_URL=primary.url, CLARP_TOKEN=primary.token, CLARP_KEYRING="off",
                   CLARP_SETTINGS=str(Path(home) / "settings.json"), CLARP_AUDIO_OUTPUT="null", CLARP_TEST_SILENT_CLIP_MS="120000", CLARP_AUDIO_INPUT="none")
        child = subprocess.Popen([binary, "--headless"], env=env)
        try:
            exercise(primary, secondary)
        finally:
            child.terminate()
            child.wait()

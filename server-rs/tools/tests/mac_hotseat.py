"""Manual macOS check with a disposable Host and made-up logins."""
import base64
import time
import concurrent.futures
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import urllib.request
import urllib.error


def invented(name):
    identity = json.dumps({"email":name+"@example.org", "sub":name}).encode()
    token = base64.urlsafe_b64encode(identity).decode().rstrip("=")
    return json.dumps({"tokens":{"id_token":f"fake.{token}.fake", "account_id":"shared",
                               "access_token":"fake", "refresh_token":"fake-refresh"}})


def check(flag):
    with tempfile.TemporaryDirectory(dir="/tmp") as folder:
        home = Path(folder).resolve()
        tool = home / "pod-hotseat"
        tool.write_text('#!/bin/sh\ntouch "$HOME/called"\nexit 1\n')
        tool.chmod(0o700)
        for name in ["one", "two"]:
            directory = home / ".codex/profiles" / name
            directory.mkdir(parents=True)
            (directory / "auth.json").write_text(invented(name))
        live = home / ".codex/auth.json"
        live.write_text(invented("one"))
        cli = home / "fake-codex"
        cli.write_text('#!/bin/sh\nset -eu\ntest "$CODEX_HOME" = "$HOME" && test ! -e "$HOME/auth.json" || exit 3\n'
                       + "printf '%s' '" + invented("three") + "' > \"$HOME/auth.json\"\n")
        cli.chmod(0o700)
        with subprocess.Popen([sys.argv[1], "--data", home / "data", "--run", home / "run",
                               "--cwd", home, "--listen", "127.0.0.1:0", "--accounts", "select",
                               flag, tool], cwd=home, env={"HOME":str(home), "CLARP_CODEX_PROGRAM":str(cli), "PATH":"/usr/bin:/bin",
                               "CLARP_HOST_TOKEN":"fake-owner"}, stderr=subprocess.PIPE, text=True) as host:
            try:
                for line in host.stderr:
                    if line.startswith("clarp-host listens on "):
                        address = line.split()[-1]
                        break
                else:
                    raise RuntimeError("Host did not start")

                def ask(path, body=None):
                    req = urllib.request.Request("http://" + address + path,
                        headers={"Authorization":"Bearer fake-owner", "Content-Type":"application/json"},
                        data=json.dumps(body).encode() if body is not None else None)
                    try:
                        response = urllib.request.urlopen(req, timeout=10)
                    except urllib.error.HTTPError as refused:
                        response = refused
                    return response.status, json.load(response)

                state = ask("/hotseat/desk")[1]["switching"]
                assert not state["can_enable"] and not state["enabled"] and "Mac" in state["message"]
                assert ask("/hotseat/switching", {"enabled":True})[0] == 409
                assert "hotseat_desk_actions" not in ask("/server-info")[1]["contract"]["features"]
                assert all(job["id"] != "account-hotseat" for job in ask("/janitors")[1]["templates"])
                with concurrent.futures.ThreadPoolExecutor() as pool:
                    answers = list(pool.map(lambda provider: ask("/hotseat/switch",
                        {"provider":provider, "alias":"two"}), ["claude", "codex", "codex"]))
                assert all(status == 409 and body["error"] == "hotseat_read_only" for status, body in answers)
                task = {"id":"mac-synthetic-enrollment", "action":"start", "provider":"claude"}
                assert ask("/hotseat/accounts", task)[0] == 409
                task["provider"] = "codex"
                assert ask("/hotseat/accounts", task)[0] == 200
                task["action"] = "poll"
                until = time.monotonic()+15
                while time.monotonic()<until:
                    reply = ask("/hotseat/accounts", task)[1]
                    if reply["status"] not in ("running", "saving"):
                        break
                    time.sleep(.1)
                assert reply["status"] == "saved", reply["status"]
                assert live.read_text() == invented("one")
                assert (home / ".codex/profiles/three/auth.json").read_text() == invented("three")
                print(flag, "isolated Codex profile saved without changing the live login")
                assert not (home / "called").exists()
                print(flag, "all switch attempts refused without invoking Hotseat")
            finally:
                host.terminate()


if __name__ == "__main__":
    assert sys.platform == "darwin"
    for flag in ["--bundled-seats-tool", "--seats-tool"]:
        check(flag)

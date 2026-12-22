#!/usr/bin/env python3
"""Exercise the production Host, Org and headless Slint binaries in a networkless fixture.

Run via the lab container described in docs/native-artifacts.md. All services,
tokens and agent IDs are created here. This driver accepts no external endpoint.
"""

import json
import os
import secrets
import subprocess
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from http.client import HTTPConnection
from pathlib import Path

ROOT = Path("/opt/pod")
OUT = Path("/data/receipts")
ORG = 7798
HOME = Path("/data/home")
BASE = {
    "HOME": str(HOME),
    "PATH": "/data/bin:/usr/local/bin:/usr/bin:/bin",
    "LANG": "C.UTF-8",
    "CLARP_HEARTBEATS_DISABLED": "1",
    "LD_LIBRARY_PATH": "/opt/pod/lib",
    "FONTCONFIG_FILE": "/opt/pod/fonts.conf",
}


def record(step, **fields):
    print(json.dumps({"step": step, **fields}), flush=True)


def wait_for(test, process, what, timeout=40):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if test():
            return
        if process.poll() is not None:
            raise RuntimeError(f"{what}: process exited {process.returncode}")
        time.sleep(0.05)
    raise TimeoutError(what)


def request(port, token, method, path, body=None, status=200):
    conn = HTTPConnection("127.0.0.1", port, timeout=20)
    try:
        headers = {"Content-Type": "application/json"}
        if token:
            headers["Authorization"] = "Bearer " + token
        conn.request(
            method, path, json.dumps(body) if body is not None else None, headers
        )
        response = conn.getresponse()
        raw = response.read()
        if response.status != status:
            raise RuntimeError(
                f"{method} {path}: expected {status}, received {response.status}"
            )
        return json.loads(raw) if raw else None
    finally:
        conn.close()


def ready(port):
    conn = HTTPConnection("127.0.0.1", port, timeout=1)
    try:
        conn.connect()
        return True
    except OSError:
        return False
    finally:
        conn.close()


def service(stack, name, args, env, port):
    assert port is None or not ready(port)
    log = stack.enter_context((OUT / (name + ".log")).open("wb"))
    p = subprocess.Popen(
        args, env={**BASE, **env}, stdin=subprocess.DEVNULL, stdout=log, stderr=log
    )

    def stop():
        if p.poll() is None:
            p.terminate()
            try:
                p.wait(timeout=5)
            except subprocess.TimeoutExpired:
                p.kill()
                p.wait()

    stack.callback(stop)
    if port:
        wait_for(lambda: ready(port), p, name)
    return p


def bootstrap(stack):
    key = secrets.token_hex(32)
    service(
        stack,
        "org",
        [
            ROOT / "pod-org-host",
            "serve",
            "--listen",
            f"127.0.0.1:{ORG}",
            "--data",
            "/data/org",
            "--org-name",
            "Pod Labs",
        ],
        {"POD_ORG_BOOTSTRAP_TOKEN": key},
        ORG,
    )
    owner = request(
        ORG,
        "",
        "POST",
        "/v1/auth/bootstrap",
        {
            "bootstrap_token": key,
            "display_name": "Owner",
            "email": "owner@example.test",
            "device_name": "lab",
        },
    )["access_token"]
    invite = request(
        ORG,
        owner,
        "POST",
        "/v1/invites",
        {
            "email": "member@example.test",
            "display_name": "Member",
            "role": "member",
            "groups": [],
        },
        201,
    )
    member = request(
        ORG,
        "",
        "POST",
        "/v1/auth/join",
        {"code": invite["code"], "device_name": "lab-member"},
    )["access_token"]
    assert member and owner and member != owner
    assert request(ORG, member, "GET", "/v1/org/artifact-types")["artifact_types"] == []

    def enroll(token, expected_role):
        who = request(ORG, token, "GET", "/v1/me")
        assert who["role"] == expected_role
        start = request(
            ORG,
            "",
            "POST",
            "/v1/auth/device/start",
            {"host_name": who["display_name"], "mode": "personal"},
        )
        approved = request(
            ORG,
            token,
            "POST",
            "/v1/auth/device/approve",
            {"user_code": start["user_code"]},
        )
        account = request(
            ORG,
            "",
            "POST",
            "/v1/auth/device/poll",
            {"device_code": start["device_code"]},
        )
        assert (
            account["status"] == "approved"
            and account["host_id"] == approved["host_id"]
        )
        assert account["user_id"] == who["user_id"]
        bundle = request(ORG, account["host_token"], "GET", "/v1/bundle")
        assert (
            bundle["user_id"] == account["user_id"]
            and bundle["org_id"] == account["org_id"]
        )
        assert bundle["signature"] and account["org_public_key"]
        return account

    publisher = enroll(owner, "org_owner")
    reader = enroll(member, "member")
    assert (
        publisher["host_id"] != reader["host_id"]
        and publisher["user_id"] != reader["user_id"]
    )
    assert publisher["org_public_key"] == reader["org_public_key"]
    record("org_bootstrapped", distinct_members=2, enrolled_hosts=2)
    return publisher, reader


class Host:
    def __init__(self, stack, port, member, name):
        self.token = secrets.token_hex(24)
        self.port = port
        self.url = f"http://127.0.0.1:{port}"
        self.home = Path("/data") / name
        self.home.mkdir()
        work = self.home / "work"
        work.mkdir()
        args = [
            ROOT / "clarp-host",
            "--data",
            self.home / "data",
            "--run",
            self.home / "run",
            "--listen",
            f"127.0.0.1:{port}",
            "--launcher",
            "direct",
            "--accounts",
            "none",
            "--cwd",
            work,
            "--shim",
            ROOT / "clarp-shim",
            "--org",
            f"http://127.0.0.1:{ORG}",
        ]
        self.process = service(
            stack,
            name,
            args,
            {
                "CLARP_HOST_TOKEN": self.token,
                "POD_ORG_TOKEN": member["host_token"],
                "POD_ORG_PUBLIC_KEY": member["org_public_key"],
                "HOME": str(self.home),
            },
            port,
        )
        assert self.api("GET", "/peers") == []
        assert self.api("GET", "/agents/snapshot", status=401, auth=False).get("error")
        assert self.api("GET", "/artifacts")["artifacts"] == []
        assert self.api("GET", "/artifact-types")["org_connected"]
        info = self.api("GET", "/server-info")
        assert "pod_ui_v1" in info["contract"]["features"]
        agent = self.api(
            "POST", "/agents", {"name": name, "backend": "codex", "cwd": str(work)}
        )
        self.session = agent["session"]
        assert self.session and self.session in [
            a["session"] for a in self.api("GET", "/agents/snapshot")["agents"]
        ]
        record("disposable_host", name=name, contract=info["contract"]["host"], peers=0)

    def api(self, method, path, body=None, status=200, auth=True):
        return request(
            self.port, self.token if auth else "", method, path, body, status
        )

    def cli(self, *args, ctl=False):
        tool = ROOT / "pod-ctl" if ctl else "pod-agent-artifacts"
        proc = subprocess.run(
            [tool, *args, "--json"],
            check=False,
            capture_output=True,
            timeout=30,
            env={
                **BASE,
                "CLARP_HOST_ADDR": f"127.0.0.1:{self.port}",
                "CLARP_HOST_TOKEN": self.token,
            },
        )
        if proc.returncode != 0:
            raise RuntimeError(
                f"{args[0]} exit {proc.returncode}: "
                + proc.stdout.decode()[:300]
                + proc.stderr.decode()[:200]
            )
        return json.loads(proc.stdout)

    def events(self, artifact_id, revision=2, removal=False):
        conn = HTTPConnection("127.0.0.1", self.port, timeout=60)
        conn.request(
            "GET",
            "/events",
            headers={
                "Authorization": "Bearer " + self.token,
                "Accept": "text/event-stream",
            },
        )
        response = conn.getresponse()
        assert response.status == 200
        event = threading.Event()
        when = []
        received = {}

        def listen():
            try:
                for line in response:
                    if not line.startswith(b"data:"):
                        continue
                    row = json.loads(line[5:])
                    if (
                        row.get("type") == "artifact_updated"
                        and row.get("artifact_id") == artifact_id
                        and row.get("revision") == revision
                        and (row.get("deleted_at") is not None) == removal
                    ):
                        when.append(time.monotonic_ns())
                        received.update(row)
                        event.set()
                        return
            finally:
                conn.close()

        threading.Thread(target=listen, daemon=True).start()
        return event, when, received


def stream_readings(host, path, second, display):
    """Run back-to-back edits without waiting for the viewer between writes."""
    wait_for(lambda: (OUT / "stream").is_file(), display, "shared canvas")
    rows = [list(row) for row in second["payload"]["data"]["nodes"]]
    rev = second["payload"]["revision"]
    assert rev == 2 and rows[0] == ["Oslo 01", "Ready", "11 ms"]
    event, _, final = host.events(second["artifact_id"], revision=rev + 24)
    started = time.monotonic_ns()
    for latency in range(12, 36):
        rows[0][2] = f"{latency} ms"
        update = host.api(
            "PATCH", path, {"expected_revision": rev, "data": {"nodes": rows}}
        )
        rev += 1
        assert update["changed"] and update["artifact"]["revision"] == rev
    stored = time.monotonic_ns()
    assert event.wait(5) and final["revision"] == rev
    wait_for(lambda: (OUT / "caught-up").is_file(), display, "final Slint reading")
    observed = time.monotonic_ns()
    current = host.api("GET", path)["artifact"]
    assert current["revision"] == rev == 26
    assert current["payload"]["data"]["nodes"] == rows
    return {
        "writes": 24,
        "revision": rev,
        "latency": rows[0][2],
        "patch_series_ms": round((stored - started) / 1_000_000, 2),
        "series_to_viewer_marker_ms": round((observed - started) / 1_000_000, 2),
    }


def verify(stack, owner, member, ui):
    host = Host(stack, 7799, owner, "Lab")
    reader = member["host_token"]
    sample = json.loads((ROOT / "pod-labs-command.json").read_text())
    assert len(sample["data"]["nodes"]) == 24
    assert sum(row[1] == "Ready" for row in sample["data"]["nodes"]) == 17
    assert sample["data"]["nodes"][0] == ["Oslo 01", "Busy", "19 ms"]
    args = (
        "create-ui",
        host.session,
        "Pod Labs Command",
        f"@{ROOT / 'pod-labs-command.json'}",
    )
    assert host.cli(*args, "--validate-only", ctl=True)["valid"]
    assert not host.api("GET", "/artifacts?type=native_ui")["artifacts"]
    created = host.cli(*args)["artifact"]
    artifact_id = created["artifact_id"]
    path = "/artifacts/" + artifact_id
    opened = host.api("GET", path)["artifact"]
    assert opened["payload"]["revision"] == 1 and opened["payload"]["fleeting"]
    assert "CLARP_ACTION" not in json.dumps(opened)
    wire = {"opened": opened["payload"]}
    for mode in ["summary-v1", "flat-v1"]:
        preview = host.api("GET", f"/artifacts?representation={mode}")["artifacts"][0]
        assert preview["preview_only"] and "payload" not in preview
        assert preview["spec"]["blocks"][0]["items"][0]["value"] == "17 / 24"
        assert "CLARP_ACTION" not in json.dumps(preview)
        wire[mode] = preview
    record("opened", artifact_id=artifact_id, revision=1, desktop=ui)
    generator = json.dumps(
        {
            "blocks": [{"type": "list", "items": "{{readings}}"}],
            "data": {"readings": []},
            "command": (
                'printf x >> "$CLARP_DATA_DIR/native-ui-ticks"; '
                'printf \'{"readings":[{"title":"Fresh reading"}]}\''
            ),
            "refresh_interval_sec": 5,
        }
    )
    generated = host.cli("create-ui", host.session, "Generator", generator)["artifact"]
    generator_id = generated["artifact_id"]
    ticks = host.home / "data/native-ui-ticks"
    assert not ticks.exists()
    event, when, received = host.events(artifact_id)
    if ui:
        display = service(
            stack,
            "desktop",
            [ROOT / "clarp-slint", "--check", "native-ui-live", "--out", OUT],
            {
                "CLARP_BASE_URL": host.url,
                "CLARP_TOKEN": host.token,
                "CLARP_HEADLESS_SIZE": "1440x900",
                "CLARP_KEYRING": "off",
                "CLARP_SETTINGS": "off",
                "CLARP_TEST_FOREGROUND": "1",
                "CLARP_AUDIO_OUTPUT": "null",
                "CLARP_LANGUAGE": "en",
                "XDG_RUNTIME_DIR": "/data/run",
                "POD_UI_LAB_ARTIFACT": artifact_id,
                "POD_UI_LAB_GENERATOR": generator_id,
                "POD_UI_LAB_SESSION": host.session,
            },
            None,
        )
        wait_for(lambda: (OUT / "opened").is_file(), display, "Slint canvas opened")
    nodes = sample["data"]["nodes"]
    nodes[0][1:] = ["Ready", "11 ms"]
    assert sum(row[1] == "Ready" for row in nodes) == 18
    sample["data"]["history"][-1]["value"] = 18
    change = {
        "history": sample["data"]["history"],
        "ready": 18,
        "queue": "2 runs",
        "nodes": nodes,
        "headline": "Two runs are waiting for a worker.",
    }
    assert host.cli(
        "update-ui",
        artifact_id,
        json.dumps(change),
        "--expected-revision",
        "1",
        "--validate-only",
    )["valid"]
    assert host.api("GET", path)["artifact"]["payload"]["revision"] == 1
    started = time.monotonic_ns()
    changed = host.cli(
        "update-ui",
        artifact_id,
        json.dumps(change),
        "--expected-revision",
        "1",
        ctl=True,
    )
    assert changed["artifact"]["payload"]["revision"] == 2 and event.wait(5)
    latency = round((when[0] - started) / 1_000_000, 2)
    second = host.api("GET", path)["artifact"]
    assert received["session"] == host.session
    assert received["agent_id"] == opened["agent_id"]
    assert received["artifact_type"] == "native_ui"
    wire.update(event=received, updated=second["payload"])
    assert (
        second["artifact_id"] == artifact_id
        and second["payload"]["data"]["ready"] == 18
    )
    assert (
        second["payload"]["desktop_layout"]["header"]["subtitle"] == change["headline"]
    )
    host.api("PATCH", path, {"data": {"ready": 19}, "expected_revision": 1}, 409)
    host.api("POST", path + "/action", {"action": "forged"}, 409)
    record(
        "sse",
        type="artifact_updated",
        revision=2,
        stale_write=409,
        forged_action=409,
        cli_start_to_event_ms=latency,
    )
    # The window uses its untouched suggestion. The CLI chooses a shorter ID.
    type_id = "pod-labs-command" if ui else "labs-command"
    org_path = f"/v1/org/artifact-types/{type_id}"
    if ui:
        wait_for(
            lambda: host.api("GET", "/artifact-types")["count"] == 1,
            display,
            "canvas promotion",
        )
    else:
        result = host.api(
            "POST",
            path + "/action",
            {"action": "check", "payload": {"scope": "workers"}},
        )
        assert result["message"] == "Worker check complete"
        host.cli(
            "promote-type",
            artifact_id,
            type_id,
            "--name",
            "Pod Labs Command",
            "--expected-revision",
            "2",
        )
    saved = host.cli("list-types", ctl=True)["artifact_types"][0]
    assert saved["type_id"] == type_id and saved["has_action_command"]
    template = json.dumps(saved["spec"])
    assert "data" not in saved["spec"] and "{{headline}}" in template
    assert "{{check_log}}" in template and "Opened the worker pool" not in template
    assert (host.home / f"data/artifact-types/{type_id}.json").is_file()
    data = {
        **sample["data"],
        "ready": 21,
        "queue": "1 run",
        "headline": "New run on a second instance.",
    }
    data["history"][-1]["value"] = 21
    for idx in [3, 7, 11]:
        data["nodes"][idx][1] = "Ready"
    assert sum(row[1] == "Ready" for row in data["nodes"]) == 21
    typed = host.cli(
        "create-ui",
        host.session,
        "New run",
        "--type",
        type_id,
        "--data",
        json.dumps(data),
    )["artifact"]
    assert (
        typed["artifact_id"] != artifact_id and typed["payload"]["data"]["ready"] == 21
    )
    assert host.api("GET", path)["artifact"]["payload"]["data"]["ready"] == 18
    assert typed["payload"]["has_action_command"]
    assert typed["payload"]["source"] == "local"
    assert typed["payload"]["portable_digest"] == saved["portable_digest"]
    assert host.api("GET", "/artifact-types?capabilities=1")["can_publish"]
    host.api(
        "POST", f"/artifact-types/{type_id}/share", {"expected_digest": "stale"}, 409
    )
    preview = host.cli("share-type", type_id, "--validate-only", ctl=True)
    assert preview["valid"] and preview["spec"] == saved["spec"]
    assert preview["portable_digest"] == saved["portable_digest"]
    assert not request(ORG, reader, "GET", "/v1/org/artifact-types")["artifact_types"]
    record(
        "promoted_and_reused",
        type_id=type_id,
        first=18,
        second=21,
        stale_share=409,
    )
    race_start = 2
    if ui:
        (OUT / "instantiated").touch()
        readings = stream_readings(host, path, second, display)
        assert display.wait(timeout=60) == 0
        checks = (OUT / "desktop.log").read_text().splitlines()
        assert "E2E_PASS" in checks and not any(
            line.startswith(("FAIL", "E2E_FAIL")) for line in checks
        )
        race_start = readings["revision"]
        record("live_readings", **readings)
        # The real Slint timer ran exactly once while the generator was
        # open. A second interval elapsed with the window still running.
        assert ticks.read_text() == "x"
    else:
        assert host.cli(
            "share-type",
            type_id,
            "--expected-digest",
            preview["portable_digest"],
            ctl=True,
        )["verified"]
    shared = request(ORG, reader, "GET", org_path)
    assert shared["spec"] == saved["spec"] and "action_command" not in shared["spec"]
    request(ORG, reader, "PUT", org_path, shared["spec"], 403)
    request(ORG, reader, "DELETE", org_path, status=403)
    peer = Host(stack, 7800, member, "Peer")
    assert peer.cli("list-types", "--org")["count"] == 1
    remote = peer.cli(
        "create-ui",
        peer.session,
        "Shared",
        "--type",
        type_id,
        "--org",
        "--data",
        json.dumps(data),
    )["artifact"]
    assert remote["payload"]["spec"] == typed["payload"]["spec"]
    assert not remote["payload"]["has_action_command"]
    assert (
        remote["payload"]["source"] == "org"
        and "portable_digest" not in remote["payload"]
    )
    assert not peer.api("GET", "/artifact-types?capabilities=1")["can_publish"]
    wire.update(local=typed["payload"], org=remote["payload"], catalog=shared["spec"])
    removed, _, notice = peer.events(remote["artifact_id"], revision=1, removal=True)
    remote_path = "/artifacts/" + remote["artifact_id"]
    peer.api(
        "POST",
        remote_path + "/discard",
        {"expected_updated_at": remote["updated_at"]},
    )
    assert removed.wait(5) and notice["deleted_at"] > 0
    peer.api("GET", remote_path, status=404)
    wire["discard"] = notice
    record("discard", revision=notice["revision"], detail=404)
    # Export only synthetic, public representations. Enrollment responses,
    # configuration, credentials and the source programs stay in the fixture.
    encoded = json.dumps(wire, ensure_ascii=False)
    for secret in [
        host.token,
        peer.token,
        owner["host_token"],
        reader,
        sample["action_command"],
        "CLARP_ACTION",
    ]:
        assert secret not in encoded
    (OUT / "wire.json").write_text(encoded)
    record(
        "org_second_member",
        type_id=shared["type_id"],
        local_programs=False,
        member_write=403,
        same_layout=True,
        separate_host=True,
    )
    body = {"data": {"ready": 20}, "expected_revision": race_start}

    def patch(_):
        c = HTTPConnection("127.0.0.1", host.port, timeout=10)
        try:
            c.request(
                "PATCH",
                path,
                json.dumps(body),
                {
                    "Authorization": "Bearer " + host.token,
                    "Content-Type": "application/json",
                },
            )
            return c.getresponse().status
        finally:
            c.close()

    with ThreadPoolExecutor(max_workers=8) as pool:
        results = sorted(pool.map(patch, range(8)))
    assert results == [200] + [409] * 7
    assert host.api("GET", path)["artifact"]["revision"] == race_start + 1
    record("concurrent_writers", accepted=1, conflicts=7, revision=race_start + 1)
    current = "/artifacts/" + generator_id
    if not ui:
        assert not ticks.exists()
        assert host.api("POST", current + "/refresh", {})["changed"]
    value = host.api("GET", current)["artifact"]
    assert value["revision"] == 2 and ticks.read_text() == "x"
    assert value["payload"]["spec"]["blocks"][0]["items"][0]["title"] == "Fresh reading"
    assert host.api("POST", current + "/refresh", {})["changed"] is False
    assert ticks.read_text() == "xx"
    assert host.api("GET", current)["artifact"]["revision"] == value["revision"] == 2
    record(
        "generator",
        revision=value["revision"],
        unchanged_deduplicated=True,
        viewer_interval_sec=5 if ui else None,
        calls_after_close=0 if ui else None,
    )
    # More than one complete 4 MiB catalog response. The second member
    # follows the Org cursor through its own Host and both CLI layers.
    ids = [type_id]
    for index in range(35):
        key = f"reading-{index:02}"
        definition = {
            "schema": "pod_ui_v1",
            "name": "Reading",
            "type_id": key,
            "spec": {"blocks": [{"type": "code", "body": "b" * (120 * 1024)}]},
        }
        reply = request(
            ORG, owner["host_token"], "PUT", f"/v1/org/artifact-types/{key}", definition
        )
        assert reply["type_id"] == key
        ids.append(key)
    before = request(ORG, reader, "GET", "/v1/org/artifact-types")
    assert before["next_after"] == before["artifact_types"][-1]["type_id"]
    discovered = peer.cli("list-types", "--org", ctl=True)
    assert [row["type_id"] for row in discovered["artifact_types"]] == ids
    assert not discovered["incompatible"]
    record(
        "paged_catalog",
        discovered=discovered["count"],
        first_page=len(before["artifact_types"]),
        code_bytes=35 * 120 * 1024,
    )


def main():
    if len(sys.argv) >= 2 and sys.argv[1] == "validate":
        sys.path.insert(0, str(Path(__file__).resolve().parent))
        import native_ui_validate

        raise SystemExit(native_ui_validate.run_cli(sys.argv[2:]))
    if not __debug__:
        raise RuntimeError("fixture checks require Python assertions")
    assert Path("/.dockerenv").exists() and os.getuid() != 0
    assert {p.name for p in Path("/sys/class/net").iterdir()} == {"lo"}
    assert (
        not any(Path("/data").iterdir())
        and ROOT.is_dir()
        and not os.access(ROOT, os.W_OK)
    )
    os.umask(0o077)
    for folder in [HOME, OUT, Path("/data/run"), Path("/data/bin")]:
        folder.mkdir()
    tool = Path("/data/bin/pod-agent-artifacts")
    tool.write_text(
        '#!/bin/sh\nexec /opt/pod/clarp-host tool pod-agent-artifacts "$@"\n'
    )
    tool.chmod(0o700)
    with ExitStack() as stack:
        owner, member = bootstrap(stack)
        verify(stack, owner, member, (ROOT / "clarp-slint").is_file())
        record("passed")


if __name__ == "__main__":
    main()

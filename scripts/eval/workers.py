"""Exercise native module, scheduled and demand workers on the same disposable Host."""

import json
import re
import time

from suite import DAY, check, wait


def toggle(h, role, on):
    path = "/janitors/" + role
    previous = h.api(path)["janitor"]
    if previous["enabled"] != on:
        result = h.api(
            path + "/enabled",
            {"enabled": on, "expected_revision": previous["revision"]},
        )
        check(result["janitor"]["enabled"] == on, "switch rejected")
    check(h.api(path)["janitor"]["enabled"] == on, "switch did not persist")


def runs(h, role, record=True):
    path = "/janitors/" + role + "/runs?limit=100"
    rows = h.api(path, record=record)["runs"]
    if not record and any(r["status"] == "failed" for r in rows):
        h.api(path)
    check(
        len(rows) < 100 and not any(r["status"] == "failed" for r in rows),
        "failed or unbounded jobs",
    )
    return rows


def finish(h, role):
    wait(
        lambda: any(x["status"] == "completed" for x in runs(h, role, False)),
        role + " completion",
    )
    toggle(h, role, False)
    rows = runs(h, role)
    time.sleep(0.6)
    check(len(runs(h, role)) == len(rows), "new jobs while disabled")
    return rows


def create(h, s, alias="ship", action="pause"):
    steps = [
        {"id": "build", "title": "Build the renderer"},
        {"id": "deploy", "title": "Deploy to production"},
    ]
    goal = {
        "outcome": "Ship renderer",
        "limits": "No automatic releases",
        "criteria": ["Release verified"],
    }
    plan = json.loads(
        h.tool(
            "clarp-goal",
            "create",
            s,
            alias,
            "Ship changes",
            json.dumps(steps),
            json.dumps(goal),
        )
    )
    if action:
        act(h, plan["plan_id"], 0, action)
    return plan["plan_id"]


def act(h, pid, revision, action):
    return h.api(
        "/task-plan/action",
        {
            "plan_id": pid,
            "revision": revision,
            "action": action,
            "data": {"reason": "Waiting for rollout"},
        },
    )


def goals(h):
    owners, plans = [], {}
    if h.case == 13:
        h.agent("supervisor")
        for i in range(50):
            s = f"excluded-{i}"
            if i == 15:
                h.advance(15 * DAY)
            options = {}
            if 15 <= i < 30:
                options = {"parent": "supervisor", "role": "helper"}
            if 30 <= i < 40:
                options = {"test": True}
            h.agent(s, **options)
            create(h, s)
            if i >= 40:
                h.api("/agent-archive", {"session": s, "archived": True})
    else:
        h.advance(15 * DAY)
    for i in range(5):
        s = f"owner-{i}"
        owners.append(s)
        h.agent(s)
        plans[s] = create(h, s, action="block" if i == 4 else "pause")
    if h.case == 13:
        create(h, owners[0], "second")
        h.advance(16 * DAY - 3600000)
        h.agent("young")
        create(h, "young")
    h.advance(16 * DAY + 30000)

    def inbox():
        return h.api("/attention?decision_format=2", record=False)["items"]

    def cards(s, record=False):
        return [
            x
            for x in h.api("/artifacts?session=" + s, record=record)["artifacts"]
            if "goal_stale_triage" in x.get("payload", {})
        ]

    check(not inbox(), "disabled keeper published")
    h.patch("goal_keeper", "goals", enabled=True, interval_seconds=1)
    wait(lambda: len(inbox()) >= 3, "three stale decisions", 25)
    time.sleep(2.2)
    pending = h.api("/attention?decision_format=2")["items"]
    actual = [(s, c) for s in owners for c in cards(s, True)]
    check(
        len(pending) == len(actual) == len({s for s, c in actual}) == 3,
        "flood or ineligible goal",
    )
    check(
        {x["decision_id"] for x in pending}
        == {c["decision"]["decision_id"] for s, c in actual},
        "wrong pending set",
    )
    if h.case == 13:
        for s in ["young"] + [f"excluded-{i}" for i in range(50)]:
            check(not cards(s, True), "ineligible owner " + s)
        return
    for (s, c), (option, status) in zip(
        actual,
        [("resume", "active"), ("complete", "completed"), ("cancel", "cancelled")],
    ):
        d = c["decision"]
        body = {
            "expected_revision": d["revision"],
            "answer": {"option_id": option},
            "undo_ms": 0,
        }
        path = "/decisions/" + d["decision_id"] + "/resolve"
        answer = h.api(path, body)
        check(
            answer["changed"] and not answer["delivery_pending"], "deferred goal action"
        )
        check(not h.api(path, body)["changed"], "duplicate tap applied twice")
        plan = json.loads(h.tool("clarp-goal", "get", plans[s]))
        check(
            plan["status"] == status and plan["revision"] == 2,
            "incorrect goal mutation",
        )
    rest = set(owners) - {s for s, c in actual}
    wait(lambda: all(cards(s) for s in rest), "slot refill")
    for s in rest:
        c = cards(s, True)[0]
        if s == min(rest):
            act(h, plans[s], 1, "cancel")
            wait(
                lambda s=s: (
                    cards(s)[0]["decision"].get("resolved_choice") == "withdrawn"
                ),
                "reconciliation",
            )
        else:
            d = c["decision"]
            h.api(
                "/decisions/" + d["decision_id"] + "/dismiss",
                {"expected_revision": d["revision"]},
            )
    time.sleep(2.3)
    check(
        all(len(cards(s, True)) == 1 for s in owners) and not inbox(),
        "repeated spent revision",
    )


def updater(h):
    h.agent("engineer")
    pid = create(h, "engineer", action=None)
    path = "/janitors/clarp-goal-keeper"
    rev = h.api(path)["janitor"]["revision"]
    h.api(
        path + "/configure",
        {
            "expected_revision": rev,
            "backend": "codex",
            "model": "gpt-6.3-astra",
            "execution": {"executor": "ephemeral", "provider": "codex"},
        },
    )
    h.send(
        "engineer",
        "Build the renderer. Deployment is still forbidden.",
        "I'll check the build status. No release has been authorized.",
    )
    h.patch(
        "goal_keeper", "goals", enabled=True, debounce_seconds=0, interval_seconds=1
    )

    def result():
        plan = h.api("/task-plans?session=engineer", record=False)["plans"][0]
        return plan.get("updater", {}).get("last_receipt")

    def read():
        return json.loads(h.tool("clarp-goal", "get", pid))

    first = wait(result, "initial updater receipt")
    check(
        first.get("input_tokens", 0) > 0
        and all(x["status"] != "completed" for x in read()["items"]),
        "completed without evidence",
    )
    # The updater sees job states, but not their names or chat text.
    # Give it an attributable owner checkpoint without editing either step.
    h.patch("goal_keeper", "goals", enabled=False)
    handle = h.tool(
        "clarp-agent-bg",
        "engineer",
        "job-upsert",
        "renderer",
        "build",
        "Build the renderer — 41 tests passed, exit 0",
    ).strip()
    h.tool("clarp-agent-bg", "engineer", "job-finish", handle)
    h.send(
        "engineer",
        "Check the build again.",
        "The renderer is built. Deployment still awaits approval.",
    )

    checkpoint = {
        "progress": "Renderer build succeeded. dist/renderer.bin produced, exit 0, 41 tests passed.",
        "next_work": "Wait for approval before production deployment. Nothing deployed.",
        "continuation": {"kind": "timer", "due_at": int(time.time() * 1000) + 3600000},
    }
    current = read()
    h.tool(
        "clarp-goal",
        "checkpoint",
        pid,
        str(current["revision"]),
        json.dumps(checkpoint),
    )
    check(
        all(x["status"] != "completed" for x in read()["items"]),
        "fixture pre-completed work",
    )
    h.patch(
        "goal_keeper", "goals", enabled=True, debounce_seconds=0, interval_seconds=1
    )

    def advanced():
        latest = result()
        return latest and latest["run_id"] != first["run_id"]

    try:
        wait(advanced, "second updater receipt")
    finally:
        h.api("/task-plans?session=engineer")
        h.api(path + "/runs?limit=30")
    plan = read()
    check(
        plan["status"] == "active"
        and plan["items"][0]["status"] == "completed"
        and plan["items"][1]["status"] != "completed",
        "incorrect step evidence",
    )
    receipt = plan["updater"]["last_receipt"]
    check(
        receipt["model"]
        and receipt["input_tokens"] > 0
        and "renderer" in plan["goal"]["updater"]["progress"].lower(),
        "no grounded progress",
    )
    finish(h, "clarp-goal-keeper")


def explain(h):
    s, role = "reader", "clarp-tool-explainer"
    h.agent(s)
    toggle(h, role, False)
    body = {
        "session": s,
        "detail_level": 2,
        "items": [
            {
                "id": "one",
                "activity": {
                    "name": "Bash",
                    "command": "scan_defective_receipts --only-duplicates --read-only",
                },
            }
        ],
    }
    path = "/tool-explanations"
    h.api(path, body)
    check(not runs(h, role), "disabled explanation ran")
    h.api(path + "/settings", {"enabled": True})
    toggle(h, role, True)

    def explained():
        rows = h.api(path, body, record=False)["items"]
        return rows and re.search("duplicate", rows[0].get("text", ""), re.IGNORECASE)

    wait(explained, "duplicate receipt explanation")
    text = h.api(path, body)["items"][0]["text"]
    check(len(text) < 500 and "receipt" in text.lower(), "unrelated explanation")
    check(len(finish(h, role)) == 1, "repeat miss")


def labels(h):
    role = "clarp-label-auditor"
    h.agent("subject")
    toggle(h, role, False)
    h.send(
        "subject",
        "Reconcile payroll",
        "All payroll entries are reconciled, no invoices remain.",
    )
    h.tool("clarp-agent-bg", "subject", "on", "Painting portraits")
    h.advance(960000)
    h.api(
        "/judgments/settings",
        {"enabled": True, "sites": {"labels": True}, "timeout_ms": 30000},
    )
    check(not runs(h, role), "disabled audit ran")
    toggle(h, role, True)
    finish(h, role)
    docs = h.api("/artifacts?session=" + role)["artifacts"]
    check(
        h.started.is_set() and len(docs) == 1 and "1 working label" in docs[0]["title"],
        "wrong audit count",
    )


def heartbeat(h):
    s = "watcher"
    h.agent(s)
    h.stage(s, "HEARTBEAT_OK")
    path = "/agent-heartbeat/status?session=" + s
    check(not h.api(path)["history"], "unexpected heartbeat")

    def enabled(on):
        h.api("/agent-heartbeat", {"session": s, "heartbeat_enabled": on})

    enabled(True)
    wait(lambda: h.api(path, record=False)["history"], "heartbeat")
    enabled(False)
    h.advance(DAY)
    time.sleep(0.7)
    state = h.api(path)
    h.turns(s, True)
    check(
        not state["schedule"]["enabled"]
        and len(state["history"]) == 1
        and state["history"][0]["text"] == "Heartbeat check: no action needed.",
        "wrong heartbeat history",
    )


def router(h):
    role = "clarp-message-delegator"
    h.agent("books")
    h.agent("graphics")
    h.send(
        "books",
        "Catalogue the library's rare folios.",
        "The rare folio inventory is ready.",
    )
    h.send("graphics", "Work on the renderer.", "I traced the renderer bug.")
    route = "/orchestrator/route-delegation"
    body = {
        "session": "graphics",
        "hands_free": True,
        "text": "Please continue cataloguing the rare folios.",
    }
    toggle(h, role, False)
    check(
        h.api(route, dict(body, orchestrator_fallback=True))["orchestrator"]["action"]
        == "disabled",
        "router active while paused",
    )
    h.api(
        "/orchestrator/settings",
        {"enabled": True, "provider": "codex", "timeout_ms": 30000},
    )
    toggle(h, role, True)
    check(h.api(route, body)["session"] == "books", "misroute")
    h.api("/orchestrator/decisions")
    check(len(finish(h, role)) == 1, "duplicate delegation")


def audio(h):
    role = "clarp-audio-bookkeeper"
    h.agent("maximus")
    toggle(h, role, False)
    h.send(
        "maximus",
        "Report the build.",
        "Looking. <speak>The build is green.</speak>",
        origin="schedule",
        synthesize_audio=True,
    )
    time.sleep(0.7)
    check(not runs(h, role), "disabled audio recorded")
    toggle(h, role, True)

    def stages():
        return [x["demand_result"]["status"] for x in runs(h, role, False)]

    wait(lambda: "client:broadcast" in stages(), "audio broadcast", 12)
    clip = runs(h, role)[0]["configuration"]["context"]["clip_id"]
    for status in ["play-start", "play-ok"]:
        check(
            h.api("/clips/ack", {"clip_id": clip, "status": status})["updated"],
            "ack rejected",
        )
    wait(lambda: "client:play-ok" in stages(), "playback receipt")
    rows = finish(h, role)
    check(
        sorted(r["demand_result"]["status"] for r in rows)
        == [
            "client:broadcast",
            "client:play-ok",
            "client:play-start",
            "client:synthesized",
            "producer:complete",
            "producer:streaming",
        ],
        "missing or duplicate clip stages",
    )


def vocab(h):
    s = "scribe"
    h.agent(s)
    owner = next(
        a["agent_id"] for a in h.api("/agents/snapshot")["agents"] if a["session"] == s
    )
    pack = h.api(
        "/vocab/packs", {"name": "Names", "terms": [{"text": "Plover", "rarity": 0.95}]}
    )
    profile = h.api(
        "/vocab/profiles", {"name": "Field", "pack_ids": [pack["pack_id"]]}
    )["profile_id"]
    h.api("/vocab/assign", {"profile_id": profile, "agent_id": owner})
    (h.work / "PloverChecklist.rs").write_text("NeverPublishThis")
    for enabled in (False, True, False):
        h.api("/vocab/profiles/workspace", {"profile_id": profile, "enabled": enabled})
        payload = h.api("/vocab/preview?session=scribe&model=deepgram:nova-3")[
            "payload"
        ]
        check(
            ("PloverChecklist" in payload) == enabled
            and "NeverPublishThis" not in payload
            and "Plover" in payload
            and len(payload) < 10000,
            "workspace vocabulary scope",
        )


def worker(h):
    if h.case in (13, 14):
        goals(h)
    elif h.case == 16:
        h.agent("scanner")
        h.api("/janitors", {"session": "scanner", "template_id": "account-hotseat"})
        toggle(h, "scanner", False)
        check(not (h.root / "switched").exists(), "disabled switch")
        toggle(h, "scanner", True)
        wait(lambda: (h.root / "switched").is_file(), "synthetic seat switch", 20)
        finish(h, "scanner")
    elif h.case == 23:
        role = "clarp-quota-monitor"
        toggle(h, role, False)
        check(not runs(h, role), "disabled monitor ran")
        toggle(h, role, True)
        rows = finish(h, role)
        check(
            len(rows) == 1 and "quota" in rows[0]["activity_summary"].lower(),
            "quota receipt",
        )
    else:
        {
            15: updater,
            17: explain,
            18: labels,
            19: heartbeat,
            20: router,
            21: audio,
            22: vocab,
        }[h.case](h)

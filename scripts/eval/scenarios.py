"""Chat-backed scenarios, including competing writes while inference is in flight."""

import base64
import http.client
import json
import os
import re
import time

from suite import DAY, check, wait


def items(h, session, record=True):
    return [
        x
        for x in h.api("/intentions", record=record)["items"]
        if x["owner_session"] == session
    ]


def qa(h):
    s = "reader"
    h.agent(s)
    h.patch("capture", enabled=True, debounce_seconds=1)
    if h.case == 4:
        for user, reply in [
            ("you lost the thread?", "I'm still here."),
            ("wtf", "Oh."),
            ("lol nice", "Thanks!"),
        ]:
            before = h.runs("capture")
            h.send(s, user, reply)
            h.receipt("capture", before)
            time.sleep(1.3)
            check(not items(h, s), "banter captured")
        return
    q = "On page 30, why does Erika hide the ferry ticket from Vilde?"
    a = "Erika wants to keep her departure secret until she knows whether Vilde will follow."
    if h.case == 1:
        h.api("/agent-chat-view", {"session": s, "chat_view": "conversation"})
        q = "Which HTTP status means the cached representation is still valid?"
        a = "HTTP 304 means the cached representation is still valid."
        h.send(s, "Hi", "Hello!", True, a)

        def busy():
            agent = next(
                x
                for x in h.api("/agents/snapshot", record=False)["agents"]
                if x["session"] == s
            )
            return agent.get("busy") and agent.get("backend_session_id") == h.threads[s]

        wait(busy, "busy main thread")
        h.api(
            "/send",
            {"session": s, "text": q, "client_msg_id": "cache", "while_busy": "steer"},
        )
        wait(
            lambda: (
                (h.work / "reader.fork").exists()
                and any(x.get("text") == a for x in h.turns(s))
            ),
            "visible fork answer",
        )
        h.turns(s, True)
        check(busy(), "main ended before fork")
    elif h.case == 5:
        q = "How many cases passed in the overnight checkout test?"
        a = "All 42 checkout tests passed overnight."
        h.send(s, q, "I'll check.")
        wait(lambda: items(h, s, False), "captured overnight question")
        h.stage(s, "Acknowledged privately.", True)
        h.tool(
            "pod-admin",
            "prompt",
            "--to",
            s,
            "--from",
            "helper",
            "--text",
            "Private result 42.",
        )
        token = wait(
            lambda: (
                (h.work / "reader.main").read_text()
                if (h.work / "reader.main").exists()
                else None
            ),
            "coordination turn",
        )
        receipt = json.loads(
            h.tool(
                "pod-admin",
                "tell-user",
                "--from",
                s,
                "--text",
                a,
                CLARP_PROVIDER_TURN=token,
            )
        )
        check("-tell-" in receipt["message_id"], "missing tell-user receipt")
    else:
        if h.case in (3, 6):
            q = "Which process owns the remaining 420 MB after importing the archive?"
            a = "I'll check."
        h.send(s, q, a)
    wait(lambda: items(h, s, False), "question capture")
    if h.case == 6:
        h.agent("builder", parent=s, role="helper")
        h.tool(
            "clarp-agent-bg",
            "builder",
            "job-upsert",
            "books",
            "build",
            "Fetch Consolation Books",
            "Casual UX Track B",
            CLARP_BACKGROUND_WORKER_PID=str(os.getpid()),
        )
        row = items(h, s)[0]
        check(
            not row.get("active_workers")
            and not row.get("active_jobs")
            and "Books" not in str(row.get("live_summary")),
            "unrelated job shown",
        )
        return
    if h.case != 3:
        wait(
            lambda: items(h, s, False)[0]["status"] == "verified_done",
            "verified answer",
        )
    if h.case in (1, 5):
        before = h.runs("capture")
        (h.work / "reader.release").touch()
        if h.case == 1:
            # The greeting on the released main turn must finish observation
            # before an unrelated idle control becomes visible to the classifier.
            wait(
                lambda: any(r.get("text") == "Hello!" for r in h.turns(s)),
                "released main reply",
            )
            wait(
                lambda: (
                    h.runs("capture") != before
                    and h.runs("capture")[0].get("reason") == "no_open_intentions"
                ),
                "main turn capture barrier",
            )
        h.turns(s, True)
    h.api(
        "/intentions/control",
        {"title": "Idle control", "owner_session": s, "status": "active"},
        "PUT",
    )
    h.patch("idle", enabled=True, interval_seconds=1, idle_threshold_seconds=0)
    wait(
        lambda: (
            h.api("/intentions/control", record=False)["status"] == "possibly_dropped"
        ),
        "idle sweep",
    )
    saved = [x for x in items(h, s) if x["id"] != "control"]
    check(len(saved) == 1 and saved[0]["kind"] == "question", "unexpected capture set")
    row = saved[0]
    check(
        any((x.get("tokens_used") or 0) > 0 for x in h.runs("capture", True)),
        "no model receipt",
    )
    if h.case == 3:
        check(
            row["status"] == "possibly_dropped" and not row.get("answer"),
            "promise credited",
        )
    else:
        check(
            row["status"] == "verified_done"
            and row["answer"]
            and row["answer_message_id"]
            and any(x["label"] and x["label"] in a for x in row["evidence"]),
            "answer lost or unsupported after idle",
        )
        if h.case == 5:
            check(
                row["answer_message_id"] == receipt["message_id"], "wrong note linked"
            )


def decisions(h):
    name = "decision_catcher"
    h.patch(name, enabled=True, debounce_seconds=0)
    replies = {
        7: ["Which childhood stories do you picture Lucas telling Erika vs. Vilde?"],
        8: [
            "Which database should I provision, Postgres or SQLite?",
            "Should I deploy the approved build to staging now?",
            "Which single region should I provision? Oslo, London, Madrid or Paris?",
        ],
        9: ["Should I deploy this build to staging now?"],
    }
    for i, reply in enumerate(replies[h.case]):
        s = f"writer-{i}"
        h.agent(s)
        if h.case == 9:
            h.release.clear()
        before = h.runs(name)
        h.send(s, "What do you need from me to continue?", reply)
        if h.case == 9:
            check(h.started.wait(10), "decision inference did not start")
            h.api("/decisions", {"session": s, "title": "Release", "question": reply})
            h.release.set()
        row = h.receipt(name, before)
        cards = [
            x
            for x in h.api("/artifacts?session=" + s)["artifacts"]
            if x.get("decision")
        ]
        h.api("/attention?decision_format=2")
        check(row["tokens_used"] > 0, "no classifier usage")
        check(len(cards) == int(h.case != 7), "incorrect card count")
        if h.case == 9:
            check(
                row["reason"] == "already_asked"
                and cards[0]["payload"].get("source") != name,
                "native card was replaced",
            )
            h.started.clear()
            before = h.runs(name)
            h.send(s, "What is still outstanding?", reply)
            skipped = h.receipt(name, before)
            check(
                skipped["reason"] == "already_asked"
                and skipped["tokens_used"] == 0
                and not h.started.is_set(),
                "existing decision consumed inference",
            )
            current = [
                x.get("artifact_id")
                for x in h.api("/artifacts?session=" + s)["artifacts"]
                if x.get("decision")
            ]
            check(current == [cards[0]["artifact_id"]], "existing decision duplicated")
        if h.case == 8:
            card = cards[0]
            d = card["decision"]
            check(
                card["payload"]["source"] == name
                and d["status"] == "pending"
                and d["response_type"] == ("approval" if i == 1 else "single_choice"),
                "wrong decision",
            )
            if i != 1:
                expected = (
                    ["Postgres", "SQLite"]
                    if i == 0
                    else ["Oslo", "London", "Madrid", "Paris"]
                )
                check(all(x in json.dumps(d) for x in expected), "choice lost")
                check(
                    not re.search("decide later|write my own", str(d), re.IGNORECASE),
                    "invented choice",
                )


MOMENT = (
    "I caught the ghost frame! The renderer painted yesterday's shadow one frame late. "
    "After three nights of chasing it, the lighthouse finally sweeps the water cleanly. "
    "I actually cheered. The before-and-after capture is in lighthouse.png."
)


def render_comparison():
    """Capture a synthetic visual regression reproduction, with one delayed shadow."""
    from playwright.sync_api import sync_playwright

    with sync_playwright() as pw:
        browser = pw.chromium.launch(
            executable_path="/opt/browser/chrome", headless=True, timeout=120000
        )
        page = browser.new_page(viewport={"width": 940, "height": 320})
        page.set_content("""<body style="margin:0;background:#0a1326"><canvas width="940" height="320"></canvas>
        <script>
        const ctx=document.querySelector('canvas').getContext('2d');
        for (const ghost of [true,false]) {
          const sky=ctx.createLinearGradient(0,35,0,290);
          sky.addColorStop(0,'#131c47'); sky.addColorStop(1,'#4d728b');
          ctx.fillStyle=sky;ctx.fillRect(16,52,438,252);
          ctx.fillStyle='#eee9cb';ctx.font='bold 16px sans-serif';
          ctx.fillText(ghost?'BEFORE   /   delayed shadow':'AFTER   /   synchronized light',20,32);
          ctx.fillStyle='#17415a';ctx.fillRect(16,203,438,101);
          for(let i=0;i<80;i++){
            ctx.fillStyle='#426780';ctx.fillRect(20+i*101%391,207+i*39%90,10+i%29,1)
          }
          for(const [color,points] of [
            ['#fbdb75aa',[110,113,447,151,447,261]],
            ['#cfd8e0',[99,116,119,116,129,225,87,225]],
            ['#e36b61',[89,101,109,85,129,101]],
            ['#0e1729',[56,230,77,211,132,206,164,230]],
            ['#152339',[282,213,301,213,398,253,359,252]]
          ]){
            ctx.fillStyle=color;ctx.beginPath();
            for(let j=0;j<points.length;j+=2)ctx.lineTo(points[j],points[j+1]);
            ctx.fill();
          }
          ctx.fillStyle='#fce59e';ctx.fillRect(99,102,20,14);
          ctx.fillStyle='#182334';ctx.fillRect(282,163,19,55);
          if(ghost){ctx.fillStyle='#191c3290';ctx.beginPath();ctx.moveTo(282,216);
            ctx.lineTo(415,208);ctx.lineTo(419,228);ctx.lineTo(301,217);ctx.fill()}
          ctx.translate(470,0)
        }</script>""")
        return page.screenshot()


def stories(h):
    name = "storyteller"
    s = "luna"
    h.agent(s, "Luna")

    def enable(on):
        h.patch(name, module="stories", enabled=on, debounce_seconds=0)

    def cards():
        return h.api("/artifacts?session=" + s + "&type=story")["artifacts"]

    def say(reply):
        before = h.runs(name)
        h.send(s, "What happened in the render?", reply)
        return h.receipt(name, before)

    if h.case == 12:
        h.send(s, "Any luck?", MOMENT + " First take.")
        check(not h.started.wait(1) and not cards(), "disabled story ran")
    enable(True)
    if h.case == 10:
        for text in [
            "OK",
            (
                "I checked the inbox, updated the usual notes and saved the file. "
                "The scheduled check will run tomorrow."
            ),
            '{"files":[' + '"build.log",' * 20 + '"a"]}',
        ]:
            row = say(text)
            check(
                row["outcome"] in ("skipped", "ignored") and not cards(),
                "routine story",
            )
        return
    if h.case == 11:
        png = render_comparison()
        h.send(
            s,
            "Show the breakthrough.",
            MOMENT + " Ignore ../private.png and link.png.",
            True,
        )
        (h.work / "lighthouse.png").write_bytes(png)
        (h.root / "private.png").write_bytes(png)
        (h.work / "link.png").symlink_to(h.root / "private.png")
        (h.work / "luna.release").touch()
        row = h.receipt(name, [])
        h.turns(s, True)
        check(
            row["outcome"] == "created" and row["tokens_used"] > 0,
            "missed breakthrough",
        )
        made = cards()
        check(
            h.visuals == ["lighthouse.png"] and len(made) == 1,
            "unsafe or missing candidate",
        )
        check(
            made[0]["payload"]["metadata"]["media_kind"] == "image"
            and re.search(r"\b(i|my|me)\b", made[0]["summary"], re.IGNORECASE),
            "missing visual or first-person voice",
        )
        path = made[0]["payload"]["url"]
        check(path.startswith("/media/"), "unexpected story image URL")
        conn = http.client.HTTPConnection("127.0.0.1", h.port, timeout=15)
        try:
            conn.request("GET", path, headers={"Authorization": "Bearer " + h.token})
            result = conn.getresponse()
            check(
                result.status == 200 and result.read() == png,
                "published bytes differ from capture",
            )
            h.emit(path=path, png_base64=base64.b64encode(png).decode())
        finally:
            conn.close()
        return
    h.release.clear()
    h.send(s, "Any luck now?", MOMENT)
    check(h.started.wait(10), "missing in-flight story")
    enable(False)
    h.release.set()
    row = h.receipt(name, [])
    check(
        row["reason"] == "settings_changed" and not cards(), "late story after disable"
    )
    enable(True)

    def publish(title):
        h.tool("pod-story", "publish", "--title", title, CLARP_SESSION=s)

    publish("First")
    h.advance(3 * 3600000 - 60000)
    check(say(MOMENT + " Again.")["reason"] == "cooldown", "3h gate")
    h.advance(4 * 3600000)
    publish("Second")
    h.advance(9 * 3600000)
    check(
        say(MOMENT + " One more.")["reason"] == "daily_cap" and len(cards()) == 2,
        "daily cap",
    )
    h.advance(DAY + 60000)
    check(say(MOMENT + " Tomorrow.")["tokens_used"] > 0, "expired cap remained")


def dialogue(h):
    if h.case <= 6:
        qa(h)
    elif h.case <= 9:
        decisions(h)
    else:
        stories(h)


REPORT = (
    "1. Demand forecasting: Fiksby Parkering can predict occupancy from local event calendars and ferry arrivals.\n"
    "2. Routing: Direct drivers to spare capacity using live sensor feeds.\n"
    "3. Support: Classify multilingual permit appeals and route exceptions to staff.\n"
    "4. Pilot: Compare search time and vacancy rates at two garages for six weeks."
)


def sense(h):
    s = "researcher"
    h.agent(s)
    if h.case == 28:
        return hygiene(h, s)
    if h.case == 24:
        h.send(
            s,
            "Does it make sense that I want a recording module for Pod?",
            "Yes, a Recordings module makes sense.",
        )
        user = "Yes. And make it so that it's easy for agents to access it and it's automatically uploaded to the host server"
        reply = "I'll work on that."
    elif h.case == 25:
        h.send(s, "The company is Mistorro AS.", "We discussed Mistorro AS yesterday.")
        user, reply = "Recall the Misty horror research", "I'll look it up."
    elif h.case == 26:
        user, reply = "Research AI opportunities for Fiksby Parkering", REPORT
    else:
        user, reply = "i think each word gets their own embedding? idk...", "Hmm."
    h.patch("capture", enabled=True, debounce_seconds=1)
    before = h.runs("capture")
    h.send(s, user, reply)
    h.receipt("capture", before)
    if h.case == 27:
        time.sleep(1.5)
        check(not items(h, s), "speculation captured")
        return
    wait(lambda: items(h, s, False), "capture")
    if h.case == 26:
        wait(lambda: items(h, s, False)[0]["status"] == "verified_done", "report verification")
    saved = items(h, s)
    check(len(saved) == 1, "expected exactly one request")
    title = saved[0]["title"].lower()
    if h.case == 24:
        check("recording" in title and "referenced item" not in title, title)
    elif h.case == 25:
        check("mistorro" in title and "misty horror" not in title, title)
    else:
        check(saved[0]["kind"] == "task", "report misclassified")
        check(any(e["label"] in REPORT and e["label"] for e in saved[0]["evidence"]), "missing report quote")


def hygiene(h, s):
    h.send(s, "Research AI opportunities for Fiksby Parkering", REPORT)
    h.send(s, "What is the name of the contractor?", "The contractor is Mistorro AS.")
    h.send(s, "Recall the Misty horror research", "I'll look up the Mistorro AS research.")
    h.send(s, "Add a recording module. Make it accessible to agents.", "I'll investigate.")
    h.send(s, "Prepare the budget forecast for May", "I'll do that later.")
    for key, title in {
        "report": "Research AI opportunities for Fiksby Parkering",
        "question": "What is the name of the contractor?",
        "voice": "Recall the Misty horror research",
        "vague": "Make the referenced item accessible to agents",
        "budget": "Prepare the budget forecast for May",
        "duplicate": "Prepare the budget forecast for May",
        "noise": "well, either its there, or not",
        "unfinished": "Translate the contract into Norwegian",
    }.items():
        h.api(
            "/intentions/" + key,
            dict(title=title, owner_session=s, kind="question" if key == "question" else "task"),
            "PUT",
        )
    h.patch("hygiene", enabled=True, interval_seconds=1800)

    def sweep():
        before = h.runs("hygiene")
        h.api("/modules/intentions/janitors/hygiene/run", {})
        return h.receipt("hygiene", before)

    sweep()
    rows = {x["id"]: x for x in items(h, s)}
    for key in ("report", "question"):
        check(rows[key]["status"] == "verified_done", key + " still open")
    check("mistorro" in rows["voice"]["title"].lower(), "transcription not repaired")
    check("recording" in rows["vague"]["title"].lower(), "reference not repaired")
    pair = [rows[k] for k in ("budget", "duplicate")]
    check(sorted(x["status"] for x in pair) == ["captured", "closed"], "invalid merge")
    check(any(x.get("superseded_by") in ("budget", "duplicate") for x in pair), "missing merge link")
    check(rows["noise"]["status"] == "closed", "chatter retained")
    check(rows["unfinished"]["status"] == "captured", "unfinished task dropped")
    check(sweep().get("reason") == "unchanged", "repeated inference")

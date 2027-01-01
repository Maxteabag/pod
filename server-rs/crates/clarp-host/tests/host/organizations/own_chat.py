"""What an agent does in its own chat with its owner, the way its skills have it typed: with Pod's
own commands, and over HTTP with what its turn was given. It goes through all of it in one turn, in
a folder of its own, and prints of each thing whether it worked.

What reaches another agent, or the owner's app, is not in here.
"""

import json
import os
import signal
import socket
import struct
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
import wave
import zlib

ME = os.environ["CLARP_SESSION"]
SKILLS = sys.argv[1]
DETACHED = os.path.join(SKILLS, "pod-background-jobs/scripts/run_detached_job.sh")
# What each thing came to: its name, whether it worked, and what was said where it did not.
did = []


def note(what, worked, said=""):
    did.append([what, bool(worked), "" if worked else str(said)[-900:]])


def read(text):
    try:
        return json.loads(text)
    except ValueError:
        return text.strip()


def run(what, *words, has=None, while_it_says=None):
    """Runs a command. It worked where it ended well and printed what `has` looks for. For as long as
    it is refused with the words `while_it_says`, it is run again."""
    until = time.monotonic() + 100
    try:
        while True:
            ran = subprocess.run(words, capture_output=True, text=True, timeout=100)
            waits = while_it_says and while_it_says in ran.stdout + ran.stderr
            if not waits or time.monotonic() > until:
                break
            time.sleep(0.2)
    except (OSError, subprocess.TimeoutExpired) as why:
        note(what, False, why)
        return {}
    came = read(ran.stdout)
    try:
        worked = ran.returncode == 0 and (has is None or has(came))
    except (KeyError, IndexError, TypeError, AttributeError):
        worked = False
    note(what, worked, f"exit {ran.returncode}: {ran.stdout}{ran.stderr}")
    return came if ran.returncode == 0 else {}


def turn():
    """The proof of this turn, as a skill's example reads it."""
    given = os.environ.get("CLARP_PROVIDER_TURN", "")
    if given:
        return given
    with open(os.environ["CLARP_PROVIDER_TURN_FILE"]) as kept:
        return kept.read().strip()


def ask(what, method, path, said=None, has=None, header="X-Clarp-Turn"):
    """Asks the Host itself."""
    request = urllib.request.Request(
        os.environ["CLARP_SERVER_URL"] + path,
        method=method,
        data=None if said is None else json.dumps(said).encode(),
        headers={
            "Authorization": "Bearer " + os.environ["CLARP_AUTH_TOKEN"],
            "Content-Type": "application/json",
            header: turn(),
        },
    )
    try:
        with urllib.request.urlopen(request, timeout=60) as answer:
            came = read(answer.read().decode())
    except urllib.error.HTTPError as why:
        note(what, False, f"{why.code}: {why.read().decode()}")
        return {}
    except OSError as why:
        note(what, False, why)
        return {}
    try:
        worked = has is None or has(came)
    except (KeyError, IndexError, TypeError, AttributeError):
        worked = False
    note(what, worked, came)
    return came


def part(what, work):
    """One part of it. What it trips over is noted, and the rest goes on."""
    try:
        work()
    except Exception as why:  # noqa: BLE001
        note(what, False, repr(why))


def write(name, what):
    with open(name, "wb") as file:
        file.write(what if isinstance(what, bytes) else what.encode())
    return os.path.abspath(name)


def picture(name, shade):
    def chunk(kind, body):
        whole = kind + body
        return struct.pack(">I", len(body)) + whole + struct.pack(">I", zlib.crc32(whole))

    rows = b"".join(b"\0" + bytes([shade, 90, 160]) * 64 for _ in range(48))
    head = struct.pack(">IIBBBBB", 64, 48, 8, 2, 0, 0, 0)
    body = chunk(b"IHDR", head) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")
    return write(name, b"\x89PNG\r\n\x1a\n" + body)


def sound(name, seconds):
    with wave.open(name, "wb") as file:
        file.setnchannels(1)
        file.setsampwidth(2)
        file.setframerate(8000)
        file.writeframes(b"\0\1" * (8000 * seconds))
    return os.path.abspath(name)


def film(name):
    brand = b"ftypmp42" + struct.pack(">I", 0) + b"mp42isom"
    return write(name, struct.pack(">I", len(brand) + 4) + brand + struct.pack(">I", 8) + b"mdat")


# ---- what it publishes -------------------------------------------------------------------------


def uploaded(what, file):
    words = ["pod-media-publish", "--session", ME, "--json", file]
    return run(f"{what} is uploaded", *words, has=lambda it: it["asset"]["url"])["asset"]


def publishes():
    one, two = picture("one.png", 20), picture("two.png", 200)
    shown = ["pod-media-publish", "--session", ME, "--caption", "A chart"]
    run("a picture is shown", *shown, one, has=lambda it: "clarp-media://asset/" in it)
    run("pictures are shown together", *shown, "--gallery", one, two,
        has=lambda it: it.count("clarp-media://asset/") == 2)

    pdf = write("paper.pdf", b"%PDF-1.4\n1 0 obj<</Type/Catalog>>endobj\ntrailer<</Root 1 0 R>>\n%%EOF\n")
    made = {}
    for what, kind, file in [
        ("a file", "file", write("notes.md", "# Notes\n\nThe plan stands.\n")),
        ("a paper", "file", pdf),
        ("a recording", "audio", sound("talk.wav", 1)),
        ("a film", "video", film("film.mp4")),
    ]:
        asset = uploaded(what, file)
        about = {name: asset[name] for name in ("url", "mime_type", "file_name")}
        words = ["create", ME, kind, what, "In short.", json.dumps(about)]
        made[what] = run(f"{what} is published", "pod-agent-artifacts", *words,
                         has=lambda it: it["artifact_id"])["artifact_id"]

    talk = made["a recording"]
    run("a recording has a new version", "pod-agent-artifacts", "publish-version", talk,
        "--file", sound("talk2.wav", 2), "--version-label", "v2")
    run("its versions are listed", "pod-agent-artifacts", "history", talk)
    run("an older version is brought back", "pod-agent-artifacts", "restore", talk,
        "--revision", "1")
    chapters = [{"title": "All of it", "start_ms": 0}]
    run("it is given chapters", "pod-agent-artifacts", "chapters", talk,
        write("chapters.json", json.dumps(chapters)))

    text = run("a text is published", "pod-agent-artifacts", "create", ME, "document", "The plan",
               "", json.dumps({"content": "# The plan\n\nFirst this."}))["artifact_id"]
    run("a text is changed", "pod-agent-artifacts", "update", text, "ready",
        json.dumps({"content": "# The plan\n\nFirst this, then that."}))
    run("what it published is listed", "pod-agent-artifacts", "list", ME,
        has=lambda it: text in json.dumps(it) and talk in json.dumps(it))

    page = write("report.html", f"<!doctype html><html><body><h1>Of {ME}</h1></body></html>")
    report = run("a report is published", "pod-agent-artifacts", "create-report", ME, "Findings",
                 page, "--summary", "What I found.")
    run("the versions of a report are listed", "pod-agent-artifacts", "report-history",
        report["artifact_id"])

    shelf = run("a library is made", "pod-agent-artifacts", "library", "create", f"Of {ME}")
    shelf = (shelf.get("library") or shelf)["library_id"]
    run("something is put into it", "pod-agent-artifacts", "library", "add", shelf, text)
    run("libraries are listed", "pod-agent-artifacts", "library", "list",
        has=lambda it: shelf in json.dumps(it))

    story = run("a story is published", "pod-story", "publish", "--media", one, "--title",
                "Polish", "--caption", "Before and after.")
    stories = run("its stories are listed", "pod-story", "list")
    told = story if isinstance(story, dict) else {}
    told = told.get("artifact_id") or stories["artifacts"][0]["artifact_id"]
    run("a story is taken back", "pod-story", "delete", told)

    ask("its chat's pictures are listed", "GET", f"/media?session={ME}",
        has=lambda it: len(it["assets"]) > 1)
    ask("what it published is read", "GET", f"/artifacts?session={ME}",
        has=lambda it: text in json.dumps(it))


def builds_a_form():
    page = write("form.html", "<!doctype html><html><body><form><input name=why></form></body></html>")
    schema = {"type": "object", "properties": {"why": {"type": "string"}}}
    form = f"form-{ME}"
    run("a form is published", "pod-agent-artifacts", "create-form", ME, "Choose", page,
        write("schema.json", json.dumps(schema)), "--version", "1", "--artifact-id", form)
    run("what happened in a form is read", "pod-agent-artifacts", "form-events", form)


def draws():
    ready = {"label": "Ready", "value": "{{ready}} / 24", "tone": "good"}
    layout = {"blocks": [{"type": "metrics", "items": [ready]}], "data": {"ready": 17}}
    drawn = run("a drawing is published", "pod-agent-artifacts", "create-ui", ME, "State",
                json.dumps(layout))["artifact"]["artifact_id"]
    run("a drawing is changed", "pod-agent-artifacts", "update-ui", drawn,
        json.dumps({"ready": 18}), "--expected-revision", "1")
    run("kinds of drawings are listed", "pod-agent-artifacts", "list-types")


# ---- what it asks ------------------------------------------------------------------------------


def asks():
    asked = run("a yes or no is asked", "pod-agent-artifacts", "decision", ME, "Go on",
                "Shall I go on?", "Yes", "No", has=lambda it: it["decision"]["decision_id"])
    options = json.dumps([{"id": "a", "label": "The first"}, {"id": "b", "label": "The second"}])
    run("a choice is asked", "pod-agent-artifacts", "question", ME, "Which", "Which of them?",
        options)
    run("words are asked for", "pod-agent-artifacts", "input", ME, "Code", "What is the code?")
    run("what waits for its owner is listed", "pod-agent-artifacts", "attention", "--session", ME,
        has=lambda it: len(it["items"]) == 3)
    run("a question is taken back", "pod-agent-artifacts", "withdraw", ME,
        asked["decision"]["decision_id"])


def rings():
    run("it knows whether it may ring", "pod-admin", "call", "rings", "status")
    # Its owner is rung by one at a time, and another agent goes through the same list.
    rung = run("it rings", "pod-admin", "call", "ring", "--reason", "The build is red",
               "--say", "The build is red.", while_it_says="already being called")
    run("it hangs up again", "pod-admin", "call", "ring-cancel", rung["ring"]["ring_id"])


def hands_over_a_browser():
    """A screen that its owner takes over. Something has to answer on its port."""
    screen = socket.create_server(("127.0.0.1", 0))

    def greet():
        while True:
            try:
                caller, _ = screen.accept()
                caller.sendall(b"RFB 003.008\n")
            except OSError:
                return

    threading.Thread(target=greet, daemon=True).start()
    handed = run("a browser is handed over", "pod-admin", "browser-handoff", "create",
                 "--session", ME, "--title", "Sign in", "--reason", "It asks for a code",
                 "--vnc-port", str(screen.getsockname()[1]))
    handoff = handed.get("handoff_id") or handed.get("handoff", {}).get("handoff_id", "")
    run("it is taken back", "pod-admin", "browser-handoff", "cancel", handoff)
    screen.close()


# ---- what it goes on with by itself ------------------------------------------------------------


def works_on_in_the_background():
    job = ["pod-agent-bg", ME]
    handle = run("a job is begun", *job, "job-upsert", f"build-{ME}", "worker", "The build")
    log = write("build.log", "begun\n")
    for what, *words in [
        ("is alive", "job-heartbeat", handle),
        ("has a log", "job-log", handle, log),
        ("gets on", "job-progress", handle, "Half of it"),
        ("is active", "job-active", handle),
        ("is done", "job-finish", handle),
    ]:
        run(f"a job {what}", *job, *words)


def leaves_something_running():
    run("something is left running", DETACHED, "--no-wake", ME, f"short-{ME}", "worker",
        "A short one", os.path.abspath("short.log"), "--", "sh", "-c", "echo it ran")
    ended = os.path.abspath("short.log.exit")
    note("and it ran", came_to_be(ended, 60) and "it ran" in open("short.log").read())

    # Nothing of it waits for the next time it looks by itself, which is three minutes away.
    long = run("something long is left running", DETACHED, "--no-wake", ME, f"long-{ME}",
               "worker", "A long one", os.path.abspath("long.log"), "--", "sleep", "900")
    time.sleep(2)
    run("its owner has it ended", "pod-agent-bg", ME, "job-cancel", long)
    began = time.monotonic()
    ended = came_to_be(os.path.abspath("long.log.exit"), 60)
    note("and it ends at once", ended, f"not after {time.monotonic() - began:.0f} s")


def came_to_be(path, seconds):
    until = time.monotonic() + seconds
    while not os.path.exists(path) and time.monotonic() < until:
        time.sleep(0.2)
    return os.path.exists(path)


def has_a_goal():
    steps = [{"id": "probe", "title": "Look at how it behaves"}]
    goal = {"outcome": "It works", "criteria": ["It was seen to work"], "limits": "None",
            "enroll": True}
    made = run("a goal is set", "pod-goal", "create", ME, "works", "It works", json.dumps(steps),
               json.dumps(goal), has=lambda it: it["plan_id"])
    plan = made["plan_id"]

    def now():
        return str(json.loads(subprocess.run(["pod-goal", "get", plan], capture_output=True,
                                             text=True).stdout)["revision"])

    run("its goals are listed", "pod-goal", "list", ME, has=lambda it: plan in json.dumps(it))
    run("a step is begun", "pod-goal", "step", plan, now(), "probe", "in_progress")
    run("it notes how far it is", "pod-goal", "checkpoint", plan, now(),
        json.dumps({"progress": "Looked", "next_work": "Look again"}))
    paper = {"name": "notes.md", "format": "markdown", "content": "# Notes",
             "document_revision": 0, "reason": "The first"}
    run("it keeps a paper", "pod-goal", "document", plan, now(), json.dumps(paper))
    run("it reads the paper", "pod-goal", "read", plan, "notes.md",
        has=lambda it: "# Notes" in json.dumps(it))
    run("something is left running for the goal", DETACHED, "--goal", plan, ME, f"goal-{ME}",
        "worker", "For the goal", os.path.abspath("goal.log"), "--", "true")


def plans_ahead():
    run("a time is set", "pod-admin", "schedule", "add", ME, "--name", "Mornings",
        "--cron", "0 9 * * 1-5", "--prompt", "Look at the plan.")
    listed = run("its times are listed", "pod-admin", "schedule", "list", "--session", ME,
                 has=lambda it: "(ID: " in it)
    at = listed.split("(ID: ")[1].split(")")[0]
    run("a time is changed", "pod-admin", "schedule", "edit", at, "--cron", "0 8 * * 1-5")
    run("a time is switched off", "pod-admin", "schedule", "toggle", at, "--disable")
    run("a time is taken out", "pod-admin", "schedule", "remove", at)
    run("it writes to itself", "pod-admin", "prompt", "--to", ME, "--from", ME,
        "--text", "Go on with the plan.")
    run("it tells its owner", "pod-admin", "tell-user", "--from", ME, "--text", "It is done.")


# ---- who helps it ------------------------------------------------------------------------------


def knows_no_units():
    """What a computer says of units of systemd's that it does not know, for the program of the
    helpers to ask. Nothing else of systemd is on the path."""
    os.makedirs("bin", exist_ok=True)
    says = """#!/bin/sh
verb=$2
shift 2
[ "$1" = -- ] && shift
case $verb in
    is-active) for unit; do echo inactive; done; exit 3 ;;
    *) echo "Unit $1 not loaded." >&2; exit 5 ;;
esac
"""
    os.chmod(write("bin/systemctl", says), 0o755)
    os.environ["PATH"] = os.path.abspath("bin") + ":" + os.environ["PATH"]


def has_help():
    knows_no_units()
    helper = f"helper-{ME}"
    task = write("task.md", "Look at the plan.")
    run("a helper is started", "pod-sub-agent", "start", helper, os.getcwd(), task,
        "--backend", "codex", "--pod-agent")
    run("it sees how its helpers are", "pod-sub-agent", "status")
    run("a helper is stopped", "pod-sub-agent", "stop", helper)

    made = run("an agent is made to help", "pod-admin", "agent", "create", f"second-{ME}",
               "--parent", ME, "--role", "helper", "--backend", "codex", "--cwd", os.getcwd(),
               has=lambda it: it["session"])
    second = made["session"]
    run("it is given its task", "pod-admin", "prompt", "--to", second, "--from", ME,
        "--text", "Look at the plan.")
    run("it says it is done", "pod-admin", "agent", "helper-state", second, "done", "--from", ME)
    run("it is put away", "pod-admin", "agent", "archive", "--session", second)


# ---- what it knows of itself, and looks like ---------------------------------------------------


def knows_itself():
    run("it finds what was said", "pod-admin", "search", "--session", ME, "RUN")
    run("it sees itself among the agents", "pod-admin", "sessions",
        has=lambda it: ME in json.dumps(it))
    run("its model is shown", "pod-admin", "model", "--session", ME)
    run("its conversations are listed", "pod-admin", "chats", "list", "--session", ME)
    run("what it cost is shown", "pod-admin", "agent", "cost", ME)
    run("it reads how its owner is heard", "pod-admin", "transcription", "agent")
    ask("it reads its own chat", "GET", f"/log?session={ME}", has=lambda it: "RUN" in json.dumps(it))
    ask("it reads how it is", "GET", f"/agents/{ME}", has=lambda it: ME in json.dumps(it))
    ask("it reads what waits for it", "GET", f"/turn-queue?session={ME}", has=lambda it: "items" in it)
    for what, path in [
        ("how conversations are kept running", "/lane-settings"),
        ("what is thought of unasked", "/proactive-settings"),
    ]:
        ask(f"it reads {what}", "GET", path)


def looks_like_something():
    portrait = uploaded("a portrait", picture("portrait.png", 120))["asset_id"]
    run("it has a picture", "pod-admin", "portrait", "add", "--session", ME, "--asset", portrait)
    run("it is called something", "pod-admin", "agent", "rename", ME, f"{ME} the First")
    for what, *words in [
        ("quiet", "mute", ME, "on"),
        ("heard again", "mute", ME, "off"),
        ("put off", "snooze", ME, "--minutes", "5"),
        ("back", "snooze", ME, "--clear"),
    ]:
        run(f"it is {what}", "pod-admin", "agent", *words)
    # The skill of an agent's voice writes the header by its other name.
    ask("it has a voice", "POST", "/agent-voice", {"session": ME, "voice_id": "voice-1"},
        header="X-Pod-Turn")
    ask("it has a character", "POST", "/agent-profile", {"session": ME, "personality": "Calm."})


# ---- what it keeps on its owner's screens ------------------------------------------------------


def draws_widgets():
    words = {"type": "text", "text": "All is well"}
    widget = f"state-{ME}"
    manifest = {"title": "State", "icon": "checkmark", "sizes": ["small"],
                "refresh_interval_sec": 0, "spec": {"version": 1, "body": words}}
    ask("a widget is made", "PUT", f"/widgets/{widget}", manifest)
    ask("its widgets are listed", "GET", "/widgets", has=lambda it: widget in json.dumps(it))
    ask("a widget is read", "GET", f"/widgets/{widget}", has=lambda it: "All is well" in json.dumps(it))
    ask("a widget is shown in the chat", "POST", f"/widgets/{widget}/publish",
        {"session": ME, "caption": "The state"})
    ask("a widget is taken away", "DELETE", f"/widgets/{widget}")


def draws_dashboards():
    board = f"board-{ME}"
    spec = {"header": {"title": "State"}, "blocks": []}
    manifest = {"title": "State", "kind": "native", "spec": spec}
    ask("a dashboard is made", "PUT", f"/dashboards/{board}", manifest)
    ask("dashboards are listed", "GET", "/dashboards", has=lambda it: board in json.dumps(it))
    ask("a dashboard is read", "GET", f"/dashboards/{board}",
        has=lambda it: "words_withheld" not in json.dumps(it))
    ask("a dashboard is taken away", "DELETE", f"/dashboards/{board}")


os.makedirs(ME, exist_ok=True)
os.chdir(ME)
signal.signal(signal.SIGPIPE, signal.SIG_IGN)
for work in [
    publishes, builds_a_form, draws, asks, rings, hands_over_a_browser, works_on_in_the_background,
    leaves_something_running, has_a_goal, plans_ahead, has_help, knows_itself, looks_like_something,
    draws_widgets, draws_dashboards,
]:
    part(work.__name__, work)
print(json.dumps(did))

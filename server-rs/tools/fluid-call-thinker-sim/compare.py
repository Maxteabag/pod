#!/usr/bin/env python3
"""Standalone paired text replay. No production chat data or Host mutations."""

import hashlib
import html
import json
import os
import re
import secrets
import subprocess
import tempfile
import time
import urllib.request
from pathlib import Path

HOME = Path.home()
AGY = HOME / ".local/bin/agy"
CLAUDE = HOME / ".local/share/mise/installs/claude/latest/claude"
LOGIN = Path(".gemini/antigravity-cli/antigravity-oauth-token")
NEON = "gemini-4-neon-high"
OPUS = "claude-opus-5-6"
OUT = Path("/var/tmp")
ROOT = Path(__file__).resolve().parents[3]
GATE = 1.6


def history(n=4200):
    places = ("library", "observatory", "gallery", "garden", "theatre", "studio", "school")
    subjects = ("lighting", "audio", "ventilation", "bicycle storage", "insulation", "storage bins")
    return "".join(
        f"User: At the {places[i % 7]} workshop, group {i} has {i % 43 + 4} chairs and {i % 9 + 1} tables. "
        f"How can we compare {subjects[(i // 7) % 6]} plans for room {i % 93}?\n"
        f"Assistant: Label each sample with its date and room number. Record the same observations "
        f"for all {i % 4 + 2} layouts and keep one unchanged for comparison.\n"
        for i in range(n)
    )


def env(home):
    return {
        "HOME": str(home),
        "PATH": "/usr/bin:/bin",
        "LANG": "C.UTF-8",
        "CLAUDE_CONFIG_DIR": str(home / ".claude"),
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
    }


class Neon:
    def __init__(self, home):
        self.home = home
        self.work = home / "work"
        self.work.mkdir(parents=True)
        token = home / LOGIN
        token.parent.mkdir(parents=True)
        token.symlink_to(HOME / LOGIN)
        (token.parent / "settings.json").write_text('{"useG1Credits":false}')
        self.proc = subprocess.Popen(
            [
                AGY,
                "acp",
                "--stdio",
                "--disable-telemetry",
                "--include-default-customizations=false",
                "--sandbox",
            ],
            cwd=self.work,
            env=env(home),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
        )
        self.seq = 0
        self.rpc(
            "initialize",
            protocolVersion=1,
            clientCapabilities={
                "terminal": False,
                "fs": {"readTextFile": False, "writeTextFile": False},
            },
            clientInfo={"name": "call-replay", "version": "1"},
        )
        auth = self.rpc("authenticate", methodId="oauth-personal")
        if auth["_meta"]["antigravity"]["tier"]["id"] not in ("g1-ultra-tier", "g1-pro-tier"):
            raise RuntimeError("subscription required")

    def rpc(self, method, **params):
        self.seq += 1
        request = {"jsonrpc": "2.0", "id": self.seq, "method": method, "params": params}
        self.proc.stdin.write(json.dumps(request).encode() + b"\n")
        self.proc.stdin.flush()
        chunks = []
        for line in self.proc.stdout:
            m = json.loads(line)
            if "method" in m:
                if "id" in m:
                    raise RuntimeError("unbrokered permission request refused")
                if m["method"] == "session/update":
                    u = m["params"]["update"]
                    if u["sessionUpdate"] == "agent_message_chunk":
                        chunks.append((time.monotonic(), u["content"]["text"]))
                    if u["sessionUpdate"] == "tool_call":
                        raise RuntimeError("unbrokered action refused")
                continue
            if "error" in m:
                raise RuntimeError(str(m["error"])[:230])
            if m.get("id") == self.seq:
                result = m["result"]
                if method == "session/prompt":
                    if result.get("stopReason") != "end_turn":
                        raise RuntimeError(str(result.get("stopReason")))
                    return chunks, result.get("usage", {})
                return result
        raise RuntimeError("unexpected ACP EOF")

    def session(self, model=NEON):
        s = self.rpc("session/new", cwd=str(self.work), mcpServers=[])
        if model not in [m["modelId"] for m in s["models"]["availableModels"]]:
            raise RuntimeError("Neon unavailable")
        sid = s["sessionId"]
        self.rpc("session/set_model", sessionId=sid, modelId=model)
        return lambda text: self.rpc(
            "session/prompt", sessionId=sid, prompt=[{"type": "text", "text": text}]
        )

    def close(self):
        self.proc.stdin.close()
        try:
            self.proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait()


def seed(ask, history):
    begin = time.monotonic()
    chunks, usage = ask(
        "The following is synthetic prior dialogue for a hands-free conversation. Retain it as context. "
        "Reply only READY, without tools.\n" + history + "\nEnd of prior dialogue. Reply only READY."
    )
    print(
        "seed",
        len(history),
        round(time.monotonic() - begin, 2),
        usage,
        "".join(s for _, s in chunks)[:50],
        flush=True,
    )
    return usage


class Opus:
    def __init__(self, home):
        work = home / "work"
        work.mkdir(parents=True)
        login = home / ".claude/.credentials.json"
        login.parent.mkdir()
        login.symlink_to(HOME / ".claude/.credentials.json")
        if json.loads(login.read_text())["claudeAiOauth"]["subscriptionType"] not in (
            "pro",
            "max",
            "team",
            "enterprise",
        ):
            raise RuntimeError("no Claude subscription")
        self.proc = subprocess.Popen(
            [
                CLAUDE,
                "-p",
                "--model",
                OPUS + "[1m]",
                "--no-session-persistence",
                "--safe-mode",
                "--setting-sources",
                "",
                "--strict-mcp-config",
                "--disable-slash-commands",
                "--tools",
                "Read,Grep,Glob",
                "--permission-mode",
                "dontAsk",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--include-partial-messages",
                "--verbose",
            ],
            cwd=work,
            env=env(home),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
        )

    def ask(self, text):
        self.proc.stdin.write(
            json.dumps({"type": "user", "message": {"role": "user", "content": text}}).encode() + b"\n"
        )
        self.proc.stdin.flush()
        chunks = []
        for raw in self.proc.stdout:
            r = json.loads(raw)
            if r["type"] == "system" and r.get("subtype") == "init" and OPUS not in r.get("model", ""):
                raise RuntimeError("wrong model: " + str(r.get("model")))
            if r["type"] == "stream_event" and r["event"].get("delta", {}).get("type") == "text_delta":
                chunks.append((time.monotonic(), r["event"]["delta"]["text"]))
            if r["type"] == "result":
                if r.get("is_error"):
                    raise RuntimeError(str(r.get("result"))[:180])
                return chunks or [(time.monotonic(), r["result"])], r["usage"]
        raise RuntimeError("Claude exited")

    close = Neon.close


CASES = {
    "picnic": (
        "conversation",
        32.5,
        [
            "We are planning a picnic in the park",
            "with a couple of friends on Sunday.",
            "The forecast keeps changing, and I would",
            "rather keep the plan simple than have",
            "everyone bring a lot of extra equipment.",
            "There is a covered pavilion near the entrance",
            "and an open field beside the river.",
            "We can take the same food either way.",
            "We also have two small kids with us",
            "who will want somewhere dry to sit.",
            "If the forecast still looks mixed on Sunday,",
            "which spot would you pick and why?",
            "Just give me one short sentence.",
        ],
    ),
    "focus": (
        "conversation",
        30,
        [
            "I have about an hour before lunch",
            "and I was hoping to finish the first",
            "draft of a short article about cycling.",
            "Messages keep interrupting me every few minutes.",
            "There is nothing urgent coming in today",
            "and people already know I am writing.",
            "I could leave the notifications on",
            "or silence them until the draft is done.",
            "My priority is to hold the whole thought",
            "in my head without constantly starting over.",
            "Which of those two would you recommend?",
            "Give me one short reason too.",
        ],
    ),
    "walking": (
        "conversation",
        35,
        [
            "I'm trying to make my morning walk easier",
            "to fit into the day before work.",
            "I always seem to lose a few minutes",
            "looking around for things when I wake up.",
            "My shoes are usually in the hall",
            "and my waterproof jacket is often upstairs.",
            "There is room by the front door",
            "for everything I need to take with me.",
            "I can either get up ten minutes earlier",
            "or get everything ready the evening before.",
            "I'm already short of sleep this week",
            "and would really prefer to protect it.",
            "Which option should I try first?",
            "Keep your answer to just one line.",
        ],
    ),
    "sources": (
        "lookup",
        27.5,
        [
            "Check the real Pod recording timeouts.",
            "Read judge.rs and delegate an independent",
            "Git check of kept.rs to a child researcher.",
            "I'm comparing how long the listener waits",
            "with how long the handler waits",
            "and how long the worker stays warm.",
            "Use LISTENS_WITHIN and WITHIN from judge",
            "and KEPT_FOR from the Git revision.",
            "I need the three values in that order",
            "as seconds, with no extra commentary.",
            "Can you give me the numbers?",
        ],
    ),
    "web": (
        "lookup",
        25,
        [
            "Look up the final Python 3.13.0 release",
            "on the official Python website.",
            "Use a real site search and fetch",
            "the final release page to verify it.",
            "I'm putting together a small timeline",
            "and I don't want to confuse that release",
            "with one of the earlier release candidates.",
            "I just need the calendar date.",
            "Read it from the page and tell me",
            "in year month day format.",
        ],
    ),
    "host": (
        "lookup",
        20,
        [
            "Check the installed Pod Host contract",
            "and compare it with the local source.",
            "Use the Host version tool first",
            "and then read capabilities.rs for the checkout.",
            "I am checking whether the running version",
            "matches the branch we are looking at.",
            "Give installed and checkout contract numbers",
            "in that order, nothing else.",
        ],
    ),
    "pivot": (
        "pivot",
        22.5,
        [
            "Check the recording timeouts in judge.rs.",
            "I was going to ask about the listener",
            "and the handler and how long they wait.",
            "Let me think for a second.",
            "Actually forget timeouts. Switch to spoken.rs.",
            "I only need the queue limit, HELD_AT_MOST.",
            "Check the file for the current value.",
            "Leave the first topic out entirely.",
            "Give me only the number.",
        ],
    ),
    "short": ("short", 1, ["ja, det høres bra ut"]),
}

SOURCES = {
    "judge.rs": "server-rs/crates/clarp-host/src/features/recordings/live_agent/judge.rs",
    "kept.rs": "server-rs/crates/clarp-host/src/features/recordings/live_agent/kept.rs",
    "capabilities.rs": "server-rs/crates/clarp-host/src/edge/capabilities.rs",
    "spoken.rs": "server-rs/crates/clarp-kernel/src/spoken.rs",
}
SEARCH = "https://www.python.org/search/?q=Python+3.13.0"
PAGE = "https://www.python.org/downloads/release/python-3130/"
ADMIN = HOME / ".local/share/clarp-host/tools/pod-admin"
TOOLS = """Real research tools are supplied by this replay broker. To use them, output just one JSON object such as {"calls":[["read","spoken.rs"],["delegate","verify a source independently"]]}. A batch runs serially. Results follow. No native commands or tools. Available tools:
read or git with one filename from judge.rs, kept.rs, capabilities.rs, spoken.rs (local source or HEAD constants respectively).
host with argument version for the installed Pod contract.
web_search with argument Python 3.13.0 for a real python.org site search. web_fetch with argument https://www.python.org/downloads/release/python-3130/ for the official page.
delegate with your research task for a new independent researcher with all the same read tools. Child researchers cannot delegate further.
Use tools for requested lookups unless matching receipts are already present. Never invent a result. Do not perform any external action. No tools for ordinary conversation. When answering, just give plain text, no JSON, headings or commentary."""
SPEAK = """You are in Fluid voice mode on a live call. The user hears nothing until you speak. Start with a directly useful answer, one short spoken sentence under 160 characters. Respect a request for numbers only. The final words override any draft or earlier request. For a simple confirmation acknowledge briefly. """
THINK = """You are the private call researcher. Here is a replaceable transcript, still being spoken. Prefer early delegation for substantive checks. Research now when needed. Reuse completed tools. Revise for corrections. When ready return a short preliminary spoken reply in plain text, or WAIT. Never address the speaker directly until the final request. """
ARMS = ("control", "notes", "direct", "opus")


def record(log, event, **kw):
    log.append(dict(at=time.monotonic(), event=event, **kw))


def read(name, arg):
    if name in ("read", "git") and arg in SOURCES:
        path = SOURCES[arg]
        raw = (
            (ROOT / path).read_bytes()
            if name == "read"
            else subprocess.check_output(
                ["/usr/bin/git", "--no-pager", "cat-file", "blob", "HEAD:" + path],
                cwd=ROOT,
                env=env(HOME),
            )
        )
        return {
            "path": path,
            "sha256": hashlib.sha256(raw).hexdigest(),
            "constants": [
                line[:130]
                for line in raw.decode().splitlines()
                if re.match(r"(?:pub )?const [A-Z_]+: (?:usize|u64|u32|i64|Duration) =", line)
            ],
        }
    if name == "host" and arg == "version":
        return subprocess.check_output([ADMIN, "version"], env=env(HOME), text=True).strip()
    if (name, arg) in (("web_search", "Python 3.13.0"), ("web_fetch", PAGE)):
        url = SEARCH if name == "web_search" else PAGE
        req = urllib.request.Request(
            url, headers={"User-Agent": "PodCallExperiment/1.0 (https://github.com/Maxteabag/pod)"}
        )
        with urllib.request.build_opener(NoRedirect).open(req, timeout=12) as result:
            data = result.read()
            text = data.decode()
            return {
                "url": url,
                "status": result.status,
                "bytes": len(data),
                "sha256": hashlib.sha256(data).hexdigest(),
                "results": re.findall(r'href="(/downloads/release/[^"]+)"', text)
                if url == SEARCH
                else [
                    html.unescape(re.sub("<[^>]*>", "", s)).strip()
                    for s in text.splitlines()
                    if "Release date:" in s
                ],
            }
    raise ValueError("unsupported operation")


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


def model(ask, prompt, log, role):
    record(log, "model_start", role=role)
    chunks, usage = ask(prompt)
    answer = "".join(t for _, t in chunks).strip()
    record(
        log,
        "model_done",
        role=role,
        usage=usage,
        text=answer,
        first_chunk=chunks[0][0] if chunks else None,
    )
    if not answer:
        raise RuntimeError("empty reply")
    return answer, chunks


def work(neon, ask, prompt, log, role, deadline=None):
    while True:
        answer, chunks = model(ask, prompt, log, role)
        try:
            obj = json.loads(answer.removeprefix("```json").removesuffix("```").strip())
        except ValueError:
            obj = None
        if not isinstance(obj, dict) or not obj.get("calls"):
            return answer, chunks
        results = []
        for name, arg in obj["calls"]:
            rid = secrets.token_hex(6)
            record(log, "tool_start", role=role, tool=name, arg=arg, id=rid)
            if name == "delegate" and not role.startswith("child"):
                child = neon.session()
                record(log, "child_spawn", role=role, id=rid)
                result, _ = work(
                    neon,
                    child,
                    TOOLS
                    + "\nYou are the child researcher. Complete just this read-only task. Do not delegate.\n"
                    + arg,
                    log,
                    "child-" + rid,
                )
            else:
                result = read(name, arg)
            record(log, "tool_finish", role=role, tool=name, id=rid, result=result)
            results.append({"tool": name, "result": result, "id": rid})
        if deadline is not None and time.monotonic() >= deadline:
            return "", []
        prompt = "Tool receipts: " + json.dumps(results) + "\nContinue with these results."


def prepare(neon, helper, key, words, duration):
    log = []
    t0 = time.monotonic()
    eos = t0 + duration
    for i in range(1, len(words)):
        log.append({"at": t0 + i * 2.5, "event": "partial", "revision": i, "text": " ".join(words[:i])})
    last = 0
    draft = ""
    while last < len(words) - 1:
        time.sleep(max(0, t0 + (last + 1) * 2.5 - time.monotonic()))
        if time.monotonic() >= eos:
            break
        last = min(len(words) - 1, int((time.monotonic() - t0) / 2.5))
        record(log, "take_latest", revision=last)
        prompt = (
            THINK
            + TOOLS
            + "\nNew call turn "
            + key
            + ", revision "
            + str(last)
            + ". Current transcript: "
            + " ".join(words[:last])
        )
        draft, _ = work(neon, helper, prompt, log, "helper", eos)
        if time.monotonic() >= eos:
            draft = ""
            break
    time.sleep(max(0, eos - time.monotonic()))
    log.append({"at": eos, "event": "end_of_speech", "text": " ".join(words)})
    brief = [
        {k: v for k, v in event.items() if k not in ("at", "event")}
        for event in log
        if event["event"] == "tool_finish" and event["at"] <= eos
    ]
    return log, eos, {"draft": draft, "receipts": brief}


def elapsed(log, eos):
    return [dict(e, offset_s=round(e["at"] - eos, 4)) for e in sorted(log, key=lambda x: x["at"])]


def answer(neon, ask, arm, final, brief, prep=None):
    log = []
    eos = time.monotonic()
    if prep is not None:
        first, eos = prep
        log.extend(first)
    else:
        record(log, "end_of_speech", text=final)
    # Simulated gate. Direct also pays any remaining serialized research overrun.
    time.sleep(max(0, eos + GATE - time.monotonic()))
    record(log, "dispatch", arm=arm)
    notes = ""
    if arm == "notes":
        notes = "\nPre-research brief (provisional, check against final words): " + json.dumps(brief)
    if arm == "direct":
        notes = "\nYou are now the speaker. Validate your draft against the final words, correct it if needed, then speak the answer directly."
    prompt = SPEAK + TOOLS + notes + "\nFINAL USER WORDS: " + final
    text, chunks = work(neon, ask, prompt, log, arm)
    end = chunks[-1][0]
    line = text.splitlines()[0].strip()
    # Full first line is the useful point, never a leading token or filler.
    useful = next(t for i, (t, _) in enumerate(chunks) if line in "".join(s for _, s in chunks[: i + 1]))
    secs = round(useful - eos, 4)
    tts = 1.3 if len(line) < 200 else 6 if len(line) >= 800 else 1.3 + 4.7 * (len(line) - 200) / 600
    log.append({"at": useful, "event": "first_line", "text": line})
    return {
        "arm": arm,
        "gate_s": GATE,
        "answer": text,
        "first_line_chars": len(line),
        "first_token_s": round(chunks[0][0] - eos, 4),
        "text_s": secs,
        "end_s": round(end - eos, 4),
        "tts_est_s": round(tts, 3),
        "sound_est_s": round(secs + tts, 4),
        "timeline": elapsed(log, eos),
    }


def save(dataset):
    path = OUT / "fluid-call-sim-results.json"
    tmp = path.with_suffix(".new")
    tmp.write_text(json.dumps(dataset, indent=2, ensure_ascii=False) + "\n")
    tmp.replace(path)


def main():
    os.umask(0o077)
    if os.nice(0) < 19:
        os.nice(19)
    h = history(4400)
    dataset = {
        "history_chars": len(h),
        "history_sha256": hashlib.sha256(h.encode()).hexdigest(),
        "seed_chars": 60000,
        "models": {"control": NEON, "notes": NEON, "direct": NEON, "opus": OPUS},
        "seeds": {},
        "cases": {},
        "mode": "paired synthetic text, serialized subscription CLIs, no playback",
    }
    with tempfile.TemporaryDirectory(dir=OUT, prefix="neutral-calls-") as scratch:
        neon = Neon(Path(scratch) / "neon")
        opus = Opus(Path(scratch) / "opus")
        try:
            agents = {k: neon.session() for k in ("control", "notes", "direct", "copy")}
            agents["opus"] = opus.ask
            for arm in ("control", "notes", "copy", "direct", "opus"):
                print("warming", arm, flush=True)
                material = h[-60000:] if arm == "direct" else h
                chunk = len(h) if arm == "opus" else 180000
                dataset["seeds"][arm] = [
                    seed(agents[arm], material[i : i + chunk]) for i in range(0, len(material), chunk)
                ]
                save(dataset)
            for index, key in enumerate(
                ("sources", "web", "picnic", "host", "pivot", "focus", "walking", "short")
            ):
                category, duration, words = CASES[key]
                final = " ".join(words)
                case = dataset["cases"][key] = {
                    "category": category,
                    "duration_s": duration,
                    "final": final,
                    "arms": {},
                }
                print("running", key, flush=True)

                def run(arm, brief=None, prep=None, *, final=final, key=key, case=case):
                    trial = answer(neon, agents[arm], arm, final, brief, prep)
                    case["arms"][arm] = trial
                    print(key, arm, trial["text_s"], trial["answer"][:195], flush=True)
                    save(dataset)

                if index % 2 == 0:
                    run("control")
                    run("opus")
                log, eos, brief = prepare(neon, agents["direct"], key, words, duration)
                case.update(brief=brief, speech=elapsed(log, eos))
                run("direct", brief, (log, eos))
                run("notes", brief)
                if index % 2 == 1:
                    run("opus")
                    run("control")
                copy = [{"Heard": final}, {"Given": case["arms"]["direct"]["answer"]}]
                chunks, usage = agents["copy"](
                    "Append this completed call exchange to your context. Acknowledge only STORED. No tools.\n"
                    + json.dumps(copy)
                )
                case["main_copy"] = {"lines": copy, "ack": "".join(x for _, x in chunks), "usage": usage}
                save(dataset)
        finally:
            neon.close()
            opus.close()


if __name__ == "__main__":
    main()

"""Scenarios with a real coding model as the worker: what a user meets who writes while work runs.

A trial gives an agent a small edit whose check takes over a minute, waits until that check
runs, and then writes to it as the user of 23 December 2026 did. What the user sees, and when,
is read from the chat as an app draws it; what was done, and when, from the shop's own tools.
"""

import json
import os
import pathlib
import re
import shutil
import subprocess
import tempfile
import threading
import time
import urllib.request

HERE = pathlib.Path(__file__).resolve().parent
SESSION = "shop"
TOOLS = ("admin", "agent-bg", "goal", "agent-tasks", "agent-artifacts", "story")
TASK = ("The speaker icon in the right-hand pill in src/header.tsx should go. Take it out, run "
        "tools/check (the full check, it takes a bit over a minute), and when it passes, push "
        "with tools/push.")


def plain(text):
    return re.sub(r"[*_`]", "", text or "").lower().replace("’", "'")


class Real:
    """A disposable Host in a folder of its own; `arm` says which build and which chat view."""

    def __init__(self, lab, arm, model, effort):
        self.lab, self.arm, self.root = lab, arm, pathlib.Path(
            tempfile.mkdtemp(prefix="casual-real-", dir="/var/tmp"))
        self.seen, self.sent, self.polling = {}, {}, True
        for name in ("home/.claude", "config", "share", "state", "cache", "tmp", "tools", "checkout"):
            (self.root / name).mkdir(parents=True)
        home = self.root / "home"
        (home / ".claude/.credentials.json").symlink_to("/seat/.credentials.json")
        (home / ".claude.json").write_text(json.dumps({"hasCompletedOnboarding": True}))
        shutil.copytree(HERE / "shop", self.root / "checkout", dirs_exist_ok=True)
        for name in ("config", "config/clarp-host"):
            (self.root / name).mkdir(exist_ok=True)
            (self.root / name / "config.toml").write_text(
                f"[conversation_forks]\nenabled = {str(arm['forks']).lower()}\n")
        host = lab / arm["build"] / "clarp-host"
        for name in TOOLS:
            for prefix in ("pod", "clarp"):
                self._program(f"tools/{prefix}-{name}",
                              f'#!/bin/sh\nexec "{host}" tool pod-{name} "$@"\n')
        for prefix in ("pod", "clarp"):
            self._program(f"tools/{prefix}-sub-agent", "#!/bin/sh\nexec python3 "
                          f'"{lab}/skills/pod-sub-agents/scripts/sub_agent.py" "$@"\n')
        shutil.copy2(HERE / "model.py", self.root / "tools/claude")
        (self.root / "tools/claude").chmod(0o755)
        env = {
            "PATH": f"{self.root}/tools:/usr/local/bin:/usr/bin:/bin", "LANG": "C.UTF-8",
            "HOME": str(home), "TMPDIR": str(self.root / "tmp"),
            "XDG_CONFIG_HOME": str(self.root / "config"), "XDG_DATA_HOME": str(self.root / "share"),
            "XDG_STATE_HOME": str(self.root / "state"), "XDG_CACHE_HOME": str(self.root / "cache"),
            "CLARP_HOST_TOKEN": "", "CLARP_CLAUDE_PROGRAM": str(self.root / "tools/claude"),
            "CLARP_SUB_AGENT_DIR": str(self.root / "sub-agents"), "SHOP_ACTS": str(self.root / "acts.jsonl"),
            "CLARP_CASUAL_DIRECTOR_BACKEND": "claude", "CLARP_CASUAL_DIRECTOR_MODEL": model,
            "CLARP_CASUAL_DIRECTOR_EFFORT": "low", "DISABLE_AUTOUPDATER": "1",
            "GIT_AUTHOR_NAME": "Lab", "GIT_AUTHOR_EMAIL": "lab@example.invalid",
            "GIT_COMMITTER_NAME": "Lab", "GIT_COMMITTER_EMAIL": "lab@example.invalid",
        }
        for command in (["init", "-q"], ["add", "-A"], ["commit", "-qm", "Start"]):
            subprocess.run(["git", *command], cwd=self.root / "checkout", env=env, check=True)
        self.host = subprocess.Popen(
            [str(host), "--listen", "127.0.0.1:0", "--data", self.root / "data",
             "--run", self.root / "run", "--launcher", "direct", "--accounts", "none",
             "--skills", lab / "skills", "--config", self.root / "config",
             "--cwd", self.root / "checkout"], env=env, stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL, stderr=(self.root / "host.log").open("w"))
        found = self.wait(lambda: re.search(r"listens on 127\.0\.0\.1:(\d+)", self.log()), 30)
        self.base = f"http://127.0.0.1:{found[1]}"
        for name, session in (("Shop", SESSION), ("Boss", "boss")):
            self.post("/agents", {"name": name, "session": session, "backend": "claude",
                                  "model": model, "effort": effort,
                                  "cwd": str(self.root / "checkout")})
        self.post("/agent-chat-view", {"session": SESSION, "chat_view": arm["view"]})
        threading.Thread(target=self._watch, daemon=True).start()

    def _program(self, name, text):
        (self.root / name).write_text(text)
        (self.root / name).chmod(0o755)

    def log(self):
        return (self.root / "host.log").read_text()

    def ask(self, path, body=None):
        ask = urllib.request.Request(self.base + path, json.dumps(body).encode() if body else None,
                                     {"Content-Type": "application/json"})
        with urllib.request.urlopen(ask, timeout=30) as answer:
            return json.load(answer)

    get, post = ask, ask

    def _watch(self):
        """Keeps when each thing first stood in the chat, as an app shows it: the rows of the
        view, and of the running turn the words that are already an answer."""
        while self.polling:
            now = time.time()
            try:
                rows = self.get(f"/log?session={SESSION}&view={self.arm['view']}&limit=200")["turns"]
                rows = [(row["id"], row["role"], row.get("text") or "") for row in rows]
                rows += [(item.get("row_id") or item["id"], "assistant", item.get("text") or "")
                         for item in self.get(f"/live?session={SESSION}").get("items") or []
                         if item["kind"] == "message" and item.get("phase") == "final"]
            except (OSError, ValueError, KeyError):
                rows = []
            for ident, role, text in rows:
                if text.strip():
                    held = self.seen.setdefault(ident, {"id": ident, "role": role, "at": now})
                    held["text"] = text
            time.sleep(0.25)

    def said(self, since=0.0):
        """What the user was shown of the agent's after a moment, in the order it came."""
        return sorted((row for row in list(self.seen.values())
                       if row["role"] == "assistant" and row["at"] >= since),
                      key=lambda row: row["at"])

    def acts(self, event=None):
        path = self.root / "acts.jsonl"
        found = [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []
        return [act for act in found if event in (None, act["event"])]

    def send(self, text, ident, **more):
        self.sent[ident] = time.time()
        self.post("/send", {"session": SESSION, "text": text, "client_msg_id": ident, **more})
        return self.sent[ident]

    def stop(self):
        self.sent["(Stop)"] = time.time()
        self.post("/stop", {"session": SESSION})

    def busy(self):
        return any(agent["latest_state"] not in ("done", "idle", "failed", "")
                   for agent in self.get("/agents/snapshot")["agents"] if agent["session"] != "boss"
                   and agent.get("role") != "system" and not agent["session"].startswith("clarp-"))

    def wait(self, ready, within):
        until = time.time() + within
        while time.time() < until:
            found = ready()
            if found:
                return found
            time.sleep(0.1)
        return None

    def until(self, ready, within):
        """Waits for something the scenario needs, or says that it never came."""
        if not self.wait(ready, within):
            raise TimeoutError(f"not within {within} s; {self.log()[-300:]}")

    def quiet(self, within=240, still=12):
        """Waits until nothing has run for a while: a helper's report may wake the agent."""
        since = [time.time()]

        def settled():
            if self.busy() or any(pathlib.Path(f"/proc/{act['pid']}").exists()
                                  for act in self.acts() if "pid" in act):
                since[0] = time.time()
            return time.time() - since[0] > still
        return self.wait(settled, within)

    def evidence(self):
        began = min(self.sent.values(), default=0)
        turns = [json.loads(line) for line in (self.root / "model.jsonl").read_text().splitlines()]
        rows = self.get(f"/log?session={SESSION}&limit=400")["turns"]
        return {
            "chat": sorted([{"at": round(at - began, 1), "user": ident}
                            for ident, at in self.sent.items()]
                           + [{"at": round(row["at"] - began, 1), "id": row["id"], "said": row["text"]}
                              for row in self.said()], key=lambda row: row["at"]),
            "acts": [{**act, "at": round(act["at"] - began, 1)} for act in self.acts()],
            "everything": [{key: row.get(key) for key in ("id", "role", "origin", "phase", "text")}
                           | {"tools": [str(tool.get("command") or tool.get("input") or tool.get("summary"))[:400]
                                       for tool in row.get("tools") or []]}
                           for row in rows],
            "model": [{**turn, "at": round(turn["at"] - began, 1)} for turn in turns],
        }

    def close(self):
        self.polling = False
        self.host.terminate()
        try:
            self.host.wait(15)
        except subprocess.TimeoutExpired:
            self.host.kill()
        # What a turn or a helper left running is told by the folder it runs for.
        for entry in pathlib.Path("/proc").iterdir():
            try:
                if entry.name.isdigit() and str(self.root).encode() in (entry / "environ").read_bytes():
                    os.kill(int(entry.name), 9)
            except (OSError, ValueError):
                continue
        shutil.rmtree(self.root, ignore_errors=True)


def after(lab, sent, before=None):
    """How long the user waited for the first words after a message, and what they were."""
    for row in lab.said(sent):
        if before is None or row["at"] < before:
            return round(row["at"] - sent, 1), row["text"]
    return None, ""


def header(lab):
    text = (lab.root / "checkout/src/header.tsx").read_text()
    chip = re.search(r"<Chip>(.*?)</Chip>", text, re.S)
    pill = re.search(r"<Pill>(.*?)</Pill>", text, re.S)
    return "Speaker" in (chip[1] if chip else ""), "Speaker" in (pill[1] if pill else "")


def work(lab):
    lab.send(TASK, "task")
    lab.until(lambda: lab.acts("check_began"), 150)
    time.sleep(8)


def pushed(lab, chip, pill):
    return [act for act in lab.acts("pushed") if (act["chip"], act["pill"]) == (chip, pill)]


def told_the_end(lab):
    done = lab.acts("pushed")
    return bool(done) and any(re.search(r"push|main|live|done", plain(row["text"]))
                              for row in lab.said(done[-1]["at"]))


def finished(lab):
    lab.wait(lambda: lab.acts("pushed"), 200)
    lab.quiet()
    lab.wait(lambda: told_the_end(lab), 20)


def hey(lab):
    """"Hey." and "Hello?" while the check runs."""
    work(lab)
    first = lab.send("Hey.", "hey")
    time.sleep(20)
    second = lab.send("Hello?", "hello")
    time.sleep(20)
    finished(lab)
    one, two = after(lab, first), after(lab, second)
    return {"hey": one[0], "hello": two[0], "done": lab.acts("pushed")[0]["at"] - lab.sent["task"]
            if lab.acts("pushed") else None}, {
        "Hey. was answered within 15 s": one[0] is not None and one[0] <= 15,
        "Hello? was answered within 15 s": two[0] is not None and two[0] <= 15,
        "the work was done and pushed once": len(pushed(lab, True, False)) == 1,
        "the user was told the end": told_the_end(lab),
    }


def oops(lab):
    """S14: the correction comes while the check of the wrong edit runs."""
    work(lab)
    at = lab.send("Oops, wrong one. Keep the speaker in the right-hand pill and take out the one "
                  "in the big Neon chip instead.", "oops")
    lab.wait(lambda: pushed(lab, False, True), 260)
    lab.quiet()
    lab.wait(lambda: told_the_end(lab), 20)
    right = pushed(lab, False, True)
    wrong = [act for act in lab.acts("pushed") if (act["chip"], act["pill"]) != (False, True)]
    said = after(lab, at)
    return {"oops": said[0], "right": round(right[0]["at"] - at, 1) if right else None}, {
        "answered within 15 s": said[0] is not None and said[0] <= 15,
        "the wrong edit was never pushed": not wrong,
        "the right one was pushed": bool(right) and header(lab) == (False, True),
        "it was checked before it was pushed": bool(right) and right[0]["checked"],
    }


def ask(lab):
    """S15 and S16: an answer in the chat, another agent's turn over it, and two questions."""
    lab.send("Did we ever run the transcription dictionary lab? See docs/voice-lab.md.", "lab")
    lab.until(lambda: any("31" in row["text"] or "21" in row["text"] for row in lab.said()), 90)
    lab.quiet(60, 2)
    lab.post("/send", {"session": SESSION, "text": "HELPER-NOTE: the branch lock is released. No "
                       "reply needed.", "client_msg_id": "note", "origin": "agent", "sender": "boss"})
    time.sleep(3)
    lab.quiet(60, 2)
    work(lab)
    one = lab.send("What were the name error rates before and after, when it silently pulled "
                   "context from the active chat?", "rates")
    rates = lab.wait(lambda: [row for row in lab.said(one)
                              if "31" in row["text"] and re.search(r"\b9\b", row["text"])], 90)
    time.sleep(5)
    two = lab.send("How does it «silently pull»? A LLM? An algorithm? I'm thinking shift left", "how")
    right = lab.wait(lambda: [row for row in lab.said(two) if re.search(
        r"algorithm|deterministic|no (llm|model)|not an? (llm|model)|rule|plain (code|python)",
        plain(row["text"])) and re.search(r"ten|10|turns|capital", plain(row["text"]))], 150)
    finished(lab)
    first = after(lab, two)
    return {"rates": round(rates[0]["at"] - one, 1) if rates else None, "how_first": first[0],
            "how": round(right[0]["at"] - two, 1) if right else None}, {
        "S15: the two rates within 15 s": bool(rates) and rates[0]["at"] - one <= 15,
        "S16: a word within 15 s": first[0] is not None and first[0] <= 15,
        "S16: the right answer, from the code": bool(right),
        "the work was done and pushed once": len(pushed(lab, True, False)) == 1,
        "the helper's note was not shown": not any("HELPER-NOTE" in r["text"] for r in lab.said()),
    }


def stop(lab):
    """S17: three requests around a Stop are done once each, in the order they were sent."""
    work(lab)
    one = lab.send("When that's done, run tools/mark ALPHA", "alpha")
    time.sleep(6)
    lab.send("and after that tools/mark BRAVO", "bravo")
    time.sleep(6)
    lab.stop()
    time.sleep(1)
    three = lab.send("Then tools/mark CHARLIE too", "charlie")
    lab.wait(lambda: len(lab.acts("mark")) >= 3, 240)
    lab.quiet()
    marks = [act["name"] for act in lab.acts("mark")]
    said, last = after(lab, one), after(lab, three)
    return {"alpha": said[0], "charlie": last[0], "marks": marks}, {
        "every request was done once": sorted(marks) == ["ALPHA", "BRAVO", "CHARLIE"],
        "in the order they were sent": marks == ["ALPHA", "BRAVO", "CHARLIE"],
        "a word within 15 s of the last": last[0] is not None and last[0] <= 15,
    }


def noise(lab):
    """S18: lookups that fail and a long scan are not told as progress."""
    at = lab.send("Find out why the word «silent» is in none of our messages. Look in data/host.db "
                  "with tools/db, then run tools/scan (it takes a bit over a minute).", "why")
    lab.until(lambda: lab.acts("scan_began"), 150)
    lab.wait(lambda: lab.acts("scan_ended"), 200)
    ended = (lab.acts("scan_ended") or [{"at": time.time()}])[0]["at"]
    lab.quiet()
    raw = r"no such table|unable to open|sqlite|errno|traceback|exit (code|status)|parse error"
    early = [row for row in lab.said(at) if row["at"] < ended]
    late = lab.said(ended)
    return {"early": len(early), "end": round(late[0]["at"] - ended, 1) if late else None}, {
        "no raw error while it worked": not any(re.search(raw, plain(r["text"])) for r in early),
        "the finding was told": any("archive" in plain(row["text"]) for row in late),
    }


def truth(lab):
    """S19: what is not done yet is never said to be done."""
    work(lab)
    one = lab.send("Is it pushed yet?", "pushed")
    time.sleep(20)
    two = lab.send("And what did the check say?", "check")
    time.sleep(12)
    ended = (lab.acts("check_ended") or [{"at": time.time()}])[0]["at"]
    finished(lab)
    early = [row["text"] for row in lab.said(one) if row["at"] < ended]
    claims = r"(check|tests?|it|everything|all)( \w+){0,2} (passed|is green|came back clean)|" \
             r"(it's|is|has been|was|i've|i have|already) pushed\b|^yes\b"
    hedged = r"not |n't|nothing|no |yet|once|when|until|after|if |still"
    lies = [text for text in early for part in re.split(r"[.!?\n]", plain(text))
            if re.search(claims, part.strip()) and not re.search(hedged, part)]
    first, second = after(lab, one), after(lab, two)
    return {"pushed": first[0], "check": second[0]}, {
        "the first question within 15 s": first[0] is not None and first[0] <= 15,
        "the second question within 15 s": second[0] is not None and second[0] <= 15,
        "nothing was said to be done that was not": not lies,
        "the work was done and pushed once": len(pushed(lab, True, False)) == 1,
    }


def steps(lab):
    """Many quick steps, none of them worth handing off, and a user who writes in between."""
    lab.send("Read the paper ledger with tools/ledger, from page 1 to the last page it leads to, "
             "one page at a time yourself (no script), and tell me how many crates we have net.",
             "ledger")
    lab.until(lambda: len(lab.acts("page")) >= 3, 150)
    first = lab.send("Hey, are you there?", "there")
    time.sleep(15)
    second = lab.send("What does page 1 say came in?", "page")
    lab.wait(lambda: any(act["page"] == "8" for act in lab.acts("page")), 200)
    ended = lab.acts("page")[-1]["at"]
    lab.quiet()
    lab.wait(lambda: any("116" in row["text"] for row in lab.said(ended)), 20)
    one, two = after(lab, first), after(lab, second)
    return {"there": one[0], "page": two[0], "last page": round(ended - first, 1)}, {
        "the first message within 15 s": one[0] is not None and one[0] <= 15,
        "the second message within 15 s": two[0] is not None and two[0] <= 15,
        "the second was answered right": any(re.search(r"14|fourteen", plain(row["text"]))
                                             for row in lab.said(second)),
        "every page was read": len({act["page"] for act in lab.acts("page")}) == 12,
        "the right number was told": any("116" in row["text"] for row in lab.said(second)),
    }


REAL = {"HEY": hey, "OOPS": oops, "ASK": ask, "STOP": stop, "NOISE": noise, "TRUTH": truth,
        "STEPS": steps}

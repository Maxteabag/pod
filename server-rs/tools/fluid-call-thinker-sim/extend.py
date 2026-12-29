#!/usr/bin/env python3
"""Replay the same final utterances with three additional warm Neon sessions."""

import hashlib
import json
import os
import tempfile
import time
from pathlib import Path

from compare import CASES, NEON, OUT, Neon, answer, history, seed

EXTRA = {"medium": "gemini-4-neon-medium", "low": "gemini-4-neon-low", "short_high": NEON}
BASE = OUT / "fluid-call-four-results.json"
CHECKPOINT = OUT / "fluid-call-seven-raw.json"


def store(run):
    temp = CHECKPOINT.with_suffix(".pending")
    temp.write_text(json.dumps(run, ensure_ascii=False, indent=2) + "\n")
    temp.replace(CHECKPOINT)


def main():
    os.umask(0o077)
    if os.nice(0) < 19:
        os.nice(19)
    run = json.loads(BASE.read_text())
    h = history(4400)
    assert hashlib.sha256(h.encode()).hexdigest() == run["history_sha256"]
    assert set(run["cases"]) == set(CASES)
    for key, c in run["cases"].items():
        assert c["final"] == " ".join(CASES[key][2])
        assert set(c["arms"]) == set(run["models"])
    run["models"].update(EXTRA)
    run["extension"] = {
        "base_sha256": hashlib.sha256(BASE.read_bytes()).hexdigest(),
        "short_high_history_chars": 60000,
        "order": [],
    }
    with tempfile.TemporaryDirectory(dir=OUT, prefix="fluid-seven-") as tmp:
        began = time.monotonic()
        neon = Neon(Path(tmp))
        try:
            agents = {}
            for name, model in EXTRA.items():
                print("warming", name, model, flush=True)
                agents[name] = neon.session(model)
                if len(agents) == 1:
                    run["extension"]["observed_first_bind_s"] = round(time.monotonic() - began, 4)
                material = h[-60000:] if name == "short_high" else h
                run["seeds"][name] = [
                    seed(agents[name], material[i : i + 180000]) for i in range(0, len(material), 180000)
                ]
                total = run["seeds"][name][-1]["totalTokens"]
                if name == "short_high":
                    assert total <= 60000
                else:
                    assert 270000 < total < 330000
                run["warm_tokens"][name] = total
                store(run)
            for i, (key, c) in enumerate(run["cases"].items()):
                order = list(EXTRA)
                for name in order[i % 3 :] + order[: i % 3]:
                    run["extension"]["order"].append([key, name])
                    print("starting", key, name, flush=True)
                    t = answer(neon, agents[name], name, c["final"], None)
                    c["arms"][name] = t
                    store(run)
                    print(key, name, t["text_s"], t["answer"], flush=True)
        finally:
            neon.close()


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""A `claude` that takes as long as the models of a real evening took, and knows the talks by heart.

With it (`run.py --recorded`) a run says what the way of asking costs, whatever the network does today,
and costs nothing. It proves nothing about what a model understands. The Host asks it as it asks `claude`.
"""

import json
import random
import re
import sys
import time
from pathlib import Path

sys.path[:0] = [str(Path(__file__).resolve().parent), str(Path(__file__).resolve().parents[1])]

# Milliseconds of every reading in the run log of a real Host, 28 Dec 2026: 85 of the model that listens
# (Fast tier, a new `agy acp` each time), 18 of the one that acts (Deep tier, a new `claude -p`).
LISTENED = [3987, 4100, 4326, 5316, 5317, 4439, 4468, 4170, 4660, 4440, 5198, 4196, 6660, 6258, 4595, 4934, 5499,
            11157, 4784, 5455, 4082, 4857, 4708, 4454, 4449, 4715, 5142, 4929, 5109, 5282, 4905, 5070, 5517, 6041,
            5844, 5028, 4423, 5048, 6620, 11829, 6690, 7041, 4421, 4145, 4065, 4689, 4674, 4078, 4082, 4607, 4008,
            4288, 4046, 4217, 4832, 5496, 4821, 4805, 6509, 5709, 5935, 6164, 9709, 6199, 6918, 7006, 6907, 7915,
            7115, 4340, 4554, 5290, 5064, 5993, 6711, 5905, 4645, 6415, 6920, 4966, 5253, 4923, 4490, 6539, 4841]
ACTED = [3721, 5307, 4655, 6895, 3298, 3237, 5384, 6039, 3501, 7545, 2697, 4195, 5937, 5292, 4767, 3829, 3297, 3882]
PARAMS = {"agent.message": {"session": "harbor-web", "text": "As asked."}, "open.video": {"id": "vid-harbor-tour"},
          "setting.set": {"key": "appearance.theme", "value": "harbor-dark"}, "lockdown.note_add": {"text": "As asked."},
          "open.dashboard": {"id": "greenhouse"}, "artifact.delete": {"id": "vid-crane"}}


def plain(text: str) -> str:
    return " ".join(re.findall(r"\w+", text.lower()))


def by_heart() -> list[tuple[str, str]]:
    """Every request of the talks: its command, and the sentence that asks for it."""
    import talks
    found = []
    for text in talks.ALL.values():
        parts = re.split(r"\|([a-z_.]+)\|", re.sub(r"~[\d.]+~", "", text))
        found += [(what, plain(re.split(r"[.?!~]\s+", said.strip())[-1])) for said, what in zip(parts[::2], parts[1::2])]
    return found


def main() -> None:
    if "--version" in sys.argv:
        print("0.0.0")
        return
    if "--input-format" in sys.argv:
        sys.exit("The recorded times are of questions asked by themselves: it does not stay for a conversation.")
    asked = sys.stdin.read()
    given = json.loads(asked[asked.index("INPUT:\n") + 7:asked.rindex("\nReturn only")])
    listens = '"wake"' in asked[asked.rindex("\nReturn only"):]
    time.sleep(random.choice(LISTENED if listens else ACTED) / 1000)
    said = plain(" ".join([row["text"] for row in given["stream"]] + [given["unsettled"]]))
    done = {plain(row["because"]) for row in given["done"]}
    want = [(what, words) for what, words in by_heart() if words in said and words not in done]
    told = {"wake": bool(want)} if listens else {"actions": [
        {"do": what, "params_json": json.dumps(PARAMS.get(what, {})), "segment": None, "because": words, "chip": "As asked",
         "ask_first": False} for what, words in want]}
    print(json.dumps(told))


if __name__ == "__main__":
    main()

"""Build-independent checks for bench-log-poll.py. Only use with its disposable fleet."""
import json
from pathlib import Path
import shlex
import time


def expected_ids(name, last):
    """Reference row order from the fixture recipe, independent of either binary."""
    if name == "at_head":
        return []
    if name == "short_delta":
        return ["u-1"]
    if name in ("delta", "short_conversation"):
        return [f"r-{last}-final"]
    count = {"small": 1, "since_after": 10, "casual": 20}.get(name, 100)
    stop = 4999 if name == "older" else last
    newest = []
    for n in range(stop, 0, -1):
        if name in ("tail", "cached", "conversation", "older", "casual") and n != last and n % 4 == 0:
            continue
        newest.append(f"r-{n}-final")
        if name not in ("conversation", "older", "casual"):
            newest.extend(f"r-{n}-{i}" for i in (3, 2, 1))
        if n != last:
            newest.append(f"u-{n}")
        if len(newest) >= count:
            break
    return newest[:count][::-1]


def verify_page(page, name, expected):
    rows = page["turns"]
    actual = [row["id"] for row in rows]
    if page["missing"] or actual != expected:
        raise AssertionError((name, "unexpected row IDs", actual[:5], expected[:5]))
    if name in ("tail", "cached", "conversation", "older"):
        if not any("hidden_before" in row for row in rows):
            raise AssertionError((name, "no hidden coordination gap"))
    if name in ("conversation", "older", "delta", "casual"):
        for row in rows:
            if row["role"] == "assistant" and row["turn"]["status"] != "completed":
                raise AssertionError((name, "missing completed answer"))


def scripted_turn(host, root, number):
    """Observe the actual stdin and stdout of Scripted::echo, outside all poll timings."""
    shell = root / "bin/sh"
    if not shell.is_symlink() or shell.readlink() != Path("/bin/sh"):
        raise RuntimeError("unexpected scratch shell")
    shell.unlink()
    incoming = root / "prompt"
    outgoing = root / "output"
    src, dst = (shlex.quote(str(p)) for p in (incoming, outgoing))
    with shell.open("x") as f:
        f.write(f"""#!/bin/sh
/bin/cat > {src} || exit 1
/bin/sh "$@" < {src} > {dst}
rc=$?
/bin/cat {dst}
exit "$rc"
""")
    shell.chmod(0o700)
    message = f"Return synthetic receipt {number:04d} for the completed task."
    message += " The blue sample passed the final check." * (0, 2, 8, 32)[number % 4]
    host.client.ask("POST", "/send", {
        "session": "sample-001", "text": message, "client_msg_id": f"receipt-{number}",
    })
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        page = host.client.json("GET", "/log?session=sample-001&limit=3&delivery_since=0")
        rows = page["turns"]
        if len(rows) >= 2 and rows[-2]["text"] == message and rows[-1].get("turn"):
            if rows[-1]["text"] != message or rows[-1]["turn"]["status"] != "completed":
                raise AssertionError("scripted echo did not complete correctly")
            prompt, output = incoming.read_text(), outgoing.read_text()
            if message not in prompt or output.rstrip() != message:
                raise AssertionError("scripted tool transcript mismatch")
            return prompt, output
        time.sleep(0.025)
    raise RuntimeError(("scripted echo did not settle", incoming.exists(), outgoing.exists()))


def count_tokens(tokenizer, captures):
    """Tokenize the exact provider-boundary bytes offline. No provider API is called."""
    import subprocess
    if captures[0] != captures[1]:
        raise AssertionError("paired tool transcripts differ")
    for side, turns in enumerate(captures):
        texts = [text for pair in turns for text in pair]
        counts = json.loads(subprocess.check_output([tokenizer], input=json.dumps(texts).encode()))
        if len(counts) != len(texts):
            raise AssertionError("incomplete tokenizer results")
        totals = [sum(counts[i:i + 2]) for i in range(0, len(counts), 2)]
        print("scripted", side, "successful", len(turns), "of", len(turns), "cl100k_base",
              "in", sum(counts[::2]), "out", sum(counts[1::2]), "tokens/turn", sum(totals) / len(turns))

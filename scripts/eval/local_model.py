"""Optional, explicitly selected local LLM. Only synthetic inputs on container loopback."""

import http.client
import json
import sys
from pathlib import Path


def ready():
    conn = http.client.HTTPConnection("127.0.0.1", 18822, timeout=3)
    try:
        conn.request("GET", "/health")
        return conn.getresponse().status == 200
    except OSError:
        return False
    finally:
        conn.close()


def infer(prompt, schema=None):
    request = {
        "messages": [{"role": "user", "content": prompt}],
        "temperature": 0,
        "stream": False,
        "response_format": {"type": "json_object"},
    }
    if schema:
        request["response_format"]["schema"] = schema
    conn = http.client.HTTPConnection("127.0.0.1", 18822, timeout=45)
    try:
        conn.request(
            "POST",
            "/v1/chat/completions",
            json.dumps(request),
            {"Content-Type": "application/json"},
        )
        response = conn.getresponse()
        if response.status != 200:
            raise RuntimeError("local inference HTTP " + str(response.status))
        payload = json.loads(response.read())
        return payload["choices"][0]["message"]["content"], payload["usage"]
    finally:
        conn.close()


def once():
    # Preserve the Host-generated instructions and output schema. Only the
    # CLI framing is synthesized. Keep the actual prompt, reply and usage.
    prompt = sys.stdin.read()
    schema = None
    if "--output-schema" in sys.argv:
        path = Path(sys.argv[sys.argv.index("--output-schema") + 1])
        schema = json.loads(path.read_text())
        prompt = (path.parent / "instructions.txt").read_text() + "\n" + prompt
    reply, usage = infer(prompt, schema)
    with Path("/tmp/qwen-calls").open("a") as f:
        print(json.dumps({"prompt": prompt, "reply": reply, "usage": usage}), file=f)
    print(
        json.dumps(
            {
                "type": "item.completed",
                "item": {"type": "agent_message", "text": reply, "id": "result"},
            }
        )
    )
    print(
        json.dumps(
            {
                "type": "turn.completed",
                "usage": {
                    "input_tokens": usage["prompt_tokens"],
                    "output_tokens": usage["completion_tokens"],
                },
            }
        )
    )

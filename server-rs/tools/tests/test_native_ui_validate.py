"""The offline check of a native UI spec refuses what the Host refuses, and answers whatever it is given."""
import json
from pathlib import Path
import subprocess
import sys

import pytest

TOOLS = Path(__file__).resolve().parents[1]
CARD = {"blocks": [{"type": "card", "body": "hello"}]}


def check(tmp_path, content):
    file = tmp_path / "spec.json"
    file.write_bytes(content if isinstance(content, bytes) else json.dumps(content).encode())
    ran = subprocess.run([sys.executable, "-B", str(TOOLS / "native-ui-lab.py"), "validate", str(file), "--json"],
                         capture_output=True, text=True, timeout=30)
    assert ran.stderr == "" and ran.returncode in (0, 1)
    said = json.loads(ran.stdout)
    assert said["valid"] == (ran.returncode == 0)
    return [(found["path"], found["code"]) for found in said["diagnostics"]]


@pytest.mark.parametrize("definition", [
    CARD,
    {"spec": CARD, "type_id": "build-status", "name": "Build status", "command": "./status", "refresh_interval_sec": 5},
    {"desktop_only": True, "desktop_layout": CARD},
    # 128 KiB is counted in UTF-8, as the Host counts it: this is 90 KB, and 180 KB with escapes.
    {"blocks": [{"type": "card", "body": "ø" * 45_000}]},
])
def test_what_the_host_takes_passes(tmp_path, definition):
    assert check(tmp_path, definition) == []


@pytest.mark.parametrize("extra, found", [
    ({"title": "Build"}, ("$.title", "UNKNOWN_FIELD")),
    ({"type_id": "build-status"}, ("$.name", "MISSING_REQUIRED_FIELD")),
    ({"type_id": ["x"]}, ("$.type_id", "INVALID_TYPE_ID")),
    ({"name": "x" * 121}, ("$.name", "INVALID_NAME")),
    ({"command": "  "}, ("$.command", "INVALID_HOOK")),
    ({"action_command": "x" * 16_385}, ("$.action_command", "INVALID_HOOK")),
    ({"desktop_only": "yes"}, ("$.desktop_only", "EXPECTED_BOOLEAN")),
    # A list or an object where a word belongs is a mistake to report, not a crash.
    ({"schema": ["pod_ui_v2"]}, ("$.schema", "UNSUPPORTED_SCHEMA")),
    ({"parameters": {"ready": {"type": "number"}}}, ("$.parameters.ready", "INVALID_PARAMETER_TYPE")),
])
def test_what_the_host_refuses_beside_the_layout_is_reported(tmp_path, extra, found):
    assert check(tmp_path, {**CARD, **extra}) == [found]


@pytest.mark.parametrize("block, code", [
    ({"type": "chart", "style": {}, "items": [{"label": "a", "value": 1}]}, "UNSUPPORTED_CHART_STYLE"),
    ({"type": "image", "src": "https://["}, "INVALID_MEDIA_SRC"),
    ({"type": "actions", "items": [{"label": "a", "action": {"type": "open_url", "url": "https://["}}]}, "INVALID_ACTION_URL"),
])
def test_a_value_of_the_wrong_shape_in_a_block_is_reported(tmp_path, block, code):
    assert code in [said for _path, said in check(tmp_path, {"blocks": [block]})]


@pytest.mark.parametrize("content", [b"\xff\xfe", b"{", b"[" * 200_000])
def test_a_file_that_is_no_json_text_is_reported(tmp_path, content):
    assert check(tmp_path, content) == [("$", "PARSE_ERROR")]

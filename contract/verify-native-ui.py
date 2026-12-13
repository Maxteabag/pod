#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["jsonschema>=4.18,<5"]
# ///
"""Validate the portable fixtures and, optionally, a disposable lab's wire.json."""

import argparse
import json
from pathlib import Path

from jsonschema import Draft202012Validator

ROOT = Path(__file__).resolve().parent


def load(path):
    def unique(pairs):
        result = dict(pairs)
        if len(result) != len(pairs):
            raise ValueError(f"duplicate object key in {path}")
        return result

    return json.loads(path.read_text(), object_pairs_hook=unique)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("wire", nargs="?", type=Path)
    args = cli.parse_args()
    schema = load(ROOT / "schemas/pod-ui-v1.json")
    events = load(ROOT / "schemas/sse.json")
    for definition in [schema, events]:
        Draft202012Validator.check_schema(definition)
    ui = Draft202012Validator(schema)
    event = Draft202012Validator(events["$defs"]["artifact_updated"])
    layout = {"blocks": [{"type": "card", "body": "Check"}]}
    saved = {"type_id": "labs-command", "name": "Lab", "spec": layout}
    detail = {
        "schema": "pod_ui_v1",
        "revision": 1,
        "spec": layout,
        "data": {},
        "definition": saved,
    }
    preview = {
        "type": "native_ui",
        "artifact_id": "lab",
        "preview_only": True,
        "schema": "pod_ui_v1",
        "revision": 1,
        "spec": layout,
    }
    good = [
        load(ROOT / "fixtures/pod-labs-command.json"),
        load(ROOT / "fixtures/pod-ui-gallery.json"),
        layout,
        saved,
        detail,
        preview,
        dict(saved, command=None),
        {"type_id": "lab", "source": "org", "data": {}},
        {"desktop_only": True, "desktop": layout},
        {
            "type_id": "lab",
            "name": "Lab",
            "desktop_only": True,
            "desktop_layout": layout,
        },
        {
            "header": "{{header}}",
            "blocks": [
                {"type": "list", "rows": "{{items}}"},
                {"type": "table", "items": [["Oslo"]], "headers": ["Region"]},
            ],
        },
    ]
    bad = [
        {},
        {"blocks": [{"type": "webview"}]},
        {"blocks": [{"type": "list", "items": [], "rows": []}]},
        {"blocks": [{"type": "table", "headers": ["Error"]}]},
        {"blocks": [{"type": "table", "headers": ["A"], "items": [], "rows": []}]},
        {"blocks": [{"type": "actions", "items": [{"label": "No action"}]}]},
        {"blocks": [{"type": "chart", "style": "unknown", "items": []}]},
        dict(saved, type_id="../test"),
        dict(saved, parameters={"invalid_": "string"}),
        dict(saved, desktop=layout, desktop_layout=layout),
        dict(detail, revision=0),
        dict(detail, source="org", type_id="lab", portable_digest="a" * 64),
        dict(detail, definition=dict(saved, command="private")),
        dict(preview, data={}),
        dict(preview, command="private"),
    ]
    for value in good:
        ui.validate(value)
    for index, value in enumerate(bad):
        if ui.is_valid(value):
            raise ValueError(f"unexpected success for invalid example {index}")
    print(f"PASS Draft 2020-12 · {len(good)} valid and {len(bad)} rejected examples")
    if args.wire:
        wire = load(args.wire)
        for name in [
            "flat-v1",
            "summary-v1",
            "opened",
            "updated",
            "local",
            "org",
            "catalog",
        ]:
            ui.validate(wire[name])
        event.validate(wire["event"])
        event.validate(wire["discard"])
        if (
            wire["discard"]["revision"] != wire["org"]["revision"]
            or "deleted_at" not in wire["discard"]
        ):
            raise ValueError("missing discard marker at the last content revision")
        if wire["event"]["revision"] != wire["updated"]["revision"]:
            raise ValueError("event revision does not match detail")
        if wire["org"]["spec"] != wire["local"]["spec"]:
            raise ValueError("the two Hosts rendered different mobile specifications")
        print(
            "PASS both previews, four bound instances, Org definition and SSE events for update and discard"
        )


if __name__ == "__main__":
    main()

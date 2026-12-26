#!/usr/bin/env python3
"""Fast offline compiler/validator for pod_ui_v1 and pod_ui_v2 JSON specs.

Produces structured diagnostics (`path`, `code`, `message`, `hint`) matching
`contract/pod-ui-v1/src/diagnostics.rs` in <50ms using only the Python stdlib.
"""

from __future__ import annotations

import json
import re
import sys
import time
from pathlib import Path
from typing import Any
from urllib.parse import urlparse

MAX_SPEC_BYTES = 128 * 1024
SUPPORTED_SCHEMAS = {"pod_ui_v1", "pod_ui_v2"}
RESERVED_TYPE_IDS = {
    "native_ui", "decision", "html_form", "render_spec", "plan", "document",
    "research", "data", "code_change", "release", "directory", "workflow_run",
    "file", "report", "image", "image_gallery", "live_task", "event",
    "countdown", "story", "audio", "video", "question",
}
SLUG_RE = re.compile(r"^[a-z][a-z0-9_-]{0,62}[a-z0-9]$")
FIELD_RE = re.compile(r"^[a-z](?:[a-z0-9_]{0,62}[a-z0-9])?$")
EXACT_TOKEN_RE = re.compile(r"^\{\{\s*([a-z](?:[a-z0-9_]{0,62}[a-z0-9])?)\s*\}\}$")
CHART_STYLES = {"bar", "bars", "horizontal_bars", "line", "sparkline"}
PARAM_TYPES = {"string", "number", "boolean", "array", "object"}
ACTION_TYPES = {"refresh", "action", "drill_down", "open_chat", "send_agent", "open_url"}
MAX_INLINE_DRILL_DEPTH = 3
BLOCK_TYPES = {
    "header", "hero", "grid", "disclosure", "metrics", "kpi", "stats",
    "progress", "gauges", "chart", "bars", "sparkline", "list", "rows",
    "table", "pills", "tags", "status", "actions", "buttons", "card",
    "kv", "key_value", "code", "diff", "markdown", "timeline", "tabs",
    "collapsible", "divider", "split", "columns", "filter_bar", "input",
    "image", "audio", "video",
}
DASH_ID_RE = re.compile(r"^[a-z0-9_-]+$")
DEFINITION_FIELDS = {
    "schema", "type_id", "name", "spec", "desktop_layout", "desktop", "desktop_only",
    "parameters", "command", "action_command", "refresh_interval_sec",
}
LAYOUT_FIELDS = {"header", "blocks", "sections"}
MAX_NAME_CHARS = 120
MAX_HOOK_BYTES = 16_384


def _url(raw: str) -> Any:
    """The parsed URL, or None where it is none (`https://[` raises)."""
    try:
        return urlparse(raw)
    except ValueError:
        return None


def _is_safe_media_src(raw: Any) -> bool:
    if not isinstance(raw, str):
        return False
    s = raw.strip()
    if not s or any(ord(ch) < 0x20 or ord(ch) == 0x7F for ch in s) or "\\" in s:
        return False
    lower = s.lower()
    if "%2e%2e" in lower or "%2f.." in lower or "..%2f" in lower:
        return False
    if lower.startswith("https://"):
        parsed = _url(s)
        return bool(parsed and parsed.scheme == "https" and parsed.hostname and not parsed.username and parsed.password is None)
    if s.startswith("//") or ":" in s:
        return False
    path_only = s.split("?", 1)[0].split("#", 1)[0]
    if ".." in path_only.split("/"):
        return False
    if path_only.startswith("/dashboards/"):
        rest = path_only[len("/dashboards/"):]
        if "/assets/" not in rest:
            return False
        dash_id, tail = rest.split("/assets/", 1)
        return bool(dash_id and DASH_ID_RE.match(dash_id) and tail and not tail.startswith("/"))
    if path_only.startswith("/media/"):
        tail = path_only[len("/media/"):]
        return bool(tail and not tail.startswith("/"))
    if path_only.startswith("assets/"):
        tail = path_only[len("assets/"):]
        return bool(tail and not tail.startswith("/"))
    return False


def _is_int(v: Any) -> bool:
    return isinstance(v, int) and not isinstance(v, bool)


def _is_num(v: Any) -> bool:
    return isinstance(v, (int, float)) and not isinstance(v, bool)


def _is_scalar(v: Any) -> bool:
    return isinstance(v, (str, int, float, bool))


def _is_placeholder(v: Any, template: bool) -> bool:
    return template and isinstance(v, str) and bool(EXACT_TOKEN_RE.match(v))


def _diag(path: str, code: str, message: str, hint: str) -> dict[str, str]:
    return {"path": path, "code": code, "message": message, "hint": hint}


def _check_tokens(v: Any, path: str, out: list[dict[str, str]]) -> None:
    if isinstance(v, list):
        for i, item in enumerate(v):
            _check_tokens(item, f"{path}[{i}]", out)
    elif isinstance(v, dict):
        for k, val in v.items():
            _check_tokens(val, f"{path}.{k}", out)
    elif isinstance(v, str):
        text = v
        while "{{" in text:
            before, rest = text.split("{{", 1)
            if before.endswith("\\"):
                text = rest
                continue
            if "}}" not in rest:
                out.append(_diag(
                    path, "INVALID_TEMPLATE_TOKEN",
                    f'unterminated native UI template token in "{v}"',
                    "Close `{{key}}` with `}}` or escape literal braces as `\\{{`.",
                ))
                return
            token, text = rest.split("}}", 1)
            if not FIELD_RE.match(token.strip()):
                out.append(_diag(
                    path, "INVALID_TEMPLATE_TOKEN",
                    f'invalid template key `{token.strip()}` in "{v}"',
                    "Use lowercase snake_case keys inside `{{key}}`.",
                ))
                return


def _check_opt_text(obj: dict[str, Any], base: str, keys: tuple[str, ...], out: list[dict[str, str]]) -> None:
    for k in keys:
        if k in obj and obj[k] is not None and not isinstance(obj[k], str):
            out.append(_diag(
                f"{base}.{k}", "EXPECTED_STRING",
                f"`{k}` must be a string",
                f"Change `{k}` to a quoted string or remove it.",
            ))


def _check_req_text(obj: dict[str, Any], base: str, key: str, hint: str, out: list[dict[str, str]]) -> None:
    val = obj.get(key)
    if not isinstance(val, str) or not val.strip():
        out.append(_diag(f"{base}.{key}", "MISSING_REQUIRED_FIELD", f"`{key}` must be a non-empty string", hint))


def _check_action(action: Any, path: str, template: bool, allow_wrapper: bool, drill_depth: int, out: list[dict[str, str]]) -> None:
    if not isinstance(action, dict):
        out.append(_diag(path, "INVALID_ACTION", "action must be an object", 'Use `{"type": "refresh"}` or `{"type": "action", "id": "run"}`.'))
        return
    if allow_wrapper and "action" in action:
        _check_opt_text(action, path, ("label", "icon", "style"), out)
        _check_action(action["action"], f"{path}.action", template, False, drill_depth, out)
        return
    _check_opt_text(action, path, ("type", "id", "session", "text", "url", "label", "icon", "style", "title", "action_id"), out)
    kind = action.get("type") if isinstance(action.get("type"), str) else "action"
    if "url" in action and kind != "open_url":
        out.append(_diag(f"{path}.url", "INVALID_ACTION_URL", "`url` is only valid when `type` is `open_url`", 'Set `"type": "open_url"` or remove `url`.'))
    if kind == "refresh":
        pass
    elif kind == "action":
        _check_req_text(action, path, "id", 'Provide a non-empty action `id` (e.g. `"id": "deploy"`).', out)
    elif kind == "drill_down":
        if not _is_placeholder(action.get("title"), template):
            _check_req_text(action, path, "title", "Provide a breadcrumb `title` for the `drill_down` destination.", out)
        has_spec = action.get("spec") is not None
        has_action = action.get("action_id") is not None
        if not has_spec and not has_action:
            out.append(_diag(path, "MISSING_REQUIRED_FIELD", "`drill_down` requires either an inline `spec` or an on-demand `action_id`", 'Provide `"spec": {"blocks": [...]}` or `"action_id": "..."`.'))
        if has_action and not _is_placeholder(action.get("action_id"), template):
            _check_req_text(action, path, "action_id", "Provide a non-empty `action_id` string.", out)
        if has_spec and not _is_placeholder(action["spec"], template):
            if drill_depth >= MAX_INLINE_DRILL_DEPTH:
                out.append(_diag(f"{path}.spec", "DRILL_DOWN_MAX_DEPTH", "inline `drill_down` spec nesting cannot exceed 3 levels", "Use `action_id` + `payload` for on-demand drill-down beyond 3 inline levels."))
            else:
                _validate_layout(action["spec"], f"{path}.spec", template, drill_depth + 1, out)
    elif kind == "open_chat":
        _check_req_text(action, path, "session", "Provide the target agent `session` slug.", out)
    elif kind == "send_agent":
        _check_req_text(action, path, "session", "Provide the target agent `session` slug.", out)
        _check_req_text(action, path, "text", "Provide the prompt `text` to send.", out)
    elif kind == "open_url":
        raw = action.get("url")
        if raw is None:
            out.append(_diag(f"{path}.url", "MISSING_REQUIRED_FIELD", "open_url requires `url`", 'Add `"url": "https://..."`.'))
        elif not _is_placeholder(raw, template):
            parsed = _url(raw) if isinstance(raw, str) else None
            if not (parsed and parsed.scheme in ("http", "https") and parsed.hostname and not parsed.username and parsed.password is None):
                out.append(_diag(f"{path}.url", "INVALID_ACTION_URL", "open_url requires a valid http:// or https:// URL without credentials", "Use a full `https://example.com/...` URL."))
    else:
        out.append(_diag(f"{path}.type", "UNKNOWN_ACTION_TYPE", f"unknown action type `{kind}`", "Use one of: `refresh`, `action`, `drill_down`, `open_chat`, `send_agent`, `open_url`."))
    if "payload" in action and not _is_placeholder(action["payload"], template):
        p = action["payload"]
        if not (isinstance(p, dict) and all(_is_scalar(v) for v in p.values())):
            out.append(_diag(f"{path}.payload", "INVALID_ACTION_PAYLOAD", "action `payload` must be a flat object of strings, numbers, or booleans", "Flatten nested objects/arrays in `payload` into scalar key-value pairs."))


def _check_items(kind: str, obj: dict[str, Any], bp: str, template: bool, drill_depth: int, out: list[dict[str, str]]) -> None:
    if kind in ("list", "rows", "timeline"):
        if "items" in obj and "rows" in obj:
            out.append(_diag(bp, "CONFLICTING_FIELDS", f"`{kind}` cannot define both `items` and `rows`", "Keep only `items`."))
            return
        items_val = obj.get("items") if "items" in obj else obj.get("rows")
    else:
        items_val = obj.get("items")
    if items_val is None:
        out.append(_diag(f"{bp}.items", "MISSING_REQUIRED_FIELD", f"`{kind}` requires an `items` array", 'Add `"items": [...]`.'))
        return
    if _is_placeholder(items_val, template):
        return
    if not isinstance(items_val, list):
        out.append(_diag(f"{bp}.items", "EXPECTED_ARRAY", "`items` must be an array", "Provide a JSON array of item objects."))
        return
    for idx, item in enumerate(items_val):
        ip = f"{bp}.items[{idx}]"
        if not isinstance(item, dict):
            out.append(_diag(ip, "EXPECTED_OBJECT", "item must be a JSON object", "Each entry in `items` must be an object."))
            continue
        _check_opt_text(item, ip, ("title", "subtitle", "label", "key", "time", "tone", "delta", "icon", "detail", "badge", "style"), out)
        if "copyable" in item and not isinstance(item["copyable"], bool) and not _is_placeholder(item["copyable"], template):
            out.append(_diag(f"{ip}.copyable", "EXPECTED_BOOLEAN", "`copyable` must be a boolean", 'Set `"copyable": true` or `false`.'))
        if kind in ("list", "rows", "timeline"):
            _check_req_text(item, ip, "title", "Add a non-empty `title` string to each item.", out)
        elif kind in ("kv", "key_value"):
            if not any(isinstance(item.get(k), str) and item[k].strip() for k in ("key", "label", "title")):
                out.append(_diag(f"{ip}.key", "MISSING_REQUIRED_FIELD", "`kv` item requires a non-empty `key` (or `label`)", 'Add `"key": "Region"` to each `kv` item.'))
        else:
            _check_req_text(item, ip, "label", "Add a non-empty `label` string to each item.", out)
        if kind in ("metrics", "kpi", "stats", "kv", "key_value") and not _is_scalar(item.get("value")):
            out.append(_diag(f"{ip}.value", "MISSING_REQUIRED_FIELD", f"`{kind}` item requires a scalar `value`", "Set `value` to a string, number, or boolean."))
        if kind in ("chart", "bars", "sparkline", "progress", "gauges") and not (_is_num(item.get("value")) or _is_placeholder(item.get("value"), template)):
            out.append(_diag(f"{ip}.value", "EXPECTED_NUMBER", f"`{kind}` item requires a numeric `value`", "Provide a JSON number for `value` (e.g. `42`)."))
        if "max" in item and not (_is_num(item["max"]) or _is_placeholder(item["max"], template)):
            out.append(_diag(f"{ip}.max", "EXPECTED_NUMBER", "`max` must be a number", "Set `max` to a positive number (e.g. `100`)."))
        if "action" in item:
            if kind in ("kv", "key_value"):
                out.append(_diag(f"{ip}.action", "DISALLOWED_FIELD", "`kv` rows are read-only and cannot carry `action`", "Use a `list` block for actionable rows, or `copyable: true` for copyable values."))
            else:
                _check_action(item["action"], f"{ip}.action", template, False, drill_depth, out)
        elif kind in ("actions", "buttons"):
            out.append(_diag(f"{ip}.action", "MISSING_REQUIRED_FIELD", "action button requires an `action` object", 'Add `"action": {"type": "refresh"}`.'))


def _check_blocks(blocks: Any, path: str, template: bool, ids: set[str], depth: int, grid_depth: int, drill_depth: int, out: list[dict[str, str]]) -> None:
    if depth > 12:
        out.append(_diag(path, "MAX_DEPTH_EXCEEDED", "native UI layout is nested too deeply (max 12)", "Flatten deeply nested containers so the tree stays within 12 levels."))
        return
    if not isinstance(blocks, list):
        out.append(_diag(path, "EXPECTED_ARRAY", "expected a `blocks` array", 'Provide a JSON array of block objects: `[{"type": "card", "body": "..."}]`.'))
        return
    for i, block in enumerate(blocks):
        bp = f"{path}[{i}]"
        if not isinstance(block, dict):
            out.append(_diag(bp, "EXPECTED_OBJECT", "block must be a JSON object", "Each entry in `blocks` must be an object with a `type` field."))
            continue
        if "id" in block:
            bid = block["id"]
            if not isinstance(bid, str) or not bid.strip() or "{{" in bid:
                out.append(_diag(f"{bp}.id", "INVALID_ID", "block `id` must be a non-empty static string without `{{`", 'Use a static identifier like `"id": "workers-table"`.'))
            elif bid in ids:
                out.append(_diag(f"{bp}.id", "DUPLICATE_ID", f"duplicate block id `{bid}`", "Give each interactive block a unique, static `id`."))
            else:
                ids.add(bid)
        for flag in ("expanded", "dense", "filterable", "sortable", "copyable"):
            if flag in block and not isinstance(block[flag], bool) and not _is_placeholder(block[flag], template):
                out.append(_diag(f"{bp}.{flag}", "EXPECTED_BOOLEAN", f"`{flag}` must be a boolean", f'Set `"{flag}": true` or `false`.'))
        _check_opt_text(
            block, bp,
            ("type", "title", "subtitle", "body", "text", "badge", "badge_tone", "style",
             "tone", "icon", "placeholder", "eyebrow", "unit", "language", "code",
             "label", "button_label", "submit_label", "action_id", "payload_key", "selected",
             "src", "url", "alt", "caption", "poster"),
            out,
        )
        kind = block.get("type") if isinstance(block.get("type"), str) else "card"
        if kind == "hero":
            if not _is_placeholder(block.get("title"), template):
                _check_req_text(block, bp, "title", 'Add a `"title"` string to the `hero` block.', out)
            for ak in ("primary_action", "secondary_action"):
                if ak in block:
                    _check_action(block[ak], f"{bp}.{ak}", template, True, drill_depth, out)
        elif kind == "grid":
            if grid_depth + 1 > 2:
                out.append(_diag(bp, "GRID_MAX_DEPTH", "grid nesting depth cannot exceed 2", "Limit nested `grid` blocks to at most 2 levels so narrow layouts stay crisp."))
            if "columns" in block and not _is_placeholder(block["columns"], template):
                if not (_is_int(block["columns"]) and block["columns"] in (2, 3)):
                    out.append(_diag(f"{bp}.columns", "INVALID_COLUMNS", "`grid.columns` must be 2 or 3", 'Set `"columns": 2` or `"columns": 3` (or omit to default to 2).'))
            if "blocks" in block:
                _check_blocks(block["blocks"], f"{bp}.blocks", template, ids, depth + 1, grid_depth + 1, drill_depth, out)
            elif isinstance(block.get("items"), list):
                flat = []
                for entry in block["items"]:
                    if isinstance(entry, dict) and isinstance(entry.get("blocks"), list):
                        flat.extend(entry["blocks"])
                    else:
                        flat.append(entry)
                _check_blocks(flat, f"{bp}.items", template, ids, depth + 1, grid_depth + 1, drill_depth, out)
            else:
                out.append(_diag(f"{bp}.blocks", "MISSING_REQUIRED_FIELD", "`grid` requires a `blocks` array", 'Add `"blocks": [...]` inside the `grid`.'))
        elif kind == "disclosure":
            if not _is_placeholder(block.get("title"), template):
                _check_req_text(block, bp, "title", 'Add a `"title"` string to the `disclosure` block.', out)
            if "blocks" in block:
                _check_blocks(block["blocks"], f"{bp}.blocks", template, ids, depth + 1, grid_depth, drill_depth, out)
            else:
                out.append(_diag(f"{bp}.blocks", "MISSING_REQUIRED_FIELD", "`disclosure` requires a `blocks` array", 'Add `"blocks": [...]` to the `disclosure`.'))
        elif kind == "collapsible":
            if "blocks" in block:
                _check_blocks(block["blocks"], f"{bp}.blocks", template, ids, depth + 1, grid_depth, drill_depth, out)
            else:
                out.append(_diag(f"{bp}.blocks", "MISSING_REQUIRED_FIELD", "`collapsible` requires a `blocks` array", 'Add `"blocks": [...]` to the `collapsible`.'))
        elif kind == "tabs":
            if "tabs" in block and "items" in block:
                out.append(_diag(bp, "CONFLICTING_FIELDS", "`tabs` cannot define both `tabs` and `items`", "Use `tabs` (pod_ui_v2) or `items` (pod_ui_v1), not both."))
                continue
            key = "tabs" if "tabs" in block else "items"
            panes = block.get(key)
            if not isinstance(panes, list) or not panes:
                out.append(_diag(f"{bp}.{key}", "MISSING_REQUIRED_FIELD", "`tabs` requires a non-empty `tabs` (or `items`) array", 'Add `"tabs": [{"id": "overview", "label": "Overview", "blocks": [...]}]`.'))
                continue
            tab_ids: set[str] = set()
            for ti, pane in enumerate(panes):
                tp = f"{bp}.{key}[{ti}]"
                if not isinstance(pane, dict):
                    out.append(_diag(tp, "EXPECTED_OBJECT", "tab entry must be an object", 'Use `{"id": "...", "label": "...", "blocks": [...]}`.'))
                    continue
                _check_opt_text(pane, tp, ("id", "title", "label", "subtitle", "badge"), out)
                if not any(isinstance(pane.get(k), str) and pane[k].strip() for k in ("label", "title")):
                    out.append(_diag(f"{tp}.label", "MISSING_REQUIRED_FIELD", "tab requires a non-empty `label` (or `title`)", 'Add `"label": "Overview"` to the tab.'))
                tid = pane.get("id")
                if not isinstance(tid, str) or not tid.strip() or "{{" in tid:
                    out.append(_diag(f"{tp}.id", "INVALID_ID", "tab `id` must be a non-empty static string", 'Add a unique static `id`, e.g. `"id": "tab-1"`.'))
                elif tid in tab_ids:
                    out.append(_diag(f"{tp}.id", "DUPLICATE_ID", f"duplicate tab id `{tid}`", "Use unique `id` values for each tab."))
                else:
                    tab_ids.add(tid)
                if "blocks" in pane:
                    _check_blocks(pane["blocks"], f"{tp}.blocks", template, ids, depth + 1, grid_depth, drill_depth, out)
                else:
                    out.append(_diag(f"{tp}.blocks", "MISSING_REQUIRED_FIELD", "tab requires a `blocks` array", 'Add `"blocks": [...]` to the tab.'))
            sel = block.get("selected")
            if isinstance(sel, str) and sel and not _is_placeholder(sel, template) and sel not in tab_ids:
                out.append(_diag(f"{bp}.selected", "UNKNOWN_TAB_ID", f"`selected` tab `{sel}` does not match any tab id", f"Set `selected` to one of: {', '.join(sorted(tab_ids))}."))
        elif kind in ("split", "columns"):
            panes = block.get("items")
            if not isinstance(panes, list) or not panes:
                out.append(_diag(f"{bp}.items", "MISSING_REQUIRED_FIELD", f"`{kind}` requires a non-empty `items` array", 'Add `"items": [{"blocks": [...]}]`.'))
            else:
                for pi, pane in enumerate(panes):
                    pp = f"{bp}.items[{pi}]"
                    if isinstance(pane, dict):
                        _check_opt_text(pane, pp, ("id", "title", "subtitle"), out)
                        if "blocks" in pane:
                            _check_blocks(pane["blocks"], f"{pp}.blocks", template, ids, depth + 1, grid_depth, drill_depth, out)
                        else:
                            out.append(_diag(f"{pp}.blocks", "MISSING_REQUIRED_FIELD", "pane requires `blocks`", 'Add `"blocks": [...]` to each pane.'))
                    else:
                        out.append(_diag(pp, "EXPECTED_OBJECT", "pane must be an object", 'Use `{"blocks": [...]}`.'))
        elif kind == "code":
            if not isinstance(block.get("code"), str) and not isinstance(block.get("body"), str):
                out.append(_diag(f"{bp}.code", "MISSING_REQUIRED_FIELD", "`code` block requires a `code` (or `body`) string", 'Add `"code": "..."` with the code/log text to display.'))
            if "max_lines" in block and not _is_placeholder(block["max_lines"], template):
                if not (_is_int(block["max_lines"]) and block["max_lines"] >= 1):
                    out.append(_diag(f"{bp}.max_lines", "INVALID_MAX_LINES", "`code.max_lines` must be a positive integer", "Set `max_lines` to an integer >= 1 or omit it."))
        elif kind in ("diff", "markdown"):
            if not isinstance(block.get("body"), str):
                out.append(_diag(f"{bp}.body", "MISSING_REQUIRED_FIELD", f"`{kind}` requires a `body` string", 'Add `"body": "..."`.'))
        elif kind == "input":
            if not isinstance(block.get("placeholder"), str):
                out.append(_diag(f"{bp}.placeholder", "MISSING_REQUIRED_FIELD", "`input` requires a `placeholder` string", 'Add `"placeholder": "Type a command..."`.'))
            if not _is_placeholder(block.get("action_id"), template):
                _check_req_text(block, bp, "action_id", 'Add a non-empty `"action_id"` to route submitted text.', out)
        elif kind in ("chart", "bars", "sparkline"):
            if kind == "chart" and "style" in block and not _is_placeholder(block["style"], template):
                if not isinstance(block["style"], str) or block["style"] not in CHART_STYLES:
                    out.append(_diag(f"{bp}.style", "UNSUPPORTED_CHART_STYLE", f"unsupported chart style `{block['style']}`", "Use one of: `bars`, `horizontal_bars`, `sparkline`, `line`."))
            _check_items(kind, block, bp, template, drill_depth, out)
        elif kind == "table":
            headers = block.get("headers")
            hlen = None
            if not _is_placeholder(headers, template):
                if isinstance(headers, list) and headers and all(isinstance(h, str) for h in headers):
                    hlen = len(headers)
                else:
                    out.append(_diag(f"{bp}.headers", "MISSING_REQUIRED_FIELD", "`table` requires a non-empty string array `headers`", 'Add `"headers": ["Name", "Status"]`.'))
            if "rows" in block and "items" in block:
                out.append(_diag(bp, "CONFLICTING_FIELDS", "`table` cannot define both `rows` and `items`", "Keep only `rows`."))
                rows_val = None
            else:
                rows_val = block.get("rows") if "rows" in block else block.get("items")
                if rows_val is None:
                    out.append(_diag(f"{bp}.rows", "MISSING_REQUIRED_FIELD", "`table` requires a `rows` array", 'Add `"rows": [["cell1", "cell2"]]`.'))
            if rows_val is not None and not _is_placeholder(rows_val, template):
                if not isinstance(rows_val, list):
                    out.append(_diag(f"{bp}.rows", "EXPECTED_ARRAY", "`table.rows` must be an array of rows", 'Provide `"rows": [[...]]`.'))
                else:
                    for ri, row in enumerate(rows_val):
                        if _is_placeholder(row, template):
                            continue
                        if not isinstance(row, list):
                            out.append(_diag(f"{bp}.rows[{ri}]", "EXPECTED_ARRAY", "each table row must be an array of scalars", "Wrap each row in `[...]` matching `headers` length."))
                        elif any(not _is_scalar(c) for c in row):
                            out.append(_diag(f"{bp}.rows[{ri}]", "INVALID_TABLE_CELL", "table cells must be strings, numbers, or booleans", "Convert nested objects/nulls in table cells to strings."))
                        elif hlen is not None and len(row) != hlen:
                            out.append(_diag(f"{bp}.rows[{ri}]", "ROW_WIDTH_MISMATCH", f"row has {len(row)} cells, expected {hlen} to match headers", f"Ensure every row in `rows` has exactly {hlen} cells."))
        elif kind in ("metrics", "kpi", "stats", "progress", "gauges", "list", "rows", "kv", "key_value", "timeline", "pills", "tags", "status", "actions", "buttons"):
            if kind in ("metrics", "kpi", "stats") and "columns" in block and not _is_placeholder(block["columns"], template) and not _is_int(block["columns"]):
                out.append(_diag(f"{bp}.columns", "INVALID_COLUMNS", "`columns` must be an integer", "Set `columns` to 1, 2, or 3."))
            _check_items(kind, block, bp, template, drill_depth, out)
        elif kind == "image":
            if "src" in block and "url" in block:
                out.append(_diag(bp, "CONFLICTING_FIELDS", "`image` cannot define both `src` and `url`", "Keep only `src`."))
            else:
                src_val = block.get("src") if "src" in block else block.get("url")
                if src_val is None:
                    out.append(_diag(f"{bp}.src", "MISSING_REQUIRED_FIELD", "`image` requires a non-empty `src` (or `url`) string", 'Add `"src": "assets/cover.png"` or `"src": "https://..."`.'))
                elif not _is_placeholder(src_val, template) and not _is_safe_media_src(src_val):
                    out.append(_diag(f"{bp}.src", "INVALID_MEDIA_SRC", "`image.src` must be a safe `assets/...` path, `/dashboards/{id}/assets/...` path, or `https://` URL", "Use a relative `assets/...` path or `https://...` URL (never `javascript:`, `file:`, or `..`)."))
            for num_key in ("aspect_ratio", "height"):
                if num_key in block and block[num_key] is not None and not _is_placeholder(block[num_key], template):
                    if not (_is_num(block[num_key]) and block[num_key] > 0):
                        out.append(_diag(f"{bp}.{num_key}", "EXPECTED_POSITIVE_NUMBER", f"`image.{num_key}` must be a positive number", f"Set `{num_key}` to a positive number or omit it."))
            if "action" in block:
                _check_action(block["action"], f"{bp}.action", template, False, drill_depth, out)
        elif kind == "audio":
            if "src" in block and "url" in block:
                out.append(_diag(bp, "CONFLICTING_FIELDS", "`audio` cannot define both `src` and `url`", "Keep only `src`."))
            else:
                src_val = block.get("src") if "src" in block else block.get("url")
                if src_val is None:
                    out.append(_diag(f"{bp}.src", "MISSING_REQUIRED_FIELD", "`audio` requires a non-empty `src` (or `url`) string", 'Add `"src": "assets/briefing.mp3"` or `"src": "https://..."`.'))
                elif not _is_placeholder(src_val, template) and not _is_safe_media_src(src_val):
                    out.append(_diag(f"{bp}.src", "INVALID_MEDIA_SRC", "`audio.src` must be a safe `assets/...` path, `/dashboards/{id}/assets/...` path, or `https://` URL", "Use a relative `assets/...` path or `https://...` URL (never `javascript:`, `file:`, or `..`)."))
            if "duration_sec" in block and block["duration_sec"] is not None and not _is_placeholder(block["duration_sec"], template):
                if not (_is_num(block["duration_sec"]) and block["duration_sec"] >= 0):
                    out.append(_diag(f"{bp}.duration_sec", "EXPECTED_NON_NEGATIVE_NUMBER", "`audio.duration_sec` must be a non-negative number", "Set `duration_sec` to a number >= 0 (e.g. `125`) or omit it."))
        elif kind == "video":
            if "src" in block and "url" in block:
                out.append(_diag(bp, "CONFLICTING_FIELDS", "`video` cannot define both `src` and `url`", "Keep only `src`."))
            else:
                src_val = block.get("src") if "src" in block else block.get("url")
                if src_val is None:
                    out.append(_diag(f"{bp}.src", "MISSING_REQUIRED_FIELD", "`video` requires a non-empty `src` (or `url`) string", 'Add `"src": "assets/clip.mp4"` or `"src": "https://..."`.'))
                elif not _is_placeholder(src_val, template) and not _is_safe_media_src(src_val):
                    out.append(_diag(f"{bp}.src", "INVALID_MEDIA_SRC", "`video.src` must be a safe `assets/...` path, `/dashboards/{id}/assets/...` path, or `https://` URL", "Use a relative `assets/...` path or `https://...` URL (never `javascript:`, `file:`, or `..`)."))
            poster = block.get("poster")
            if isinstance(poster, str) and poster.strip() and not _is_placeholder(poster, template) and not _is_safe_media_src(poster):
                out.append(_diag(f"{bp}.poster", "INVALID_MEDIA_SRC", "`video.poster` must be a safe `assets/...` path, `/dashboards/{id}/assets/...` path, or `https://` URL", "Use a relative `assets/...` image path or `https://...` URL."))
            if "aspect_ratio" in block and block["aspect_ratio"] is not None and not _is_placeholder(block["aspect_ratio"], template):
                if not (_is_num(block["aspect_ratio"]) and block["aspect_ratio"] > 0):
                    out.append(_diag(f"{bp}.aspect_ratio", "EXPECTED_POSITIVE_NUMBER", "`video.aspect_ratio` must be a positive number", "Set `aspect_ratio` to a positive number (e.g. `1.777`) or omit it."))
        elif kind in ("card", "header", "divider", "filter_bar"):
            pass
        else:
            out.append(_diag(
                f"{bp}.type", "UNKNOWN_BLOCK_TYPE",
                f"unknown native UI block type `{kind}`",
                "Use a supported block: `hero`, `grid`, `disclosure`, `tabs`, `timeline`, `code`, `kv`, `input`, `image`, `audio`, `video`, `metrics`, `progress`, `chart`, `list`, `pills`, `actions`, `table`, `card`, `divider`.",
            ))


def _validate_layout(spec: Any, base: str, template: bool, drill_depth: int, out: list[dict[str, str]]) -> None:
    if not isinstance(spec, dict):
        out.append(_diag(base, "EXPECTED_OBJECT", "layout spec must be a JSON object", 'Wrap your blocks in `{"blocks": [...]}` or `{"header": {...}, "sections": [...]}`.'))
        return
    if not any(k in spec for k in ("header", "blocks", "sections")):
        out.append(_diag(base, "EMPTY_LAYOUT", "layout must contain at least one of `header`, `blocks`, or `sections`", 'Add a `"blocks": [...]` array with one or more native UI blocks.'))
    if "header" in spec and not _is_placeholder(spec["header"], template):
        hdr = spec["header"]
        if isinstance(hdr, dict):
            _check_opt_text(hdr, f"{base}.header", ("title", "subtitle", "badge", "badge_tone"), out)
            if "badge_count" in hdr and not _is_placeholder(hdr["badge_count"], template):
                bc = hdr["badge_count"]
                if not (_is_int(bc) and 0 <= bc <= 0xFFFFFFFF):
                    out.append(_diag(f"{base}.header.badge_count", "INVALID_BADGE_COUNT", "`header.badge_count` must be a non-negative 32-bit integer", "Set `badge_count` to an integer >= 0 (e.g. `3`)."))
        else:
            out.append(_diag(f"{base}.header", "EXPECTED_OBJECT", "`header` must be an object", 'Use `{"title": "...", "subtitle": "...", "badge": "..."}`.'))
    ids: set[str] = set()
    if "blocks" in spec:
        _check_blocks(spec["blocks"], f"{base}.blocks", template, ids, 0, 0, drill_depth, out)
    if "sections" in spec:
        sections = spec["sections"]
        if not isinstance(sections, list):
            out.append(_diag(f"{base}.sections", "EXPECTED_ARRAY", "`sections` must be an array", "Provide a list of `{title, blocks}` section objects."))
        else:
            for i, sec in enumerate(sections):
                sp = f"{base}.sections[{i}]"
                if not isinstance(sec, dict):
                    out.append(_diag(sp, "EXPECTED_OBJECT", "section must be an object", 'Use `{"title": "...", "blocks": [...]}`.'))
                    continue
                _check_opt_text(sec, sp, ("id", "title", "subtitle"), out)
                if "blocks" in sec:
                    _check_blocks(sec["blocks"], f"{sp}.blocks", template, ids, 0, 0, drill_depth, out)
                else:
                    out.append(_diag(f"{sp}.blocks", "MISSING_REQUIRED_FIELD", "section is missing `blocks` array", 'Add `"blocks": [...]` to each section.'))


def _check_definition(raw: dict[str, Any], out: list[dict[str, str]]) -> None:
    """The fields beside the layout, as `Definition` in `contract/pod-ui-v1/src/lib.rs` takes them."""
    desktop_alone = raw.get("desktop_only") is True and ("desktop_layout" in raw or "desktop" in raw)
    known = DEFINITION_FIELDS if "spec" in raw or desktop_alone else DEFINITION_FIELDS | LAYOUT_FIELDS
    for key in raw:
        if key not in known:
            out.append(_diag(f"$.{key}", "UNKNOWN_FIELD", f"unknown top-level field `{key}`", "Remove it, or move it into `spec` if it belongs to the layout."))
    name = raw.get("name", "")
    if not isinstance(name, str) or len(name) > MAX_NAME_CHARS:
        out.append(_diag("$.name", "INVALID_NAME", f"`name` must be a string of at most {MAX_NAME_CHARS} characters", "Shorten `name`."))
    elif isinstance(raw.get("type_id"), str) and raw["type_id"] and not name.strip():
        out.append(_diag("$.name", "MISSING_REQUIRED_FIELD", "a definition with a `type_id` needs a `name`", 'Add `"name": "..."`.'))
    if not isinstance(raw.get("type_id", ""), str):
        out.append(_diag("$.type_id", "INVALID_TYPE_ID", "`type_id` must be a string", "Use a lowercase slug, or leave `type_id` out."))
    if not isinstance(raw.get("desktop_only", False), bool):
        out.append(_diag("$.desktop_only", "EXPECTED_BOOLEAN", "`desktop_only` must be a boolean", 'Set `"desktop_only": true` or `false`.'))
    for key in ("command", "action_command"):
        hook = raw.get(key)
        if hook is not None and not (isinstance(hook, str) and hook.strip() and "\0" not in hook
                                     and len(hook.encode("utf-8", "surrogatepass")) <= MAX_HOOK_BYTES):
            out.append(_diag(f"$.{key}", "INVALID_HOOK", f"`{key}` must be a non-empty command of at most 16 KiB", f"Give `{key}` a command, or remove it."))


def validate_document(raw: Any) -> list[dict[str, str]]:
    out: list[dict[str, str]] = []
    if not isinstance(raw, dict):
        return [_diag("$", "EXPECTED_OBJECT", "root value must be a JSON object", 'Provide a JSON object containing `spec` or `blocks`.')]
    # As the Host counts it: UTF-8, not \\u escapes. A lone surrogate is counted, not refused here.
    if len(json.dumps(raw, separators=(",", ":"), ensure_ascii=False).encode("utf-8", "surrogatepass")) > MAX_SPEC_BYTES:
        out.append(_diag("$", "SPEC_TOO_LARGE", "definition exceeds 128 KiB limit", "Move large readings into `data` or trim static content."))
    _check_definition(raw, out)
    if "schema" in raw and (not isinstance(raw["schema"], str) or raw["schema"] not in SUPPORTED_SCHEMAS):
        out.append(_diag("$.schema", "UNSUPPORTED_SCHEMA", f"unsupported schema `{raw['schema']}`", 'Use `"pod_ui_v2"` or `"pod_ui_v1"` (or omit `schema`).'))
    tid = raw.get("type_id")
    if isinstance(tid, str) and tid:
        if not SLUG_RE.match(tid) or tid in RESERVED_TYPE_IDS:
            out.append(_diag("$.type_id", "INVALID_TYPE_ID", f"invalid or reserved type_id `{tid}`", "Use 2-64 lowercase ASCII letters, digits, hyphens, or underscores starting with a letter."))
    if "parameters" in raw:
        params = raw["parameters"]
        if not isinstance(params, dict):
            out.append(_diag("$.parameters", "EXPECTED_OBJECT", "`parameters` must be an object", 'Map parameter names to types like `{"ready": "number"}`.'))
        else:
            for k, v in params.items():
                if not FIELD_RE.match(k):
                    out.append(_diag(f"$.parameters.{k}", "INVALID_PARAMETER_KEY", f"invalid parameter key `{k}`", "Use lowercase snake_case keys like `ready_count`."))
                if not isinstance(v, str) or v not in PARAM_TYPES:
                    out.append(_diag(f"$.parameters.{k}", "INVALID_PARAMETER_TYPE", f"unsupported parameter type `{v}`", "Use one of: `string`, `number`, `boolean`, `array`, `object`."))
    iv = raw.get("refresh_interval_sec")
    if iv is not None and (not _is_int(iv) or 1 <= iv <= 4 or iv < 0):
        out.append(_diag("$.refresh_interval_sec", "INVALID_REFRESH_INTERVAL", "`refresh_interval_sec` must be 0 or at least 5", "Set `refresh_interval_sec` to `0` (manual) or `5`+."))
    desktop_only = raw.get("desktop_only") is True
    has_spec = "spec" in raw
    has_bare = any(k in raw for k in ("header", "blocks", "sections"))
    desktop = raw.get("desktop_layout") if "desktop_layout" in raw else raw.get("desktop")
    if "desktop_layout" in raw and "desktop" in raw:
        out.append(_diag("$", "CONFLICTING_FIELDS", "cannot define both `desktop_layout` and `desktop`", "Keep only `desktop_layout`."))
    if has_spec:
        _validate_layout(raw["spec"], "$.spec", True, 0, out)
        _check_tokens(raw["spec"], "$.spec", out)
    elif has_bare:
        _validate_layout(raw, "$", True, 0, out)
        _check_tokens({k: raw[k] for k in ("header", "blocks", "sections") if k in raw}, "$", out)
    elif not (desktop_only and desktop is not None):
        out.append(_diag("$.spec", "MISSING_REQUIRED_FIELD", "missing `spec` (or top-level `blocks`/`sections`/`header`)", 'Add `"blocks": [...]` or `"spec": {"blocks": [...]}`.'))
    if desktop is not None:
        _validate_layout(desktop, "$.desktop_layout", True, 0, out)
        _check_tokens(desktop, "$.desktop_layout", out)
    return out


def run_cli(argv: list[str]) -> int:
    as_json = "--json" in argv
    paths = [a for a in argv if a != "--json"]
    if len(paths) != 1:
        print("usage: native-ui-lab.py validate <file.json | -> [--json]", file=sys.stderr)
        return 2
    target = paths[0]
    started = time.perf_counter()
    try:
        text = sys.stdin.read() if target == "-" else Path(target).read_text(encoding="utf-8")
        doc = json.loads(text)
    except (OSError, ValueError, RecursionError) as exc:  # not UTF-8, not JSON, or nested without end
        elapsed_ms = round((time.perf_counter() - started) * 1000, 2)
        diag = _diag("$", "PARSE_ERROR", str(exc), "Ensure the input file exists and contains valid UTF-8 JSON.")
        if as_json:
            print(json.dumps({"valid": False, "elapsed_ms": elapsed_ms, "diagnostics": [diag]}, indent=2))
        else:
            print(f"FAIL {target} ({elapsed_ms} ms)\n  [{diag['code']}] {diag['path']}: {diag['message']}\n    hint: {diag['hint']}", file=sys.stderr)
        return 1
    diagnostics = validate_document(doc)
    elapsed_ms = round((time.perf_counter() - started) * 1000, 2)
    if as_json:
        print(json.dumps({"valid": not diagnostics, "elapsed_ms": elapsed_ms, "diagnostics": diagnostics}, indent=2))
    elif not diagnostics:
        print(f"PASS {target} ({elapsed_ms} ms)")
    else:
        print(f"FAIL {target} ({elapsed_ms} ms) — {len(diagnostics)} diagnostic(s):", file=sys.stderr)
        for d in diagnostics:
            print(f"  [{d['code']}] {d['path']}: {d['message']}\n    hint: {d['hint']}", file=sys.stderr)
    return 0 if not diagnostics else 1


if __name__ == "__main__":
    raise SystemExit(run_cli(sys.argv[1:]))

"""Contract 257 module catalogue fixture for the real Desktop settings flow."""

from copy import deepcopy

DEFAULT_CAPTURE = {
    "hook": "on_message_or_turn_settled", "debounce_seconds": 4, "interval_seconds": 60,
    "idle_threshold_seconds": 0, "model": "", "tier": "eu",
    "prompt": "Track the owner's requests in a committed conversation.", "enabled": True,
}
DEFAULT_IDLE = {
    **DEFAULT_CAPTURE, "hook": "idle_check", "debounce_seconds": 0, "interval_seconds": 30,
    "idle_threshold_seconds": 1800, "prompt": "", "tier": "local",
}
DEFAULT_KEEPER = {
    **DEFAULT_CAPTURE, "hook": "interval", "debounce_seconds": 300,
    "interval_seconds": 15, "tier": "global", "enabled": False,
    "model": "gemini-4-hydrogen-low", "prompt": "Maintain agent goals.",
}
DEFAULT_LIVE_AGENT = {
    **DEFAULT_CAPTURE, "hook": "manual", "debounce_seconds": 0, "tier": "global",
    "prompt": "Do what is asked for in passing.", "default_tier": "deep",
}
DEFAULT_LISTENER = {**DEFAULT_LIVE_AGENT, "default_tier": "fast"}
LIVE_AGENT_FIELDS = ["enabled", "default_tier", "model", "effort", "prompt"]
KEEPER_FIELDS = ["enabled", "model", "interval_seconds", "debounce_seconds"]
HOOK_DESCRIPTIONS = {
    "on_message_or_turn_settled": "After a burst of user messages or a settled assistant reply",
    "on_user_message": "After a committed user message",
    "on_turn_finished": "After a settled assistant reply",
    "idle_check": "When the agent and its helpers have been idle",
    "interval": "On a periodic interval",
    "manual": "On demand",
}
MODULES = {
    "intentions": (False, "org_default", "navigation", "Intentions", "Review tracked requests, progress, and evidence.", {}),
    "goals": (True, "org_required", "chat", "Goals", "Read a goal's status, next step, and evidence.", {"pod-goal": 380}),
    "voice": (False, "org_blocked", "chat", "Voice input and playback", "Dictate a message and listen to spoken replies.", {}),
    "calls": (True, "user_managed", "chat", "Call", "Start or answer an agent call from a chat.", {"pod-calls": 220}),
    "dashboards": (True, "user_managed", "navigation", "Dashboards", "Open published native or HTML dashboards.", {"pod-dashboards": 430}),
    "janitors": (True, "user_managed", "settings", "Janitors", "Configure maintenance agents and inspect their run history.", {"pod-janitors": None}),
    "meetings": (False, "user_managed", "chat", "Meeting recording", "Record and transcribe a meeting.", {}),
    "oracle": (True, "org_default", "voice", "Oracle", "Talk to Oracle and reach an agent by voice.", {"pod-oracle-contact": 295}),
    "stories": (True, "user_managed", "chat", "Stories", "Open stories published to the story strip.", {"pod-stories": 210}),
    "recordings": (True, "user_managed", "library", "Recordings", "Record audio and play recordings.", {"pod-recordings": 640}),
}
DESIRED = {}
OVERRIDES = {}
LOCKED = ["model"]


def janitor(janitor_id, name, description, default, scope, execution, estimated, history):
    current = OVERRIDES.get(janitor_id, default)
    return {
        "id": janitor_id, "name": name, "description": description, "default_config": default,
        "current_config": current, "customized": current != default,
        "hook": {**{key: current[key] for key in ("debounce_seconds", "interval_seconds")},
                 "kind": current["hook"], "description": HOOK_DESCRIPTIONS[current["hook"]], "scope": scope},
        "execution_mode": execution,
        "token_budget": {
            "estimated_tokens_per_call": estimated,
            "estimated_tokens_per_active_agent_day": estimated * 12,
            "observed_runs": 18 if history else 0, "observed_skipped_zero_token": 7 if history else 5,
            "observed_avg_tokens": 1068.4 if history else None,
            "observed_tokens_24h": 5341 if history else 0,
        },
        "run_log": [
            {"timestamp_ms": 1797327600000, "outcome": "updated", "tokens_used": 1068, "latency_ms": 384, "reason": None},
            {"timestamp_ms": 1797327300000, "outcome": "skipped", "tokens_used": 0, "latency_ms": 1, "reason": "acknowledgement"},
        ] if history else [],
    }


def manifest(module_id):
    enabled, management, location, title, description, skills = MODULES[module_id]
    desired = DESIRED.get(module_id, enabled)
    total = None if None in skills.values() else sum(skills.values())
    intentions = module_id == "intentions"
    janitors = [
        janitor("capture", "Intention capture", "Capture requests, merge steering, and verify completion.",
                DEFAULT_CAPTURE, "chat", "org_gateway", 1120, True),
        janitor("idle", "Idle intention check", "Wake the hygiene sweep when the owner agent and its helpers have gone idle with intentions still open.",
                DEFAULT_IDLE, "chat_and_helpers", "rust", 0, False),
    ] if intentions else []
    if module_id == "goals":
        keeper = janitor("goal_keeper", "Goal keeper", "Keep active agent goals current from structured activity.",
                         DEFAULT_KEEPER, "active_goals", "personal_subscription_or_explicit_provider", 1850, True)
        keeper.update(backend="agy-acp", editable_fields=KEEPER_FIELDS)
        janitors.append(keeper)
    if module_id == "recordings":
        live = janitor("live_agent", "Stream of Thought", "Do what you ask for in passing while a recording runs.",
                       DEFAULT_LIVE_AGENT, "recording", "personal_subscription_or_explicit_provider", 5400, False)
        live.update(editable_fields=LIVE_AGENT_FIELDS)
        janitors.append(live)
        listener = janitor("live_listener", "Stream of Thought listener", "Hear every word, and wake Stream of Thought.",
                           DEFAULT_LISTENER, "recording", "personal_subscription_or_explicit_provider", 5400, False)
        listener.update(editable_fields=LIVE_AGENT_FIELDS)
        janitors.append(listener)
    return deepcopy({
        "id": module_id, "enabled": enabled, "desired_enabled": desired, "default_enabled": not intentions,
        "restart_required": desired != enabled, "policy_available": True,
        "ui_surfaces": [{"location": location, "title": title, "description": description}],
        "org_policy": {
            "management": management, "org_name": "Northwind" if management != "user_managed" else None,
            "group_name": None, "reason": None, "locked_fields": LOCKED if intentions else [],
            "allowed_tiers": ["local", "eu"] if intentions else None,
            "janitor_defaults": {"capture": DEFAULT_CAPTURE} if intentions else {},
        },
        "janitors": janitors,
        "instructions": {
            "tokenizer": "cl100k_base", "tokens_per_turn": 0, "file_content_tokens": total,
            "tokens_per_turn_when_loaded": total, "delivery": "on_demand",
            "files": [{"path": f"{name}/SKILL.md", "tokens": tokens, "delivery": "skill_catalog"}
                      for name, tokens in skills.items()],
        },
    })


def read(path):
    if path == "/modules":
        return 200, {"modules": [manifest(key) for key in MODULES]}
    module = path.removeprefix("/modules/")
    if module in MODULES:
        return 200, manifest(module)
    return 404, {"error": "Unknown module"}


def write(method, path, body):
    parts = path.strip("/").split("/")
    module = parts[1] if len(parts) >= 2 else ""
    if module not in MODULES:
        return 404, {"error": "Unknown module"}
    management = MODULES[module][1]
    if method == "POST" and len(parts) == 3 and parts[2] in {"enable", "disable"}:
        enabled = parts[2] == "enable"
        if (management, enabled) in {("org_required", False), ("org_blocked", True)}:
            return 409, {"error": "Installation locked by organization"}
        DESIRED[module] = enabled
        return 200, manifest(module)
    if module in {"intentions", "goals", "recordings"} and parts[2:3] == ["janitors"] and len(parts) >= 4:
        janitor_id = parts[3]
        defaults = {
            "intentions": {"capture": DEFAULT_CAPTURE, "idle": DEFAULT_IDLE},
            "goals": {"goal_keeper": DEFAULT_KEEPER},
            "recordings": {"live_agent": DEFAULT_LIVE_AGENT, "live_listener": DEFAULT_LISTENER},
        }[module]
        default = defaults.get(janitor_id)
        if default is None:
            return 404, {"error": "Unknown janitor"}
        if method == "POST" and parts[4:] == ["reset"]:
            OVERRIDES.pop(janitor_id, None)
            return 200, manifest(module)
        if method == "PATCH" and len(parts) == 4:
            if module == "intentions" and (body.keys() & set(LOCKED) or body.get("tier") == "global"):
                return 409, {"error": "Setting locked by organization"}
            editable = {"goals": KEEPER_FIELDS, "recordings": LIVE_AGENT_FIELDS}.get(module, default)
            if body.keys() - set(editable):
                return 400, {"error": "Invalid janitor settings"}
            OVERRIDES[janitor_id] = {**OVERRIDES.get(janitor_id, default), **body}
            return 200, manifest(module)
    return 404, {"error": "Unknown module action"}

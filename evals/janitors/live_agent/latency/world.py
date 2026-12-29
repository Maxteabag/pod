"""An invented fleet of the size a busy owner's is: what a reading of the Live Agent is given.

`../world.json` holds the few agents, videos and dashboards the talks are about. A model answers
that world in half the time it needs on a real Host, where every agent, every video and all 160
commands of the app are listed. So they are here too: the app's own command catalogue
(`catalogue.json`) and invented agents and artifacts, in the numbers and lengths of a real Host.
"""

from __future__ import annotations

import copy
import json
import random
from pathlib import Path

HERE = Path(__file__).resolve().parent
SMALL = json.loads((HERE.parent / "world.json").read_text(encoding="utf-8"))
CATALOGUE = json.loads((HERE / "catalogue.json").read_text(encoding="utf-8"))
AGENTS, HELPERS, VIDEOS, AUDIOS, DASHBOARDS = 123, 206, 137, 19, 9

PLACES = ["quay", "ferry", "orchard", "lantern", "slipway", "boathouse", "meadow", "tideline", "breakwater", "cellar",
          "loft", "signal", "rowing", "compost", "canal", "windmill", "herring", "gravel", "beacon", "sluice"]
WORK = ["survey", "ledger", "timetable", "repaint", "inventory", "sketch", "translation", "archive", "wiring",
        "newsletter", "map", "budget", "photo", "sensor", "permit", "invoice", "handbook", "poster", "schedule", "audit"]
NAMES = ["Alder", "Bram", "Cosima", "Dorte", "Eskil", "Fiora", "Gaute", "Hedda", "Ivo", "Jorun", "Kasimir", "Liv", "Mattis",
         "Nils", "Odile", "Pernille", "Quist", "Runa", "Sixten", "Torvald", "Una", "Vilde", "Wanja", "Ylva", "Zeno"]


def agents() -> list[dict]:
    """Agents and their helpers, those of the talks first: name, session, folder below the Host's own, parent."""
    pick = random.Random(7)
    made = [{"session": one["session"], "name": one["name"], "cwd": one["folder"].removeprefix("/srv/")} for one in SMALL["agents"]]
    while len(made) < AGENTS:
        n, place, work = len(made), pick.choice(PLACES), pick.choice(WORK)
        made.append({"session": f"{place}-{work}-{n}", "name": f"{NAMES[n % len(NAMES)]} {PLACES[n // len(NAMES)].title()}",
                     "cwd": f"projects/{place}-{work}"})
    parents = [one["session"] for one in made]
    for n in range(HELPERS):
        place, work, parent = pick.choice(PLACES), pick.choice(WORK), pick.choice(parents)
        name = f"{work}-{place}-check-{n}"
        made.append({"session": name, "name": name, "cwd": f"{place}/{work}-worktree-{n}", "parent": parent})
    return made


def artifacts() -> list[dict]:
    """What can be played: id, type, title, about, maker."""
    pick = random.Random(11)
    makers = [one["session"] for one in agents()[:40]]
    made = list(SMALL["playable"])
    for kind, count in (("video", VIDEOS), ("audio", AUDIOS)):
        have = sum(one["type"] == kind for one in made)
        for n in range(have, count):
            place, work, other = pick.choice(PLACES), pick.choice(WORK), pick.choice(PLACES)
            made.append({
                "id": f"{kind[:3]}-{place}-{work}-{n}", "type": kind,
                "title": f"{place.title()} {work}, take {n}: from the {other} side",
                "about": f"Shows the {place} {work} step by step, what changed since the last take, and what is "
                         f"left to do by the {other} before it can be shown to anybody else (recorded in week {n % 52 + 1})",
                "made_by": pick.choice(makers)})
    return made


def dashboards() -> list[dict]:
    return SMALL["dashboards"] + [{"id": f"{place}-status", "title": f"{place.title()} status"}
                                  for place in PLACES[:DASHBOARDS - len(SMALL["dashboards"])]]


def commands() -> list[dict]:
    """The app's catalogue, with what the talks need beside it."""
    told = {one["do"]: one["about"] for one in SMALL["can"]}
    rows = [{**one, "category": one["id"].split(".")[0], "available": True,
             "description": told.get(one["id"], one["description"])} for one in CATALOGUE]
    have = {one["id"] for one in rows}
    for one in SMALL["can"]:
        if one["do"] not in have:
            rows.append({"id": one["do"], "category": one["do"].split(".")[0], "description": one["about"],
                         "params_schema": {"type": "object", "required": list(one["params"]), "properties": {
                             key: {"type": kind.rstrip("?")} for key, kind in one["params"].items()}},
                         "available": True})
    return rows


def phone(device: str) -> dict:
    """A phone as the app reports it, with spoken replies muted and a chat list on screen."""
    rows = [{"id": f"chat.row.{one['session']}", "role": "row", "title": one["name"], "actions": ["open", "pin", "mute"]}
            for one in agents()[3:28]]
    return {
        "device_id": device, "name": "Invented phone", "platform": "ios", "active_route": "recordings", "hosts": [],
        "settings": {**copy.deepcopy(SMALL["settings"]), "voice": {"muted": True, "speed": 1.0, "engine": "local", "captions": True},
                     "recordings": {"keep_local": True, "live_agent": True},
                     "notifications": {name.lower(): {"enabled": n % 2 == 0, "sound": "tide"} for n, name in enumerate(NAMES[:18])}},
        "ui": {"route": "recordings", "visible_tabs": ["chats", "recordings", "dashboards", "settings"],
               "audio_playback": None, "surfaces": rows},
        "supported_actions": [one["id"] for one in commands()], "commands": commands(),
    }

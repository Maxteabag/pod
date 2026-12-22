#!/usr/bin/env python3
"""
Evidence-Gated Transcription Guidance E2E Intent-Fulfillment Lab.

Compares Condition A (Baseline: no guidance / empty prompt) vs.
Condition B (On-start dynamic context prompt built from recent agent history +
workspace cwd + active peer names) across real Norwegian + English technical
voice clips on:
  - google:gemini-transcribe-1  (audioTranscriptionConfig.customVocabulary)
  - elevenlabs:scribe_v2        (multipart keyterms, <=100 terms, <=49 chars)

Evaluates downstream agent intent fulfillment (NOT raw WER) using a blinded
A/B LLM judge that inspects whether the receiving agent would execute the exact
intended action (tool, file, peer, company, repo, goal) without clarification.

Strictly read-only against $HOME/.local/share/clarp-host/data/.
Writes all scratch audio and JSON outputs to /var/tmp/transcription-intent-lab/.
"""

import base64
import json
import os
import random
import re
import sqlite3
import statistics
import struct
import subprocess
import sys
import time
import tomllib
import urllib.error
import urllib.request
from pathlib import Path

CONFIG_PATH = Path.home() / ".config/clarp/config.toml"
HOST_DATA = Path.home() / ".local/share/clarp-host/data"
OUT_DIR = Path("/var/tmp/transcription-intent-lab")
CLIPS_DIR = OUT_DIR / "clips"

GEMINI_STT_URL = (
    "https://generativelanguage.googleapis.com/v1beta/models/"
    "gemini-transcribe-1:generateContent"
)
GEMINI_JUDGE_URL = (
    "https://generativelanguage.googleapis.com/v1beta/models/"
    "gemini-3-flash-preview:generateContent"
)
ELEVEN_STT_URL = "https://api.elevenlabs.io/v1/speech-to-text"

# Engine budgets (matching clarp-kernel vocabulary-budgets.json & gemini_transcribe.rs)
GEMINI_MAX_TERMS = 100  # API allows 1,000; keep dynamic prompt tight & high-signal
ELEVEN_MAX_TERMS = 100
ELEVEN_MAX_TERM_CHARS = 49

# Representative 18-clip corpus:
#   14 real agent-directed voice clips from data/heard/
#    4 real Norwegian & Pod-technical clips sliced from data/recordings/
HEARD_CORPUS = [
    {
        "id": "heard_01_cameron2_ringerikskraft",
        "file": "60b1af4eca9af8cd.clip",
        "lang": "en+no_entities",
        "category": "domain_entities",
        "note": "Narration feedback naming ECIT and Ringerikskraft in Azure",
    },
    {
        "id": "heard_02_spoc_koko_neon",
        "file": "65c45bb144010785.clip",
        "lang": "en+peers",
        "category": "peer_delegation",
        "note": "Ask Koko Strategy and Neon Fixer about strategy kernel",
    },
    {
        "id": "heard_03_spoc_ecit_in_a_box",
        "file": "b7ec762abf810787.clip",
        "lang": "en+domain",
        "category": "domain_entities",
        "note": "ECIT in a box architecture repo in ECIT organization",
    },
    {
        "id": "heard_04_spoc_cameron2_video",
        "file": "16618cafd7b2e2a7.clip",
        "lang": "en+peers",
        "category": "peer_delegation",
        "note": "Collaborate with Cameron 2 on video",
    },
    {
        "id": "heard_05_spoc_cameron2_fork",
        "file": "383314cb2cd2867a.clip",
        "lang": "en+peers",
        "category": "peer_delegation",
        "note": "Collaborate with Cameron 2 and fork",
    },
    {
        "id": "heard_06_spoc_knut_thomas",
        "file": "ef05caa1ef5b99a2.clip",
        "lang": "en+no_entities",
        "category": "person_entities",
        "note": "Conversation with Knut Thomas",
    },
    {
        "id": "heard_07_spoc_ecit_corp",
        "file": "0ab34ed26b5c7baa.clip",
        "lang": "en+domain",
        "category": "domain_entities",
        "note": "Choosing ECIT Corp limited scope",
    },
    {
        "id": "heard_08_dan_ticketmaster_dina",
        "file": "919f32b9a4443570.clip",
        "lang": "en+tech",
        "category": "repo_and_peers",
        "note": "Ticketmaster repo outdated, check Dina conversation and email to Dom/Don",
    },
    {
        "id": "heard_09_dan_dryrun_dina",
        "file": "a3ce41f7739c71be.clip",
        "lang": "en+tech",
        "category": "repo_and_peers",
        "note": "Damage control dry run locally following Dina's transcripts/files",
    },
    {
        "id": "heard_10_dan_invoiceables_don",
        "file": "848d63ee1467eacb.clip",
        "lang": "en+tech",
        "category": "domain_jargon",
        "note": "Missing invoiceables in table for Don, replicate Excel sheet",
    },
    {
        "id": "heard_11_dan_ui_runs_table",
        "file": "9c45af2c17ee7326.clip",
        "lang": "en+tech",
        "category": "technical_ui",
        "note": "Change UI to runs table, remove live prod badge, add breadcrumb",
    },
    {
        "id": "heard_12_neon_carmode_podcast",
        "file": "7e9247a22078a0d1.clip",
        "lang": "en+tech",
        "category": "product_action",
        "note": "Car mode action: hang up call and play podcast artifact from app",
    },
    {
        "id": "heard_13_aquaria_equinor_august",
        "file": "e00ec99575d4e36b.clip",
        "lang": "en+no_entities",
        "category": "domain_entities",
        "note": "Approaching Equinor in north of Norway with August",
    },
    {
        "id": "heard_14_shakespeare_juliana_lucas",
        "file": "0b8ed1d62c2dca85.clip",
        "lang": "en+creative",
        "category": "character_entities",
        "note": "Hospital scene with Juliana and Lucas",
    },
]

RECORDING_CORPUS = [
    {
        "id": "rec_15_no_tvangstanker",
        "source": "rec_6fd1268fb365b56954e0a250bcaa6807.m4a",
        "start_s": 236,
        "dur_s": 22,
        "lang": "nb-NO",
        "category": "norwegian_compounds",
        "session": "aquaria",
        "extra_context": "Norsk samtale om tvangstanker, angst, psykolog, familie og mestring.",
        "note": "Norwegian speech with compound word tvangstanker",
    },
    {
        "id": "rec_16_no_grimdalen_dialect",
        "source": "rec_ec7bdcd50dd555127861a78877e30f10.m4a",
        "start_s": 596,
        "dur_s": 24,
        "lang": "nb-NO",
        "category": "norwegian_place_dialect",
        "session": "aquaria",
        "extra_context": "Norsk samtale om familiehistorie, snekker, oppussing og hytta i Grimdalen i Telemark.",
        "note": "Norwegian dialect + place name Grimdalen",
    },
    {
        "id": "rec_17_en_pod_audit_experiments",
        "source": "rec_c89dbf7da94c44748a6d019681f0ee6d.m4a",
        "start_s": 28,
        "dur_s": 24,
        "lang": "en+pod",
        "category": "product_technical",
        "session": "neon-fixer",
        "extra_context": "Pod Settings Audit Sweep: pruning unused experiments, Clarp Host settings, pinned chats.",
        "note": "Pod settings audit voice direction",
    },
    {
        "id": "rec_18_en_pod_lockscreen_activities",
        "source": "rec_c89dbf7da94c44748a6d019681f0ee6d.m4a",
        "start_s": 592,
        "dur_s": 24,
        "lang": "en+pod",
        "category": "product_technical",
        "session": "neon-fixer",
        "extra_context": "Pod iOS Lock Screen Live Activities: pending decisions, recent answered questions, durable goal tracking.",
        "note": "Pod Lock Screen Live Activities voice direction",
    },
]

STOPWORDS = {
    "The", "This", "That", "These", "Those", "There", "Their", "They", "What",
    "When", "Where", "Which", "While", "With", "Without", "Would", "Could",
    "Should", "About", "After", "Before", "Because", "Between", "Done", "Good",
    "Great", "Here", "Just", "Like", "Make", "More", "Most", "Next", "Note",
    "Only", "Other", "Over", "Right", "Some", "Sure", "Then", "Very", "Well",
    "Will", "Your", "You", "From", "Into", "Have", "Been", "Were", "Also",
    "Still", "Okay", "Yeah", "Please", "Thanks", "Thank", "Hello", "Updated",
    "Running", "Check", "Start", "Stop", "Open", "Close", "Read", "Write",
    "Edit", "File", "Code", "Line", "List", "Show", "Need", "Want", "Think",
    "Know", "Look", "Take", "Give", "Find", "Keep", "Work", "Time", "Part",
    "Step", "Plan", "Goal", "Task", "Item", "User", "Agent", "Host", "True",
    "False", "None", "Null", "Error", "Status", "Result", "Output", "Input",
    "Ingen", "Det", "Den", "Der", "Som", "Med", "For", "Fra", "Til", "Har",
    "Var", "Kan", "Skal", "Vil", "Ikke", "Men", "Eller", "Hvis", "Alle",
}


def load_keys():
    with open(CONFIG_PATH, "rb") as f:
        cfg = tomllib.load(f)
    return cfg["gemini"]["api_key"], cfg["elevenlabs"]["api_key"]


def load_fleet_metadata():
    """Read-only snapshot of agents and active top-level peer names from fleet.db."""
    conn = sqlite3.connect(f"file:{HOST_DATA / 'fleet.db'}?mode=ro", uri=True)
    agents_by_sess = {}
    active_peers = []
    for _, val in conn.execute("SELECT key, value FROM kv WHERE tbl='agent'"):
        try:
            d = json.loads(val)
        except Exception:
            continue
        sess = d.get("session") or ""
        if sess and (sess not in agents_by_sess or not d.get("archived_at_ms")):
            agents_by_sess[sess] = d
        if not d.get("archived_at_ms") and not d.get("parent_agent_id"):
            persona = (d.get("persona") or "").strip()
            if persona and len(persona) >= 3 and not persona.lower().startswith(("check", "again", "cells", "agy check")):
                active_peers.append((d.get("updated_at_ms") or 0, persona))
    conn.close()
    # Sort peers by recency and deduplicate
    active_peers.sort(reverse=True)
    seen = set()
    peers = []
    for _, name in active_peers:
        low = name.lower()
        if low not in seen:
            seen.add(low)
            peers.append(name)
    return agents_by_sess, peers


def decomp_zstd(blob: bytes) -> str:
    p = subprocess.run(["zstd", "-d", "-c"], input=blob, capture_output=True)
    if p.returncode == 0:
        return p.stdout.decode("utf-8", errors="replace")
    return ""


def get_recent_history(agent_id: str, before_ts: int | None, limit: int = 8) -> list[str]:
    """Read-only fetch of recent user/assistant message texts strictly before clip_ts."""
    db_path = HOST_DATA / "agents" / agent_id / "log.db"
    if not db_path.exists():
        return []
    conn = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True)
    if before_ts:
        rows = conn.execute(
            "SELECT kind, codec, body FROM item WHERE ts < ? AND kind IN (100, 101) ORDER BY seq DESC LIMIT ?",
            (before_ts, limit),
        ).fetchall()
    else:
        rows = conn.execute(
            "SELECT kind, codec, body FROM item WHERE kind IN (100, 101) ORDER BY seq DESC LIMIT ?",
            (limit,),
        ).fetchall()
    conn.close()
    texts = []
    for kind, codec, body in reversed(rows):
        raw = decomp_zstd(body) if codec == 1 else body.decode("utf-8", errors="replace")
        try:
            obj = json.loads(raw)
            txt = (obj.get("text") or "").strip()
            if txt:
                role = "USER" if kind == 100 else "ASSISTANT"
                texts.append(f"{role}: {txt[:900]}")
        except Exception:
            pass
    return texts


def extract_dynamic_terms(
    recent_messages: list[str],
    cwd: str,
    active_peers: list[str],
    extra_context: str = "",
    max_terms: int = 100,
    max_term_chars: int | None = None,
) -> tuple[list[str], float]:
    """
    On-start dynamic context prompt generator (Condition B).
    Runs locally in a few milliseconds from:
      1) Recent agent conversation history (entities, identifiers, compounds)
      2) Workspace cwd (repo/dir name + git branch/top files when not $HOME)
      3) Active peer/agent names
    """
    t0 = time.perf_counter()
    candidates: list[str] = []

    corpus_text = "\n".join(recent_messages)
    if extra_context:
        corpus_text += "\n" + extra_context

    # 1. Backticked code symbols / repo names / filenames
    for m in re.findall(r"`([A-Za-z0-9_./:-]{3,45})`", corpus_text):
        cleaned = m.strip("./:")
        if cleaned and not cleaned.isdigit():
            candidates.append(cleaned)

    # 2. Multi-word capitalized phrases (e.g. "Koko Strategy", "Neon Fixer", "ECIT Corp", "Cameron 2", "Knut Thomas")
    for m in re.findall(r"\b([A-ZÆØÅ][a-zA-ZæøåÆØÅ0-9]+(?:[- ][A-ZÆØÅ0-9][a-zA-ZæøåÆØÅ0-9]*){1,2})\b", corpus_text):
        if m not in STOPWORDS:
            candidates.append(m)

    # 3. Single Proper Nouns, Acronyms, CamelCase, hyphenated/snake_case identifiers, Norwegian compounds
    for m in re.findall(r"\b([A-Z]{2,}[A-Za-z0-9-]*|[A-ZÆØÅ][a-zæøå]+[A-ZÆØÅ][a-zA-ZæøåÆØÅ]+|[a-zA-Z0-9]+[-_][a-zA-Z0-9_-]{2,})\b", corpus_text):
        if m not in STOPWORDS and len(m) >= 3:
            candidates.append(m)

    for m in re.findall(r"\b([A-ZÆØÅ][a-zæøå]{3,})\b", corpus_text):
        if m not in STOPWORDS:
            candidates.append(m)

    # Long Norwegian/domain compound words (>= 10 chars, e.g. tvangstanker, invoiceables, Ringerikskraft)
    for m in re.findall(r"\b([a-zA-ZæøåÆØÅ]{10,30})\b", corpus_text):
        candidates.append(m)

    # 4. Workspace cwd (skip generic $HOME)
    home_str = str(Path.home())
    if cwd and cwd not in (home_str, home_str + "/", "/"):
        p = Path(cwd)
        if p.name:
            candidates.append(p.name)
        if p.parent.name and p.parent.name not in ("tmp", "var", "home", "peter", "GIT"):
            candidates.append(p.parent.name)
        if p.is_dir():
            try:
                for entry in sorted(p.iterdir())[:25]:
                    if not entry.name.startswith("."):
                        candidates.append(entry.stem if entry.is_file() else entry.name)
            except OSError:
                pass

    # 5. Active peer names (most recent 30 peers)
    for peer in active_peers[:30]:
        candidates.append(peer)

    # Deduplicate preserving priority order and enforce engine char limit
    seen = set()
    terms = []
    for raw in candidates:
        term = " ".join(raw.split()).strip(".,;:!?()[]\"'")
        if len(term) < 2 or term in STOPWORDS:
            continue
        if max_term_chars is not None:
            term = term[:max_term_chars].strip()
        key = term.lower()
        if key in seen:
            continue
        seen.add(key)
        terms.append(term)
        if len(terms) >= max_terms:
            break

    elapsed_ms = (time.perf_counter() - t0) * 1000.0
    return terms, elapsed_ms


def decode_heard_clip(clip_path: Path, out_m4a: Path, out_wav: Path) -> tuple[dict, float]:
    with open(clip_path, "rb") as f:
        mlen = struct.unpack("<I", f.read(4))[0]
        meta = json.loads(f.read(mlen).decode("utf-8"))
        audio = f.read()
    out_m4a.write_bytes(audio)
    subprocess.run(
        ["ffmpeg", "-y", "-i", str(out_m4a), "-ac", "1", "-ar", "16000", "-f", "wav", str(out_wav)],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        check=True,
    )
    dur_s = float(
        subprocess.check_output(
            [
                "ffprobe", "-v", "error", "-show_entries", "format=duration",
                "-of", "default=noprint_wrappers=1:nokey=1", str(out_wav),
            ]
        ).decode().strip()
    )
    return meta, dur_s


def slice_recording(src_path: Path, start_s: int, dur_s: int, out_m4a: Path, out_wav: Path) -> float:
    subprocess.run(
        ["ffmpeg", "-y", "-ss", str(start_s), "-t", str(dur_s), "-i", str(src_path), "-c", "copy", str(out_m4a)],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        check=True,
    )
    subprocess.run(
        ["ffmpeg", "-y", "-ss", str(start_s), "-t", str(dur_s), "-i", str(src_path), "-ac", "1", "-ar", "16000", "-f", "wav", str(out_wav)],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        check=True,
    )
    return float(dur_s)


def call_gemini_stt(wav_path: Path, vocab: list[str], api_key: str) -> dict:
    b64 = base64.b64encode(wav_path.read_bytes()).decode("ascii")
    audio_cfg = {"mode": "VERBATIM"}
    if vocab:
        audio_cfg["customVocabulary"] = vocab[:GEMINI_MAX_TERMS]
    payload = {
        "contents": [
            {
                "role": "user",
                "parts": [{"inlineData": {"mimeType": "audio/wav", "data": b64}}],
            }
        ],
        "generationConfig": {"audioTranscriptionConfig": audio_cfg},
    }
    body = json.dumps(payload).encode("utf-8")
    req = urllib.request.Request(
        GEMINI_STT_URL,
        data=body,
        headers={"x-goog-api-key": api_key, "Content-Type": "application/json"},
    )
    t0 = time.perf_counter()
    for attempt in range(2):
        try:
            with urllib.request.urlopen(req, timeout=60) as resp:
                data = json.loads(resp.read().decode("utf-8"))
            latency_ms = (time.perf_counter() - t0) * 1000.0
            parts = (
                data.get("candidates", [{}])[0]
                .get("content", {})
                .get("parts", [])
            )
            text = "".join(p.get("text", "") for p in parts).strip()
            usage = data.get("usageMetadata", {})
            return {
                "ok": True,
                "text": text,
                "latency_ms": round(latency_ms, 1),
                "usage": usage,
                "term_count": len(audio_cfg.get("customVocabulary", [])),
                "prompt_chars": sum(len(t) for t in audio_cfg.get("customVocabulary", [])),
            }
        except Exception as e:
            if attempt == 1:
                return {"ok": False, "error": str(e), "text": "", "latency_ms": round((time.perf_counter() - t0) * 1000.0, 1)}
            time.sleep(1.5)


def call_eleven_stt(m4a_path: Path, keyterms: list[str], api_key: str) -> dict:
    audio = m4a_path.read_bytes()
    boundary = "----clarpintentlab98765"
    parts = [
        f"--{boundary}\r\nContent-Disposition: form-data; name=\"model_id\"\r\n\r\nscribe_v2\r\n".encode(),
        f"--{boundary}\r\nContent-Disposition: form-data; name=\"tag_audio_events\"\r\n\r\nfalse\r\n".encode(),
    ]
    used_terms = [t[:ELEVEN_MAX_TERM_CHARS] for t in keyterms[:ELEVEN_MAX_TERMS]]
    for term in used_terms:
        parts.append(
            f"--{boundary}\r\nContent-Disposition: form-data; name=\"keyterms\"\r\n\r\n{term}\r\n".encode("utf-8")
        )
    parts.append(
        f"--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.m4a\"\r\nContent-Type: audio/mp4\r\n\r\n".encode()
        + audio
        + b"\r\n"
    )
    parts.append(f"--{boundary}--\r\n".encode())
    body = b"".join(parts)
    req = urllib.request.Request(
        ELEVEN_STT_URL,
        data=body,
        headers={
            "xi-api-key": api_key,
            "Content-Type": f"multipart/form-data; boundary={boundary}",
        },
    )
    t0 = time.perf_counter()
    for attempt in range(2):
        try:
            with urllib.request.urlopen(req, timeout=60) as resp:
                data = json.loads(resp.read().decode("utf-8"))
            latency_ms = (time.perf_counter() - t0) * 1000.0
            return {
                "ok": True,
                "text": (data.get("text") or "").strip(),
                "latency_ms": round(latency_ms, 1),
                "language_code": data.get("language_code"),
                "term_count": len(used_terms),
                "prompt_chars": sum(len(t) for t in used_terms),
            }
        except Exception as e:
            if attempt == 1:
                return {"ok": False, "error": str(e), "text": "", "latency_ms": round((time.perf_counter() - t0) * 1000.0, 1)}
            time.sleep(1.5)


def judge_intent_pair(
    clip_info: dict,
    recent_history: list[str],
    cwd: str,
    peers: list[str],
    transcript_a: str,
    transcript_b: str,
    api_key: str,
    rng: random.Random,
) -> dict:
    """
    Blinded E2E Intent-Fulfillment Judge.
    Randomly assigns Condition A/B to X/Y so the judge cannot know which had guidance.
    """
    # Short-circuit if identical after whitespace normalization
    if " ".join(transcript_a.split()) == " ".join(transcript_b.split()):
        return {
            "identical": True,
            "winner": "TIE",
            "score_a": 3,
            "score_b": 3,
            "fulfill_a": True,
            "fulfill_b": True,
            "reason": "Identical transcripts",
            "entity_errors_a": [],
            "entity_errors_b": [],
        }

    swapped = rng.choice([True, False])
    tx, ty = (transcript_b, transcript_a) if swapped else (transcript_a, transcript_b)

    ctx_block = "\n".join(recent_history[-4:]) if recent_history else "(no prior messages)"
    if clip_info.get("extra_context"):
        ctx_block += f"\nTopic context: {clip_info['extra_context']}"

    prompt = f"""You are an evaluator for an AI coding/personal assistant ("Pod").
Your job is to judge END-TO-END AGENT INTENT FULFILLMENT — NOT raw Word Error Rate (WER), NOT punctuation, NOT filler words ("uh", "like").

Imagine the downstream AI agent receives this voice transcript as the user's next message.
The agent has access to:
- Working directory: {cwd}
- Active peer agents (sample): {", ".join(peers[:20])}
- Recent conversation history:
{ctx_block}

Compare two candidate STT transcripts of the EXACT SAME spoken audio clip:

[Transcript X]
{tx}

[Transcript Y]
{ty}

Evaluate EACH transcript on whether the downstream agent would fulfill the user's exact intended action (correct tool, file, repo, company, peer agent, person, domain concept, or goal) WITHOUT misrouting or needing to ask the user to clarify.

Scoring rubric (0-3):
3 = Exact Fulfillment: Agent executes the exact intended action/entities with zero confusion.
2 = Minor Friction / Recoverable: Small spelling/homophone error (e.g., "ACIT" when "ECIT" is clear from context, or "Cameron to" for "Cameron 2"), agent still executes the right action cleanly.
1 = Degraded / Ambiguous: A key entity, peer, repo, company, or technical term is garbled enough that the agent might call the wrong tool/peer or must ask for clarification.
0 = Intent Failure: Core entity/target is lost or replaced with a misleading phrase, causing wrong action or failure.

Return strict JSON with this exact schema:
{{
  "score_x": 0-3,
  "score_y": 0-3,
  "would_fulfill_x": true/false,
  "would_fulfill_y": true/false,
  "entity_errors_x": ["list of intent-affecting entity/term errors in X, empty if none"],
  "entity_errors_y": ["list of intent-affecting entity/term errors in Y, empty if none"],
  "winner": "X" | "Y" | "TIE",
  "reason": "1-2 concise sentences explaining whether X or Y measurably changes downstream agent intent fulfillment."
}}
Only pick "X" or "Y" as winner if there is a REAL difference in entity accuracy or agent actionability — otherwise return "TIE"."""

    payload = {
        "contents": [{"role": "user", "parts": [{"text": prompt}]}],
        "generationConfig": {
            "temperature": 0.0,
            "responseMimeType": "application/json",
        },
    }
    req = urllib.request.Request(
        GEMINI_JUDGE_URL,
        data=json.dumps(payload).encode("utf-8"),
        headers={"x-goog-api-key": api_key, "Content-Type": "application/json"},
    )
    for attempt in range(2):
        try:
            with urllib.request.urlopen(req, timeout=45) as resp:
                data = json.loads(resp.read().decode("utf-8"))
            raw = data["candidates"][0]["content"]["parts"][0]["text"]
            res = json.loads(raw)
            if swapped:
                winner = {"X": "B", "Y": "A", "TIE": "TIE"}.get(res.get("winner", "TIE"), "TIE")
                return {
                    "identical": False,
                    "swapped": True,
                    "winner": winner,
                    "score_a": res.get("score_y", 2),
                    "score_b": res.get("score_x", 2),
                    "fulfill_a": bool(res.get("would_fulfill_y", True)),
                    "fulfill_b": bool(res.get("would_fulfill_x", True)),
                    "entity_errors_a": res.get("entity_errors_y", []),
                    "entity_errors_b": res.get("entity_errors_x", []),
                    "reason": res.get("reason", ""),
                }
            else:
                winner = {"X": "A", "Y": "B", "TIE": "TIE"}.get(res.get("winner", "TIE"), "TIE")
                return {
                    "identical": False,
                    "swapped": False,
                    "winner": winner,
                    "score_a": res.get("score_x", 2),
                    "score_b": res.get("score_y", 2),
                    "fulfill_a": bool(res.get("would_fulfill_x", True)),
                    "fulfill_b": bool(res.get("would_fulfill_y", True)),
                    "entity_errors_a": res.get("entity_errors_x", []),
                    "entity_errors_b": res.get("entity_errors_y", []),
                    "reason": res.get("reason", ""),
                }
        except Exception as e:
            if attempt == 1:
                return {"error": str(e), "winner": "TIE", "score_a": 2, "score_b": 2, "fulfill_a": True, "fulfill_b": True}
            time.sleep(1.5)


def summarize_engine(results: list[dict], engine: str) -> dict:
    lat_a, lat_b = [], []
    ctx_ms = []
    scores_a, scores_b = [], []
    fulfill_a = fulfill_b = 0
    wins_a = wins_b = ties = 0
    identical = 0
    total_dur = 0.0

    for r in results:
        e = r["engines"][engine]
        j = e["judge"]
        if e["A"].get("ok") and e["B"].get("ok"):
            lat_a.append(e["A"]["latency_ms"])
            lat_b.append(e["B"]["latency_ms"])
            ctx_ms.append(r["context_build_ms"])
            total_dur += r["duration_s"]
        scores_a.append(j.get("score_a", 0))
        scores_b.append(j.get("score_b", 0))
        fulfill_a += int(bool(j.get("fulfill_a")))
        fulfill_b += int(bool(j.get("fulfill_b")))
        if j.get("identical"):
            identical += 1
        w = j.get("winner", "TIE")
        if w == "A":
            wins_a += 1
        elif w == "B":
            wins_b += 1
        else:
            ties += 1

    n = len(results)
    return {
        "n": n,
        "total_audio_s": round(total_dur, 1),
        "wins_A_baseline": wins_a,
        "wins_B_dynamic": wins_b,
        "ties": ties,
        "identical_transcripts": identical,
        "mean_score_A": round(statistics.mean(scores_a), 3) if scores_a else 0,
        "mean_score_B": round(statistics.mean(scores_b), 3) if scores_b else 0,
        "fulfill_rate_A": round(fulfill_a / n, 3) if n else 0,
        "fulfill_rate_B": round(fulfill_b / n, 3) if n else 0,
        "fulfill_count_A": fulfill_a,
        "fulfill_count_B": fulfill_b,
        "median_latency_A_ms": round(statistics.median(lat_a), 1) if lat_a else 0,
        "median_latency_B_ms": round(statistics.median(lat_b), 1) if lat_b else 0,
        "mean_latency_A_ms": round(statistics.mean(lat_a), 1) if lat_a else 0,
        "mean_latency_B_ms": round(statistics.mean(lat_b), 1) if lat_b else 0,
        "median_context_build_ms": round(statistics.median(ctx_ms), 2) if ctx_ms else 0,
    }


def main():
    CLIPS_DIR.mkdir(parents=True, exist_ok=True)
    gemini_key, eleven_key = load_keys()
    agents_by_sess, active_peers = load_fleet_metadata()
    rng = random.Random(42)

    all_items = []
    # 1. Prepare heard clips
    for item in HEARD_CORPUS:
        src = HOST_DATA / "heard" / item["file"]
        m4a = CLIPS_DIR / f"{item['id']}.m4a"
        wav = CLIPS_DIR / f"{item['id']}.wav"
        meta, dur_s = decode_heard_clip(src, m4a, wav)
        sess = meta.get("session", "")
        ag = agents_by_sess.get(sess, {})
        aid = ag.get("agent_id", "")
        cwd = ag.get("cwd", str(Path.home()))
        history = get_recent_history(aid, meta.get("created_at"), limit=8) if aid else []
        all_items.append({
            **item,
            "source_type": "heard",
            "session": sess,
            "agent_id": aid,
            "cwd": cwd,
            "created_at": meta.get("created_at"),
            "duration_s": round(dur_s, 2),
            "m4a": m4a,
            "wav": wav,
            "history": history,
        })

    # 2. Prepare recording slices
    for item in RECORDING_CORPUS:
        src = HOST_DATA / "recordings" / item["source"]
        m4a = CLIPS_DIR / f"{item['id']}.m4a"
        wav = CLIPS_DIR / f"{item['id']}.wav"
        dur_s = slice_recording(src, item["start_s"], item["dur_s"], m4a, wav)
        sess = item["session"]
        ag = agents_by_sess.get(sess, {})
        aid = ag.get("agent_id", "")
        cwd = ag.get("cwd", str(Path.home()))
        history = get_recent_history(aid, None, limit=6) if aid else []
        all_items.append({
            **item,
            "source_type": "recording",
            "agent_id": aid,
            "cwd": cwd,
            "duration_s": round(dur_s, 2),
            "m4a": m4a,
            "wav": wav,
            "history": history,
        })

    print(f"Prepared {len(all_items)} clips. Running Condition A vs Condition B on Gemini & ElevenLabs...", flush=True)
    results = []
    for idx, item in enumerate(all_items, 1):
        gemini_terms, build_ms = extract_dynamic_terms(
            item["history"], item["cwd"], active_peers,
            extra_context=item.get("extra_context", ""),
            max_terms=GEMINI_MAX_TERMS,
            max_term_chars=None,
        )
        eleven_terms, _ = extract_dynamic_terms(
            item["history"], item["cwd"], active_peers,
            extra_context=item.get("extra_context", ""),
            max_terms=ELEVEN_MAX_TERMS,
            max_term_chars=ELEVEN_MAX_TERM_CHARS,
        )

        # Run Gemini Transcribe 1: A (baseline) then B (dynamic)
        g_a = call_gemini_stt(item["wav"], [], gemini_key)
        g_b = call_gemini_stt(item["wav"], gemini_terms, gemini_key)
        g_judge = judge_intent_pair(
            item, item["history"], item["cwd"], active_peers,
            g_a["text"], g_b["text"], gemini_key, rng
        )

        # Run ElevenLabs Scribe v2: A (baseline) then B (dynamic)
        e_a = call_eleven_stt(item["m4a"], [], eleven_key)
        e_b = call_eleven_stt(item["m4a"], eleven_terms, eleven_key)
        e_judge = judge_intent_pair(
            item, item["history"], item["cwd"], active_peers,
            e_a["text"], e_b["text"], gemini_key, rng
        )

        rec = {
            "id": item["id"],
            "source_type": item["source_type"],
            "session": item["session"],
            "lang": item["lang"],
            "category": item["category"],
            "note": item["note"],
            "cwd": item["cwd"],
            "duration_s": item["duration_s"],
            "context_build_ms": round(build_ms, 2),
            "dynamic_terms_sample": gemini_terms[:25],
            "dynamic_term_count": len(gemini_terms),
            "engines": {
                "google:gemini-transcribe-1": {"A": g_a, "B": g_b, "judge": g_judge},
                "elevenlabs:scribe_v2": {"A": e_a, "B": e_b, "judge": e_judge},
            },
        }
        results.append(rec)
        print(
            f"[{idx:02d}/{len(all_items)}] {item['id']} ({item['duration_s']}s, {len(gemini_terms)} terms, {build_ms:.1f}ms) | "
            f"Gemini: {g_judge.get('winner')} ({g_judge.get('score_a')}->{g_judge.get('score_b')}) | "
            f"Scribe: {e_judge.get('winner')} ({e_judge.get('score_a')}->{e_judge.get('score_b')})",
            flush=True,
        )

    summary = {
        "generated_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "corpus_size": len(results),
        "engines": {
            "google:gemini-transcribe-1": summarize_engine(results, "google:gemini-transcribe-1"),
            "elevenlabs:scribe_v2": summarize_engine(results, "elevenlabs:scribe_v2"),
        },
    }

    out_path = OUT_DIR / "results.json"
    out_path.write_text(json.dumps({"summary": summary, "results": results}, indent=2, ensure_ascii=False))
    print("\n=== SUMMARY ===")
    print(json.dumps(summary, indent=2))
    print(f"\nSaved full results to {out_path}")


if __name__ == "__main__":
    main()

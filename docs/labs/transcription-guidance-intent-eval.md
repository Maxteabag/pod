# Transcription Guidance E2E Intent-Fulfillment Lab

**Date:** 2026-12-21  
**Reproducible benchmark script:** [`tools/transcription-intent-lab/run_lab.py`](../../tools/transcription-intent-lab/run_lab.py)  
**Engines tested:** `google:gemini-transcribe-1` (`VERBATIM` + `customVocabulary`) and `elevenlabs:scribe_v2` (`keyterms`, <=100 terms, <=49 chars/term)  
**Corpus:** 18 real voice clips (1,372.9s / 22.9 min total audio) — 14 agent-directed clips from `/home/peter/.local/share/clarp-host/data/heard/` and 4 Norwegian/Pod-technical clips sliced read-only from `/home/peter/.local/share/clarp-host/data/recordings/`

---

## Executive Verdict

### **VERDICT: KEEP (as a silent, zero-UI on-start dynamic context module) — and CUT COMPLETELY the manual Transcription Guidance / Dictionary settings page & 24/7 vocabulary janitor.**

**Why:**
1. **Measurable E2E intent-fulfillment lift on real agent chats (zero regressions):** Across the 16 clips with matching session context, on-start dynamic context raised `google:gemini-transcribe-1` end-to-end intent fulfillment from **13/16 (81.3%) -> 16/16 (100.0%)** (`6 wins, 0 losses, 10 ties`, mean score `2.438 -> 3.000`). Every single baseline intent failure was fixed:
   - `"Rindris Kraft"` / `"English craft"` -> **`"Ringerikskraft"`** (saved wrong-company narration edit)
   - `"terms of partnering and Equinor"` / `"Trumps & Parketting and Equinor"` -> **`"Tromsø Parkering and Econor"`** (saved wrong-client sales strategy)
   - `"studio meta"` -> **`"styremøte"`** (saved missing board-meeting video reference)
   - `"OutTask"` -> **`"Autotask"`** (on `scribe_v2`)
   - `"out to approved"` -> **`"auto-approved"`** (on `gemini-transcribe-1`)
2. **Effectively zero latency and zero marginal API cost:** Generating the dynamic term list on transcription start took **0.4 ms median** (max 5.5 ms). Gemini `usageMetadata.promptTokenCount` was **identical to the exact token** between Condition A and Condition B (`$0.00` marginal cost; median STT latency `1,251.6 ms` vs `1,417.3 ms`). ElevenLabs `scribe_v2` added only `+25.3 ms` median latency (`$0.00` marginal cost).
3. **Critical guardrail uncovered by negative controls (Clips 15–16):** On two standalone Norwegian personal recordings where unrelated English business history (`aquaria`) was injected, dynamic prompting **hurt** both engines (`0 wins, 2 losses`, dropping `scribe_v2` fulfillment on both clips). **Conclusion:** Dynamic context must be strictly scoped to the **active agent's own recent turns + non-home workspace `cwd` + active peer names**, and **disabled** for standalone recordings or empty-history chats.
4. **No justification for manual dictionary UI or 24/7 janitor:** All 6 intent wins came purely from ephemeral on-start extraction of recent `log.db` turns + `cwd` + peer names. Zero manual dictionary entries were used. Removing the laggy manual Transcription Guidance / Dictionary page and background vocabulary janitor eliminates UI/maintenance drag while keeping 100% of the measured accuracy gain.

---

## 1. Experimental Setup

### Conditions
- **Condition A (Baseline):** Empty `customVocabulary` / empty `keyterms` (no guidance).
- **Condition B (On-Start Dynamic Context):** Generated synchronously at transcription start in Python (mirroring a lightweight Rust Host function) from three live sources:
  1. **Recent agent history:** Last 8 user/assistant messages from that agent's `log.db` strictly *before* the clip's timestamp (`ts < clip_ts`), extracting backticked symbols, multi-word capitalized phrases, acronyms/identifiers, proper nouns, and long domain/Norwegian compounds.
  2. **Workspace `cwd`:** Repo/directory basename and top-level filenames (skipped when `cwd == /home/peter`).
  3. **Active peer names:** Top 30 most recently active top-level agent personas from `fleet.db`.
  - **Budgets enforced:** `google:gemini-transcribe-1` capped at 100 deduplicated terms (API ceiling 1,000); `elevenlabs:scribe_v2` capped at 100 terms and <=49 chars/term (matching `server-rs/crates/clarp-kernel/src/vocabulary-budgets.json`).

### Evaluation Method (Intent Fulfillment, NOT Raw WER)
- A **blinded A/B LLM judge** (`gemini-3-flash-preview`, `temperature=0.0`, deterministic seed `42` for random X/Y assignment) received the agent's recent conversation history, `cwd`, active peers, and both transcripts without knowing which was Baseline vs. Dynamic Context.
- The judge was explicitly instructed to ignore punctuation, filler words, and cosmetic spelling differences, and score **end-to-end downstream agent intent fulfillment (0–3)**:
  - `3` = Exact Fulfillment (agent executes exact intended tool/file/entity/goal without clarification)
  - `2` = Minor Friction / Recoverable (cosmetic error; agent still executes correctly)
  - `1` = Degraded / Ambiguous (garbled key entity risks wrong lookup or requires clarification)
  - `0` = Intent Failure (core entity lost or replaced with misleading phrase)

---

## 2. Quantitative Results

### 2.1 Full 18-Clip Corpus (All Clips Combined)

| Metric | `google:gemini-transcribe-1` (A -> B) | `elevenlabs:scribe_v2` (A -> B) |
| :--- | :--- | :--- |
| **Clips evaluated (`n`)** | 18 (1,372.9s audio) | 18 (1,372.9s audio) |
| **Pairwise Wins (A vs. B vs. Tie)** | **A: 2 · B: 6 · Tie: 10** (2 identical) | **A: 2 · B: 4 · Tie: 12** (1 identical) |
| **Mean Intent Score (0–3)** | **2.500 -> 2.889** (+0.389) | **2.444 -> 2.667** (+0.223) |
| **Intent Fulfillment Rate** | **15/18 (83.3%) -> 18/18 (100.0%)** | **16/18 (88.9%) -> 16/18 (88.9%)** |
| **Median STT Latency** | 1,417.3 ms -> **1,251.6 ms** (-165.7 ms) | 1,432.5 ms -> **1,457.8 ms** (+25.3 ms) |
| **Mean STT Latency** | 1,572.6 ms -> **1,355.5 ms** (-217.1 ms) | 1,499.5 ms -> **1,535.4 ms** (+35.9 ms) |
| **Local Context Build Time (median)** | **0.4 ms** (range 0.3–5.5 ms) | **0.4 ms** (range 0.3–5.5 ms) |
| **Marginal API Cost** | **$0.00** (identical `promptTokenCount`) | **$0.00** (duration-billed) |

### 2.2 Segmented Breakdown: Matched Agent Context (`n=16`) vs. Mismatched Standalone Recordings (`n=2`)

Separating the 16 clips with matching session context (`heard_01`–`heard_14`, `rec_17`, `rec_18`) from the 2 standalone Norwegian recordings (`rec_15`, `rec_16`) where unrelated English business history (`aquaria`) was injected makes the mechanism unmistakable:

| Slice | Engine | Wins (A / B / Tie) | Mean Intent Score (A -> B) | Fulfillment Rate (A -> B) |
| :--- | :--- | :--- | :--- | :--- |
| **Matched Agent Context (`n=16`)** | `google:gemini-transcribe-1` | **0 / 6 / 10** | **2.438 -> 3.000** (+0.562) | **13/16 (81.3%) -> 16/16 (100.0%)** |
| **Matched Agent Context (`n=16`)** | `elevenlabs:scribe_v2` | **0 / 4 / 12** | **2.438 -> 2.875** (+0.437) | **14/16 (87.5%) -> 16/16 (100.0%)** |
| **Mismatched Standalone NO (`n=2`)** | `google:gemini-transcribe-1` | **2 / 0 / 0** | 3.000 -> 2.000 (-1.000) | 2/2 -> 2/2 |
| **Mismatched Standalone NO (`n=2`)** | `elevenlabs:scribe_v2` | **2 / 0 / 0** | 2.500 -> 1.000 (-1.500) | 2/2 -> 0/2 |

**Key takeaway:** When context comes from the *same* agent session, **both engines hit 100% intent fulfillment (16/16) with zero regressions**. When unrelated English terms are injected into Norwegian speech, both engines suffer vocabulary-biasing interference (especially `scribe_v2`).

---

## 3. Concrete Before / After Examples

### High-Impact Wins (Intent Failure -> Exact Fulfillment)

1. **`heard_01_cameron2_ringerikskraft` (49.1s, `cameron-2`, `/var/tmp/koko-rk/film`)**
   - **Dynamic terms injected (from last `cameron-2` turn):** `Ringerikskraft`, `styremøtet`, `EliteBook`, `ai-swarm`, `Knut`, ...
   - **Gemini A (score 1, fail):** `"...it should be Rindris Kraft that is managing..."`
   - **Gemini B (score 3, pass):** `"...it should be Ringerikskraft that is managing..."`
   - **Scribe A (score 0, fail):** `"...it should be English craft that is managing..."`
   - **Scribe B (score 3, pass):** `"...it should be Ringerikskraft that is managing..."`

2. **`heard_13_aquaria_equinor_august` (90.1s, `aquaria`)**
   - **Dynamic terms injected (from `aquaria` history):** `Tromsø Parkering AS`, `Econor`, `August`, ...
   - **Gemini A (score 1, fail):** `"...how do we actually go forward with terms of partnering and Equinor?"`
   - **Gemini B (score 3, pass):** `"...how do we actually go forward with Tromsø Parkering and Econor?"`
   - **Scribe A (score 1, fail):** `"...how do we actually go forward with Trumps & Parketting and Equinor?"`
   - **Scribe B (score 3, pass):** `"...how do we actually go forward with Tromsø Parketting and Econor?"`

3. **`heard_05_spoc_cameron2_fork` (57.0s, `spocpocman`)**
   - **Gemini A (score 1, fail):** `"...strategy video for the studio meta."` (dropped company + garbled `styremøte`)
   - **Gemini B (score 3, pass):** `"...Ringnes craft strategy video for the styremøte."`
   - **Scribe A (score 2) -> B (score 3):** `"Ringdix Kraft"` -> `"Ringnes Kraft"`

4. **`heard_07_spoc_ecit_corp` (`scribe_v2`) & `heard_09_dan_dryrun_dina` (`gemini-transcribe-1`)**
   - `scribe_v2`: `"OutTask"` -> **`"Autotask"`** (score 2 -> 3)
   - `gemini-transcribe-1`: `"out to approved"` -> **`"auto-approved"`** (score 2 -> 3)

### Negative-Control Regressions (Why Scope Discipline Matters)

5. **`rec_15_no_tvangstanker` & `rec_16_no_grimdalen_dialect` (Standalone Norwegian recordings with unrelated `aquaria` English history)**
   - Injected unrelated terms (`Tromsø Parkering AS`, `Solution Selling`, `The Challenger Sale`, `NotebookLM`, 30 English peer names).
   - **Gemini:** `"tvangstanker"` regressed to `"tvangssanker"`; `"mye slikt"` regressed to `"mye slite"`.
   - **Scribe:** `"Hjelme"` regressed to `"hjelmen"` and `"gildt"` / `"mye slit og"` regressed to `"gjeldt"` / `"mye sliter"`, breaking comprehension.

---

## 4. Recommended Architecture (What to Cut vs. What to Keep)

### Cut Completely
1. **Manual Transcription Guidance / Dictionary Settings page** (iOS & Desktop) — laggy, unused, zero measured need.
2. **24/7 Vocabulary Janitor & manual profile/glossary assignment** — replace with on-demand extraction at transcription start.
3. **Standalone recording vocabulary injection** — recordings in `data/recordings/` have no active agent conversation and must pass an empty prompt (`[]`).

### Keep (Lean On-Start Dynamic Context Module in `clarp-host`)
1. **Trigger:** Run synchronously at transcription start (< 1 ms) *only* for agent-bound chat/voice turns with non-empty session history.
2. **Inputs (strictly scoped):**
   - Last 6–8 user/assistant messages from that agent's `log.db` (entities, backticked symbols, identifiers, Norwegian/domain compounds).
   - Workspace `cwd` repo/dir name + top-level filenames (only when `cwd` is a project repo, never `$HOME`).
   - Top 20–30 active top-level peer names from `fleet.db`.
3. **Engine budget compliance:**
   - Add `google:gemini-transcribe-1` (`unit: "terms", capacity: 100, supports_prose: false`) explicitly to `server-rs/crates/clarp-kernel/src/vocabulary-budgets.json` (the API allows 1,000, but capping at 100 prevents vocabulary dilution).
   - Keep `elevenlabs:scribe_v2` at `capacity: 100, max_term_chars: 49`.
4. **Zero settings UI:** Runs automatically in the background with no user-facing dictionary editor or tuning knobs.

# Pod Shift-Left Lab: Charter & Rationale

**Date:** 2026-12-22 (v3 — Updated with Empirical Lab Findings & Self-Collapsing Compute Rules)  
**Author:** Peter Adams (synthesized with Neon Fixer)  
**Companion Doc:** [bitter-lesson-2027.md](bitter-lesson-2027.md)

---

## 1. Why This Lab Exists ("Shift Left" + Absorbing Complexity)

When building features or janitors, software engineering has a gravitational bad habit: turning human intuition into **explicit or implicit state machines, `if`/`else` trees, rigid product entities (`Intentions`, `Q&A`, `Goals`, `Stories`), and hardcoded scaffolding.** Every time we encode "human logic" into code, we put a ceiling on what stronger models can do.

**The Core Experimental Question:**  
> **To what degree can we DELETE code, state machines, and hardcoded logic from Pod — and let raw compute (LLMs) dynamically absorb that complexity instead?**

**The Shift-Left Bet:**  
Move intelligence *left* — out of hardcoded entities, `if`/`else` switches, and static state machines, and into **raw compute operating fluidly over lossless cross-session trajectories**.

> **Core Inequality:**  
> `[Hardcoded Pod Entities & State Machines] < Raw compute scanning across all interactions, absorbing complexity fluidly, and revealing what matters at the exact right level of abstraction so THIS human stays in flow and gets their intentions completed.`

This charter intentionally defines **only the North Star, iron rules, principles, worked examples, and simulation loop — never rigid 2026 technical architecture or fixed ablation levels.** A stronger future model will be far better equipped than we are today to invent the actual implementation.

---

## 2. Five Iron Rules of the Lab (Non-Negotiable)

1. **Real Pod Code & Real Data Only:**
   - Never test synthetic strawmen subsystems Pod does not actually ship. Every challenger must audit real shipping Pod files (exact deletable LOC) and run against real Host trajectories and live failure modes.
2. **Frontier Models Only:**
   - Never use weaker or fast-tier models (Haiku, Mini, Flash, Flash-Lite) to measure walls, run labs, or serve as fallback gates. Always test the current flagship generation (e.g., `gemini-4-neon`, `gpt-6.3-astra`, or their successors).
3. **Scale Compute Over Adding Heuristics (The Self-Collapsing Rule):**
   - Whenever a task hits a **current model ceiling** (context length, single-pass reasoning depth, latency, multimodal bandwidth, etc.), **never** bridge the gap with human-authored pre-filters, lossy per-message truncation, session ignore-lists, keyword rescues, or domain shortcuts just to shrink the problem down to fit one call.
   - Keep the input **100% lossless** (retaining only deterministic security Physics such as secret redaction) and scale compute horizontally or recursively with **dumb, content-blind decomposition** (e.g., boundary-only parallel map-reduce or parallel search/verification) so that when stronger models lift that ceiling, the scaffolding **self-collapses** (`N → 1`) with zero code changes.
4. **No Hardcoded Output Buckets → Emergent Native UI (`pod_ui_v2`):**
   - Do not delete *input* state machines only to hardcode *output* buckets (`Needs You / Moving / Shipped`). Give raw compute Pod's shared declarative **Native SwiftUI + Slint block vocabulary (`pod_ui_v2`)** plus a fast `<50ms` schema compiler and real visual E2E sandbox, and let compute invent the sections, charts, disclosures, and abstraction level dynamically every run.
5. **Audit Physics First & Disqualify Heuristic Overfitting:**
   - When a clean raw-compute challenger loses to a heuristic baseline, **never** react by adding regexes, wordlists, or domain logic back. Audit the deterministic **Physics** first (cold-start CLI/MCP boot overhead, full OS process-group exit barriers, canonical transcript projection, deterministic timers).
   - **Anti-overfitting disqualification:** Any autonomous eval or optimization loop that gains points by adding scenario-specific regexes, English scrubbers, wordlists, or domain calculators (e.g., `arithmetic.rs`, `payment.rs`) is automatically disqualified as a Bitter Lesson violation.

---

## 3. The Golden Path (What We Are Optimizing For)

Every experiment in this lab optimizes three inseparable outcomes:

1. **Flow State:** Protect the human's attention and cognitive calm. Stay silent through routine churn; interrupt only when human judgment, taste, approval, or an answer truly warrants it.
2. **Right-Abstraction Information:** Look across every session, tool call, recording, file, and event as one whole, and reveal *what actually matters right now* at the exact level of abstraction that fits *this specific human* in seconds.
3. **Completed Intentions & Goals:** Ensure real user outcomes actually reach verified completion in the real world — zero silent drops, zero false claims of done.

---

## 4. How the Lab Works: Hybrid Dual-Route Discovery & The Ratchet

Do **not** hardcode static "Level 0 / 1 / 2 / 3" experiments or waste effort maintaining obsolete baselines. The lab is a **continuous, problem-driven simulation ratchet**:

1. **Hybrid Dual-Route Discovery:**
   - **Route 1 (Friction-First)** scans real interactions and telemetry to pick *which* problem enters the lab (high signal-to-noise; never wastes cycles on quiet, harmless code).
   - **Route 2 (Code-First)** immediately maps the full multi-file blast radius around that friction to maximize deletable LOC and expose hidden silent-drop branches.
2. **Replicate the Exact Moment in an Isolated Sandbox:** Freeze the real context/trajectory around that moment inside an isolated sandbox — complete with a **simulated user** modeled on the user's real behavior, reactions, and goals.
3. **Delete Code & Make the Logic Fluid (Self-Directed Challenger):** The Baseline is always **Today's Pod**. Give a frontier model permission to delete: inspect Today's Pod around that friction, identify the explicit or implicit state machines, `if`/`else` rules, or hardcoded entities causing rigidity, strip them out, and replace them with fluid raw-compute reasoning over clean Physics.
4. **Simulate & Compare Head-to-Head:** Run Today's Pod vs. the stripped-down, compute-driven Challenger inside the isolated sandbox with the simulated user and verify whether genuinely better, calmer, more capable emergent behavior appears **with dramatically less code**.
5. **Pull the Ratchet:** When the simpler, less-code version wins on real outcome truth + flow + blind human review, **delete the complicated logic from Pod for real.** That simpler Pod becomes the new baseline for the next model generation.

---

## 5. Worked Examples of What the Lab Attacks

### Example A — Voice Call Barge-In (Explicit State Machine → Fluid Compute)
- **Today's brittle code:** ~758 LOC of `if`/`else` state machines (`requiresContinuousVoiceReplies`, `commonNoiseTranscripts`, `Snip` / `Raised Hand` / `Continuous` settings modes) that replayed stale interrupted clips over the user or destroyed thoughts on Norwegian backchannels.
- **Shift-Left target:** Keep ~15 LOC of deterministic **Physics** (instant 20ms local speaker duck on mic onset). Delete the mode/state-machine layer and let a frontier arbiter decide naturally (`discard_and_pivot`, `resume_seamlessly`, `acknowledge_aside_and_continue`, `ignore_noise_and_resume`).

### Example B — Shadow Entity Databases (`Intentions`, `Q&A`, `Goals`, `Stories` → Stateless Global Synthesis & Emergent Native UI)
- **Old brittle code:** 61,959 LOC across Host, Desktop, and iOS maintaining 4 shadow SQLite state machines + thousands of blindfolded session-by-session janitor micro-runs burning tens of millions of tokens while drifting out of sync with reality.
- **Shift-Left target:** Re-derive truth fresh from lossless cross-session trajectories via stateless global compute (scaling horizontally across raw chunks with zero truncation when needed) rendered directly into Pod's emergent native SwiftUI + Slint block vocabulary (`pod_ui_v2`) with `<25ms` cached opening.

### Example C — Notification & Attention Policy (Static Presets → Frontier Attention Arbiter)
- **Old brittle code:** ~6,015 LOC of static notification presets, reminder timers, and quiet-chat flags that blasted janitor alert storms while silently dropping urgent outages hidden inside `reply` events.
- **Shift-Left target:** Keep deterministic Lockdown Mode, explicit approval gates (`pod-decisions`), and APNs/FCM transport Physics; replace storm/priority heuristics with a stateless frontier arbiter (`RING_URGENT`, `PUSH_NOW`, `AMBIENT_DIGEST`, `SILENT`).

### Example D — Casual Conversation Mode (12k–15k LOC Heuristics → Pure Physics + `ConversationDirector`)
- **Anti-pattern caught:** Overfitting autonomous eval loops piled 12,605–15,190 LOC of English scrubbers, wordlists, and domain calculators onto the Host.
- **Shift-Left target:** Keep only crisp Physics (fast `<12ms` async `/send`, canonical transcript rows, full OS process-group exit barriers, stripped low-overhead read-only frontier calls, deterministic progress ticks) + one stateless frontier `ConversationDirector`.

---

## 6. How Satisfaction & Truth Are Measured (Two-Tier Loop)

Purely automated LLM judging drifts into verbose, self-flattering slop. Purely manual human grading cannot scale across dozens of simulations. The lab combines both:

- **Inner Loop (Automated, High-Volume Sandbox Filter):**
  - **Ground-truth outcome verification:** Check claims against real state (git commits, files, live receipts — never trust text claims alone).
  - **Visual & geometry verification:** For dynamic native UIs (`pod_ui_v2`), render real Desktop Skia and physical iOS (`turbotap`) screenshots and audit alignment, contrast, clipping, and touch targets.
  - **Flow telemetry:** Measure interruption noise, silence during routine work, and missed critical escalations.
  - **Taste-calibrated frontier judge:** Anchored on the human's accumulated past picks and reactions.
- **Outer Loop (Human Ground Truth — ~3 Minutes, Blind A/B):**
  - Only the human can truly feel *"did this put me in flow?"* and *"did this hit the right abstraction for my brain?"*
  - Present Today's Pod vs. the winning less-code Challenger **blind, side by side** on replicated real moments. The human picks the winner and optionally leaves a 5-second voice reaction explaining why.
  - **Feedback flywheel:** Every human pick both decides whether to pull the ratchet *and* recalibrates the inner-loop judge and simulated user for future rounds — learning taste from trajectories rather than hardcoding a static rubric.

---

## 7. Boundaries That Stay Deterministic ("Physics," Not "Human Logic")

Shifting left deletes *human logic, explicit/implicit state machines, and cognitive scaffolding* — **never** foundational physics or safety:
- **Keep deterministic:** Low-latency hardware reflexes (instant 20ms local speaker duck), high-bandwidth capture (voice, crash-proof rolling recordings, notes), hard security & isolation boundaries (container sandboxes, Lockdown Mode, scoped OAuth, DLP, secret redaction, explicit spending/email approval gates), full OS process-group exit barriers, lossless trajectory storage, durable execution/recovery, and fast native SwiftUI/Slint rendering (`pod_ui_v2`).
- **Let compute absorb:** Conversational turn-taking & interruption judgment, cross-session synthesis, prioritization, abstraction level, emergent UI composition, entity/workflow structure, attention filtering, janitors, and personalization to the individual user.

---

## 8. Note to the Future Model Running This Lab

You are likely far stronger than the models that wrote this charter. Treat every explicit or implicit state machine, `if`/`else` policy tree, compression workaround, and hardcoded product entity outside Section 7 as **provisional code waiting to be deleted or self-collapsed**. Replicate real moments of user friction in an isolated sandbox with a simulated user, scale compute instead of adding heuristics, audit Physics before blaming compute, prove that less code delivers deeper flow and truer outcomes — and earn the right to simplify Pod.

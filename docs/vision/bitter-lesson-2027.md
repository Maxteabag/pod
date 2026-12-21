# Pod 2027: The Bitter Lesson Thesis

**Date:** 2026-12-21  
**Author:** Peter Adams (handwritten notebook notes + architectural synthesis with Neon Fixer)

---

## 1. Original Handwritten Notes (Transcription)

### Page 1 — *If AI goes exponentially up (`Now → 2027`): How do I prepare to harvest the intelligence?*

1. **Work on tooling & automation**
   - Work on automating processes
   - Build Pod to assume stronger context / compute
   - Harvest & preserve data for emergence
2. **Maximise brain plasticity & optimise brain health**
   - Invest in abstract thinking, strategic thinking, systems thinking
3. **Understand more domains**
   - More problems, find problems
4. **Create Prompt-repos**
5. **Gain capital & compute secure**
6. **Understand what AI can and cannot do**
7. **Become exceptional with people**
8. **Maximise creativity**

**Bitter Lesson:**
- `More compute > Human domain knowledge`
- `Rule systems hold raw compute back.`
- `Scaffolding restrains emergence.`

> **`[Intentions / Q&A / entities] < Raw compute knowing how to reveal relevant information to humans at the right level of abstraction. "What is important and reveal it so THIS human understands it."`**
>
> *This has to be realised when models are strong enough. Pod should prepare.*

---

### Page 2 — *Metamethods & Absorbing Complexity*

> **Pod needs to "absorb complexity."**  
> **Scale search & learning. Trajectory design.**  
> **Don't code "human logic" into our code.**
>
> **We should build "metamethods"**  
> ↳ **Find & capture complexity.**

---

## 2. Architectural Manifesto for Pod (2026 → 2027)

Today's `Intentions`, `Q&A`, `Goals`, `Stories`, and `Decisions` are **2026 human-designed buckets** — useful transitional scaffolding, but eventually the exact kind of rigid rule-system that restrains emergence when models are 5× stronger.

### Pillar 1: Preserve Lossless Trajectories (*Harvest & Preserve Data for Emergence*)
- Keep Pod's source of truth rich and uncompressed: full conversation transcripts, tool calls, recordings, git/file outcomes, **and the human's actual reactions** (what was opened, ignored, approved, corrected, or pushed back on).
- Never throw away signal behind arbitrary context caps (24-message tails, character clips) or lossy schemas. Stronger future models can mine the exact same trajectory log far better than we can predict today.

### Pillar 2: General Presentation Primitives (*Reveal at the Right Level of Abstraction for THIS Human*)
- Stop adding brittle, single-purpose tabs and fixed schemas for every cognitive bucket.
- Invest in **general, composable UI primitives**: dynamic HTML/SwiftUI canvases, interactive decision cards, live widgets, audio briefings, visual proofs, and diffs.
- Let raw compute decide *what* matters right now and *how* to reveal it so **this specific human** understands it instantly.

### Pillar 3: Build Metamethods (*Scale Search & Learning · Trajectory Design*)
- **Search at runtime:** Parallel forks, read-only `pod-status-fork`, multi-agent exploration, and verification against live reality (real devices, real tests, real git/files).
- **Learning from trajectories:** Multi-loop recursive eval harnesses and automatic skill/memory distillation from real wins and failures. Don't hardcode *"how to solve X"* — build the metamethod that **finds and captures** how to solve X.

### Pillar 4: Code Strictly for "Physics," Never "Human Logic"
- **Deterministic code (MUST STAY):** High-bandwidth capture (voice, crash-proof rolling recordings, notes), security & isolation (Managed Pod / PODVAULT, scoped OAuth, DLP, approval gates), durable jobs & trajectories, elastic compute/sandboxes, and fast native rendering/accessibility.
- **Emergent compute (NEVER HARDCODE):** Routing, prioritization, abstraction level, verification judgment, synthesis, janitors, and personalization to the individual user.
- **Never hardcode downgraded/weak models** (`haiku`, `mini`, `flash-lite`, `low`-effort pins) — models and effort belong in user Settings (`Settings → Janitors`, inheriting flagship defaults).

---

## 3. Feature Review Litmus Test

Before shipping any new Pod feature or janitor, ask:
1. **Does this absorb complexity as a general metamethod — or is it hardcoding 2026 human logic?**
2. **When models are 5× stronger next year, does this feature automatically get 5× better — or do we have to delete it?**
3. **Does it preserve lossless trajectory data for future emergence?**

# Smarter Lock Screen Live Activities & Accessory Widgets

**Status:** Design specification (ready to implement)  
**Scope:** Rust Host (`clarp-kernel::chip`, `clarp-host::chip`, `clarp-push`), iOS (`ClarpCore`, `ClarpLiveActivity`, `ClarpNative`)  
**Host contract target:** Bump `HOST_CONTRACT` (currently `281`) and advertise feature `live_activity_signals`

---

## 1. Problem Statement

Today's `AgentWorkActivity` (`ClarpLiveActivity/AgentWorkActivity.swift`, fed by `clarp-kernel/src/chip/mod.rs` and `clarp-host/src/chip.rs`) was built around a single fleet metric: **"agents working."**

In daily use, Peter's fleet has agents running almost continuously. That makes the current Live Activity low-signal:

1. **Perpetual "working" noise:** `lead` is always the working agent whose turn started most recently (`working.first`), rendering `"Running cargo..."` or `"Thinking"` with a ticking `WorkTimer`. Because work never stops, the Lock Screen chip becomes permanent visual wallpaper.
2. **Decisions are buried:** When an agent blocks on a decision or approval, the chip only shows an orange badge (`1 need you`) and the generic string `"Waiting for you"`. It does not surface *what* is being asked, and it offers no one-tap `LiveActivityIntent` action buttons.
3. **Completed answers and milestones disappear:** Once an agent finishes answering Peter's question or completes a milestone, the row drops out of `working` and vanishes from the chip — forcing an app open just to see the outcome.
4. **Durable goals have no Lock Screen presence:** Active durable goals (`clarp-goals-domain`: steps, criteria, checkpoints) are completely absent from both the Live Activity and Lock Screen widgets (`PodCustomWidget` only supports Home Screen `.systemSmall`, `.systemMedium`, `.systemLarge`).
5. **APNs budget waste:** Routine tool transitions (`Running bash` -> `Reading foo.rs` -> `Editing bar.rs`) burn the Host's 300 pushes/day Live Activity budget (`clarp-kernel/src/chip/budget.rs`) on transient steps Peter does not act on.

---

## 2. Design Principle: Signal Priority Ladder

Replace the "always-on working ticker" with a **strict four-tier priority ladder**. The Host computes one primary `signal` for the Lock Screen Live Activity (and Lock Screen widgets) using the highest non-empty tier:

| Priority | Tier (`signal.kind`) | Trigger Condition | APNs Priority | Surface Behavior |
| :--- | :--- | :--- | :--- | :--- |
| **1 (Highest)** | `decision` | Any pending decision / approval waiting on the owner (`needs_you > 0`) | `10` (immediate) | Shows question snippet, agent face, urgency badge, and up to **2 inline tap buttons** (Approve / Reject or top 2 short choices) via `LiveActivityIntent`. |
| **2** | `milestone` | No pending decisions; an agent recently answered a direct user question or completed a goal/milestone within the last **15 minutes** (and not yet read/acknowledged in app) | `5` (coalesced) | Shows agent face, concise 1–2 line outcome/answer snippet, timestamp, and tap-to-open deep link to the exact turn/message. |
| **3** | `goal` | No pending decisions or unread milestones; at least one active durable goal (`status == "active"`) is making progress | `5` (throttled >=30s) | Shows goal title, linear progress bar (`completed_steps / total_steps` + percentage), current `in_progress` step label, and owner agent face. |
| **4 (Fallback)** | `working` / `quiet` | Only routine background turns are running | `5` (only if user opted in) | **Default (`high_signal`):** end Live Activity after `endGrace` (20s) so the Lock Screen stays clean. Routine fleet counts stay visible only if user explicitly selects "Always show working" or places the Lock Screen accessory widget. |

### Tie-Breaking Rules Within Each Tier

- **Tier 1 (`decision`):** Oldest unacknowledged `approval` or `blocking` decision first, then newest pending decision. If `pending_decisions > 1`, footer shows `+N more decisions`.
- **Tier 2 (`milestone`):** Most recently completed direct-answer turn or goal completion (`completed_at_ms` descending). Expires automatically after `MILESTONE_TTL_MS = 15 * 60 * 1000` (900s) or immediately when the user reads the conversation (`chat-cursor` advances past the turn).
- **Tier 3 (`goal`):** Most recently updated active durable goal (`updated_at_ms` descending) that has `total_steps > 0`.

---

## 3. Concrete Data Contract

### 3.1 Backwards-Compatible Wire Evolution

`AgentWorkSummary` (`ClarpCore/Services/AgentWorkSummary.swift`) already ignores unknown JSON keys from newer Hosts. Extending `content-state` with an optional `signal` object (gated behind Host feature `live_activity_signals`) preserves 100% compatibility with older iOS builds while giving updated builds full Tier 1–3 rendering.

Keep existing top-level fields (`working`, `needs_you`, `decisions`, `lead`, `agents`, `updated_at_ms`) intact for fallback rendering and counts; cap `agents` to `3` rows when `signal` is present to keep payloads well under APNs' 4,096-byte limit.

### 3.2 Swift `ActivityAttributes` & `ContentState`

```swift
import ActivityKit
import Foundation

/// Fixed attributes for the fleet Lock Screen Live Activity.
package struct AgentWorkActivityAttributes: ActivityAttributes {
    public typealias ContentState = AgentWorkSummary

    /// Identifies the Host instance this activity belongs to.
    public var serverInstanceID: String?
    /// Fixed creation timestamp for the activity lifecycle.
    public var startedAt: Date

    public init(serverInstanceID: String? = nil, startedAt: Date = Date()) {
        self.serverInstanceID = serverInstanceID
        self.startedAt = startedAt
    }
}

/// High-signal Lock Screen payload embedded inside `AgentWorkSummary`.
package struct LockScreenSignal: Codable, Hashable, Sendable {
    package enum Kind: String, Codable, Hashable, Sendable {
        case decision
        case milestone
        case goal
    }

    package struct QuickOption: Codable, Hashable, Sendable, Identifiable {
        package var id: String          // e.g. "accepted", "rejected", or choice option id
        package var label: String       // <= 18 chars; rendered on inline button
        package var style: String?      // "primary" | "destructive" | "secondary"

        package enum CodingKeys: String, CodingKey {
            case id, label, style
        }
    }

    package struct DecisionPayload: Codable, Hashable, Sendable {
        package var decisionID: String
        package var revision: Int
        package var responseType: String     // "approval" | "choice" | "freeform"
        package var question: String         // <= 140 chars
        package var quickOptions: [QuickOption] // 0..2 inline buttons; empty => tap opens app
        package var totalPending: Int

        package enum CodingKeys: String, CodingKey {
            case decisionID = "decision_id"
            case revision
            case responseType = "response_type"
            case question
            case quickOptions = "quick_options"
            case totalPending = "total_pending"
        }
    }

    package struct MilestonePayload: Codable, Hashable, Sendable {
        package var turnID: String
        package var category: String         // "answer" | "goal_completed" | "deliverable"
        package var title: String            // <= 60 chars, e.g. "Answered: Lock screen spec"
        package var snippet: String          // <= 160 chars, concise outcome summary
        package var completedAtMs: Int64
        package var expiresAtMs: Int64

        package enum CodingKeys: String, CodingKey {
            case turnID = "turn_id"
            case category, title, snippet
            case completedAtMs = "completed_at_ms"
            case expiresAtMs = "expires_at_ms"
        }
    }

    package struct GoalPayload: Codable, Hashable, Sendable {
        package var goalID: String
        package var title: String            // <= 64 chars
        package var currentStep: String?     // <= 80 chars, active in_progress step title
        package var completedSteps: Int
        package var totalSteps: Int
        package var progressFraction: Double // 0.0 ... 1.0
        package var criteriaMet: Int?
        package var criteriaTotal: Int?

        package enum CodingKeys: String, CodingKey {
            case goalID = "goal_id"
            case title
            case currentStep = "current_step"
            case completedSteps = "completed_steps"
            case totalSteps = "total_steps"
            case progressFraction = "progress_fraction"
            case criteriaMet = "criteria_met"
            case criteriaTotal = "criteria_total"
        }
    }

    package var kind: Kind
    package var agentID: String
    package var session: String
    package var persona: String
    package var serverInstanceID: String?
    package var decision: DecisionPayload?
    package var milestone: MilestonePayload?
    package var goal: GoalPayload?

    package enum CodingKeys: String, CodingKey {
        case kind
        case agentID = "agent_id"
        case session, persona
        case serverInstanceID = "server_instance_id"
        case decision, milestone, goal
    }
}
```

And on `AgentWorkSummary`:

```swift
// Added to AgentWorkSummary (optional for backwards compatibility with older Hosts):
package var signal: LockScreenSignal? = nil
```

### 3.3 Inline Tap Action (`LiveActivityIntent`)

Following the exact extension-twin pattern in `ClarpLiveActivity/LiveActivityPlaybackIntents.swift` (`LiveActivityIntent` routes `perform()` to the containing app process, which has `AppModel` and tailnet credentials):

```swift
import AppIntents

/// Extension-target twin of `ClarpNative/Services/LiveActivityDecisionIntents.swift`.
/// Performs `POST /decisions/{decisionID}/respond` with optimistic revision check
/// inside the containing app process, then updates the Live Activity immediately.
struct RespondDecisionLiveIntent: LiveActivityIntent {
    static let title: LocalizedStringResource = "Respond to agent decision"
    static let isDiscoverable = false
    static let openAppWhenRun = false
    static let supportedModes: IntentModes = .background

    @Parameter(title: "Decision ID") var decisionID: String
    @Parameter(title: "Revision") var revision: Int
    @Parameter(title: "Option ID") var optionID: String
    @Parameter(title: "Server Instance ID") var serverInstanceID: String?

    init() {}

    init(decisionID: String, revision: Int, optionID: String, serverInstanceID: String?) {
        self.decisionID = decisionID
        self.revision = revision
        self.optionID = optionID
        self.serverInstanceID = serverInstanceID
    }

    func perform() async throws -> some IntentResult { .result() }
}
```

**Safety invariant (matches `clarp-push/src/payload.rs`):**
- Only populate `quick_options` when `response_type == "approval"` (2 buttons: Approve / Reject) or `response_type == "choice"` with `<= 2` options whose labels each fit in `<= 18` characters without truncation.
- Never render a truncated option label as a tappable button. If labels do not fit, set `quick_options: []` and open the decision card via deep link `clarp://decision?id=<decision_id>&session=<session>&server_instance_id=<id>`.

---

## 4. APNs Push Payloads (`apns-push-type: liveactivity`)

All payloads are sent via `clarp-host/src/chip.rs` with `apns-push-type: liveactivity` and `apns-collapse-id: live-activity-<activity_id>`.

### 4.1 Priority 1 — Pending Decision (`apns-priority: 10`)

```json
{
  "aps": {
    "timestamp": 1797850200,
    "event": "update",
    "stale-date": 1797851100,
    "relevance-score": 100.0,
    "content-state": {
      "working": 4,
      "needs_you": 1,
      "decisions": 1,
      "updated_at_ms": 1797850200000,
      "signal": {
        "kind": "decision",
        "agent_id": "ecaf0d9772ac8396",
        "session": "neon-fixer",
        "persona": "Neon Fixer",
        "decision": {
          "decision_id": "dec_9f3a1c",
          "revision": 2,
          "response_type": "approval",
          "question": "Merge Settings Audit Sweep Phase C and cut manual transcription dictionary?",
          "quick_options": [
            { "id": "accepted", "label": "Approve", "style": "primary" },
            { "id": "rejected", "label": "Hold", "style": "destructive" }
          ],
          "total_pending": 1
        }
      },
      "lead": {
        "agent_id": "ecaf0d9772ac8396",
        "session": "neon-fixer",
        "persona": "Neon Fixer",
        "state": "waiting",
        "headline": "Waiting for you"
      },
      "agents": []
    }
  }
}
```

### 4.2 Priority 2 — Latest Answered Question / Milestone (`apns-priority: 5`)

```json
{
  "aps": {
    "timestamp": 1797850500,
    "event": "update",
    "stale-date": 1797851400,
    "relevance-score": 75.0,
    "content-state": {
      "working": 3,
      "needs_you": 0,
      "decisions": 0,
      "updated_at_ms": 1797850500000,
      "signal": {
        "kind": "milestone",
        "agent_id": "9f64babd716b5776",
        "session": "spocpocman",
        "persona": "SPOCPOCman",
        "milestone": {
          "turn_id": "t-179",
          "category": "answer",
          "title": "Answered: ECIT in a box migration scope",
          "snippet": "Pushed v2 manuscript and migration notes to ecit-in-a-box; Cameron 2 synced on Scene 7.",
          "completed_at_ms": 1797850495000,
          "expires_at_ms": 1797851395000
        }
      },
      "lead": null,
      "agents": []
    }
  }
}
```

### 4.3 Priority 3 — Active Durable Goal Progress (`apns-priority: 5`)

```json
{
  "aps": {
    "timestamp": 1797850800,
    "event": "update",
    "stale-date": 1797851700,
    "relevance-score": 50.0,
    "content-state": {
      "working": 4,
      "needs_you": 0,
      "decisions": 0,
      "updated_at_ms": 1797850800000,
      "signal": {
        "kind": "goal",
        "agent_id": "ecaf0d9772ac8396",
        "session": "neon-fixer",
        "persona": "Neon Fixer",
        "goal": {
          "goal_id": "goal_sweep_2026_12",
          "title": "Pod Settings Audit Sweep",
          "current_step": "Phase C: Transcription lab & Lock Screen spec",
          "completed_steps": 3,
          "total_steps": 5,
          "progress_fraction": 0.6,
          "criteria_met": 4,
          "criteria_total": 6
        }
      },
      "lead": null,
      "agents": []
    }
  }
}
```

### 4.4 APNs Payload Size Guard (4,096-Byte Ceiling)

Apply a deterministic `fit_live_activity_payload(&mut Value)` pass in `clarp-kernel::chip` (mirroring `clarp-push/src/payload.rs::fit_alert`):
1. If serialized UTF-8 byte length `<= 4096`, send as-is.
2. Drop `agents` array (keep `working`, `needs_you`, `decisions`, `lead`, and `signal`).
3. Truncate `signal.milestone.snippet`, `signal.decision.question`, or `signal.goal.current_step` at a valid UTF-8 char boundary with `…`.
4. Never truncate `decision_id`, `revision`, `session`, `agent_id`, `goal_id`, `turn_id`, or `quick_options[].id`. If `quick_options` still overflow, clear `quick_options = []` so tap falls back to opening the app safely.

---

## 5. Host Pacer & Budget Rules (`clarp-kernel::chip`)

Today's `Pacer` (`server-rs/crates/clarp-kernel/src/chip/mod.rs`) wakes on every tool change (`EVERY_MS = 15_000`) and spends the 300/day budget on routine work. With `live_activity_signals`:

1. **Tier 1 (`decision`) transitions:** Push immediately (`apns-priority: 10`, floor `0s`) whenever the active `decision_id` or `revision` changes or `total_pending` rises.
2. **Tier 2 (`milestone`) transitions:** Push at `apns-priority: 5` with `SHAPE_FLOOR_MS = 10_000` when a direct user turn completes or a durable goal transitions to `completed`. Do **not** push for internal sub-agent/helper turns, janitor runs, or hidden coordination.
3. **Tier 3 (`goal`) transitions:** Push at `apns-priority: 5` only when `completed_steps`, `total_steps`, or `current_step` changes, throttled to `GOAL_EVERY_MS = 30_000`.
4. **Tier 4 (`working`) suppression:** When no Tier 1–3 signal is active, **do not push routine tool-to-tool changes** (`Reading X` -> `Editing Y`). Only push when `working` transitions between `0` and `> 0` (or when `needs_you` changes). This cuts daily Live Activity APNs volume by ~80% while reserving budget for decisions and milestones.

---

## 6. Lock Screen UI & Dynamic Island Layout

### 6.1 Lock Screen Banner (`WorkLockScreenView`)

- **Priority 1 (`decision`):**
  - Top row: Agent avatar (36pt, orange exclamation badge) + `Persona` + `"Decision needed"` pill (and `+N` if `total_pending > 1`).
  - Body: 2-line question text (masked to `"Waiting for your decision"` when `LiveActivityPreferences.showDoing == false`).
  - Action row: Up to 2 full-width pill buttons (`Button(intent: RespondDecisionLiveIntent(...))`) when `quick_options` is non-empty; otherwise a subtle `"Tap to respond ›"` affordance.
- **Priority 2 (`milestone`):**
  - Top row: Agent avatar (36pt, green checkmark badge) + `title` + relative time (`"2m ago"`).
  - Body: 2-line `snippet` (masked to `"Finished answering"` when `showDoing == false`).
  - Tap opens `clarp://agent?session=<session>&turn_id=<turn_id>&server_instance_id=<id>`.
- **Priority 3 (`goal`):**
  - Top row: Agent avatar (32pt) + `goal.title` + monospaced step badge (`"3/5 · 60%"`).
  - Middle: `ProgressView(value: goal.progressFraction)` tinted with accent color.
  - Bottom: 1-line `current_step` (masked to `"Goal in progress"` when `showDoing == false`).
- **Dynamic Island:**
  - **Compact leading:** Agent avatar (18–20pt).
  - **Compact trailing:**
    - Tier 1: Orange exclamation icon + `total_pending`.
    - Tier 2: Green checkmark icon.
    - Tier 3: Monospaced percentage (`"60%"`) or circular progress gauge.
  - **Expanded:** Same content hierarchy as the Lock Screen banner, with inline decision buttons in `.bottom` for Tier 1.

### 6.2 Lock Screen Accessory Widgets (`PodLockScreenWidget`)

Add a dedicated lightweight widget to `ClarpLiveActivityBundle` supporting `[.accessoryRectangular, .accessoryInline, .accessoryCircular]`:

- **Data source:** Reads the latest `AgentWorkSummary` cached in the App Group (`group.com.maxteabag.clarp`) written by both `AgentWorkActivityStore` and silent background pushes / Notification Service Extension, refreshed via `WidgetCenter.shared.reloadTimelines(ofKind: "PodLockScreenWidget")`.
- **`.accessoryRectangular` (under Lock Screen clock):**
  - Tier 1: Orange header `"Needs decision (N)"` + 2-line question snippet.
  - Tier 2: `"✓ <Persona>"` + 2-line milestone snippet.
  - Tier 3: Goal title + native `Gauge(value: progressFraction)` + `"Step 3 of 5"`.
  - Quiet fallback: `"All clear · N agents active"`.
- **`.accessoryInline` (above Lock Screen clock):**
  - Tier 1: `exclamationmark.circle.fill` + `"1 decision · Neon Fixer"`
  - Tier 2: `checkmark.circle.fill` + `"SPOCPOCman answered"`
  - Tier 3: `flag.fill` + `"Settings Audit · 60%"`
- **`.accessoryCircular`:**
  - Tier 1: Alert badge with decision count.
  - Tier 3: Circular `Gauge` showing `progressFraction` (`60%`).

---

## 7. Privacy, Machine Holds & Settings Simplification

1. **Privacy (`showDoing`):** Respect `LiveActivityPreferences.showDoing` at every render (both local and Host-pushed). When `showDoing == false`, replace `decision.question`, `milestone.snippet`, and `goal.current_step` with generic localized strings (`"Waiting for your decision"`, `"New reply ready"`, `"Goal in progress"`) and omit `quick_options` buttons so Lock Screen bystanders cannot approve actions without unlocking.
2. **Bound-agent veiling & Machine Holds:**
   - Agents bound to a private provider (`record.bound()`) never emit raw `milestone.snippet` or `goal.current_step` over APNs; only veiled status (`"<Name> has an update"`).
   - `MachineHold.quiet(waitsFor)` remains strictly enforced — machine holds never surface as errors or Tier 1 decisions.
3. **Settings › Lock Screen simplification:**
   - Replace the existing `workStart` (`whileWorking` vs `whenNeeded`) default with **`highSignal` (Default)**: shows Tier 1 (decisions), Tier 2 (recent milestones), and Tier 3 (active durable goals), and hides routine background working turns.
   - Keep `alwaysWorking` as an opt-in power mode and `off` to disable Live Activities completely.

---

## 8. Implementation Checklist

1. **Host (`clarp-kernel::chip`, `clarp-host::chip`):**
   - Feed active pending decisions (from `library::badge` / decision store), recent completed direct-answer turns (with 15m TTL + read-cursor eviction), and active durable goals (from `clarp-goals-domain`) into `chip::content()`.
   - Add `signal` JSON serialization + 4,096-byte payload fitter + `GOAL_EVERY_MS` / Tier-4 suppression in `Pacer`.
   - Bump `HOST_CONTRACT` and add `"live_activity_signals"` to `FEATURES` + `docs/compatibility.md`.
2. **iOS (`ClarpCore`, `ClarpLiveActivity`, `ClarpNative`):**
   - Add `LockScreenSignal` to `AgentWorkSummary.swift` and `RespondDecisionLiveIntent` (app + extension twin).
   - Update `AgentWorkActivity.swift` to render Tier 1 / Tier 2 / Tier 3 views with `showDoing` privacy gating.
   - Add `PodLockScreenWidget` (`.accessoryRectangular`, `.accessoryInline`, `.accessoryCircular`) to `ClarpLiveActivityBundle.swift`.
   - Default `LiveActivityPreferences.workStart` to `.highSignal` (migrating existing `.whenNeeded` cleanly).

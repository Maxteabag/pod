//! The client surfaces and agent instructions owned by the optional modules.

use clarp_feature_sdk::nutrition::{JanitorSpec, Package, UiSurface};
use clarp_protocol::module_policy::{DefaultTier, Hook};

const fn surface(
    location: &'static str,
    title: &'static str,
    description: &'static str,
) -> UiSurface {
    UiSurface {
        location,
        title,
        description,
    }
}

const fn package(
    ui_surfaces: &'static [UiSurface],
    instructions: &'static [&'static str],
) -> Package {
    Package {
        ui_surfaces,
        instructions,
        ..Package::EMPTY
    }
}

pub(super) const CALLS: Package = package(
    &[
        surface("chat", "Call", "Start or answer an agent call from a chat."),
        surface(
            "call",
            "Participants",
            "Add, hold, remove, or switch agents in a call.",
        ),
        surface(
            "notification",
            "Incoming call",
            "Answer a call from an agent.",
        ),
    ],
    &["pod-calls"],
);
pub(super) const CARMODE: Package = package(
    &[surface(
        "settings",
        "Car mode",
        "Configure the spoken interaction used while driving.",
    )],
    &[],
);
pub(super) const DASHBOARDS: Package = package(
    &[surface(
        "navigation",
        "Dashboards",
        "Open published native or HTML dashboards.",
    )],
    &["pod-dashboards"],
);
pub(super) const FLIC: Package = package(
    &[surface(
        "settings",
        "Flic",
        "Configure paired button actions.",
    )],
    &[],
);
pub(super) const GOALS: Package = Package {
    ui_surfaces: &[surface(
        "chat",
        "Goals",
        "Read a goal's status, next step, and evidence.",
    )],
    instructions: &["pod-goal"],
    janitors: &[super::goals::module_janitor::SPEC],
};
pub(super) const INTENTIONS: Package = Package {
    ui_surfaces: &[surface(
        "navigation",
        "Intentions",
        "Review tracked requests, progress, and evidence.",
    )],
    instructions: &[],
    janitors: &[
        JanitorSpec {
            id: "capture",
            name: "Intention capture",
            description: "Run the Intentions Janitor agent on committed chat activity to capture requests, merge follow-ups, and verify completion.",
            scope: "chat",
            hook: Hook::OnMessageOrTurnSettled,
            debounce_seconds: 4,
            interval_seconds: 60,
            idle_threshold_seconds: 0,
            prompt: include_str!("intentions/janitor-prompt.txt"),
            estimated_context_tokens: 900,
            estimated_calls_per_active_agent_day: 12,
            editable_fields: &[],
            default_tier: None,
        },
        JanitorSpec {
            id: "decision_catcher",
            name: "Decision catcher",
            description: "Catch missed approvals and concrete choices an agent needs before acting.",
            scope: "chat",
            hook: Hook::OnMessageOrTurnSettled,
            debounce_seconds: 6,
            interval_seconds: 60,
            idle_threshold_seconds: 0,
            prompt: include_str!("intentions/decision-catcher-prompt.txt"),
            estimated_context_tokens: 700,
            estimated_calls_per_active_agent_day: 6,
            editable_fields: &[],
            default_tier: None,
        },
        JanitorSpec {
            id: "hygiene",
            name: "Intentions and Q&A hygiene",
            description: "Run the Intentions Janitor agent to investigate open items with full chat history, git/files, and status-fork.",
            scope: "fleet",
            hook: Hook::Interval,
            debounce_seconds: 0,
            interval_seconds: 1800,
            idle_threshold_seconds: 0,
            prompt: include_str!("intentions/hygiene-prompt.txt"),
            estimated_context_tokens: 4000,
            estimated_calls_per_active_agent_day: 4,
            editable_fields: &[],
            default_tier: None,
        },
        JanitorSpec {
            id: "idle",
            name: "Idle intention check",
            description: "Wake the hygiene sweep when the owner agent and its helpers have gone idle with intentions still open.",
            scope: "chat_and_helpers",
            hook: Hook::IdleCheck,
            debounce_seconds: 0,
            interval_seconds: 30,
            idle_threshold_seconds: 1_800,
            prompt: "",
            estimated_context_tokens: 0,
            estimated_calls_per_active_agent_day: 0,
            editable_fields: &[],
            default_tier: None,
        },
    ],
};
pub(super) const JANITORS: Package = package(
    &[surface(
        "settings",
        "Janitors",
        "Configure maintenance agents and inspect their run history.",
    )],
    &["pod-janitors"],
);
pub(super) const MEETINGS: Package = package(
    &[surface(
        "chat",
        "Meeting recording",
        "Record and transcribe a meeting.",
    )],
    &[],
);
pub(super) const ORACLE: Package = package(
    &[surface(
        "voice",
        "Oracle",
        "Talk to Oracle and reach an agent by voice.",
    )],
    &["pod-oracle-contact"],
);
pub(super) const RECORDINGS: Package = Package {
    ui_surfaces: &[surface(
        "library",
        "Recordings",
        "Record audio, sync automatically to the computer, play and search recordings, and give agents access to audio files with pod-recordings.",
    )],
    instructions: &["pod-recordings"],
    janitors: &[
        JanitorSpec {
            id: super::recordings::review::NAME,
            name: "After recording",
            description: "Save the original and corrected text with each recording and direct requests to your agents.",
            scope: "recording",
            hook: Hook::Manual,
            debounce_seconds: 0,
            interval_seconds: 60,
            idle_threshold_seconds: 0,
            prompt: include_str!("recordings/review/prompt.txt"),
            estimated_context_tokens: 4000,
            estimated_calls_per_active_agent_day: 1,
            editable_fields: &["enabled", "model", "effort", "prompt"],
            default_tier: Some(DefaultTier::Deep),
        },
        JanitorSpec {
            id: super::recordings::LIVE_AGENT,
            name: "Stream of Thought",
            description: "Read what you say while a recording runs with its Live Agent on, and do what you ask for in passing.",
            scope: "recording",
            hook: Hook::Manual,
            debounce_seconds: 0,
            interval_seconds: 60,
            idle_threshold_seconds: 0,
            prompt: include_str!("recordings/live_agent/prompt.txt"),
            estimated_context_tokens: 4_000,
            estimated_calls_per_active_agent_day: 40,
            editable_fields: &["enabled", "default_tier", "model", "effort", "prompt"],
            default_tier: Some(DefaultTier::Deep),
        },
        JanitorSpec {
            id: super::recordings::LIVE_LISTENER,
            name: "Stream of Thought listener",
            description: "Listen to every word of such a recording, and wake Stream of Thought when you may be asking for something. Switched off, Stream of Thought reads every word itself.",
            scope: "recording",
            hook: Hook::Manual,
            debounce_seconds: 0,
            interval_seconds: 60,
            idle_threshold_seconds: 0,
            prompt: include_str!("recordings/live_agent/listener.txt"),
            estimated_context_tokens: 4_000,
            estimated_calls_per_active_agent_day: 400,
            editable_fields: &["enabled", "default_tier", "model", "effort", "prompt"],
            default_tier: Some(DefaultTier::Fast),
        },
    ],
};
pub(super) const STORIES: Package = Package {
    ui_surfaces: &[surface(
        "chat",
        "Stories",
        "Open stories published to the story strip.",
    )],
    instructions: &[],
    janitors: &[JanitorSpec {
        id: "storyteller",
        name: "Storyteller",
        description: "Spot genuinely cool, surprising, or brag-worthy moments in finished agent turns and post short Stories in the agent's own voice.",
        scope: "chat",
        hook: Hook::OnTurnFinished,
        debounce_seconds: 12,
        interval_seconds: 60,
        idle_threshold_seconds: 0,
        prompt: include_str!("stories/storyteller-prompt.txt"),
        estimated_context_tokens: 800,
        estimated_calls_per_active_agent_day: 4,
        editable_fields: &[],
        default_tier: None,
    }],
};
pub(super) const VOICE: Package = package(
    &[
        surface(
            "chat",
            "Voice input and playback",
            "Dictate a message and listen to spoken replies.",
        ),
        surface(
            "settings",
            "Voice",
            "Configure speech engines, voice adapters, and transcription.",
        ),
    ],
    &[
        "pod-transcription",
        "pod-transcription-model-installation",
        "pod-voice-adapters",
    ],
);
pub(super) const WATCH: Package = package(
    &[surface(
        "watch",
        "Pod",
        "Record a voice message and review its delivery.",
    )],
    &[],
);

pub(super) const WIDGETS: Package = package(
    &[
        surface(
            "ios_home_screen",
            "iOS Home Screen Widget",
            "Place a native widget on the Home Screen.",
        ),
        surface(
            "chat",
            "In-Chat Preview",
            "Open and interact with a widget in a conversation.",
        ),
        surface(
            "settings",
            "Widgets Manager",
            "Browse and manage published widgets.",
        ),
    ],
    &["pod-widgets"],
);

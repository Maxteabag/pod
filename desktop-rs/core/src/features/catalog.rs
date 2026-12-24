//! Single Desktop Boot Composition Catalog.
//!
//! This is the only module in `clarp-core` that enumerates concrete desktop
//! features and their navigation, command, settings, event, and artifact
//! descriptors.

use crate::modules::ClarpModule;

use super::{
    CommandSpec, FeatureDataRequirement, FeatureDescriptor, NavBadgeKind, NavPlacement,
    NavRailAction, NavRailItemSpec, PodDesktopFeature, SettingsSectionSpec,
};

struct StaticDesktopFeature {
    id: ClarpModule,
    build: fn() -> FeatureDescriptor,
}

impl PodDesktopFeature for StaticDesktopFeature {
    fn id(&self) -> ClarpModule {
        self.id
    }

    fn descriptor(&self) -> FeatureDescriptor {
        (self.build)()
    }
}

const fn feature(id: ClarpModule, build: fn() -> FeatureDescriptor) -> StaticDesktopFeature {
    StaticDesktopFeature { id, build }
}

fn chats_descriptor() -> FeatureDescriptor {
    FeatureDescriptor {
        id: ClarpModule::Chats,
        is_core: true,
        nav_item: Some(NavRailItemSpec {
            id: "nav.chats",
            feature: ClarpModule::Chats,
            placement: NavPlacement::Primary,
            order: 0,
            icon: "chats",
            label: "Chats",
            accessible_id: "",
            action: NavRailAction::Surface("chats"),
            badge: None,
            shortcut: Some("Ctrl+1"),
            in_sidebar_footer: false,
            sidebar_label: "Chats",
            sidebar_accessible_id: "",
            workspace_menu_order: None,
        }),
        extra_nav_items: Vec::new(),
        commands: vec![CommandSpec {
            id: "chats",
            feature: ClarpModule::Chats,
            shortcut: Some("Ctrl+1"),
            in_palette: true,
        }],
        settings_section: Some(SettingsSectionSpec {
            id: "settings.chats",
            feature: ClarpModule::Chats,
            section_key: "CHATS",
            category: "chats",
            order: 0,
        }),
        sse_event_kinds: &[
            "agent-updated",
            "agent-created",
            "agent-deleted",
            "message-created",
            "turn-started",
            "turn-finished",
        ],
        artifact_kinds: &[],
        data_requirements: &[],
        cross_host_enabled: false,
    }
}

fn core_descriptor() -> FeatureDescriptor {
    FeatureDescriptor {
        id: ClarpModule::Core,
        is_core: true,
        nav_item: Some(NavRailItemSpec {
            id: "nav.search",
            feature: ClarpModule::Core,
            placement: NavPlacement::Primary,
            order: 10,
            icon: "search",
            label: "Search messages (Ctrl+Shift+F)",
            accessible_id: "",
            action: NavRailAction::Command("search-messages"),
            badge: None,
            shortcut: Some("Ctrl+Shift+F"),
            in_sidebar_footer: false,
            sidebar_label: "Search messages",
            sidebar_accessible_id: "",
            workspace_menu_order: None,
        }),
        extra_nav_items: vec![
            NavRailItemSpec {
                id: "nav.explorer",
                feature: ClarpModule::Core,
                placement: NavPlacement::Primary,
                order: 63,
                icon: "explorer",
                label: "Explorer",
                accessible_id: "rail-explorer",
                action: NavRailAction::Surface("explorer"),
                badge: None,
                shortcut: None,
                in_sidebar_footer: false,
                sidebar_label: "Explorer",
                sidebar_accessible_id: "workspace-menu-explorer",
                workspace_menu_order: Some(63),
            },
            NavRailItemSpec {
                id: "nav.terminal",
                feature: ClarpModule::Core,
                placement: NavPlacement::Primary,
                order: 64,
                icon: "terminal",
                label: "Computer terminal",
                accessible_id: "rail-terminal",
                action: NavRailAction::Surface("terminal"),
                badge: None,
                shortcut: None,
                in_sidebar_footer: false,
                sidebar_label: "Computer terminal",
                sidebar_accessible_id: "workspace-menu-terminal",
                workspace_menu_order: Some(64),
            },
            NavRailItemSpec {
                id: "nav.processes",
                feature: ClarpModule::Core,
                placement: NavPlacement::Primary,
                order: 65,
                icon: "processes",
                label: "Processes",
                accessible_id: "rail-processes",
                action: NavRailAction::Surface("processes"),
                badge: None,
                shortcut: None,
                in_sidebar_footer: false,
                sidebar_label: "Processes",
                sidebar_accessible_id: "workspace-menu-processes",
                workspace_menu_order: Some(65),
            },
            NavRailItemSpec {
                id: "nav.artifacts",
                feature: ClarpModule::Core,
                placement: NavPlacement::Primary,
                order: 20,
                icon: "artifacts",
                label: "Artifacts",
                accessible_id: "rail-artifacts",
                action: NavRailAction::Surface("artifacts"),
                badge: Some(NavBadgeKind::Artifacts),
                shortcut: None,
                in_sidebar_footer: false,
                sidebar_label: "Artifacts",
                sidebar_accessible_id: "workspace-menu-artifacts",
                workspace_menu_order: Some(10),
            },
            NavRailItemSpec {
                id: "nav.uploads",
                feature: ClarpModule::Core,
                placement: NavPlacement::Primary,
                order: 25,
                icon: "uploads",
                label: "Uploads",
                accessible_id: "rail-uploads",
                action: NavRailAction::Surface("uploads"),
                badge: None,
                shortcut: None,
                in_sidebar_footer: false,
                sidebar_label: "Uploads",
                sidebar_accessible_id: "workspace-menu-uploads",
                workspace_menu_order: Some(15),
            },
        ],
        commands: vec![
            CommandSpec {
                id: "explorer",
                feature: ClarpModule::Core,
                shortcut: None,
                in_palette: true,
            },
            CommandSpec {
                id: "terminal",
                feature: ClarpModule::Core,
                shortcut: None,
                in_palette: true,
            },
            CommandSpec {
                id: "processes",
                feature: ClarpModule::Core,
                shortcut: None,
                in_palette: true,
            },
            CommandSpec {
                id: "search-messages",
                feature: ClarpModule::Core,
                shortcut: Some("Ctrl+Shift+F"),
                in_palette: true,
            },
            CommandSpec {
                id: "uploads",
                feature: ClarpModule::Core,
                shortcut: None,
                in_palette: true,
            },
            CommandSpec {
                id: "artifacts-library",
                feature: ClarpModule::Core,
                shortcut: None,
                in_palette: true,
            },
            CommandSpec {
                id: "toggle-artifacts",
                feature: ClarpModule::Core,
                shortcut: None,
                in_palette: false,
            },
        ],
        settings_section: Some(SettingsSectionSpec {
            id: "settings.host",
            feature: ClarpModule::Core,
            section_key: "HOST",
            category: "host",
            order: 0,
        }),
        sse_event_kinds: &["background-job-updated", "process-updated"],
        artifact_kinds: &["report", "document", "html_form", "decision", "question", "native_ui"],
        data_requirements: &[],
        cross_host_enabled: false,
    }
}

fn settings_descriptor() -> FeatureDescriptor {
    FeatureDescriptor {
        id: ClarpModule::Settings,
        is_core: true,
        nav_item: Some(NavRailItemSpec {
            id: "nav.settings",
            feature: ClarpModule::Settings,
            placement: NavPlacement::Footer,
            order: 1000,
            icon: "settings",
            label: "Settings (Ctrl+,)",
            accessible_id: "",
            action: NavRailAction::Surface("settings"),
            badge: None,
            shortcut: Some("Ctrl+,"),
            in_sidebar_footer: true,
            sidebar_label: "Settings",
            sidebar_accessible_id: "sidebar-settings",
            workspace_menu_order: None,
        }),
        extra_nav_items: Vec::new(),
        commands: vec![CommandSpec {
            id: "settings",
            feature: ClarpModule::Settings,
            shortcut: Some("Ctrl+,"),
            in_palette: true,
        }],
        settings_section: Some(SettingsSectionSpec {
            id: "settings.all",
            feature: ClarpModule::Settings,
            section_key: "ALL SETTINGS",
            category: "host",
            order: 100,
        }),
        sse_event_kinds: &[],
        artifact_kinds: &[],
        data_requirements: &[],
        cross_host_enabled: false,
    }
}

fn updates_descriptor() -> FeatureDescriptor {
    FeatureDescriptor {
        id: ClarpModule::Updates,
        is_core: false,
        nav_item: Some(NavRailItemSpec {
            id: "nav.updates",
            feature: ClarpModule::Updates,
            placement: NavPlacement::Primary,
            order: 100,
            icon: "updates",
            label: "Updates",
            accessible_id: "",
            action: NavRailAction::Surface("updates"),
            badge: Some(NavBadgeKind::Attention),
            shortcut: Some("Ctrl+2"),
            in_sidebar_footer: true,
            sidebar_label: "Updates",
            sidebar_accessible_id: "sidebar-updates",
            workspace_menu_order: None,
        }),
        extra_nav_items: Vec::new(),
        commands: vec![
            CommandSpec {
                id: "updates",
                feature: ClarpModule::Updates,
                shortcut: Some("Ctrl+2"),
                in_palette: true,
            },
            CommandSpec {
                id: "next-attention",
                feature: ClarpModule::Updates,
                shortcut: Some("Ctrl+J"),
                in_palette: true,
            },
        ],
        settings_section: None,
        sse_event_kinds: &[
            "artifact-created",
            "artifact-updated",
            "artifact-deleted",
            "attention-updated",
            "decision-resolved",
        ],
        artifact_kinds: &["deliverable", "update"],
        data_requirements: &[FeatureDataRequirement::ArtifactsFeed],
        cross_host_enabled: true,
    }
}

fn notifications_descriptor() -> FeatureDescriptor {
    FeatureDescriptor {
        id: ClarpModule::Notifications,
        is_core: false,
        nav_item: None,
        extra_nav_items: Vec::new(),
        commands: Vec::new(),
        settings_section: Some(SettingsSectionSpec {
            id: "settings.notifications",
            feature: ClarpModule::Notifications,
            section_key: "NOTIFICATIONS",
            category: "audio",
            order: 20,
        }),
        sse_event_kinds: &["notification-settings-updated", "notification-settings-changed"],
        artifact_kinds: &[],
        data_requirements: &[],
        cross_host_enabled: false,
    }
}

fn recordings_descriptor() -> FeatureDescriptor {
    FeatureDescriptor {
        id: ClarpModule::Recordings,
        is_core: false,
        nav_item: Some(NavRailItemSpec {
            id: "nav.recordings",
            feature: ClarpModule::Recordings,
            placement: NavPlacement::Primary,
            order: 130,
            icon: "recordings",
            label: "Recordings",
            accessible_id: "",
            action: NavRailAction::Surface("recordings"),
            badge: None,
            shortcut: None,
            in_sidebar_footer: false,
            sidebar_label: "Recordings",
            sidebar_accessible_id: "workspace-menu-recordings",
            workspace_menu_order: Some(35),
        }),
        extra_nav_items: Vec::new(),
        commands: vec![CommandSpec {
            id: "recordings",
            feature: ClarpModule::Recordings,
            shortcut: None,
            in_palette: true,
        }],
        settings_section: None,
        sse_event_kinds: &["recording.created", "recording.updated", "recording.deleted"],
        artifact_kinds: &[],
        data_requirements: &[],
        cross_host_enabled: false,
    }
}

fn intentions_descriptor() -> FeatureDescriptor {
    FeatureDescriptor {
        id: ClarpModule::Intentions,
        is_core: false,
        nav_item: Some(NavRailItemSpec {
            id: "nav.intentions",
            feature: ClarpModule::Intentions,
            placement: NavPlacement::Primary,
            order: 110,
            icon: "intentions",
            label: "Intentions",
            accessible_id: "",
            action: NavRailAction::Surface("intentions"),
            badge: Some(NavBadgeKind::IntentionsAttention),
            shortcut: None,
            in_sidebar_footer: false,
            sidebar_label: "Intentions",
            sidebar_accessible_id: "workspace-menu-intentions",
            workspace_menu_order: Some(20),
        }),
        extra_nav_items: Vec::new(),
        commands: vec![CommandSpec {
            id: "intentions",
            feature: ClarpModule::Intentions,
            shortcut: None,
            in_palette: true,
        }],
        settings_section: None,
        sse_event_kinds: &[
            "intentions-updated",
            "intention-created",
            "intention-updated",
            "intention-deleted",
            "intention-evidence",
            "goal-updated",
            "plan-updated",
            "artifact-updated",
        ],
        artifact_kinds: &["intention"],
        data_requirements: &[FeatureDataRequirement::ArtifactsFeed],
        cross_host_enabled: false,
    }
}

fn dashboards_descriptor() -> FeatureDescriptor {
    FeatureDescriptor {
        id: ClarpModule::Dashboards,
        is_core: false,
        nav_item: Some(NavRailItemSpec {
            id: "nav.dashboards",
            feature: ClarpModule::Dashboards,
            placement: NavPlacement::Primary,
            order: 120,
            icon: "dashboards",
            label: "Dashboards",
            accessible_id: "",
            action: NavRailAction::Surface("dashboards"),
            badge: None,
            shortcut: None,
            in_sidebar_footer: false,
            sidebar_label: "Dashboards",
            sidebar_accessible_id: "workspace-menu-dashboards",
            workspace_menu_order: Some(30),
        }),
        extra_nav_items: Vec::new(),
        commands: vec![CommandSpec {
            id: "dashboards",
            feature: ClarpModule::Dashboards,
            shortcut: None,
            in_palette: true,
        }],
        settings_section: None,
        sse_event_kinds: &[
            "dashboards-updated",
            "dashboard-updated",
            "dashboard-deleted",
            "artifact-updated",
        ],
        artifact_kinds: &["dashboard"],
        data_requirements: &[FeatureDataRequirement::ArtifactsFeed],
        cross_host_enabled: false,
    }
}

fn organization_descriptor() -> FeatureDescriptor {
    FeatureDescriptor {
        id: ClarpModule::Organization,
        is_core: false,
        nav_item: Some(NavRailItemSpec {
            id: "nav.organization",
            feature: ClarpModule::Organization,
            placement: NavPlacement::Primary,
            order: 140,
            icon: "organization",
            label: "Organization",
            accessible_id: "",
            action: NavRailAction::Surface("organization"),
            badge: None,
            shortcut: None,
            in_sidebar_footer: false,
            sidebar_label: "Organization",
            sidebar_accessible_id: "workspace-menu-organization",
            workspace_menu_order: Some(40),
        }),
        extra_nav_items: Vec::new(),
        commands: vec![CommandSpec {
            id: "organization",
            feature: ClarpModule::Organization,
            shortcut: None,
            in_palette: true,
        }],
        settings_section: None,
        sse_event_kinds: &["org-room-message", "org-approval-updated"],
        artifact_kinds: &["org_artifact"],
        data_requirements: &[],
        cross_host_enabled: false,
    }
}

fn voice_descriptor() -> FeatureDescriptor {
    FeatureDescriptor {
        id: ClarpModule::Voice,
        is_core: false,
        nav_item: Some(NavRailItemSpec {
            id: "nav.voice",
            feature: ClarpModule::Voice,
            placement: NavPlacement::Footer,
            order: 900,
            icon: "voice",
            label: "Voice replies on (Ctrl+M)",
            accessible_id: "",
            action: NavRailAction::Command("mute"),
            badge: None,
            shortcut: Some("Ctrl+M"),
            in_sidebar_footer: false,
            sidebar_label: "Voice",
            sidebar_accessible_id: "",
            workspace_menu_order: None,
        }),
        extra_nav_items: Vec::new(),
        commands: vec![
            CommandSpec {
                id: "talk",
                feature: ClarpModule::Voice,
                shortcut: Some("Ctrl+Shift+Space"),
                in_palette: true,
            },
            CommandSpec {
                id: "mute",
                feature: ClarpModule::Voice,
                shortcut: Some("Ctrl+M"),
                in_palette: false,
            },
        ],
        settings_section: Some(SettingsSectionSpec {
            id: "settings.voice",
            feature: ClarpModule::Voice,
            section_key: "VOICE & AUDIO",
            category: "audio",
            order: 10,
        }),
        sse_event_kinds: &["tts-ready", "voice-clip", "audio", "tts-error"],
        artifact_kinds: &["audio"],
        data_requirements: &[
            FeatureDataRequirement::TranscriptionCapabilities,
            FeatureDataRequirement::VoicePlayback,
        ],
        cross_host_enabled: false,
    }
}

fn calls_descriptor() -> FeatureDescriptor {
    FeatureDescriptor {
        id: ClarpModule::Calls,
        is_core: false,
        nav_item: Some(NavRailItemSpec {
            id: "nav.calls",
            feature: ClarpModule::Calls,
            placement: NavPlacement::Primary,
            order: 121,
            icon: "calls",
            label: "Calls",
            accessible_id: "",
            action: NavRailAction::Surface("calls"),
            badge: None,
            shortcut: None,
            in_sidebar_footer: false,
            sidebar_label: "Calls",
            sidebar_accessible_id: "workspace-menu-calls",
            workspace_menu_order: Some(31),
        }),
        extra_nav_items: Vec::new(),
        commands: vec![CommandSpec {
            id: "calls",
            feature: ClarpModule::Calls,
            shortcut: None,
            in_palette: true,
        }],
        settings_section: None,
        sse_event_kinds: &["call-state", "call-participant"],
        artifact_kinds: &[],
        data_requirements: &[FeatureDataRequirement::TranscriptionCapabilities],
        cross_host_enabled: false,
    }
}

fn oracle_descriptor() -> FeatureDescriptor {
    FeatureDescriptor {
        id: ClarpModule::Oracle,
        is_core: false,
        nav_item: Some(NavRailItemSpec {
            id: "nav.oracle",
            feature: ClarpModule::Oracle,
            placement: NavPlacement::Primary,
            order: 122,
            icon: "oracle",
            label: "Oracle",
            accessible_id: "",
            action: NavRailAction::Surface("oracle"),
            badge: None,
            shortcut: None,
            in_sidebar_footer: false,
            sidebar_label: "Oracle",
            sidebar_accessible_id: "workspace-menu-oracle",
            workspace_menu_order: Some(32),
        }),
        extra_nav_items: Vec::new(),
        commands: vec![CommandSpec {
            id: "oracle",
            feature: ClarpModule::Oracle,
            shortcut: None,
            in_palette: true,
        }],
        settings_section: None,
        sse_event_kinds: &["oracle-handoff", "oracle-scratchpad"],
        artifact_kinds: &[],
        data_requirements: &[],
        cross_host_enabled: false,
    }
}

fn meetings_descriptor() -> FeatureDescriptor {
    FeatureDescriptor {
        id: ClarpModule::Meetings,
        is_core: false,
        nav_item: Some(NavRailItemSpec {
            id: "nav.meetings",
            feature: ClarpModule::Meetings,
            placement: NavPlacement::Primary,
            order: 123,
            icon: "meetings",
            label: "Meetings",
            accessible_id: "",
            action: NavRailAction::Surface("meetings"),
            badge: None,
            shortcut: None,
            in_sidebar_footer: false,
            sidebar_label: "Meetings",
            sidebar_accessible_id: "workspace-menu-meetings",
            workspace_menu_order: Some(33),
        }),
        extra_nav_items: Vec::new(),
        commands: vec![CommandSpec {
            id: "meetings",
            feature: ClarpModule::Meetings,
            shortcut: None,
            in_palette: true,
        }],
        settings_section: None,
        sse_event_kinds: &["meeting-updated", "meeting-transcript"],
        artifact_kinds: &[],
        data_requirements: &[FeatureDataRequirement::TranscriptionCapabilities],
        cross_host_enabled: false,
    }
}

fn stories_descriptor() -> FeatureDescriptor {
    FeatureDescriptor {
        id: ClarpModule::Stories,
        is_core: false,
        nav_item: None,
        extra_nav_items: Vec::new(),
        commands: Vec::new(),
        settings_section: None,
        sse_event_kinds: &[
            "story-created",
            "story-updated",
            "stories-updated",
            "artifact-updated",
        ],
        artifact_kinds: &["story"],
        data_requirements: &[FeatureDataRequirement::ArtifactsFeed],
        cross_host_enabled: true,
    }
}

fn goals_descriptor() -> FeatureDescriptor {
    FeatureDescriptor {
        id: ClarpModule::Goals,
        is_core: false,
        nav_item: Some(NavRailItemSpec {
                id: "nav.goals",
                feature: ClarpModule::Goals,
                placement: NavPlacement::Primary,
                order: 61,
                icon: "goals",
                label: "Goals",
                accessible_id: "rail-goals",
                action: NavRailAction::Surface("goals"),
                badge: Some(NavBadgeKind::Goals),
                shortcut: None,
                in_sidebar_footer: false,
                sidebar_label: "Goals",
                sidebar_accessible_id: "workspace-menu-goals",
                workspace_menu_order: Some(61),
            }),
        extra_nav_items: Vec::new(),
        commands: vec![CommandSpec {
                id: "goals",
                feature: ClarpModule::Goals,
                shortcut: None,
                in_palette: true,
            }],
        settings_section: None,
        sse_event_kinds: &[
            "goal-updated",
            "plan-updated",
            "task-plan-updated",
            "artifact-updated",
        ],
        artifact_kinds: &["goal", "plan"],
        data_requirements: &[FeatureDataRequirement::ArtifactsFeed],
        cross_host_enabled: false,
    }
}

fn janitors_descriptor() -> FeatureDescriptor {
    FeatureDescriptor {
        id: ClarpModule::Janitors,
        is_core: false,
        nav_item: Some(NavRailItemSpec {
                id: "nav.janitors",
                feature: ClarpModule::Janitors,
                placement: NavPlacement::Primary,
                order: 62,
                icon: "janitors",
                label: "Janitors",
                accessible_id: "rail-janitors",
                action: NavRailAction::Surface("janitors"),
                badge: None,
                shortcut: None,
                in_sidebar_footer: false,
                sidebar_label: "Janitors",
                sidebar_accessible_id: "workspace-menu-janitors",
                workspace_menu_order: Some(62),
            }),
        extra_nav_items: Vec::new(),
        commands: vec![CommandSpec {
                id: "janitors",
                feature: ClarpModule::Janitors,
                shortcut: None,
                in_palette: true,
            }],
        settings_section: None,
        sse_event_kinds: &["heartbeat-status", "janitor-run"],
        artifact_kinds: &[],
        data_requirements: &[],
        cross_host_enabled: false,
    }
}

fn podcasts_descriptor() -> FeatureDescriptor {
    FeatureDescriptor {
        id: ClarpModule::Podcasts,
        is_core: false,
        nav_item: None,
        extra_nav_items: Vec::new(),
        commands: Vec::new(),
        settings_section: None,
        sse_event_kinds: &["podcast-updated", "artifact-updated"],
        artifact_kinds: &["podcast"],
        data_requirements: &[FeatureDataRequirement::ArtifactsFeed],
        cross_host_enabled: false,
    }
}

fn car_mode_descriptor() -> FeatureDescriptor {
    FeatureDescriptor {
        id: ClarpModule::CarMode,
        is_core: false,
        nav_item: None,
        extra_nav_items: Vec::new(),
        commands: Vec::new(),
        settings_section: None,
        sse_event_kinds: &["car-mode-pulse"],
        artifact_kinds: &[],
        data_requirements: &[],
        cross_host_enabled: false,
    }
}

fn watch_descriptor() -> FeatureDescriptor {
    FeatureDescriptor {
        id: ClarpModule::Watch,
        is_core: false,
        nav_item: None,
        extra_nav_items: Vec::new(),
        commands: Vec::new(),
        settings_section: None,
        sse_event_kinds: &[],
        artifact_kinds: &[],
        data_requirements: &[],
        cross_host_enabled: false,
    }
}

fn flic_descriptor() -> FeatureDescriptor {
    FeatureDescriptor {
        id: ClarpModule::Flic,
        is_core: false,
        nav_item: None,
        extra_nav_items: Vec::new(),
        commands: Vec::new(),
        settings_section: None,
        sse_event_kinds: &[],
        artifact_kinds: &[],
        data_requirements: &[],
        cross_host_enabled: false,
    }
}

/// Single Boot Composition Root catalog registering all core and optional
/// Desktop features in deterministic order.
pub fn catalog() -> Vec<Box<dyn PodDesktopFeature>> {
    vec![
        Box::new(feature(ClarpModule::Chats, chats_descriptor)),
        Box::new(feature(ClarpModule::Core, core_descriptor)),
        Box::new(feature(ClarpModule::Settings, settings_descriptor)),
        Box::new(feature(ClarpModule::Updates, updates_descriptor)),
        Box::new(feature(ClarpModule::Notifications, notifications_descriptor)),
        Box::new(feature(ClarpModule::Intentions, intentions_descriptor)),
        Box::new(feature(ClarpModule::Dashboards, dashboards_descriptor)),
        Box::new(feature(ClarpModule::Organization, organization_descriptor)),
        Box::new(feature(ClarpModule::Voice, voice_descriptor)),
        Box::new(feature(ClarpModule::Calls, calls_descriptor)),
        Box::new(feature(ClarpModule::Oracle, oracle_descriptor)),
        Box::new(feature(ClarpModule::Recordings, recordings_descriptor)),
        Box::new(feature(ClarpModule::Meetings, meetings_descriptor)),
        Box::new(feature(ClarpModule::Stories, stories_descriptor)),
        Box::new(feature(ClarpModule::Goals, goals_descriptor)),
        Box::new(feature(ClarpModule::Janitors, janitors_descriptor)),
        Box::new(feature(ClarpModule::Podcasts, podcasts_descriptor)),
        Box::new(feature(ClarpModule::CarMode, car_mode_descriptor)),
        Box::new(feature(ClarpModule::Watch, watch_descriptor)),
        Box::new(feature(ClarpModule::Flic, flic_descriptor)),
    ]
}

//! Toolkit-free headless presenter and view-model projection layer (`clarp-presenter`).
//!
//! This crate sits between `clarp-engine` and `clarp-slint` in the desktop
//! workspace DAG:
//!
//! ```text
//! clarp-core -> clarp-net -> clarp-engine -> clarp-presenter -> clarp-slint
//! ```
//!
//! Every module in `clarp-presenter` compiles and unit-tests without Slint,
//! `slint-build`, or any GUI/windowing dependencies.

pub mod artifact_panel;
pub mod artifacts;
pub mod artifacts_library;
pub mod badges;
pub mod catalogue;
pub mod composer_visibility;
pub mod dashboards;
pub mod edit_history;
pub mod engine_adapters;
pub mod explorer_nav;
pub mod forms;
pub mod history;
pub mod hubs;
pub mod intentions;
pub mod launch;
pub mod live;
pub mod loaded_skills;
pub mod mentions;
pub mod module_words;
pub mod modules;
pub mod org;
pub mod org_governance;
pub mod own_agents;
pub mod own_choices;
pub mod people;
pub mod ports;
pub mod proactive_audit;
pub mod processes;
pub mod profile;
pub mod provider;
pub mod publications;
pub mod pulse_lab;
pub mod quick_summon;
pub mod refresh;
pub mod schedule;
pub mod settings;
pub mod settings_layout;
pub mod settings_search;
pub mod sharing;
pub mod stories;
pub mod fleet_brief;
pub mod transcript;
pub mod triage;
pub mod unasked;
pub mod updates;

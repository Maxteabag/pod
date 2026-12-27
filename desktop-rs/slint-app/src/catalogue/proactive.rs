//! PROACTIVE THINKING: the connected Host's settings for Second Thought and
//! Lingering (feature `proactive_thinking`, Host contract 304), listed only
//! where the Host offers them: the two switches, the model that runs them,
//! quiet hours and the daily limit of taps. Each agent's own choice is on
//! its profile. Peer Hosts are not shown.

use clarp_core::proactive::{self as pro, Kind};
use clarp_core::tr;
use serde_json::Value;

use super::{Choice, Setting, e, en};
use crate::App;

pub const SECTION: &str = "PROACTIVE THINKING";

fn offered(app: &App) -> bool {
    app.engine.borrow().proactive_offered()
}

/// Its Host keeps an audit of the checks (feature `proactive_audit_log`).
fn audited(app: &App) -> bool {
    app.engine.borrow().proactive_audit_offered()
}

/// Its provider and model are rows here only on a Host without the two
/// Janitor Defaults: they are the Deep one there, in that section.
fn own_model(app: &App) -> bool {
    offered(app) && !super::janitors::offered(app)
}

fn settings(app: &App) -> pro::Settings {
    app.engine.borrow().proactive_settings()
}

fn set(app: &App, key: &str, value: impl Into<Value>) {
    app.engine.borrow_mut().set_proactive(&[(key, value.into())]);
}

/// The models the Host's catalog lists for `provider`, with the current
/// one kept when the catalog lacks it (or has not loaded).
fn models(app: &App, provider: &str, current: &str) -> Vec<Choice> {
    let listed = app.engine.borrow().models_for_backend(provider);
    let mut choices: Vec<Choice> = listed
        .iter()
        .filter_map(|model| {
            let id = model.get("id").and_then(Value::as_str).filter(|id| !id.is_empty())?;
            let label = model.get("label").and_then(Value::as_str).filter(|l| !l.is_empty()).unwrap_or(id);
            Some(Choice::new(id, label))
        })
        .collect();
    if !current.is_empty() && !choices.iter().any(|c| c.value == current) {
        choices.insert(0, Choice::new(current, current));
    }
    choices
}

fn switch(kind: Kind) -> Setting {
    let entry = match kind {
        Kind::SecondThought => e(
            "second-thought",
            // i18n: Settings page and Ctrl+K, a setting's name, the row label (a switch). What it does: a frontier model double-checks an agent's answer and speaks up only when it matters (nb "Ettertanke")
            en::tr!("Second Thought"),
            "host",
            // i18n: Settings > Proactive thinking, the line under the Second Thought switch saying what it does
            en::tr!("Double-checks an agent’s answer and speaks up only when it finds something that changes what you’d do."),
            &["proactive", "double check", "review answer", "fact check", "ettertanke", "toggle"],
        ),
        Kind::Lingering => e(
            "lingering",
            // i18n: Settings page and Ctrl+K, a setting's name, the row label (a switch). What it does: one background mind follows the chats and rarely taps the user on the shoulder (nb "Bakgrunnstanker")
            en::tr!("Lingering"),
            "host",
            // i18n: Settings > Proactive thinking, the line under the Lingering switch saying what it does
            en::tr!("Follows your chats and taps you on the shoulder only when something is worth knowing."),
            &["proactive", "background mind", "tap on the shoulder", "nudge", "bakgrunnstanker", "toggle"],
        ),
    };
    Setting::toggle(
        entry,
        SECTION,
        move |app| kind.global(&settings(app)),
        move |app, _, on| set(app, kind.setting(), on),
    )
    .default("off")
    .when(offered)
}

fn hour(end: bool) -> Setting {
    let entry = if end {
        e(
            "proactive-quiet-end",
            // i18n: Settings > Proactive thinking, row label (a choice of hour): when quiet hours end and taps may come again
            en::tr!("Quiet hours end"),
            "host",
            // i18n: Settings > Proactive thinking, the line under Quiet hours end
            en::tr!("Taps may come again from this hour. The same hour as the start means no quiet hours."),
            &["proactive", "quiet hours", "do not disturb", "night", "taps"],
        )
    } else {
        e(
            "proactive-quiet-start",
            // i18n: Settings > Proactive thinking, row label (a choice of hour): when quiet hours begin and no taps come
            en::tr!("Quiet hours start"),
            "host",
            // i18n: Settings > Proactive thinking, the line under Quiet hours start
            en::tr!("No taps from this hour, in the computer’s local time."),
            &["proactive", "quiet hours", "do not disturb", "night", "taps"],
        )
    };
    let key = if end { "quiet_hours_end" } else { "quiet_hours_start" };
    Setting::choice(
        entry,
        SECTION,
        |_| (0..=pro::HOUR_MAX).map(|h| Choice::new(h.to_string(), pro::hour_text(h))).collect(),
        move |app| {
            let now = settings(app);
            let hour = if end { now.quiet_hours_end } else { now.quiet_hours_start };
            hour.to_string()
        },
        move |app, _, value| {
            if let Ok(hour) = value.parse::<i64>() {
                set(app, key, hour);
            }
        },
    )
    .default(if end { "8" } else { "22" })
    .when(offered)
}

pub(super) fn register() -> Vec<Setting> {
    vec![
        switch(Kind::SecondThought),
        switch(Kind::Lingering),
        Setting::choice(
            e(
                "proactive-provider",
                // i18n: Settings > Proactive thinking, row label (noun): the service that runs the proactive thinking model (Claude, Codex, Antigravity)
                en::tr!("Provider"),
                "host",
                // i18n: Settings > Proactive thinking, the line under Provider
                en::tr!("The service that runs Second Thought and Lingering."),
                &["proactive", "proactive provider", "second thought provider", "lingering provider"],
            ),
            SECTION,
            |app| {
                let current = settings(app).provider;
                let mut choices: Vec<Choice> = pro::PROVIDERS.iter().map(|p| Choice::new(*p, pro::provider_label(p))).collect();
                if !current.is_empty() && !pro::PROVIDERS.contains(&current.as_str()) {
                    choices.push(Choice::new(current.clone(), pro::provider_label(&current)));
                }
                choices
            },
            |app| settings(app).provider,
            |app, _, value| {
                // A model the new provider does not list goes with it: the
                // first its catalog names, so the pair stays valid.
                let model = settings(app).model;
                let listed = models(app, value, "");
                let mut fields = vec![("provider", Value::from(value))];
                if !listed.iter().any(|c| c.value == model)
                    && let Some(first) = listed.first()
                {
                    fields.push(("model", Value::from(first.value.clone())));
                }
                app.engine.borrow_mut().set_proactive(&fields);
            },
        )
        .when(own_model),
        Setting::choice(
            e(
                "proactive-model",
                // i18n: Settings > Proactive thinking, row label (noun): the AI model that runs Second Thought and Lingering
                en::tr!("Model"),
                "host",
                // i18n: Settings > Proactive thinking, the line under the Model row: why the model must be a large one
                en::tr!("Use a large model. Small ones gave wrong or harmful taps in testing."),
                &["proactive", "proactive model", "second thought model", "lingering model", "frontier"],
            ),
            SECTION,
            |app| {
                let now = settings(app);
                models(app, &now.provider, &now.model)
            },
            |app| settings(app).model,
            |app, _, value| set(app, "model", value),
        )
        .when(own_model),
        hour(false),
        hour(true),
        Setting::number(
            e(
                "proactive-daily-limit",
                // i18n: Settings > Proactive thinking, row label (a number): the most times per day the background models may speak up, across all agents
                en::tr!("Taps per day"),
                "host",
                // i18n: Settings > Proactive thinking, the line under Taps per day
                en::tr!("The most taps per day, across all agents."),
                &["proactive", "daily limit", "budget", "taps", "nudges per day"],
            ),
            SECTION,
            |app| settings(app).daily_budget as f64,
            |app, _, value| set(app, "daily_budget", value.round() as i64),
            0.0,
            pro::BUDGET_MAX as f64,
            1.0,
            "",
        )
        .describe_from(|app| {
            // i18n: Settings > Proactive thinking, the line under Taps per day; {} is how many taps came today
            tr!("The most taps per day, across all agents. Used today: {}", settings(app).taps_today)
        })
        .default("4")
        .when(offered),
        Setting::toggle(
            e(
                "proactive-audit-log",
                // i18n: Settings > Proactive thinking, row label (a switch, verb phrase): keep a record of why the background checks spoke or stayed silent
                en::tr!("Record Second Thought reasoning"),
                "host",
                // i18n: Settings > Proactive thinking, the line under the Record Second Thought reasoning switch
                en::tr!("Your computer keeps why each Second Thought and Lingering check spoke or stayed silent."),
                &["proactive", "audit log", "reasoning", "second thought log", "lingering log", "toggle"],
            ),
            SECTION,
            |app| settings(app).audit_log,
            |app, _, on| set(app, "audit_log", on),
        )
        .default("off")
        .when(audited),
        Setting::action(
            e(
                "proactive-audit",
                // i18n: Settings > Proactive thinking, row label (noun phrase): opens the log of what each background check decided and why
                en::tr!("Proactive thinking audit"),
                "host",
                // i18n: Settings > Proactive thinking, the line under the Proactive thinking audit row
                en::tr!("See what each check decided and why."),
                &["proactive", "audit", "second thought log", "lingering log", "deep research", "why silent"],
            ),
            SECTION,
            |app, window| crate::proactive_audit_view::open(app, window),
        )
        .when(audited),
    ]
}

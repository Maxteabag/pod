//! JANITORS: what the connected Host's janitors run on (feature
//! `janitor_default_tiers`, Host contract 311), listed only where the Host has
//! the two tiers and has said what they are. The Deep tier is also what
//! proactive thinking runs on, so its section shows no model of its own there.

use clarp_core::janitor_defaults::{Field, Runtime, Tier};
use clarp_core::tr;
use serde_json::Value;

use super::{Choice, Entry, Setting, e, en};
use crate::App;

pub const SECTION: &str = "JANITORS";

/// The Host has the two tiers, whether or not it has said what they are.
pub(super) fn offered(app: &App) -> bool {
    app.engine.borrow().janitor_tiers_offered()
}

fn now(app: &App, tier: Tier) -> Runtime {
    app.engine.borrow().janitor_defaults().map(|d| d.tier(tier).clone()).unwrap_or_default()
}

fn choices(rows: Vec<Value>) -> Vec<Choice> {
    let text = |row: &Value, key: &str| row.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    rows.iter().map(|row| Choice::new(text(row, "id"), text(row, "label"))).collect()
}

fn offers(app: &App, tier: Tier, field: Field) -> Vec<Choice> {
    let set = now(app, tier);
    let engine = app.engine.borrow();
    let mut out = match (field, tier) {
        (Field::Backend, Tier::Deep) => {
            let there = engine.janitor_defaults().map(|d| d.deep_backends.clone()).unwrap_or_default();
            there.iter().map(|tool| Choice::new(tool.clone(), clarp_core::proactive::provider_label(tool))).collect()
        }
        (Field::Backend, Tier::Fast) => {
            // i18n: Settings > Janitors, a choice of provider or model: leave it to the computer
            let mut out = vec![Choice::new("", tr!("model" => "Default"))];
            out.extend(choices(engine.backend_options()));
            out
        }
        (Field::Model, _) => choices(engine.models_for_backend(&set.backend)),
        (Field::Effort, _) => choices(engine.efforts_for_model(&set.backend, &set.model)),
    };
    // What is set is always among them, also where the catalog does not list it.
    let value = set.get(field);
    if !out.iter().any(|c| c.value == value) {
        out.push(Choice::new(value, value));
    }
    out
}

fn row(entry: Entry, tier: Tier, field: Field) -> Setting {
    Setting::choice(
        entry,
        SECTION,
        move |app| offers(app, tier, field),
        move |app| now(app, tier).get(field).to_owned(),
        move |app, _, value| app.engine.borrow_mut().set_janitor_default(tier, field, value),
    )
    .when(move |app| {
        if app.engine.borrow().janitor_defaults().is_none() {
            return false;
        }
        match field {
            Field::Backend => true,
            // Without a tool there is no model to choose from.
            Field::Model => !now(app, tier).backend.is_empty(),
            Field::Effort => !now(app, tier).backend.is_empty() && offers(app, tier, field).len() > 1,
        }
    })
}

pub(super) fn register() -> Vec<Setting> {
    vec![
        row(
            e(
                "fast-janitors",
                // i18n: Settings > Janitors, row label (a choice of provider): the background helpers that must answer quickly
                en::tr!("Fast janitors"),
                "host",
                // i18n: Settings > Janitors, the line under Fast janitors: which ones they are
                en::tr!("Message routing, alerts, decisions, intentions and stories."),
                &["janitor defaults", "fast tier", "provider", "routing", "decision catcher", "storyteller"],
            ),
            Tier::Fast,
            Field::Backend,
        ),
        row(
            e(
                "fast-janitors-model",
                // i18n: Settings > Janitors, row label (noun): the AI model of the fast janitors
                en::tr!("Fast model"),
                "host",
                // i18n: Settings > Janitors, the line under Fast model
                en::tr!("Runs often while you wait, so speed counts."),
                &["janitor defaults", "fast tier", "janitor model"],
            ),
            Tier::Fast,
            Field::Model,
        ),
        row(
            e(
                "fast-janitors-effort",
                // i18n: Settings > Janitors, row label (noun): how hard the fast janitors' model thinks
                en::tr!("Fast effort"),
                "host",
                // i18n: Settings > Janitors, the line under Fast effort
                en::tr!("How hard the fast janitors' model thinks."),
                &["janitor defaults", "fast tier", "reasoning", "thinking"],
            ),
            Tier::Fast,
            Field::Effort,
        ),
        row(
            e(
                "deep-janitors",
                // i18n: Settings > Janitors, row label (a choice of provider): the background helpers whose judgment matters more than speed
                en::tr!("Deep janitors"),
                "host",
                // i18n: Settings > Janitors, the line under Deep janitors: which ones they are
                en::tr!("Second Thought, Lingering, Goal keeper and speech vocabulary."),
                &["janitor defaults", "deep tier", "provider", "proactive", "second thought", "lingering", "goal keeper", "vocabulary"],
            ),
            Tier::Deep,
            Field::Backend,
        ),
        row(
            e(
                "deep-janitors-model",
                // i18n: Settings > Janitors, row label (noun): the AI model of the deep janitors
                en::tr!("Deep model"),
                "host",
                // i18n: Settings > Janitors, the line under Deep model: why it must be a large one
                en::tr!("Use a large model. Small ones gave wrong or harmful taps in testing."),
                &["janitor defaults", "deep tier", "janitor model", "proactive model", "frontier"],
            ),
            Tier::Deep,
            Field::Model,
        ),
        row(
            e(
                "deep-janitors-effort",
                // i18n: Settings > Janitors, row label (noun): how hard the deep janitors' model thinks
                en::tr!("Deep effort"),
                "host",
                // i18n: Settings > Janitors, the line under Deep effort
                en::tr!("How hard the deep janitors' model thinks."),
                &["janitor defaults", "deep tier", "reasoning", "thinking"],
            ),
            Tier::Deep,
            Field::Effort,
        ),
    ]
}

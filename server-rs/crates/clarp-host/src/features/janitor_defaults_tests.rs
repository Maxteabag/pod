use super::*;

fn set(backend: &str, model: &str, effort: &str) -> JanitorDefaults {
    JanitorDefaults {
        backend: backend.into(),
        model: model.into(),
        effort: effort.into(),
    }
}

fn fields(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

/// The Goal Keeper's agent, on what `on` says.
async fn keeper_on(app: &App, on: &JanitorDefaults) {
    let directory = app.fleet.directory();
    let member = directory.janitor(own_id(keeper::ROLE).unwrap()).unwrap();
    crate::janitors::put_on(app, member, on).await.unwrap();
}

fn keeper_record(app: &App) -> AgentRecord {
    let directory = app.fleet.directory();
    let member = directory.janitor(own_id(keeper::ROLE).unwrap()).unwrap();
    member.record.clone()
}

async fn configure_keeper(app: &App, asked: Value) {
    let id = own_id(keeper::ROLE).unwrap();
    app.janitors
        .change(app, id, |book, world, now| {
            let revision = book.shown(id, world, now)?["revision"].clone();
            book.configure(id, &revision, &fields(asked), world, now)
        })
        .await
        .unwrap()
        .unwrap();
}

#[test]
fn a_janitors_own_choice_stands_over_its_tier_and_a_model_stays_with_its_tool() {
    let tier = set("agy-acp", "gemini-helium-medium", "low");
    assert_eq!(layered(&tier, "", "", ""), tier);
    assert_eq!(
        layered(&tier, "", "gemini-4-neon-high", ""),
        set("agy-acp", "gemini-4-neon-high", "low")
    );
    // Another tool is not asked for this one's model or effort.
    assert_eq!(layered(&tier, "codex", "", ""), set("codex", "", ""));
    assert_eq!(
        layered(&tier, "codex", "gpt-6.3-astra", "high"),
        set("codex", "gpt-6.3-astra", "high")
    );
    // An older name of the same tool is the same tool.
    assert_eq!(layered(&tier, "agy", "", ""), tier);
}

#[test]
fn a_patch_keeps_what_it_leaves_out_and_drops_the_old_tools_words() {
    let now = set("claude", "claude-opus-5-6", "high");
    let patch = |asked: Value| patched(&now, &fields(asked));
    assert_eq!(patch(json!({})).unwrap(), now);
    assert_eq!(
        patch(json!({"effort": null})).unwrap(),
        set("claude", "claude-opus-5-6", "")
    );
    assert_eq!(
        patch(json!({"backend": "claude", "model": "claude-fable-5-2"})).unwrap(),
        set("claude", "claude-fable-5-2", "high")
    );
    assert_eq!(
        patch(json!({"backend": "agy"})).unwrap(),
        set("agy-acp", "", "")
    );
    for refused in [
        json!({"backend": "nobody"}),
        json!({"model": 3}),
        json!({"model": "m".repeat(161)}),
        json!({"effort": "e".repeat(65)}),
    ] {
        assert_eq!(patch(refused).unwrap_err().0, StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn the_single_default_becomes_the_fast_tier_and_the_proactive_model_the_deep_one() {
    let place = crate::unkept::at_the_port::place("janitor-tiers-upgrade");
    let app = place.app().await;
    // As a Host with one default left them.
    db(&app.config.data_dir)
        .unwrap()
        .execute(
            "INSERT INTO janitor_defaults (id, backend, model, effort)
             VALUES (1, 'agy-acp', 'gemini-helium-medium', '')",
            [],
        )
        .unwrap();
    let earlier = set("codex", "gpt-6.3-astra", "");
    let writes = proactive::Settings::runtime_writes(&earlier);
    app.fleet.set(writes).await.unwrap();

    let fast = set("agy-acp", "gemini-helium-medium", "");
    assert_eq!(read(&app, Tier::Fast), fast);
    assert_eq!(read(&app, Tier::Deep), earlier);
    let told = told(&app);
    assert_eq!(told["backend"], "agy-acp");
    assert_eq!(told["model"], "gemini-helium-medium");
    assert_eq!(told["fast"], json!(fast));
    assert_eq!(told["deep"], json!(earlier));

    // An older app's flat fields are the Fast tier's.
    let flat = fields(json!({"backend": "claude", "model": "claude-sonnet-5-6", "effort": ""}));
    assert!(!write(&app, &flat).await.unwrap());
    assert_eq!(
        read(&app, Tier::Fast),
        set("claude", "claude-sonnet-5-6", "")
    );
    assert_eq!(read(&app, Tier::Deep), earlier);
}

#[tokio::test]
async fn both_tiers_are_set_together_or_not_at_all() {
    let place = crate::unkept::at_the_port::place("janitor-tiers-write");
    let app = place.app().await;
    let both = fields(json!({
        "fast": {"backend": "agy", "model": "gemini-helium-medium"},
        "deep": {"backend": "claude", "model": "claude-fable-5-2", "effort": "high"},
    }));
    assert!(write(&app, &both).await.unwrap());
    let fast = set("agy-acp", "gemini-helium-medium", "");
    let deep = set("claude", "claude-fable-5-2", "high");
    assert_eq!(read(&app, Tier::Fast), fast);
    assert_eq!(read(&app, Tier::Deep), deep);
    // Proactive thinking runs on the same value.
    let proactive = proactive::Settings::of(&app.fleet.directory());
    assert_eq!(proactive.model, "claude-fable-5-2");
    assert_eq!(proactive.effort_asked().as_deref(), Some("high"));

    // Grok cannot act for a check, so it is no Deep tool; the Fast half is not written either.
    let refused = fields(json!({"fast": {"model": "other"}, "deep": {"backend": "grok"}}));
    assert_eq!(
        write(&app, &refused).await.unwrap_err().0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(read(&app, Tier::Fast), fast);
    assert_eq!(read(&app, Tier::Deep), deep);

    // Another tool without a model runs on its own; the same request again changes nothing.
    let codex = fields(json!({"deep": {"backend": "codex"}}));
    assert!(write(&app, &codex).await.unwrap());
    assert_eq!(read(&app, Tier::Deep), set("codex", "", ""));
    assert!(!write(&app, &codex).await.unwrap());

    // Unset, nothing is stored and the Host's own choice shows.
    let unset = fields(json!({"fast": null, "deep": null}));
    assert!(write(&app, &unset).await.unwrap());
    assert_eq!(read(&app, Tier::Fast), JanitorDefaults::default());
    let stored = proactive::Settings::stored_runtime(&app.fleet.directory());
    assert_eq!(stored, JanitorDefaults::default());
    assert!(!read(&app, Tier::Deep).backend.is_empty());
}

#[tokio::test]
async fn what_the_host_put_on_the_goal_keeper_is_not_its_own_choice() {
    let place = crate::unkept::at_the_port::place("janitor-tiers-keeper");
    let app = place.app().await;
    let fast = json!({"backend": "agy-acp", "model": "gemini-helium-medium"});
    write(&app, &fields(json!({"fast": fast}))).await.unwrap();
    let roles = [keeper::ROLE.to_owned()];
    crate::janitors::install(&app, &roles).await.unwrap();
    assert_eq!(keeper_record(&app).model, "", "it is given no copy to keep");

    // A Host with one default had copied it there.
    keeper_on(&app, &set("agy-acp", "gemini-helium-medium", "")).await;
    assert_eq!(
        own_choice_of(&app, keeper::ROLE),
        JanitorDefaults::default()
    );

    // Each run puts the tier's model on the agent; the next one still follows, also after the
    // tier was set to something else.
    for model in ["claude-opus-5-6", "claude-fable-5-2"] {
        let deep = json!({"deep": {"backend": "claude", "model": model}});
        write(&app, &fields(deep)).await.unwrap();
        remember(&app, &keeper_record(&app), Tier::Deep).await;
        assert_eq!(
            own_choice_of(&app, keeper::ROLE),
            JanitorDefaults::default(),
            "a Host that stopped before the agent was changed still knows its own"
        );
        // Nor is it one where the tier changes again before an agent at work could follow.
        let again = json!({"deep": {"backend": "codex", "model": "gpt-6.3-astra"}});
        write(&app, &fields(again)).await.unwrap();
        remember(&app, &keeper_record(&app), Tier::Deep).await;
        assert_eq!(
            own_choice_of(&app, keeper::ROLE),
            JanitorDefaults::default()
        );
        let deep = json!({"deep": {"backend": "claude", "model": model}});
        write(&app, &fields(deep)).await.unwrap();
        remember(&app, &keeper_record(&app), Tier::Deep).await;
        keeper_on(&app, &read(&app, Tier::Deep)).await;
        assert_eq!(
            own_choice_of(&app, keeper::ROLE),
            JanitorDefaults::default()
        );
    }

    // A model somebody chooses is a choice, also the one its tier has now. The tool the Host gave
    // it is no reason to refuse it.
    configure_keeper(&app, json!({"model": "claude-fable-5-2"})).await;
    let own = set("claude", "claude-fable-5-2", "");
    assert_eq!(own_choice_of(&app, keeper::ROLE), own);
    // So is a tool alone.
    configure_keeper(
        &app,
        json!({
            "backend": "codex", "model": "",
            "execution": {"executor": "ephemeral", "provider": "codex"},
        }),
    )
    .await;
    assert_eq!(own_choice_of(&app, keeper::ROLE), set("codex", "", ""));
    configure_keeper(&app, json!({"effort": "high"})).await;
    assert_eq!(own_choice_of(&app, keeper::ROLE), set("codex", "", "high"));
    // No model, on the tool it has: it follows again.
    configure_keeper(&app, json!({"model": "", "effort": ""})).await;
    assert_eq!(
        own_choice_of(&app, keeper::ROLE),
        JanitorDefaults::default()
    );
}

#[test]
fn every_installed_janitor_has_the_tier_it_is_told_to_have() {
    assert_eq!(Tier::of_role("goal-keeper"), Tier::Deep);
    assert_eq!(Tier::of_role("message-delegator"), Tier::Fast);
    for role in clarp_kernel::janitors::templates()
        .iter()
        .filter_map(|template| template["id"].as_str())
        .filter(|role| follows_at_run(role))
    {
        assert!(own_id(role).is_some(), "{role} is installed by the Host");
    }
}

#[test]
fn a_host_with_one_tool_puts_its_janitors_on_that_tool() {
    let only = |has: &'static str| move |tool: &str| tool == has;
    assert_eq!(first_there(only("opencode")), Some("opencode"));
    assert_eq!(first_there(only("codex")), Some("codex"));
    assert_eq!(first_there(|_: &str| true), Some("claude"));
    assert_eq!(first_there(|_: &str| false), None);

    let hosts_choice = set("claude", "claude-opus-5-6", "");
    // The tool is not here and another is: its model goes with it.
    let moved = or_what_is_here(hosts_choice.clone(), "opencode", only("opencode"));
    assert_eq!(moved, JanitorDefaults::default());
    // It is here, or nothing is: the choice stands.
    for there in [true, false] {
        let kept = or_what_is_here(hosts_choice.clone(), "claude", |_: &str| there);
        assert_eq!(kept, hosts_choice);
    }
}

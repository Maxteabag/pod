use std::sync::Arc;

use axum::http::StatusCode;
use clarp_kernel::artifacts::decisions::{Ask, ForAgent};
use clarp_kernel::artifacts::shared::Side;
pub use clarp_privacy::policy::{ASKED, Asked, Avatar, Binding, Change, ReadersChange};
use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};

use super::{AsAgentPrivacy as _, Reader};
use crate::client_control::nameless;
use crate::edge::App;
use crate::fleet::{AgentRecord, Member};
use crate::org::says::{self, Place};

/// What this desk keeps, declared once (`kept.rs`): a question per card it made, read when a
/// card is answered or an agent asks again.
pub(crate) const KEPT: &[crate::kept::Kind] =
    &[
        crate::kept::Kind::book(ASKED, crate::kept::Key::Plain, crate::kept::fits::<Asked>)
            .when_read(),
    ];

/// Projects an agent record into its pure [`Binding`].
pub fn binding_of(record: &AgentRecord) -> Binding {
    Binding {
        codex_home: record.codex_home.clone(),
        codex_provider: record.codex_provider.clone(),
        agy_home: record.agy_home.clone(),
        agy_provider: record.agy_provider.clone(),
        cloud_speech: record.cloud_speech,
    }
}

/// Whether this reader must ask the owner before `bound`'s binding becomes `to`.
pub fn must_ask(reader: &Reader, bound: &AgentRecord, to: &Binding) -> bool {
    clarp_privacy::must_ask(reader, bound.bound(), &binding_of(bound), to)
}

/// Lets these agents read `bound`, or stops them (`add` false), as `reader` asks.
pub async fn change_readers(
    app: &App,
    reader: &Reader,
    bound: &AgentRecord,
    agents: &[AgentRecord],
    add: bool,
) -> Result<ReadersChange, (StatusCode, Value)> {
    let never = |agent: &&AgentRecord| {
        !clarp_privacy::may_be_let_in(&agent.as_agent_privacy(), &bound.as_agent_privacy())
    };
    if let Some(agent) = agents.iter().find(never).filter(|_| add) {
        let why = format!(
            "{} works for an organization that {} does not work for: nobody lets it in there.",
            agent.persona, bound.persona
        );
        return Err((
            StatusCode::CONFLICT,
            json!({"error": super::OTHER_ORG, "message": why}),
        ));
    }
    if *reader == Reader::Owner {
        let ids: Vec<&str> = agents.iter().map(|a| a.agent_id.as_str()).collect();
        let readers = clarp_privacy::apply_reader_list(&bound.readers, &ids, add);
        set_readers(app, bound, readers.clone()).await?;
        return Ok(ReadersChange::Done(readers));
    }
    if !add {
        let why = "Only the owner stops an agent reading a bound agent.";
        return Err((
            StatusCode::FORBIDDEN,
            json!({"error": "owner_only", "message": why}),
        ));
    }
    let asker = asker_of(app, reader, "An agent asks for a reader from its own turn.")?;
    let mut asked = Vec::new();
    for agent in agents {
        if bound.readers.contains(&agent.agent_id) {
            continue;
        }
        let change = Change::Reader {
            reader_id: agent.agent_id.clone(),
        };
        let card = reader_card(app, called(&asker), bound, agent);
        let made = ask_owner(app, &asker, bound, change, card).await?;
        asked.push(json!({
            "reader": agent.session,
            "artifact_id": made["artifact_id"],
            "decision_id": made["decision"]["decision_id"],
        }));
    }
    Ok(ReadersChange::Asked(asked))
}

/// Asks whether `reader` may read what `bound` says. The agent that asks hears of the organization
/// by its id, and its owner reads what it is called.
fn reader_card(app: &App, asker: &str, bound: &AgentRecord, reader: &AgentRecord) -> Ask {
    let across = bound.org_id.as_deref();
    let across = across.filter(|_| reader.org_id != bound.org_id);
    let runs_on = reader.as_agent_privacy().provider;
    let mut question = format!(
        "{asker} asks that {} may read what {} says.",
        reader.persona, bound.persona
    );
    if let Some(org_id) = across {
        question.push_str(&format!(
            " {} works for the organization {org_id}.",
            bound.persona
        ));
    }
    let told = ForAgent {
        question,
        context: "It can be taken back with pod-admin agent provider --no-reader.".to_string(),
    };
    let org = across.map(|org_id| Place::of(app, Some(org_id)));
    let words = says::reads(
        asker,
        (&reader.persona, &bound.persona),
        org.as_ref(),
        bound.bound().then_some(runs_on),
    );
    words.ask(told)
}

/// What whoever asks is called on the card.
fn called(asker: &Member) -> &str {
    nameless().unwrap_or(&asker.record.persona)
}

fn asker_of(app: &App, reader: &Reader, why: &str) -> Result<Arc<Member>, (StatusCode, Value)> {
    let asker_id = reader.agent_id().unwrap_or_default();
    let directory = app.fleet.directory();
    let mut members = directory.members.iter();
    members
        .find(|member| !asker_id.is_empty() && member.record.agent_id == asker_id)
        .cloned()
        .ok_or_else(|| {
            (
                StatusCode::FORBIDDEN,
                json!({"error": "owner_only", "message": why}),
            )
        })
}

fn unkept(why: &crate::agent::Unavailable) -> (StatusCode, Value) {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        json!({"error": "card_not_made", "message": why.0}),
    )
}

async fn ask_owner(
    app: &App,
    asker: &Member,
    bound: &AgentRecord,
    change: Change,
    card: Ask,
) -> Result<Value, (StatusCode, Value)> {
    let same = asked_about(app, |asked| {
        let by_the_same =
            asked.asker_id == asker.record.agent_id && asked.bound_id == bound.agent_id;
        // Whether a device is the user's is one question, whoever asks it.
        let is_so = by_the_same || matches!(change, Change::Device { .. });
        is_so && asked.change == change && asked.agreed_at.is_none()
    });
    let same = same.await.map_err(|why| unkept(&why))?;
    if let Some(made) = same.iter().find_map(|asked| waiting(app, asked)) {
        return Ok(made);
    }
    let request = crate::library::Want::Request(Box::new(card), None);
    let made = crate::library::publish_request(app, asker, request)
        .await
        .map_err(|why| {
            let message = why.message().to_string();
            (
                why.status(),
                json!({"error": "card_not_made", "message": message}),
            )
        })?;
    let decision_id = made["decision"]["decision_id"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let asked = Asked {
        decision_id: decision_id.clone(),
        asker_id: asker.record.agent_id.clone(),
        called: nameless().map(str::to_owned),
        bound_id: bound.agent_id.clone(),
        change,
        agreed_at: None,
    };
    let row = (
        ASKED,
        decision_id,
        serde_json::to_vec(&asked).unwrap_or_default(),
    );
    let gone = same.into_iter().map(|asked| (ASKED, asked.decision_id));
    app.fleet
        .change_together(vec![row], gone.collect())
        .await
        .map_err(|why| unkept(&why))?;
    Ok(made)
}

/// The questions put to the owner that are about this.
async fn asked_about(
    app: &App,
    is_it: impl Fn(&Asked) -> bool,
) -> Result<Vec<Asked>, crate::agent::Unavailable> {
    let kept = app.fleet.kept_listed(ASKED).await?;
    let asked = kept
        .iter()
        .filter_map(|(_, bytes)| serde_json::from_slice::<Asked>(bytes).ok());
    Ok(asked.filter(|asked| is_it(asked)).collect())
}

/// The card of this question, while it waits for an answer.
fn waiting(app: &App, asked: &Asked) -> Option<Value> {
    let directory = app.fleet.directory();
    let asker = directory.by_id(&asked.asker_id)?;
    let mut made = crate::library::decisions_of(app, &asker.record.session).into_iter();
    made.find(|made| {
        let decision = &made["decision"];
        decision["status"] == "pending" && decision["decision_id"] == asked.decision_id.as_str()
    })
}

/// Asks the owner, on a card in the asking agent's chat, to change `bound`'s binding to `to`.
pub async fn ask_binding(
    app: &App,
    reader: &Reader,
    bound: &AgentRecord,
    to: &Binding,
) -> Result<Value, (StatusCode, Value)> {
    let why = "Only the owner changes the binding of an agent bound to a provider of its own; \
        an agent asks the owner from its own turn.";
    let asker = asker_of(app, reader, why)?;
    let card = clarp_privacy::binding_card(
        &asker.record.session,
        called(&asker),
        &bound.persona,
        bound.bound_provider_name(),
        to,
    );
    let made = ask_owner(app, &asker, bound, to.to_change(), ask_of(&card)).await?;
    Ok(json!({
        "binding": {
            "codex_home": to.codex_home,
            "codex_provider": to.codex_provider,
            "agy_home": to.agy_home,
            "agy_provider": to.agy_provider,
            "cloud_speech": to.cloud_speech,
        },
        "artifact_id": made["artifact_id"],
        "decision_id": made["decision"]["decision_id"],
    }))
}

/// Asks the owner, on a card in the asking agent's chat, to have `agent` work for `to`.
pub async fn ask_org(
    app: &App,
    reader: &Reader,
    agent: &AgentRecord,
    to: Option<String>,
) -> Result<Value, (StatusCode, Value)> {
    let why = "An agent asks for a move between organizations from its own turn.";
    let asker = asker_of(app, reader, why)?;
    let (from, by) = (agent.org_id.as_deref(), &asker.record);
    let by_id = |org_id: Option<&str>| {
        org_id.map_or_else(
            || "its owner alone".to_string(),
            |org_id| format!("the organization {org_id}"),
        )
    };
    let told = ForAgent {
        question: format!(
            "{} asks that {} works for {} from now on. It works for {} now.",
            called(&asker),
            agent.persona,
            by_id(to.as_deref()),
            by_id(from)
        ),
        ..ForAgent::default()
    };
    let is_itself = by.agent_id == agent.agent_id && nameless().is_none();
    let other = (!is_itself).then_some(agent.persona.as_str());
    let (from, place) = (Place::of(app, from), Place::of(app, to.as_deref()));
    let card = Ask {
        by_host: true,
        ..says::moves(called(&asker), other, &from, &place).ask(told)
    };
    let change = Change::Org { org_id: to.clone() };
    let made = ask_owner(app, &asker, agent, change, card).await?;
    Ok(json!({
        "org_id": to,
        "artifact_id": made["artifact_id"],
        "decision_id": made["decision"]["decision_id"],
    }))
}

/// Asks the owner, on a card in the asking agent's chat, for what they alone decide at an
/// organization: who can read an artifact there, or what they are called. `of` is the agent whose
/// artifact it is, or that asks.
pub(crate) async fn ask_for_org(
    app: &App,
    reader: &Reader,
    of: &AgentRecord,
    change: Change,
    card: Ask,
) -> Result<Value, (StatusCode, Value)> {
    let why = "An agent asks its owner for this from its own turn.";
    let asker = asker_of(app, reader, why)?;
    let made = ask_owner(app, &asker, of, change, card).await?;
    Ok(json!({
        "artifact_id": made["artifact_id"],
        "decision_id": made["decision"]["decision_id"],
    }))
}

/// Asks the owner, on a card of this agent's or janitor's own, for something it does not do by
/// itself. The same question is not put twice while it waits.
pub(crate) async fn ask_for_itself(
    app: &App,
    asker: &Member,
    change: Change,
    card: Ask,
) -> Result<Value, (StatusCode, Value)> {
    ask_owner(app, asker, &asker.record, change, card).await
}

/// What `is_it` names is done: the owner did it, or told an agent to in its own chat. Whoever asked
/// them for the same on a card before asks no more. Boxed, since the answer to a card can itself be
/// what does it.
pub(crate) fn asked_no_more<'a>(
    app: &'a App,
    is_it: impl Fn(&Change) -> bool + Send + 'a,
) -> BoxFuture<'a, ()> {
    Box::pin(async move {
        let about = move |asked: &Asked| is_it(&asked.change);
        match asked_about(app, about).await {
            Ok(done) => {
                for asked in done {
                    take_back(app, &asked).await;
                }
            }
            Err(why) => app.fleet.unread(ASKED, &why.0),
        }
    })
}

async fn take_back(app: &App, asked: &Asked) {
    let directory = app.fleet.directory();
    let Some(asker) = directory.by_id(&asked.asker_id) else {
        return;
    };
    let by = Map::from_iter([("session".to_string(), json!(asker.record.session))]);
    let path = format!("{}/withdraw", asked.decision_id);
    let taken = crate::library::decide(app, &path, (None, Side::Agent), None, &by).await;
    if let Err(why) = taken {
        eprintln!(
            "clarp-host: a card about what is done could not be taken back: {}",
            why.message()
        );
    }
}

fn ask_of(card: &Value) -> Ask {
    let fields = card.as_object().cloned().unwrap_or_default();
    crate::library::ask_of(&fields)
}

async fn set_readers(
    app: &App,
    bound: &AgentRecord,
    readers: Vec<String>,
) -> Result<(), (StatusCode, Value)> {
    let change = crate::fleet::Amend::Readers(readers);
    match app.fleet.amend(bound.agent_id.clone(), change).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(why)) => Err((
            StatusCode::CONFLICT,
            json!({"error": "not_changed", "message": format!("{why:?}")}),
        )),
        Err(why) => Err((
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": "not_changed", "message": why.0}),
        )),
    }
}

pub async fn answered(
    app: &App,
    decision_id: &str,
    artifact: &Value,
    changed: bool,
    on_behalf: Option<&str>,
) {
    if !changed || artifact["decision"]["status"] == "pending" {
        return;
    }
    let kept = app.fleet.kept_book(ASKED, decision_id.to_string()).await;
    let Some(asked) = kept
        .ok()
        .flatten()
        .and_then(|bytes| serde_json::from_slice::<Asked>(&bytes).ok())
    else {
        return;
    };
    if artifact["decision"]["resolved_choice"] == "accepted" {
        match on_behalf.map(str::trim).filter(|acting| !acting.is_empty()) {
            Some(acting) => eprintln!(
                "clarp-host: a card of the owner's about a bound agent was answered by {acting} \
                 on the owner’s behalf; it is not taken"
            ),
            None if matches!(asked.change, Change::Link { .. }) => {
                return agreed_to_link(app, asked).await;
            }
            None => apply(app, &asked).await,
        }
    }
    let is_disconnected = artifact["decision"]["resolved_choice"] == "rejected";
    no_longer(app, asked.decision_id).await;
    if let Change::Device { device_id } = asked.change
        && is_disconnected
        && let Err(why) = crate::edge::revoke_pairing(app, &device_id, None).await
    {
        eprintln!(
            "clarp-host: a device its user said no to was not disconnected: {}",
            why.message()
        );
    }
}

async fn no_longer(app: &App, decision_id: String) {
    let gone = vec![(ASKED, decision_id)];
    if let Err(why) = app.fleet.change_together(Vec::new(), gone).await {
        app.fleet.unkept(ASKED, &why.0);
    }
}

/// The yes is written down before the link is made, and goes when its agent has heard of it.
async fn agreed_to_link(app: &App, mut asked: Asked) {
    asked.agreed_at = Some(app.clock.now_ms());
    let bytes = serde_json::to_vec(&asked).unwrap_or_default();
    let row = (ASKED, asked.decision_id.clone(), bytes);
    if let Err(why) = app.fleet.change_together(vec![row], Vec::new()).await {
        app.fleet.unkept(ASKED, &why.0);
    }
    makes_link(app, asked);
}

/// It asks a server: whoever answers the card does not wait for that.
fn makes_link(app: &App, asked: Asked) {
    let app = app.clone();
    tokio::spawn(async move {
        crate::share_links::asking::approved(&app, &asked).await;
        no_longer(&app, asked.decision_id).await;
    });
}

/// Makes the links their owner said yes to before this Host stopped.
pub(crate) async fn links_agreed_to(app: &App) {
    let kept = match app.fleet.kept_listed(ASKED).await {
        Ok(kept) => kept,
        Err(why) => return app.fleet.unkept(ASKED, &why.0),
    };
    for (_, bytes) in kept {
        let asked = serde_json::from_slice::<Asked>(&bytes).ok();
        if let Some(asked) = asked.filter(|asked| asked.agreed_at.is_some()) {
            makes_link(app, asked);
        }
    }
}

pub async fn asks(app: &App, decision_id: &str) -> bool {
    let kept = app.fleet.kept_book(ASKED, decision_id.to_string()).await;
    matches!(kept, Ok(Some(_)))
}

pub async fn let_go(app: &App, decision_id: &str, changed: bool) {
    if !changed {
        return;
    }
    let kept = app.fleet.kept_book(ASKED, decision_id.to_string()).await;
    if !matches!(kept, Ok(Some(_))) {
        return;
    }
    no_longer(app, decision_id.to_string()).await;
}

async fn apply(app: &App, asked: &Asked) {
    let directory = app.fleet.directory();
    // Whoever it is about need not be on the roster: what came by a link has a holder of its own.
    let Some(bound) = directory.by_id(&asked.bound_id) else {
        return;
    };
    match &asked.change {
        // It asks the organization's server: whoever answers the card does not wait for that.
        Change::Sharing { .. }
        | Change::Share { .. }
        | Change::Unshare { .. }
        | Change::Removal { .. }
        | Change::Call { .. }
        | Change::Belonging(_)
        | Change::Profile { .. } => {
            let (app, asked) = (app.clone(), asked.clone());
            tokio::spawn(async move { crate::org::ask::approved(&app, &asked).await });
        }
        Change::Link { .. } => {}
        Change::Device { device_id } => {
            if let Err(why) = app.fleet.confirm(device_id.clone()).await {
                eprintln!(
                    "clarp-host: that a device is its user's was not kept: {}",
                    why.0
                );
            }
        }
        Change::Org { .. } | Change::OrgSettings { .. } => {
            crate::org::ask::approved(app, asked).await
        }
        Change::Reader { reader_id } => {
            let is_there = directory.member_by_id(reader_id).is_some();
            if !is_there || bound.record.readers.contains(reader_id) {
                return;
            }
            let mut readers = bound.record.readers.clone();
            readers.push(reader_id.clone());
            if let Err((_, why)) = set_readers(app, &bound.record, readers).await {
                eprintln!("clarp-host: a reader the owner let in was not kept: {why}");
            }
        }
        Change::Binding {
            home,
            provider,
            agy_home,
            agy_provider,
            cloud_speech,
        } => {
            if !home.is_empty()
                || !provider.is_empty()
                || !agy_home.is_empty()
                || !agy_provider.is_empty()
            {
                let backend = bound.record.backend.clone();
                let (codex_home, codex_provider, agy_home, agy_provider) = (
                    home.clone(),
                    provider.clone(),
                    agy_home.clone(),
                    agy_provider.clone(),
                );
                let checked = tokio::task::spawn_blocking(move || {
                    crate::fleet::check_binding(
                        &backend,
                        &codex_home,
                        &codex_provider,
                        &agy_home,
                        &agy_provider,
                    )
                })
                .await;
                if !matches!(checked, Ok(Ok(_))) {
                    eprintln!(
                        "clarp-host: a binding the owner approved can no longer be used; not \
                         changed"
                    );
                    return;
                }
            }
            let change = crate::fleet::Amend::Provider {
                codex_home: home.clone(),
                codex_provider: provider.clone(),
                agy_home: agy_home.clone(),
                agy_provider: agy_provider.clone(),
                cloud_speech: *cloud_speech,
            };
            if !matches!(
                app.fleet.amend(asked.bound_id.clone(), change).await,
                Ok(Ok(_))
            ) {
                eprintln!("clarp-host: a binding the owner approved was not kept");
            }
        }
    }
}

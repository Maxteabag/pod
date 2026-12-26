//! Resolve the focused agent's inputs, compile once for the selected engine,
//! and record the exact audit. Preview takes the same path without the insert.
//!
//! The words are one source's alone, never several put together: the list a model curated for
//! the chat; else what the user assigned to this agent; else the list a model curated for the
//! whole Host; else, where no model has made a list, what the user wrote down for every agent.
use super::store::{Desk, Result, Run};
use crate::edge::App;
use clarp_kernel::{
    python,
    vocabulary::{
        self, Pack,
        book::Book,
        sources::{Sources, curated_pack, term},
    },
};
use clarp_vocabulary::curator::Curated;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;

struct Context {
    /// The curated list, and whose it is as a run of the vocabulary names it.
    curated: Option<(&'static str, Arc<Curated>)>,
    workspace: Arc<super::workspace::Cache>,
    book: Book,
    session: String,
    agent: String,
    cwd: PathBuf,
    provider: String,
    model: String,
    glossary: String,
}

/// Whether the user assigned this agent words of its own.
fn assigned_words(book: &Book, agent: &str) -> bool {
    book.assigned(agent).is_some_and(|(_, workspace, packs)| {
        workspace || packs.iter().any(|p| p.enabled && !p.terms.is_empty())
    })
}

fn glossary(raw: &str) -> Vec<Pack> {
    let clean = clarp_kernel::vocabulary::guidance::clean(raw);
    let terms: Vec<_> = clean
        .lines()
        .map(python::strip)
        .filter(|s| !s.is_empty())
        .map(|s| term(s, "glossary"))
        .collect();
    if terms.is_empty() {
        vec![]
    } else {
        vec![Pack {
            name: "glossary".into(),
            terms,
            enabled: true,
            floor: 3,
            priority: 1.5,
        }]
    }
}

impl Context {
    fn compile(self) -> Value {
        let budget = vocabulary::budget_for(&self.provider, &self.model);
        let packs = match &self.curated {
            Some((whose, list)) => vec![curated_pack(whose, &list.terms)],
            None => self.written(),
        };
        let mut audit = vocabulary::compile(&packs, &budget);
        let pf = self.book.assigned(&self.agent).map(|(id, _, _)| id);
        // The preview counts every pack in first-appearance order, included terms before drops.
        audit["packs"] = json!(clarp_vocabulary::runs::summarize_pack_totals(&audit));
        audit["agent_id"] = json!(self.agent);
        audit["session"] = json!(self.session);
        audit["provider"] = json!(self.provider);
        audit["model"] = json!(self.model);
        audit["profile_id"] = json!(pf);
        audit
    }

    /// The words the user wrote down.
    fn written(&self) -> Vec<Pack> {
        let mut packs = glossary(&self.glossary);
        let mut sources = Sources {
            corrections: self.book.corrections(),
            ..Sources::default()
        };
        if let Some((_, workspace, assigned)) = self.book.assigned(&self.agent) {
            packs.extend(assigned);
            if workspace {
                self.workspace.fill(&mut sources, &self.cwd);
            }
        }
        packs.extend(sources.packs());
        packs
    }
}

pub async fn compile(
    app: &App,
    session: &str,
    selected: &str,
    trace: Option<&str>,
) -> Result<(Value, i64)> {
    let dir = app.fleet.directory();
    let record = dir.by_session(session).map(|m| &m.record);
    let selected = selected.trim();
    // Live transcription already picked its engine. Only a default preview has no plan.
    let configured;
    let selected = if trace.is_none() && matches!(selected, "" | "server-default") {
        configured = app.ears.default_engine(&dir);
        configured.as_str()
    } else {
        selected
    };
    let (provider, model) =
        clarp_vocabulary::runs::select_provider_model(selected, app.config.whisper_model.as_str());
    let book = app.ears.vocab.book(&app.fleet).await?;
    let agent = record.map_or_else(String::new, |r| r.agent_id.clone());
    let spoken = trace.is_some();
    let curated = if vocabulary::budget_for(provider, model).capacity > 0 {
        let own = match dir.by_session(session) {
            Some(member) => super::curator::of_chat(app, member, spoken).await,
            None => None,
        };
        match own {
            Some(list) => Some(("curated", list)),
            None if assigned_words(&book, &agent) => None,
            None => super::curator::of_host(app, spoken)
                .await
                .map(|list| ("curated-host", list)),
        }
    } else {
        None
    };
    let ctx = Context {
        curated,
        workspace: app.ears.workspace.clone(),
        book,
        agent,
        session: session.into(),
        cwd: record.map_or_else(PathBuf::new, |r| PathBuf::from(&r.cwd)),
        provider: provider.into(),
        model: model.into(),
        glossary: dir
            .setting(vocabulary::guidance::GLOSSARY_KEY)
            .unwrap_or("")
            .into(),
    };
    let audit = tokio::task::spawn_blocking(move || ctx.compile())
        .await
        .map_err(|_| {
            (
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "vocabulary worker ended".into(),
            )
        })?;
    let id = if let Some(trace) = trace {
        let r = Run {
            session: session.into(),
            trace: trace.into(),
            agent: audit["agent_id"].as_str().unwrap_or("").into(),
            profile: audit["profile_id"].as_str().map(str::to_string),
            provider: provider.into(),
            model: model.into(),
            audit: audit.clone(),
            transcript: String::new(),
            latency: 0,
            now: app.clock.now_ms(),
        };
        app.ears.vocab.record(&app.fleet, r).await.unwrap_or(0)
    } else {
        0
    };
    Ok((audit, id))
}

pub async fn stream_run(
    desk: &Desk,
    fleet: &crate::fleet::FleetHandle,
    run: &clarp_kernel::speech_stream::Run<'_>,
    now: i64,
) -> Option<i64> {
    let audit = clarp_vocabulary::runs::build_stream_run_audit(run.keyterms, run.capacity);
    desk.record(
        fleet,
        Run {
            session: run.session.into(),
            trace: run.trace_id.into(),
            agent: String::new(),
            profile: None,
            provider: run.provider.into(),
            model: run.model.into(),
            audit,
            transcript: run.transcript.into(),
            latency: run.latency_ms,
            now,
        },
    )
    .await
    .ok()
}

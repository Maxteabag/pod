//! The two models of a recording while they are kept at hand ([`Conversation`]): begun before the
//! first words need them, asked, and ended when nothing was said for long.
use super::judge::{self, Conversation, Moment, Role};
use super::turns::Turn;
use super::{Error, JANITOR, LISTENER, MODULE, actions_of, book, phone_of, store};
use crate::edge::App;
use crate::features::package_control::runtime_config;
use crate::voice::barge_in_arbiter::ArbiterRuntime;
use clarp_protocol::module_policy::JanitorConfig;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a model is kept while nothing is said, and how soon after one was begun another may be.
const KEPT_FOR: Duration = Duration::from_secs(600);
const BEGUN_AGAIN_AFTER: Duration = Duration::from_secs(60);

/// The janitor whose settings say what a model runs on and what it is told.
const fn janitor_of(role: Role) -> &'static str {
    match role {
        Role::Listens => LISTENER,
        Role::Acts => JANITOR,
    }
}

/// Begins a conversation with a model, before the first words need it, and ends it when nothing
/// was said for long. Words that come while it reads what it is shown first wait for it: they
/// would wait as long for a model that starts for them.
pub(super) async fn converse(app: App, id: String, turn: Arc<Turn>, role: Role) {
    let mut kept = turn.kept(role).lock().await;
    let lately = |begun: Instant| begun.elapsed() < BEGUN_AGAIN_AFTER;
    if kept.conversation.is_some() || kept.begun.is_some_and(lately) {
        return;
    }
    kept.begun = Some(Instant::now());
    match begun(&app, &id, role).await {
        Ok(Some(conversation)) => kept.conversation = Some(conversation),
        Ok(None) => return,
        Err(why) => {
            let who = janitor_of(role);
            eprintln!("clarp-host: the {who} of {id} is asked anew for each pause: {why}");
            return;
        }
    }
    drop(kept);
    loop {
        tokio::time::sleep(KEPT_FOR / 10).await;
        let mut kept = turn.kept(role).lock().await;
        match &kept.conversation {
            Some(open) if open.used.elapsed() < KEPT_FOR => {}
            _ => {
                kept.conversation = None;
                return;
            }
        }
    }
}

async fn begun(app: &App, id: &str, role: Role) -> Result<Option<Conversation>, String> {
    let Some((config, _)) = runtime_config(app, MODULE, janitor_of(role)) else {
        return Ok(None);
    };
    let runtime = judge::ready_runtime(app, &config).await?;
    if role == Role::Listens {
        // Where both are the same model, the one that acts is asked at once ([`wakes`]).
        let acts = runtime_config(app, MODULE, JANITOR);
        let acts = match acts {
            Some((config, _)) => judge::ready_runtime(app, &config).await.ok(),
            None => None,
        };
        if acts.is_none_or(|acts| acts == runtime) {
            return Ok(None);
        }
    }
    let said = |why: Error| why.1.to_string();
    let key = id.to_owned();
    let live = store::access(app, move |_, db| book::live(db, &key))
        .await
        .map_err(said)?;
    let actions = actions_of(app, id).await.map_err(said)?;
    let phone = phone_of(app, &live.device_id).await.map_err(said)?;
    // No words: what it says to this first message is not acted on.
    let view = judge::View {
        live: &live,
        phone: &phone,
        segments: &[],
        actions: &actions,
        moment: &Moment::default(),
        acted: None,
    };
    Conversation::begin(app, role, (&config, runtime), &view).await
}

/// What a model answers: in its conversation, or asked by itself where there is none.
pub(super) async fn asked<T>(
    app: &App,
    id: &str,
    turn: &Arc<Turn>,
    role: Role,
    (config, runtime): (&JanitorConfig, ArbiterRuntime),
    view: &judge::View<'_>,
    reads: fn(&str) -> Result<T, String>,
) -> Result<T, String> {
    let now = judge::told(app, role, view).await?;
    let mut kept = turn.kept(role).lock().await;
    let open = kept.conversation.take();
    let mut ended = None;
    if let Some(open) = open.filter(|open| open.fits(config, &runtime)) {
        match open.ask(app, now.clone(), reads).await {
            Ok((answer, open)) => {
                kept.conversation = view.live.saved_at_ms.is_none().then_some(open);
                return Ok(answer);
            }
            Err(why) => {
                let who = janitor_of(role);
                eprintln!("clarp-host: the conversation with the {who} of {id} ended: {why}");
                ended = Some(why);
            }
        }
    }
    drop(kept);
    if view.live.saved_at_ms.is_none() {
        tokio::spawn(converse(app.clone(), id.to_owned(), turn.clone(), role));
    }
    match ended {
        // The one that acts looks for itself, sooner than another could listen.
        Some(why) if role == Role::Listens => Err(why),
        _ => reads(&judge::ask(app, role, (config, runtime), &now).await?),
    }
}

//! What the owner is told of saved-profile auth repair: account notices from the Hotseat
//! Janitor's chat, the same way its other account notices reach the owner's phones.

use super::persist_kept;
use super::policy::RepairCode;
use crate::edge::App;

fn push(app: &App, janitor_id: &str, notification_id: String, text: String) {
    let directory = app.fleet.directory();
    let Some(member) = directory.janitor(janitor_id) else {
        return;
    };
    app.pusher.turn_done(crate::pusher::TurnDone {
        order: crate::pusher::observe_order(app.clock.as_ref()),
        badge: false,
        unread: false,
        session: member.record.session.clone(),
        persona: member.record.persona.clone(),
        agent_id: member.record.agent_id.clone(),
        notification_id,
        preview: text,
        needs_response: false,
        event: clarp_kernel::notify_events::Event::Account,
        ..crate::pusher::TurnDone::default()
    });
}

/// Tells the owner of each of these accounts whose automatic repair was paused, once per pause:
/// that it was told is kept before the notice goes out, so neither the next check nor a restart
/// says it again.
pub(super) async fn tell_pauses(app: &App, janitor_id: &str, aliases: &[String]) {
    if app.fleet.directory().janitor(janitor_id).is_none() {
        return;
    }
    let untold = {
        let mut state = app.seats.state.lock().await;
        let Some(kept) = state.kept(app).await else {
            return;
        };
        let untold = kept.repair.take_untold_pauses(&kept.seats, aliases);
        if untold.is_empty() {
            return;
        }
        persist_kept(app, kept).await;
        untold
    };
    for pause in untold {
        let alias = &pause.alias;
        push(
            app,
            janitor_id,
            format!("hotseat-auth-repair-paused-{}", pause.paused_at),
            format!(
                "Automatic sign-in repair is paused for the Claude account {alias}: its last \
                 repair ended without a clear result. Other accounts are not affected. Sign in \
                 to {alias} again and its repair resumes."
            ),
        );
    }
}

pub(super) fn notify_attention(app: &App, janitor_id: &str, code: RepairCode, now: i64) {
    let text = match code {
        RepairCode::NeedsUser => "Claude auth repair requires manual sign-in (needs_user).",
        RepairCode::IdentityMismatch => {
            "Claude auth repair stopped: saved profile identity mismatch (identity_mismatch)."
        }
        _ => return,
    };
    push(
        app,
        janitor_id,
        format!("hotseat-auth-repair-{}-{now}", code.as_str()),
        text.to_string(),
    );
    crate::janitors::changed(app);
}

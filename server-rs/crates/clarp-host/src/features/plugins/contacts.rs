//! One janitor identity supplies both the Janitors row and its conversation.
//! No separate contact is created for questions. The list is also
//! available to tools, so it never includes prompts, notes or excluded IDs.
use super::*;
use crate::agent::Unavailable;
use crate::features::janitor_defaults::{Tier, resolve};
use crate::fleet::JanitorSeed;

pub(crate) async fn listed(app: &App) -> std::result::Result<Vec<Value>, Unavailable> {
    if !app
        .fleet
        .directory()
        .janitors
        .iter()
        .any(|m| m.record.session.starts_with("plugin-"))
    {
        return Ok(Vec::new());
    }
    access(app, |app,db|{
        let mut out = Vec::new();
        for (id, s) in store::all(db)? {
            if s.digest.is_empty() { continue }
            let Some(contact) = app.anyone(&s.contact) else { continue };
            let r = &contact.record;
            if !r.is_janitor || r.archived_at_ms.is_some()
                || r.agent_id != s.contact.trim_start_matches("plugin-") { continue }
            let runtime = resolve(app, Tier::Deep, &s.backend, &s.model, &s.effort);
            let manifest=bundle(db,&s.digest).ok();
            let interval=s.interval.or_else(||manifest.as_ref().map(|b|s.interval(b)));
            let template=match manifest.as_ref().map(|b|&b.package){
                Some(p) if !p.dashboards.is_empty() && p.access.web=>"plugin-dashboard-web",
                Some(p) if !p.dashboards.is_empty()=>"plugin-dashboard",
                _=>"plugin"
            };
            let last = s.runs.first();
            let error = last.and_then(|v| v["outcome"].as_str())
                .filter(|v| !matches!(*v,"reviewed" | "idle")).unwrap_or_default();
            let health = if !s.enabled { "paused" } else if !error.is_empty() {
                "needs_attention"
            } else { "ready" };
            let avatar = app.faces.janitor(clarp_kernel::janitors::portrait("scheduled-prompt"));
            out.push(json!({
                "agent_id":r.agent_id, "session":s.contact, "name":format!("{} (plugin)",r.persona), "is_janitor":true,
                "function_id":id, "held_notebooks":s.memory.held_count(), "settings_route":format!("/functions/{id}"),
                "template_id":template, "execution":{"executor":"reader"}, "options":{}, "configured_option_keys":[],
                "avatar_url":avatar, "scope":{},
                "capabilities":{"can_change_template":false,"can_remove":false,"can_release":false},
                "enabled":s.enabled, "health":health, "revision":s.revision, "generation":s.revision,
                "model":runtime.model, "effort":runtime.effort, "backend":runtime.backend,
                "attachments":[{"attachment_id":"plugin-interval","trigger_id":"plugin-interval",
                    "enabled":true,"trigger_version":1,"config":{"interval_seconds":interval},
                    "next_run_at":s.enabled.then_some(s.next_ms)}], "supported_trigger_ids":["plugin-interval"], "cadence":[{"lane":"plugin","next_run_at":s.enabled.then_some(s.next_ms)}],
                "cancellation_pending":false, "last_error":error, "last_run_at":last.map(|v|&v["timestamp_ms"])
            }));
        }
        Ok(out)
    }).await.map_err(|e|Unavailable::new(e.message().into()))
}

pub(super) async fn ensure(app: &App, session: &str, name: &str) -> Result<()> {
    if let Some(m) = app.anyone(session) {
        if !m.record.is_janitor || m.record.agent_id != session.trim_start_matches("plugin-") {
            return Err(conflict());
        }
        if m.record.archived_at_ms.is_some() {
            app.fleet
                .amend_any(
                    m.record.agent_id.clone(),
                    crate::fleet::Amend::Archive(false),
                )
                .await
                .map_err(store::disk)?
                .map_err(|_| conflict())?;
        }
        return Ok(());
    }
    let runtime = resolve(app, Tier::Deep, "", "", "");
    let seed = JanitorSeed {
        agent_id: Some(session.trim_start_matches("plugin-").to_owned()),
        session: session.to_owned(),
        persona: name.to_owned(),
        backend: runtime.backend,
        cwd: String::new(),
        model: runtime.model,
        effort: runtime.effort,
    };
    app.fleet
        .make_janitor(seed)
        .await
        .map_err(store::disk)?
        .map_err(|_| conflict())?;
    Ok(())
}

pub(super) async fn publish(app: &App) {
    let Ok(rows) = access(app, |_, db| {
        let mut q = db
            .prepare("SELECT ref,session,title,plugin,version,digest FROM notices ORDER BY rowid")
            .map_err(store::disk)?;
        let rows = q
            .query_map([], |r| {
                Ok([
                    r.get::<_, String>(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ])
            })
            .map_err(store::disk)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(store::disk)
    })
    .await
    else {
        return;
    };
    for [reference, session, title, id, version, digest] in rows {
        let Some(member) = app.fleet.directory().janitor(&session).cloned() else {
            continue;
        };
        if crate::library::plugin_notice(&member, &reference, title, &id, &version, &digest)
            .await
            .is_ok()
        {
            let _ = access(app, move |_, db| {
                db.execute("DELETE FROM notices WHERE ref=?", [reference])
                    .map_err(store::disk)?;
                Ok(())
            })
            .await;
        }
    }
}

pub(super) async fn recover(app: &App) {
    let _guard = app.schedules.plugin_gate.lock().await;
    let active = access(app, |_, db| {
        Ok(store::all(db)?
            .into_iter()
            .filter_map(|(_, s)| {
                let b = bundle(db, &s.digest).ok()?;
                Some((s.contact, b.package.name))
            })
            .collect::<Vec<_>>())
    })
    .await;
    if let Ok(active) = active {
        for (session, name) in active {
            if app.anyone(&session).is_none() {
                let _ = ensure(app, &session, &name).await;
            }
        }
        publish(app).await;
    }
}

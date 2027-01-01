//! A plugin contact appears in the existing Janitors list. The list is also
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
        let mut out=Vec::new();
        for (id,s) in store::all(db)?{
            if s.digest.is_empty(){continue}
            let Some(contact)=app.anyone(&s.contact) else {continue};
            let r=&contact.record;
            if !r.is_janitor || r.archived_at_ms.is_some() || r.agent_id!=s.contact.trim_start_matches("plugin-"){ continue }
            let runtime=resolve(app,Tier::Deep,&s.backend,&s.model,&s.effort);
            let last=s.runs.first();
            let error=last.and_then(|v|v["outcome"].as_str()).filter(|v|*v!="reviewed").unwrap_or_default();
            let health=if !s.enabled{"paused"}else if !error.is_empty(){"needs_attention"}else{"ready"};
            let avatar=app.faces.janitor(clarp_kernel::janitors::portrait("scheduled-prompt"));
            out.push(json!({
                "agent_id":r.agent_id, "session":s.contact, "name":r.persona, "is_janitor":true,
                "function_id":id, "settings_route":format!("/functions/{id}"),
                "template_id":"plugin", "execution":"reader", "options":{}, "configured_option_keys":[],
                "avatar_url":avatar, "scope":{},
                "capabilities":{"can_change_template":false,"can_remove":false,"can_release":false},
                "enabled":s.enabled, "health":health, "revision":s.revision, "generation":s.revision,
                "model":runtime.model, "effort":runtime.effort, "backend":runtime.backend,
                "attachments":[], "supported_trigger_ids":[], "cadence":{"next_run_at":s.next_ms},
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

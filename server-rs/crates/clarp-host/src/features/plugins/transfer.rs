//! Function data transfer. A legacy timer is never scheduled by the import path.
use super::*;

pub(super) async fn export(Operator(app, _, by): Operator, Path(id): Path<String>) -> Reply {
    access(&app, move |app, db| {
        let mut s = load(db, &id)?;
        if s.revision == 0 {
            return Err(missing());
        }
        // A notebook can have been withheld before this caller began.
        // Recompute eligibility and exclude all withheld material from
        // the agent's copy. The owner's stored data is unchanged.
        let personal = by.agent_id().is_some();
        if personal {
            s.memory.narrow(app, &s.options);
        }
        let mut out = s.memory.export(app, s.since);
        if personal {
            out["withheld_notebooks"] = json!([]);
            if let Some(rows) = out["pending_wakes"].as_object_mut() {
                rows.retain(|_, row| row["held"] == false);
            }
        }
        out["revision"] = json!(s.revision);
        out["enabled"] = json!(s.enabled);
        out["digest"] = json!(s.digest);
        Ok(out)
    })
    .await
    .map(Json)
}

pub(super) async fn release(
    Operator(app, ..): Operator,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Reply {
    let _guard = app.schedules.plugin_gate.lock().await;
    let value = access(&app, move |_, db| {
        let mut s = load(db, &id)?;
        check_revision(&s, &body)?;
        let index = body["index"]
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
            .ok_or_else(|| bad("Invalid index"))?;
        let text = body["approved"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| bad("Supply the approved text"))?;
        s.memory.release(index, text)?;
        save(db, &id, &mut s)?;
        Ok(json!({"revision":s.revision}))
    })
    .await?;
    notify(&app);
    Ok(Json(value))
}

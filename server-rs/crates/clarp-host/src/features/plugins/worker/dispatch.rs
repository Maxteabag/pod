use super::*;

pub(crate) fn start(app: &App) {
    let app = app.clone();
    tokio::spawn(async move {
        dashboard::cleanup(&app).await;
        contacts::recover(&app).await;
        let mut running: BTreeMap<String, (u64, tokio::task::JoinHandle<()>)> = BTreeMap::new();
        loop {
            let wake = app.schedules.plugin_wake.notified();
            let mut delay;
            if let Ok((rows, expiry)) = access(&app, |app, db| {
                store::prune(db, app.clock.now_ms())?;
                let expiry: Option<i64> = db
                    .query_row("SELECT MIN(expires) FROM previews", [], |r| r.get(0))
                    .map_err(store::disk)?;
                Ok((store::all(db)?, expiry))
            })
            .await
            {
                delay = expiry.map(|at| at.saturating_sub(app.clock.now_ms()).max(1));
                running.retain(|id, (revision, task)| {
                    if task.is_finished() {
                        return false;
                    }
                    if !rows
                        .iter()
                        .any(|(key, s)| key == id && s.enabled && s.revision == *revision)
                    {
                        task.abort();
                        return false;
                    }
                    true
                });
                for (id, s) in rows {
                    if !s.enabled || running.contains_key(&id) {
                        continue;
                    }
                    let left = s.next_ms.saturating_sub(app.clock.now_ms()).min(60000);
                    if left > 0 {
                        delay = Some(left.min(delay.unwrap_or(60000)));
                        continue;
                    }
                    let child = app.clone();
                    running.insert(
                        id.clone(),
                        (
                            s.revision,
                            tokio::spawn(async move {
                                if next(&child, id, s).await.is_err() {
                                    tokio::time::sleep(Duration::from_secs(60)).await;
                                }
                                child.schedules.plugin_wake.notify_one();
                            }),
                        ),
                    );
                }
            } else {
                delay = Some(60000)
            }
            if running.is_empty() && delay.is_none() {
                wake.await;
                continue;
            }
            tokio::select! {_=wake=>{},_=tokio::time::sleep(Duration::from_millis(delay.unwrap_or(60000) as u64))=>{}}
        }
    });
}
async fn next(app: &App, id: String, mut s: Installed) -> Result<()> {
    let now = app.clock.now_ms();
    let digest = s.digest.clone();
    let b = access(app, move |_, db| bundle(db, &digest)).await?;
    // Save the checked candidate and previous timer state before retiring the
    // old timer. A restart between that stop and publication resumes here.
    if s.page
        .as_ref()
        .is_some_and(|p| p.switching && p.visible && p.digest == s.digest)
        && allowed(app, &s)
    {
        let _guard = app.schedules.plugin_gate.lock().await;
        return access(app, move |app, db| {
            if load(db, &id)?.revision != s.revision || !allowed(app, &s) {
                return Ok(());
            }
            let page = s.page.as_mut().ok_or_else(missing)?;
            dashboard::claim(app, &page.id)?;
            match crate::pulse_lab::retire_timer(&page.id) {
                Ok(active) => {
                    page.previous_timer |= active;
                    page.switching = false;
                }
                Err(e) => {
                    dashboard::release(app, &page.id);
                    s.runs
                        .insert(0, json!({"timestamp_ms":now,"outcome":e.message()}));
                    s.runs.truncate(25);
                }
            }
            s.next_ms = app
                .clock
                .now_ms()
                .saturating_add(s.interval(&b) as i64 * 1000);
            save(db, &id, &mut s)
        })
        .await;
    }
    let mut render_failed = false;
    let mut result = if b.package.dashboards.is_empty() {
        review_once(app, &mut s, &b, None).await
    } else {
        history::review(app, &mut s, &b).await
    };
    // A view action is independent of the review revision. Only serialize
    // drawing the new page and committing its state, never the model call.
    let _draw =
        if result.is_ok() && !s.memory.more && !b.package.dashboards.is_empty() && allowed(app, &s)
        {
            let draw = app.schedules.dashboard_draw.lock().await;
            let key = id.clone();
            let current = access(app, move |_, db| load(db, &key)).await?;
            if current.revision != s.revision || !current.enabled {
                return Ok(());
            }
            s.page = current.page;
            match dashboard::render(app, &s, &b, None).await {
                Ok(page) => s.page = Some(page),
                Err(e) => {
                    render_failed = true;
                    result = Err(e)
                }
            }
            Some(draw)
        } else {
            None
        };
    let _guard = app.schedules.plugin_gate.lock().await;
    access(app, move |app, db| {
        let mut stored = load(db, &id)?;
        if stored.revision != s.revision || !stored.enabled {
            return Ok(());
        }
        let mut more = s.memory.more && result.is_ok() && allowed(app,&s);
        let status = match result {
            Ok(()) if more && !b.package.dashboards.is_empty() => {
                s.memory.unreviewed=None;
                stored.draft=Some(s.memory);
                "Building briefing. This part is saved."
            }
            Ok(()) if allowed(app, &s) => {
                stored.draft=None;
                s.memory.heads=None;
                let idle = s.memory.idle;
                if stored.page.as_ref().is_none_or(|p| p.switching)
                    && let Some(page) = &mut s.page
                {
                    page.previous_timer |= crate::pulse_lab::owns_timer(&page.id);
                    page.switching = page.previous_timer;
                    if !page.switching {dashboard::claim(app,&page.id)?;}
                }
                stored.page = s.page;
                s.memory.unreviewed=None;
                stored.memory = s.memory;
                if idle { "idle" } else { "reviewed" }
            }
            Ok(()) => "Access changed while reading. Notes were not saved.",
            Err(ref e) if render_failed && allowed(app,&s)=>{
                // Keep the last published page and its source map together. Feed
                // the error back once. A bad draft never becomes the next input.
                let prior=stored.draft.as_mut().unwrap_or(&mut stored.memory);
                if prior.refusals.is_empty(){
                    prior.refusals.push(json!({"reason":e.message(),"expected":"Return the notebook in the format requested by the dashboard instructions."}));
                }else{
                    prior.refusals.clear();
                }

                e.message()
            }
            Err(_) if s.memory.invalid_plan && allowed(app,&s)=>{
                if !b.package.dashboards.is_empty() {
                    stored.draft=s.draft;
                }
                let prior=stored.draft.as_mut().unwrap_or(&mut stored.memory);
                // Only advance past the first failed batch. Messages arriving
                // during a retry still get a review of their own.
                if let Some(first)=prior.unreviewed.take(){
                    more = !b.package.dashboards.is_empty() && s.memory.more;
                    prior.cursors=first.cursors;
                    prior.pieces=first.pieces;
                    prior.git=first.git;
                    if !more {prior.heads=None;}
                    prior.skipped_through=prior.skipped_through.max(first.last_ms);
                    prior.retry_refusals=false;
                    prior.imported=false;
                    "Reader returned no plan twice. These messages were not reviewed. Previous notes and reminders were kept."
                }else{
                    prior.unreviewed=Some(Unreviewed{last_ms:s.memory.batch_end,cursors:s.memory.cursors,pieces:s.memory.pieces,git:s.memory.git});
                    "Reader returned no plan. Messages will be reviewed again."
                }
            }
            Err(ref e) => e.message(),
        };
        stored
            .runs
            .insert(0, json!({"timestamp_ms":now,"outcome":status}));
        stored.runs.truncate(25);
        stored.next_ms = app.clock.now_ms().saturating_add(
            if more
                || stored
                    .page
                    .as_ref()
                    .is_some_and(|p| p.switching && p.visible && p.digest == stored.digest)
                    && allowed(app, &stored)
            {
                0
            } else {
                stored.interval(&b) as i64 * 1000
            },
        );
        save(db, &id, &mut stored)
    })
    .await?;
    app.schedules.prompt_wake.notify_one();
    Ok(())
}

/// Called only by the Host's delayed prompt dispatcher. Cancellation, replacement and admission
/// serialize on its gate. A restart retries the same journal message ID.
pub(crate) async fn due(app: &App) -> Result<Option<i64>> {
    let _guard = app.schedules.plugin_gate.lock().await;
    let mut next = None;
    let now = app.clock.now_ms();
    for (id, mut s) in access(app, |_, db| store::all(db)).await? {
        if !s.enabled || s.memory.wakes.is_empty() {
            continue;
        }
        let digest = s.digest.clone();
        let Ok(b) = access(app, move |_, db| bundle(db, &digest)).await else {
            continue;
        };
        let mut changed = false;
        for (key, w) in s.memory.wakes.clone() {
            let mut deadline = w.due_ms;
            if deadline <= now {
                deadline = now + 60000;
                if !b.package.access.wake.is_empty()
                    && app.governing(None).unready().is_none()
                    && (w.requested || !quiet(app, app.clock.now_ms()))
                    && let Some(m) = app.fleet.directory().member_by_id(&w.source.agent).cloned()
                    && eligible(app, &m, &s.options)
                {
                    let note = format!(
                        "Message {} {}. Noticed by {} (plugin {}), not an order. Intended for {}. Quoted observation: {}. Mention briefly only if still helpful. Do not start work.",
                        json!(w.source.message),
                        json!(w.source.excerpt),
                        json!(b.package.name),
                        b.package.id,
                        jiff::Timestamp::from_millisecond(w.due_ms)
                            .map(|t| t.to_string())
                            .unwrap_or_default(),
                        json!(w.note)
                    );
                    if crate::admin_tool::delayed::send_local(app, &w.id, &m.record, note).await {
                        s.memory.cancel(&key)?;
                        changed = true;
                        continue;
                    }
                }
            }
            next = Some(deadline.min(next.unwrap_or(i64::MAX)));
        }
        if changed {
            access(app, move |_, db| save(db, &id, &mut s)).await?
        }
    }
    Ok(next)
}

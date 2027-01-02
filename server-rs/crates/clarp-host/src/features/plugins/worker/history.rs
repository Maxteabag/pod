//! Rolling input for owner dashboards. Each interval updates the previous
//! notebook. Chat and repository rows use stable references so a hidden item
//! can stay hidden across refreshes.
use super::*;
use sha2::{Digest, Sha256};

pub(super) fn reference(conversation: &str, message: &str) -> String {
    format!(
        "{:x}",
        Sha256::digest(format!("{conversation}\0{message}").as_bytes())
    )
}

async fn commits(
    app: &App,
    s: &Installed,
    readers: &[(Arc<Member>, i64)],
    recent: &mut Recent,
) -> Result<()> {
    let since = s.since;
    let lockdown = app.lockdown.clone();
    let periods = tokio::task::spawn_blocking(move || lockdown.review_periods(since))
        .await
        .map_err(store::disk)?
        .map_err(store::disk)?;
    let mut folders = BTreeSet::new();
    let mut seen = BTreeSet::new();
    for (member, floor) in readers {
        let r = &member.record;
        if r.cwd.is_empty() || !folders.insert(r.cwd.clone()) {
            continue;
        }
        let start = since.max(*floor);
        for branch in ["HEAD", "refs/remotes/origin/main"] {
            let mut git = crate::child::asynchronous("git");
            git.current_dir(&r.cwd)
                .kill_on_drop(true)
                .env("GIT_TERMINAL_PROMPT", "0")
                .args([
                    "--no-pager",
                    "log",
                    "--no-show-signature",
                    "--format=%H%x09%ct%x09%s",
                ])
                .arg(format!("--since-as-filter=@{}", start.div_euclid(1000)))
                .arg(branch)
                .arg("--");
            let Ok(Ok(output)) = tokio::time::timeout(
                Duration::from_secs(clarp_dashboards::COMMAND_TIMEOUT_SECS),
                git.output(),
            )
            .await
            else {
                continue;
            };
            if !output.status.success() {
                continue;
            }
            for line in String::from_utf8_lossy(&output.stdout).lines() {
                let mut fields = line.splitn(3, '\t');
                let (Some(sha), Some(seconds), Some(subject)) =
                    (fields.next(), fields.next(), fields.next())
                else {
                    continue;
                };
                let Some(at) = seconds
                    .parse::<i64>()
                    .ok()
                    .and_then(|t| t.checked_mul(1000))
                else {
                    continue;
                };
                if at < start
                    || s.memory.reached.is_some_and(|until| at > until)
                    || periods.iter().any(|w| w.blocks(&r.session, at))
                    || !seen.insert(sha.to_owned())
                {
                    continue;
                }
                let key = format!("git-{sha}");
                if s.memory.git.contains_key(&key) {
                    continue;
                }
                let end = subject
                    .char_indices()
                    .nth(280)
                    .map_or(subject.len(), |(at, _)| at);
                recent.add(json!({"reference":key,"at_ms":at,"subject":&subject[..end],"chat":r.session,"branch":branch,"shortened":end<subject.len()}),
                    Source {
                        agent: r.agent_id.clone(),
                        conversation: r.conversation_id.clone(),
                        message: key.clone(),
                        human: false,
                        excerpt: String::new(),
                    },
                    None,0,
                );
            }
        }
    }
    Ok(())
}

pub(super) struct Window {
    pub messages: Vec<Value>,
    pub commits: Vec<Value>,
}

// A disappearing or archived agent is not a privacy transition. Check all
// remaining ancestors for an existing briefing, require the chain for a read.
fn scope(app: &App, m: &Member, s: &Installed, reading: bool) -> Option<i64> {
    let directory = app.fleet.directory();
    let mut next = Some(m.record.agent_id.as_str());
    let mut seen = BTreeSet::new();
    let mut from = 0;
    while let Some(id) = next {
        if !seen.insert(id) {
            return None;
        }
        let Some(current) = directory.member_by_id(id) else {
            return (!reading).then_some(from);
        };
        let r = &current.record;
        if !retained(current, &s.options)
            || app
                .lockdown
                .blocked_for_session(app.clock.now_ms(), &r.session)
                .is_some()
        {
            return None;
        }
        next = r.parent_agent_id.as_deref();
        if reading
            && (r.is_janitor
                || r.is_oracle_internal
                || r.archived_at_ms.is_some_and(|at| at < s.since)
                || current.agent.view().status.moved.is_some()
                || (next.is_none() && r.is_helper_chat()))
        {
            return None;
        }
        let boundary = r
            .plugin_read_from_ms
            .unwrap_or_default()
            .max(s.memory.reopened.get(id).copied().unwrap_or_default())
            .max(
                s.memory
                    .read_after
                    .get(&r.conversation_id)
                    .map_or(0, |(_, at)| *at),
            );
        // A parent's revision has no meaning in its helper's journal.
        // A same-millisecond event cannot prove it came after the change.
        from = from.max(boundary.saturating_add(i64::from(id != m.record.agent_id)));
    }
    Some(from)
}

pub(super) fn visible(app: &App, m: &Member, s: &Installed, key: &str) -> bool {
    scope(app, m, s, false)
        .is_some_and(|floor| s.memory.times.get(key).copied().unwrap_or_default() >= floor)
}

fn members(app: &App, s: &Installed, background: bool) -> Vec<(Arc<Member>, i64)> {
    app.fleet
        .directory()
        .members
        .iter()
        .filter(|m| background || eligible(app, m, &s.options))
        .filter_map(|m| scope(app, m, s, true).map(|from| (m.clone(), from)))
        .collect()
}

// Keep one chronological part in memory. The deferred positions are
// saved with a private draft, never with a partly drawn page.
const INPUT: usize = 165_000;
struct Evidence {
    value: Value,
    source: Source,
    bytes: usize,
    characters: usize,
    revision: Option<u64>,
}
#[derive(Default)]
struct Recent {
    rows: BTreeMap<(i64, u64, String), Evidence>,
    size: usize,
    deferred: BTreeMap<String, u64>,
    omitted: bool,
}
impl Recent {
    fn add(&mut self, value: Value, source: Source, revision: Option<u64>, characters: usize) {
        let key = (
            value["at_ms"].as_i64().unwrap_or_default(),
            revision.unwrap_or_default(),
            value["reference"].as_str().unwrap_or_default().to_string(),
        );
        let bytes = value.to_string().len() + 1;
        if let Some(old) = self.rows.insert(
            key,
            Evidence {
                value,
                source,
                bytes,
                characters,
                revision,
            },
        ) {
            self.size -= old.bytes;
        }
        self.size += bytes;
        while self.size > INPUT {
            let Some((_, removed)) = self.rows.pop_last() else {
                break;
            };
            self.size -= removed.bytes;
            self.omitted = true;
            if let Some(rev) = removed.revision {
                self.deferred
                    .entry(removed.source.conversation)
                    .and_modify(|n| *n = (*n).min(rev))
                    .or_insert(rev);
            }
        }
    }
    fn finish(self, s: &mut Installed) -> Window {
        s.memory.more = self.omitted;
        for (chat, rev) in &self.deferred {
            if let Some(cursor) = s.memory.cursors.get_mut(chat) {
                *cursor = (*cursor).min(rev.saturating_sub(1));
            }
        }
        let mut window = Window {
            messages: Vec::new(),
            commits: Vec::new(),
        };
        for ((at, _, key), row) in self.rows {
            if let Some(rev) = row.revision
                && self
                    .deferred
                    .get(&row.source.conversation)
                    .is_some_and(|first| rev >= *first)
            {
                continue;
            }
            s.memory.review.characters += row.characters;
            s.memory.batch_end = s.memory.batch_end.max(Some(at));
            s.memory.shortened |= row.value["shortened"] == true;
            s.memory.times.insert(key.clone(), at);
            s.memory.sources.insert(key.clone(), row.source);
            if row.revision.is_none() {
                s.memory.git.insert(key, at);
                window.commits.push(row.value);
            } else {
                window.messages.push(row.value);
            }
        }
        window
    }
}

fn prepare(app: &App, s: &mut Installed, now: i64) -> bool {
    let resume = s.draft.is_some();
    if let Some(draft) = s.draft.take() {
        s.memory = draft;
    }
    let incremental = (resume
        || s.memory
            .built_ms
            .is_some_and(|at| now.saturating_sub(at) < 86_400_000))
        && !s.memory.rebuild
        && allowed(app, s);
    let memory = &mut s.memory;
    memory.rebuild = false;
    if !incremental || !resume {
        memory.review = dashboard::Review {
            tokens: Some(0),
            ..Default::default()
        };
    }
    if !incremental {
        memory.cursors.clear();
        memory.pieces.clear();
        memory.notebook.clear();
        memory.sources.clear();
        memory.times.clear();
        memory.git.clear();
        memory.heads = None;
        memory.skipped_through = None;
        memory.built_ms = Some(now);
        memory.unreviewed = None;
        memory.reached = Some(now);
        memory.shortened = false;
        return false;
    }
    let directory = app.fleet.directory();
    memory.git.retain(|_, at| *at >= s.since);
    memory.skipped_through = memory.skipped_through.filter(|at| *at >= s.since);
    if !resume {
        memory.shortened = false;
    }
    memory.sources.retain(|key, source| {
        memory.times.get(key).is_some_and(|at| *at >= s.since)
            && directory.member_by_id(&source.agent).is_some()
    });
    memory
        .times
        .retain(|key, _| memory.sources.contains_key(key));
    if let Ok(mut items) = serde_json::from_str::<Vec<Value>>(&memory.notebook) {
        items.retain(|item| {
            item["reference"].as_str().is_some_and(|key| {
                memory
                    .sources
                    .get(key)
                    .is_some_and(|v| !v.message.is_empty())
            })
        });
        memory.notebook = Value::Array(items).to_string();
    }
    true
}

fn words<'a>(
    row: &'a clarp_actor::conversation::Versioned,
    m: &Member,
    background: bool,
) -> Option<(&'a str, &'static str)> {
    use clarp_kernel::turn::Origin;
    if let Some(sender) = &row.coordination
        && (!background || Some(sender) != m.record.parent_agent_id.as_ref())
    {
        return None;
    }
    if background
        && let Origin::Agent { agent_id } = row.dashboard_origin.as_ref()?
        && Some(agent_id) != m.record.parent_agent_id.as_ref()
    {
        return None;
    }
    match &row.entry {
        Entry::Message(v) if v.origin.is_users_words() && v.sender.is_none() && !v.unminted => {
            Some((&v.text, "user"))
        }
        Entry::Message(v) if background => Some((&v.text, "task")),
        Entry::Reply(v) if background || v.origin.is_user_send() => Some((&v.text, "agent")),
        _ => None,
    }
}

pub(super) async fn review(app: &App, s: &mut Installed, b: &Bundle) -> Result<()> {
    let page = b.package.dashboards.first().ok_or_else(missing)?;
    if !app
        .config
        .modules
        .is_enabled(crate::modules::Module::Dashboards)
    {
        return Err(bad("Dashboards are off. No dashboard review was started."));
    }
    let now = app.clock.now_ms();
    if app.lockdown.is_active(now) {
        return Err(bad("Dashboard paused during Lockdown"));
    }
    s.since = now.saturating_sub(i64::from(page.history_hours) * 3_600_000);
    let incremental = prepare(app, s, now);
    let mut recent = Recent::default();
    let background = b.package.access.background();
    let which = if background {
        Which::Dashboard
    } else {
        Which::Review
    };
    let mut readers = members(app, s, background);
    // Freeze the endpoint once per build. Activity during inference belongs
    // to the next refresh, even when this review takes several parts.
    if let Some(heads) = &s.memory.heads {
        readers.retain(|(m, _)| heads.contains_key(&m.record.conversation_id));
    } else {
        // A due refresh can start before the roster finishes opening.
        // A cold archive also has a placeholder row until first read.
        let mut heads = BTreeMap::new();
        for (m, _) in &readers {
            m.agent.row_is_its_own().await;
            let mut head = m.agent.view().status.head_revision;
            if head == 0 && m.record.archived_at_ms.is_some() {
                head = m
                    .agent
                    .tail(1, which)
                    .await
                    .map_err(store::disk)?
                    .head_revision;
            }
            heads.insert(m.record.conversation_id.clone(), head);
        }
        s.memory.heads = Some(heads);
        s.memory.reached = Some(now);
    }
    // Keep the exact starting point if this batch needs a second attempt.
    s.draft = Some(s.memory.clone());
    if page.git_commits {
        commits(app, s, &readers, &mut recent).await?;
    }
    let lockdown = app.lockdown.clone();
    let start = s.since;
    let periods = tokio::task::spawn_blocking(move || lockdown.review_periods(start))
        .await
        .map_err(store::disk)?
        .map_err(store::disk)?;
    for (member, from) in readers {
        let r = &member.record;
        let mut floor = s
            .memory
            .read_after
            .get(&r.conversation_id)
            .map_or(0, |(rev, _)| *rev);
        if let Some((id, position)) = &r.plugin_read_after
            && *id == r.conversation_id
        {
            floor = floor.max(*position);
        }
        let since = start.max(from);
        let hidden = |(rev, at): (u64, i64)| {
            rev <= floor || at < since || periods.iter().any(|w| w.blocks(&r.session, at))
        };
        let cursor = s
            .memory
            .cursors
            .get(&r.conversation_id)
            .copied()
            .unwrap_or_default()
            .max(floor);
        let head = s
            .memory
            .heads
            .as_ref()
            .and_then(|h| h.get(&r.conversation_id))
            .copied()
            .ok_or_else(conflict)?;
        if head <= cursor {
            continue;
        }
        let forward = incremental && cursor > 0;
        let mut slice = if forward {
            member.agent.after(cursor, 256, which).await
        } else {
            member.agent.tail(256, which).await
        }
        .map_err(store::disk)?;
        let mut position = cursor;
        loop {
            for row in &slice.entries {
                if row.revision <= cursor || row.revision > head {
                    continue;
                }
                if row.live {
                    // The persisted reply enters at a later revision.
                    continue;
                }
                if row.prompt.is_none_or(hidden)
                    || row.joined_prompts.iter().copied().any(hidden)
                    || hidden((row.revision, row.ts_ms))
                {
                    continue;
                }
                let Some((text, role)) =
                    words(row, &member, background).filter(|(t, _)| !t.is_empty())
                else {
                    continue;
                };
                let message = row.entry.id().to_owned();
                let key = reference(&r.conversation_id, &message);
                let limit = if role == "user" { 360 } else { 280 };
                let end = text
                    .char_indices()
                    .nth(limit)
                    .map_or(text.len(), |(at, _)| at);
                recent.add(
                    json!({"reference":key,"at_ms":row.ts_ms,"chat":r.session,"role":role,
                    "text":&text[..end],"shortened":end<text.len()}),
                    Source {
                        agent: r.agent_id.clone(),
                        conversation: r.conversation_id.clone(),
                        message,
                        human: role == "user",
                        excerpt: String::new(),
                    },
                    Some(row.revision),
                    text.chars().count(),
                );
            }
            if !slice.has_more {
                break;
            }
            if forward {
                if slice.latest_revision >= head || recent.deferred.contains_key(&r.conversation_id)
                {
                    break;
                }
                if slice.latest_revision <= position {
                    return Err(conflict());
                }
                position = slice.latest_revision;
                slice = member
                    .agent
                    .after(position, 256, which)
                    .await
                    .map_err(store::disk)?;
            } else {
                let Some(first) = slice.entries.first() else {
                    break;
                };
                if first.ts_ms < since || first.revision <= floor {
                    break;
                }
                let Some(older) = member
                    .agent
                    .before(first.entry.id().to_owned(), 256, which)
                    .await
                    .map_err(store::disk)?
                else {
                    break;
                };
                slice = older;
            }
        }
        s.memory.cursors.insert(r.conversation_id.clone(), head);
    }
    let window = recent.finish(s);
    review_once(app, s, b, Some(window)).await
}

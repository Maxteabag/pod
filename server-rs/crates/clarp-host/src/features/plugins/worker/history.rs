//! Rolling input for owner dashboards. Each interval starts with a fresh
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

async fn commits(app: &App, s: &mut Installed) -> Result<Vec<Value>> {
    let since = s.since;
    let lockdown = app.lockdown.clone();
    let periods = tokio::task::spawn_blocking(move || lockdown.review_periods(since))
        .await
        .map_err(store::disk)?
        .map_err(store::disk)?;
    let mut folders = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut result = Vec::new();
    for member in members(app, s) {
        let r = &member.record;
        if r.cwd.is_empty() || !folders.insert(r.cwd.clone()) {
            continue;
        }
        let start = since.max(r.plugin_read_from_ms.unwrap_or_default()).max(
            s.memory
                .read_after
                .get(&r.conversation_id)
                .map_or(0, |(_, at)| *at),
        );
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
                    || periods.iter().any(|w| w.blocks(&r.session, at))
                    || !seen.insert(sha.to_owned())
                {
                    continue;
                }
                let key = format!("git-{sha}");
                s.memory.times.insert(key.clone(), at);
                s.memory.sources.insert(
                    key.clone(),
                    Source {
                        agent: r.agent_id.clone(),
                        conversation: r.conversation_id.clone(),
                        message: key.clone(),
                        human: false,
                        excerpt: String::new(),
                    },
                );
                result.push(json!({"reference":key,"at_ms":at,"subject":subject,"chat":r.session,"branch":branch}));
            }
        }
    }
    Ok(result)
}

pub(super) struct Window {
    pub messages: Vec<Value>,
    pub commits: Vec<Value>,
}

// A helper only contributes if its own scope and its whole parent chain allow it.
pub(super) fn permitted(app: &App, m: &Member, options: &BTreeMap<String, Value>) -> bool {
    let directory = app.fleet.directory();
    let mut next = Some(m.record.agent_id.as_str());
    let mut seen = BTreeSet::new();
    while let Some(id) = next {
        if !seen.insert(id) {
            return false;
        }
        let Some(current) = directory.member_by_id(id) else {
            return false;
        };
        let r = &current.record;
        if !retained(current, options)
            || r.is_janitor
            || r.is_oracle_internal
            || r.archived_at_ms.is_some()
            || current.agent.view().status.moved.is_some()
        {
            return false;
        }
        next = r.parent_agent_id.as_deref();
        if next.is_none() && r.is_helper_chat() {
            return false;
        }
    }
    true
}

fn members(app: &App, s: &Installed) -> Vec<Arc<Member>> {
    app.fleet
        .directory()
        .members
        .iter()
        .filter(|m| permitted(app, m, &s.options))
        .cloned()
        .collect()
}

// One bounded input per refresh, matching the prior briefing's byte budget.
// Keep the newest evidence across all sessions, including commits.
const INPUT: usize = 165_000;
const MESSAGE: usize = 4096;
#[derive(Default)]
struct Recent {
    rows: BTreeMap<(i64, String), (Value, Source, usize)>,
    size: usize,
    shortened: bool,
}
impl Recent {
    fn add(&mut self, value: Value, source: Source) {
        let key = (
            value["at_ms"].as_i64().unwrap_or_default(),
            value["reference"].as_str().unwrap_or_default().to_string(),
        );
        let bytes = value.to_string().len() + 1;
        if let Some((_, _, before)) = self.rows.insert(key, (value, source, bytes)) {
            self.size -= before;
        }
        self.size += bytes;
        while self.size > INPUT {
            let Some((_, (_, _, removed))) = self.rows.pop_first() else {
                break;
            };
            self.size -= removed;
            self.shortened = true;
        }
    }
    fn finish(self, s: &mut Installed) -> Window {
        s.memory.shortened = self.shortened;
        let mut window = Window {
            messages: Vec::new(),
            commits: Vec::new(),
        };
        for ((at, key), (value, source, _)) in self.rows.into_iter().rev() {
            s.memory.times.insert(key.clone(), at);
            s.memory.sources.insert(key, source);
            if value.get("subject").is_some() {
                window.commits.push(value)
            } else {
                window.messages.push(value)
            }
        }
        window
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
    if app.lockdown.is_active(app.clock.now_ms()) {
        return Err(bad("Dashboard paused during Lockdown"));
    }
    let now = app.clock.now_ms();
    s.since = now.saturating_sub(i64::from(page.history_hours) * 3_600_000);
    s.memory.cursors.clear();
    s.memory.pieces.clear();
    s.memory.notebook.clear();
    s.memory.sources.clear();
    s.memory.times.clear();
    let mut recent = Recent::default();
    if page.git_commits {
        for commit in commits(app, s).await? {
            if let Some(source) = s
                .memory
                .sources
                .remove(commit["reference"].as_str().unwrap_or_default())
            {
                recent.add(commit, source);
            }
        }
        s.memory.times.clear();
    }
    let lockdown = app.lockdown.clone();
    let start = s.since;
    let periods = tokio::task::spawn_blocking(move || lockdown.review_periods(start))
        .await
        .map_err(store::disk)?
        .map_err(store::disk)?;
    for member in members(app, s) {
        let r = &member.record;
        let (mut floor, from) = s
            .memory
            .read_after
            .get(&r.conversation_id)
            .copied()
            .unwrap_or_default();
        if let Some((id, position)) = &r.plugin_read_after
            && *id == r.conversation_id
        {
            floor = floor.max(*position);
        }
        let since = start
            .max(from)
            .max(r.plugin_read_from_ms.unwrap_or_default());
        let hidden = |(rev, at): (u64, i64)| {
            rev <= floor || at < since || periods.iter().any(|w| w.blocks(&r.session, at))
        };
        let mut slice = member
            .agent
            .tail(256, Which::Dashboard)
            .await
            .map_err(store::disk)?;
        loop {
            for row in slice.entries.iter().rev() {
                if row.live
                    || row.prompt.is_none_or(hidden)
                    || row.joined_prompts.iter().copied().any(hidden)
                    || hidden((row.revision, row.ts_ms))
                {
                    continue;
                }
                if let Some(sender) = &row.coordination
                    && Some(sender) != r.parent_agent_id.as_ref()
                {
                    continue;
                }
                let (text, role) = match &row.entry {
                    Entry::Message(m) if m.origin.is_users_words() && m.sender.is_none() => {
                        (&m.text, "user")
                    }
                    Entry::Message(m)
                        if !m.origin.automation_kind().is_empty() || r.is_helper_chat() =>
                    {
                        (&m.text, "task")
                    }
                    Entry::Reply(reply) => (&reply.text, "agent"),
                    _ => continue,
                };
                if text.is_empty() {
                    continue;
                }
                let message = row.entry.id().to_owned();
                let key = reference(&r.conversation_id, &message);
                let end = text.floor_char_boundary(text.len().min(MESSAGE));
                recent.shortened |= end < text.len();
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
                );
            }
            let Some(first) = slice.entries.first().filter(|_| slice.has_more) else {
                break;
            };
            if first.ts_ms < since {
                break;
            }
            if recent.shortened
                && recent
                    .rows
                    .first_key_value()
                    .is_some_and(|((at, _), _)| *at > first.ts_ms)
                && recent.size > INPUT - MESSAGE
            {
                recent.shortened = true;
                break;
            }
            let Some(older) = member
                .agent
                .before(first.entry.id().to_owned(), 256, Which::Dashboard)
                .await
                .map_err(store::disk)?
            else {
                break;
            };
            slice = older;
        }
        s.memory.cursors.insert(
            r.conversation_id.clone(),
            member.agent.view().status.head_revision,
        );
    }
    let window = recent.finish(s);
    review_once(app, s, b, Some(window)).await
}

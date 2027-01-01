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
    for member in chats(app, &s.options) {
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
            .arg(format!("--since-as-filter=@{}", start.div_euclid(1000)));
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
            result.push(json!({"reference":key,"at_ms":at,"subject":subject,"chat":r.session}));
        }
    }
    Ok(result)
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
    // Find the start of the time window without scanning years of history.
    for member in chats(app, &s.options) {
        let mut slice = member
            .agent
            .tail(256, Which::Review)
            .await
            .map_err(store::disk)?;
        loop {
            if slice.entries.iter().any(|row| row.ts_ms < s.since) {
                break;
            }
            let Some(first) = slice.entries.first().filter(|_| slice.has_more) else {
                break;
            };
            let Some(older) = member
                .agent
                .before(first.entry.id().to_owned(), 256, Which::Review)
                .await
                .map_err(store::disk)?
            else {
                break;
            };
            slice = older;
        }
        if let Some(mark) = slice
            .entries
            .iter()
            .filter(|row| row.ts_ms < s.since && matches!(row.entry, Entry::Message(_)))
            .filter_map(|row| row.prompt.map(|(pos, _)| pos))
            .max()
        {
            s.memory
                .cursors
                .insert(member.record.conversation_id.clone(), mark);
        }
    }
    let mut commits = if page.git_commits {
        commits(app, s).await?
    } else {
        Vec::new()
    };
    loop {
        s.memory.more = false;
        let mut batch = Vec::new();
        let mut size = 0;
        while let Some(commit) = commits.pop() {
            size += commit.to_string().len();
            batch.push(commit);
            if size >= 64 * 1024 {
                break;
            }
        }
        review_once(app, s, b, batch).await?;
        if !s.memory.more && commits.is_empty() {
            break;
        }
    }
    Ok(())
}

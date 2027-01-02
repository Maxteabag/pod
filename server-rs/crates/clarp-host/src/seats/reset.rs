//! The Hotseat switcher's banked-reset lane: when no account of a tool has room, the owner's
//! reset tool is asked to spend one banked reset, under the owner's rule
//! ([`clarp_kernel::banked_reset`]): every account out, and the soonest natural reset among
//! them more than 48 hours away. The Python Host's lane (`janitor_reset.py`), rebuilt.
//!
//! The tool is the owner's (`[agents] claude_reset_command`, `codex_reset_command` in this
//! Host's config, an argv list; empty is off). It is started with one JSON request on stdin
//! and nothing of the Host's own environment but its home, path, locale and XDG directories,
//! and has [`banked_reset::TIMEOUT_SECONDS`]. A verified redemption switches to the refilled
//! account the way the switcher does, and the owner and the sessions of `[agents] reset_tell`
//! are told. Unknown outcomes are recorded in the log and in the janitor summary.

use super::*;
mod command;
use clarp_kernel::banked_reset::{self, Attempt, Ledger, Receipt};
use sha2::{Digest, Sha256};
use std::sync::{Mutex as StdMutex, PoisonError};
use tokio::io::AsyncWriteExt as _;

/// The sender the Host names for what it tells the sessions of `[agents] reset_tell`.
const SENDER: &str = "hotseat-reset";
/// What of the Host's environment the reset tool is given (the Python Host's set).
const KEEPS: &[&str] = &[
    "HOME",
    "PATH",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
    "XDG_RUNTIME_DIR",
];

/// The tools whose reset runs now: one at a time each.
static RUNNING: StdMutex<Vec<String>> = StdMutex::new(Vec::new());

/// The owner's reset settings of a tool, as this Host's config has them: the command (empty
/// is off) and the optional cap per 24 hours (`None`: uncapped by default; `Some(0)`: off).
pub(crate) fn settings(tool: &str, file: &toml::Table) -> (Vec<String>, Option<u32>) {
    let agents = file.get("agents").and_then(toml::Value::as_table);
    let field = if tool == "codex" {
        "codex_reset_command"
    } else {
        "claude_reset_command"
    };
    let command: Vec<String> = agents
        .and_then(|agents| agents.get(field))
        .and_then(toml::Value::as_array)
        .map(|words| {
            words
                .iter()
                .filter_map(|word| word.as_str().map(str::to_string))
                .collect()
        })
        .filter(|words: &Vec<String>| {
            !words.is_empty() && words.len() <= 12 && words.iter().all(|w| !w.is_empty())
        })
        .unwrap_or_default();
    let cap = if tool == "codex" {
        agents
            .and_then(|settings| settings.get("codex_reset_max_per_day"))
            .map(|v| daily_limit(v).unwrap_or(0))
    } else {
        None
    };
    (command, cap)
}

fn daily_limit(value: &toml::Value) -> Option<u32> {
    u32::try_from(value.as_integer()?).ok()
}

fn invalid_limit_line(text: &str) -> Option<usize> {
    #[derive(Deserialize)]
    struct File {
        agents: Agents,
    }
    #[derive(Deserialize)]
    struct Agents {
        codex_reset_max_per_day: toml::Spanned<toml::Value>,
    }
    let limit = toml::from_str::<File>(text)
        .ok()?
        .agents
        .codex_reset_max_per_day;
    daily_limit(limit.get_ref())
        .is_none()
        .then(|| text[..limit.span().start].lines().count())
}

pub(super) fn check_settings() {
    if let Some(path) = crate::config::host_config_file()
        && let Ok(text) = std::fs::read_to_string(&path)
        && let Some(line) = invalid_limit_line(&text)
    {
        eprintln!(
            "clarp-host: {} line {line}: agents.codex_reset_max_per_day must be a nonnegative whole number. Automatic Codex resets are off.",
            path.display()
        );
    }
}

/// The sessions told of a spent reset and of a reset that needs someone, beside the owner's
/// push (`[agents] reset_tell`, a list of session names; empty or absent: the push only).
pub(crate) fn told_sessions(file: &toml::Table) -> Vec<String> {
    file.get("agents")
        .and_then(toml::Value::as_table)
        .and_then(|agents| agents.get("reset_tell"))
        .and_then(toml::Value::as_array)
        .map(|names| {
            names
                .iter()
                .filter_map(toml::Value::as_str)
                .map(str::trim)
                .filter(|name| clarp_kernel::native_session_name(name))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// The owner's settings, from the folder `--config` named. A Host named none has no reset
/// command: one started by hand for a test never spends a banked reset of the owner's real
/// accounts (issue 780).
fn host_file() -> toml::Table {
    crate::config::host_config_file()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| text.parse::<toml::Table>().ok())
        .unwrap_or_default()
}

struct Claim(String);

impl Claim {
    fn take(tool: &str) -> Option<Self> {
        let mut running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
        if running.iter().any(|t| t == tool) {
            return None;
        }
        running.push(tool.to_string());
        Some(Self(tool.to_string()))
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        RUNNING
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|t| *t != self.0);
    }
}

impl Kept {
    // By the end of a week every quota window that the unreadable
    // ledger could have covered has turned over. Never restart the clock.
    pub(super) fn update_reset_pause(&mut self, now: i64) -> Option<&'static str> {
        if !self.reset_ledger_unreadable {
            return None;
        }
        match self.reset_pause_until_ms {
            None => {
                self.reset_pause_until_ms = Some(now.saturating_add(7 * 24 * 60 * 60 * 1000));
                Some(
                    "the unreadable ledger was set aside. Automatic resets are off for seven days. Account switching remains available.",
                )
            }
            Some(until) if now >= until => {
                self.reset_pause_until_ms = None;
                self.reset_ledger_unreadable = false;
                Some(
                    "seven days have passed since the damaged ledger was set aside. Automatic resets may run again.",
                )
            }
            Some(_) => None,
        }
    }
}

async fn ledger(app: &App, tool: &str) -> Option<Ledger> {
    let mut state = app.seats.state.lock().await;
    let kept = state.kept(app).await?;
    if kept.reset_ledger_unreadable {
        return None;
    }
    switching::refills(app, tool, kept);
    Some(kept.resets.get(tool).cloned().unwrap_or_default())
}

/// The desk lock covers both the write and the cached copy. A failed
/// admission never starts a process. A lost final write leaves the original
/// obligation in the store, so a restart can only ask a read-only question.
async fn keep(app: &App, tool: &str, ledger: Ledger) -> bool {
    let mut state = app.seats.state.lock().await;
    let Some(kept) = state.kept(app).await else {
        return false;
    };
    let previous = kept.resets.insert(tool.to_owned(), ledger);
    let result = match serde_json::to_vec(kept) {
        Ok(bytes) => app
            .fleet
            .keep(KIND, KEPT.into(), Some(bytes))
            .await
            .map_err(|why| why.0),
        Err(why) => Err(why.to_string()),
    };
    if let Err(why) = result {
        app.fleet.unkept(KIND, &why);
        // A refused intent must not leak into a later unrelated desk write.
        // After launch a lost receipt instead means we must hold the lane.
        kept.resets
            .insert(tool.to_owned(), previous.unwrap_or_default());
        return false;
    }
    switching::refills(app, tool, kept);
    true
}

fn command_id(command: &[String]) -> [u8; 32] {
    let mut hash = Sha256::new();
    for arg in command {
        hash.update(arg.as_bytes());
        hash.update([0]);
    }
    hash.finalize().into()
}

fn unknown(tool: &str, name: &str, until: i64) -> String {
    let when = jiff::Timestamp::from_millisecond(until)
        .map(|at| at.strftime("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_else(|_| "the natural reset".to_owned());
    format!(
        "Pod could not find out whether the {tool} reset was used and will not use another for {name} until {when}."
    )
}

pub(super) async fn warning(app: &App, tool: &str) -> Option<String> {
    let now = app.clock.now_ms();
    let ledger = ledger(app, tool).await?;
    let held: Vec<_> = ledger
        .holds
        .iter()
        .filter(|(_, h)| h.unknown && h.until > now)
        .collect();
    let (name, hold) = held.iter().max_by_key(|(_, h)| h.until)?;
    let mut label =
        clarp_kernel::python::first(name, clarp_kernel::janitors::adaptive::SUMMARY_MOST / 3)
            .to_owned();
    if label.len() != name.len() {
        label.push('…');
    }
    if held.len() > 1 {
        label.push_str(&format!(" and {} more", held.len() - 1));
    }
    Some(unknown(tool, &label, hold.until))
}

// Reconsider quota normally after a late confirmation. The original target
// may no longer be the right account, or the owner may have paused switching.
async fn reread(app: &App, janitor: &str, tool: &str) {
    let lane = format!("account-switch/{janitor}/{tool}");
    let _ = app
        .janitors
        .with(app, |book, _, _| {
            if let Some(progress) = book.progress.get_mut(&lane) {
                progress.next_run_at = None;
            }
        })
        .await;
    app.seats.wake();
}

/// A reset can outlive its completed janitor check. Ask about the original
/// attempt even if the next ordinary quota reading isn't due or fails.
pub(super) async fn recover(app: &App, janitor: &str, tool: &str) {
    let Some(claim) = Claim::take(tool) else {
        return;
    };
    let Some(ledger) = ledger(app, tool).await else {
        return;
    };
    let Some(attempt) = ledger.to_check(app.clock.now_ms()).cloned() else {
        return;
    };
    let (command, _) = settings(tool, &host_file());
    if command.is_empty() {
        return;
    }
    let (app, janitor, tool) = (app.clone(), janitor.to_owned(), tool.to_owned());
    tokio::spawn(async move {
        let _claim = claim;
        let modern = command::modern(&command).await;
        // The old Codex command can consume a grant even on reconcile_only.
        let safe = command_id(&command) == attempt.command_id
            && (modern || (tool == "claude" && attempt.account.is_none()));
        let answer = if safe {
            command::run(&command, &attempt, true).await
        } else {
            None
        };
        let receipt = answer.unwrap_or_default();
        if !settle(&app, &tool, &attempt, &receipt, true).await {
            return;
        }
        if receipt.verified {
            eprintln!("clarp-host: the provider confirmed the interrupted {tool} banked reset");
            reread(&app, &janitor, &tool).await;
        } else if receipt.status == "not_spent" {
            eprintln!("clarp-host: the provider confirmed no {tool} reset was spent");
            reread(&app, &janitor, &tool).await;
        }
    });
}

async fn settle(
    app: &App,
    tool: &str,
    attempt: &Attempt,
    receipt: &Receipt,
    checking: bool,
) -> bool {
    // The claim excludes another command for this provider. Compare the
    // persisted attempt too, never replacing a newer decision with a copy.
    let Some(mut current) = ledger(app, tool).await else {
        return false;
    };
    let now = app.clock.now_ms();
    let first = current.pending.as_ref() == Some(attempt);
    if first {
        current.settle(receipt, checking, now);
    } else if !checking || !current.looked_again(attempt, receipt, now) {
        return false;
    }
    let messages: Vec<_> = current
        .holds
        .iter()
        .filter(|(_, hold)| hold.unknown && hold.id == attempt.id)
        .map(|(name, hold)| unknown(tool, name, hold.until))
        .collect();
    if !keep(app, tool, current).await {
        eprintln!("clarp-host: failed to save the {tool} banked reset result");
        return false;
    }
    if first {
        for text in messages {
            eprintln!("clarp-host: {text}");
        }
    }
    true
}

/// Only a live turn parked for quota can justify spending. An idle seat,
/// an authentication error and a queued turn stopped by its owner cannot.
fn waiting(app: &App, tool: &str, default_model: &str) -> Vec<String> {
    let dir = app.fleet.directory();
    let mut models = Vec::new();
    for member in dir
        .members
        .iter()
        .filter(|m| m.record.backend == tool && m.record.archived_at_ms.is_none())
    {
        let view = member.agent.view();
        if !view.status.live.as_ref().is_some_and(|live| {
            !live.stopping
                && live.parked.as_ref().is_some_and(|p| {
                    p.wait.is_for_an_account() && p.kind == clarp_kernel::failures::USAGE_LIMIT
                })
        }) {
            continue;
        }
        let model = if member.record.model.is_empty() {
            default_model
        } else {
            &member.record.model
        };
        // Codex grants replenish one account-wide weekly bucket, even if
        // the native client has chosen the turn's model itself.
        if tool == "codex" || !model.is_empty() {
            models.push(model.to_owned());
        }
    }
    models
}

pub(super) struct Check<'a> {
    pub janitor: &'a str,
    pub run: &'a str,
    pub generation: u64,
    pub read_started: i64,
    pub decision: &'a Value,
    pub body: &'a Value,
    pub default_model: &'a str,
}

async fn enabled(app: &App, janitor: &str, generation: u64) -> bool {
    if *app.seats.stopping.borrow() || !app.seats.selected() {
        return false;
    }
    automatic::owner(app)
        .await
        .is_some_and(|(id, current, options)| {
            id == janitor
                && current == generation
                && options["mode"].as_str().unwrap_or("automatic") == "automatic"
        })
}

pub(super) async fn consider(app: &App, tool: &str, check: Check<'_>) {
    let file = host_file();
    let (command, cap) = settings(tool, &file);
    if command.is_empty() {
        return;
    }
    let Some(claim) = Claim::take(tool) else {
        return;
    };
    let Some(mut current) = ledger(app, tool).await else {
        return;
    };
    if current.pending.is_some() {
        return;
    }
    if current.release(tool, check.body, check.read_started)
        && !keep(app, tool, current.clone()).await
    {
        return;
    }
    let now = app.clock.now_ms();
    let legacy = current.legacy_pending();
    let (model, mut windows) = if legacy {
        if !banked_reset::reconcile_due(&current, now) {
            return;
        }
        let Some(windows) = banked_reset::natural_resets(tool, check.body, now) else {
            return;
        };
        (String::new(), windows)
    } else {
        if check.decision["action"] != "exhausted"
            || banked_reset::refused(&current, cap, now).is_some()
        {
            return;
        }
        let Some(candidate) = waiting(app, tool, check.default_model)
            .into_iter()
            .find_map(|model| {
                let times = banked_reset::natural_resets_for(tool, check.body, now, Some(&model))?;
                times
                    .values()
                    .all(|at| *at > now + banked_reset::LEAD_MS)
                    .then_some((model, times))
            })
        else {
            return;
        };
        candidate
    };
    let default_model = check.default_model.to_owned();
    let modern = command::modern(&command).await;
    if !current.holds.is_empty() && !modern {
        eprintln!(
            "clarp-host: older {tool} reset command cannot exclude held accounts. Waiting for their windows to turn over."
        );
        return;
    }
    windows.retain(|alias, _| !current.holds.contains_key(alias));
    if windows.is_empty() || !automatic::current(app, check.run).await {
        return;
    }
    let mut attempt = Attempt {
        id: crate::ids::hex(16),
        started: now,
        no_claim: false,
        command_id: command_id(&command),
        models: if tool == "claude" {
            vec![model.clone()]
        } else {
            Vec::new()
        },
        model: (!model.is_empty()).then(|| model.clone()),
        windows,
        account: None,
    };
    let (app, janitor, tool, generation) = (
        app.clone(),
        check.janitor.to_owned(),
        tool.to_owned(),
        check.generation,
    );
    let told = told_sessions(&file);
    tokio::spawn(async move {
        let _claim = claim;
        if legacy {
            // A pre-upgrade ledger has no proposed account. Reconcile against
            // the saved accounts in this reading and never send a spend.
            attempt.models.clear();
            current.pending = Some(attempt.clone());
            if !keep(&app, &tool, current).await {
                return;
            }
            let reply = if modern || tool == "claude" {
                command::run(&command, &attempt, true).await
            } else {
                None
            };
            let receipt = reply.unwrap_or_default();
            if settle(&app, &tool, &attempt, &receipt, true).await && receipt.verified {
                reread(&app, &janitor, &tool).await;
            }
            return;
        }
        if modern {
            let Some(account) = command::prepare(&command, &attempt).await else {
                current.next_at = app.clock.now_ms() + banked_reset::CHECK_INTERVAL_MS;
                keep(&app, &tool, current).await;
                return;
            };
            attempt.account = Some(account);
        }
        if !enabled(&app, &janitor, generation).await
            || !waiting(&app, &tool, &default_model).contains(&model)
            || settings(&tool, &host_file()) != (command.clone(), cap)
        {
            return;
        }
        attempt.started = app.clock.now_ms();
        if attempt
            .windows
            .values()
            .any(|until| *until <= attempt.started + banked_reset::LEAD_MS)
        {
            return;
        }
        current.begin(attempt.clone());
        if !keep(&app, &tool, current).await {
            eprintln!("clarp-host: could not record {tool} reset intent. Nothing was requested.");
            return;
        }
        let reply = if enabled(&app, &janitor, generation).await
            && waiting(&app, &tool, &default_model).contains(&model)
        {
            command::run(&command, &attempt, false).await
        } else {
            None
        };
        // No child started: there is no provider write to reconcile.
        let receipt = reply.unwrap_or_default();
        if !settle(&app, &tool, &attempt, &receipt, false).await || !receipt.verified {
            return;
        }
        let Some(account) = receipt.account.clone() else {
            return;
        };
        if !enabled(&app, &janitor, generation).await {
            return;
        }
        let now = app.clock.now_ms();
        let natural = attempt.windows;
        // The refilled account takes the turns, the way the switcher moves them.
        let (switch_status, switch_body) = switching::perform(&app, &tool, &account, None).await;
        if switch_status == 200 && switch_body["ok"] == true {
            let text = banked_reset::told(&tool, &receipt, natural.get(&account).copied(), now);
            tell(&app, &janitor, &told, &tool, &text, now).await;
        } else {
            let reason = switch_body["message"]
                .as_str()
                .or_else(|| switch_body["error"].as_str())
                .or_else(|| switch_body["reason"].as_str())
                .unwrap_or("unknown switch failure");
            eprintln!(
                "clarp-host: {tool} banked reset: redeemed {account}, but switching failed (HTTP {switch_status}): {reason}"
            );
            let text = format!(
                "{tool} banked reset redeemed {account}, but switching to it failed (HTTP {switch_status}): {reason}"
            );
            tell(&app, &janitor, &told, &tool, &text, now).await;
        }
    });
}

/// Tells the owner (a push from the Hotseat janitor's chat) and the sessions of
/// `[agents] reset_tell` that are on this Host.
async fn tell(app: &App, janitor: &str, told: &[String], tool: &str, text: &str, now: i64) {
    let id = format!("hotseat-reset-{tool}-{now}");
    let directory = app.fleet.directory();
    if let Some(member) = directory.janitor(janitor) {
        app.pusher.turn_done(crate::pusher::TurnDone {
            order: crate::pusher::observe_order(app.clock.as_ref()),
            badge: false,
            unread: false,
            session: member.record.session.clone(),
            persona: member.record.persona.clone(),
            agent_id: member.record.agent_id.clone(),
            notification_id: id.clone(),
            preview: text.to_string(),
            needs_response: false,
            event: clarp_kernel::notify_events::Event::Account,
            ..crate::pusher::TurnDone::default()
        });
    }
    for session in told
        .iter()
        .filter(|session| directory.named(session).is_some())
    {
        let request = SendRequest {
            session: session.clone(),
            text: text.to_string(),
            client_msg_id: Some(format!("{id}-{session}")),
            force_session: Some(true),
            synthesize_audio: Some(false),
            hands_free: Some(false),
            origin: Some("agent".into()),
            sender: Some(json!(SENDER)),
            ..SendRequest::default()
        };
        let made = crate::coordination::Made {
            internal_sender: Some(SENDER),
            ..crate::coordination::Made::default()
        };
        let _ = crate::edge::send_from(app, request, &made).await;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_are_read_as_the_python_host_reads_them() {
        let file: toml::Table = r#"
[agents]
claude_reset_command = ["/bin/claude-auto-reset", "--broker", "workstation"]
codex_reset_command = ["/bin/codex-auto-reset"]
"#
        .parse()
        .unwrap();
        assert_eq!(
            settings("claude", &file),
            (
                vec![
                    "/bin/claude-auto-reset".into(),
                    "--broker".into(),
                    "workstation".into()
                ],
                None
            )
        );
        assert_eq!(
            settings("codex", &file),
            (vec!["/bin/codex-auto-reset".into()], None)
        );
        let capped: toml::Table =
            "[agents]\ncodex_reset_command = [\"/bin/codex-auto-reset\"]\ncodex_reset_max_per_day = 2\n"
                .parse()
                .unwrap();
        assert_eq!(
            settings("codex", &capped),
            (vec!["/bin/codex-auto-reset".into()], Some(2))
        );
        let off: toml::Table = "[agents]\ncodex_reset_command = []\ncodex_reset_max_per_day = 0\n"
            .parse()
            .unwrap();
        assert_eq!(settings("codex", &off), (vec![], Some(0)));
        assert_eq!(settings("claude", &toml::Table::new()), (vec![], None));
    }

    #[test]
    fn an_invalid_codex_cap_disables_resets_and_names_the_line() {
        for value in ["-1", "1.5", "false", "'invalid'", "4294967296"] {
            let text = format!("# settings\n[agents]\ncodex_reset_max_per_day = {value}\n");
            assert_eq!(invalid_limit_line(&text), Some(3));
            let table = text.parse().unwrap();
            assert_eq!(settings("codex", &table).1, Some(0));
            assert_eq!(settings("claude", &table).1, None);
        }
        assert_eq!(
            invalid_limit_line("[agents]\ncodex_reset_max_per_day = 3"),
            None
        );
        assert_eq!(settings("codex", &toml::Table::new()).1, None);
    }

    #[test]
    fn who_is_told_is_a_setting() {
        let file: toml::Table = "[agents]\nreset_tell = [\"front-desk-1\", \" \", \"other\"]\n"
            .parse()
            .unwrap();
        assert_eq!(told_sessions(&file), ["front-desk-1", "other"]);
        let none: toml::Table = "[agents]\nreset_tell = []\n".parse().unwrap();
        assert!(told_sessions(&none).is_empty());
        assert!(told_sessions(&toml::Table::new()).is_empty());
    }

    #[test]
    fn a_check_while_a_run_of_the_tool_is_under_way_takes_no_claim() {
        // The claim is what consider() takes before it reads the ledger.
        let first = Claim::take("test-tool").unwrap();
        assert!(Claim::take("test-tool").is_none());
        let other = Claim::take("test-other").unwrap();
        drop(first);
        assert!(Claim::take("test-tool").is_some());
        drop(other);
    }

    #[tokio::test]
    async fn the_command_is_given_the_request_and_its_receipt_is_read() {
        let dir = std::env::temp_dir().join(format!("clarp-reset-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("reset");
        let seen = dir.join("request.json");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\ncat > '{}'\necho '{{\"status\":\"redeemed\",\"verified\":true,\"account\":\"b\",\"resets_left\":1}}'\n",
                seen.display()
            ),
        )
        .unwrap();
        let mut permissions = std::fs::metadata(&script).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
        std::fs::set_permissions(&script, permissions).unwrap();
        let command = vec![script.display().to_string()];
        let mut attempt = Attempt {
            id: "id".into(),
            command_id: [0; 32],
            models: vec!["m".into()],
            windows: BTreeMap::from([("b".into(), 1000)]),
            account: None,
            started: 0,
            no_claim: false,
            model: None,
        };
        let got = command::run(&command, &attempt, false).await.unwrap();
        assert!(got.verified && got.account.as_deref() == Some("b"));
        let request: Value =
            serde_json::from_str(&std::fs::read_to_string(&seen).unwrap()).unwrap();
        assert_eq!(request, json!({"models": ["m"]}));
        attempt.models.clear();
        let got = command::run(&command, &attempt, true).await.unwrap();
        let request: Value =
            serde_json::from_str(&std::fs::read_to_string(&seen).unwrap()).unwrap();
        assert_eq!(request, json!({"models": [], "reconcile_only": true}));
        // "redeemed" is no answer to a reconciliation.
        assert!(!got.verified && got.needs_reconcile);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

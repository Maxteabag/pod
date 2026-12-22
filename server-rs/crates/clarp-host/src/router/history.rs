//! Transcript evidence for one model-routed request.

use std::collections::{BTreeMap, HashSet};
use std::env;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use clarp_kernel::router::HISTORY_BUDGET_MS;
use clarp_kernel::router::packet::{History, HistoryMatch, RecallMatch, compact};
use clarp_store_sqlite::search::{Hit, Whole};
use serde::Deserialize;
use tokio::process::Command;
use tokio::time::timeout;

use crate::edge::App;
use crate::fleet::{Directory, Member};

const MOST_HITS: usize = 8;
const SEARCH_PAGE: usize = 32;
/// Default and hard cap for the external `recall` subprocess. Local SQLite search finishes in
/// milliseconds; keeping `recall` tightly bounded prevents a cold Python/PyTorch import from
/// stalling Quick-Chat routing for 25s and exhausting the delegator's demand-run budget.
const RECALL_TIMEOUT_MS: u64 = 2_500;
const STOP_WORDS: &str =
    "about after again also and are been before but can could did does doing for from get had has
    have help here how into just like make more need now one only our out over please said see
    should some take tell than that the their them then there these they think this those
    through too very want was were what when where which who will with would you your alle bare
    ble bli blir blitt bra burde deg dem den dere der det dette ditt skal skulle også eller
    enkle etter ett får fikk flytt fordi for fram fra før gjøre gjort godt gått hadde ham han
    har hele henne her hos hun hva hvem hver hvordan hvis hvor igjen ikke jeg kan kunne litt
    mange med meg mellom mens mer mest min mine mitt mye ned noen nok noe når oss opp over seg
    selv si siden sine som til tok under var vel vil ville vore vært være already another
    because first last takk sier gjerne dine denne";

fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| word.chars().count() >= 3)
        .map(str::to_lowercase)
}

fn keywords(text: &str) -> Vec<String> {
    let stop: HashSet<_> = STOP_WORDS.split_whitespace().collect();
    let mut seen = HashSet::new();
    let mut terms: Vec<_> = words(text)
        .filter(|word| !stop.contains(word.as_str()) && seen.insert(word.clone()))
        .collect();
    // Prefer more specific, longer words when no corpus frequency is available.
    terms.sort_by_cached_key(|term| std::cmp::Reverse(term.chars().count()));
    terms.truncate(8);
    terms
}

fn eligible(member: &Member, only: Option<&[String]>) -> bool {
    let record = &member.record;
    record.archived_at_ms.is_none()
        && !record.is_janitor
        && !record.is_oracle_internal
        && !record.bound()
        && only.is_none_or(|only| only.contains(&record.session))
        && member.agent.view().status.moved.is_none()
}

fn snippet(hit: &Hit) -> String {
    hit.parts.iter().map(|(text, _)| text.as_str()).collect()
}

async fn local(app: &App, text: &str, only: Option<&[String]>) -> Vec<Hit> {
    let terms = keywords(text);
    let agents: Vec<_> = app
        .fleet
        .directory()
        .members
        .iter()
        .filter(|member| eligible(member, only))
        .map(|member| member.record.agent_id.clone())
        .collect();
    if terms.is_empty() || agents.is_empty() {
        return Vec::new();
    }
    let search = |query| {
        app.search
            .search(query, agents.clone(), SEARCH_PAGE, None, Whole::Not)
    };
    let combined = terms[..terms.len().min(3)].join(" ");
    let Ok(found) = search(combined).await else {
        return Vec::new();
    };
    let combined_count = terms.len().min(3);
    let rank = |hit: &Hit, matched: usize, remaining: &[String]| {
        let tokens: Vec<_> = words(&snippet(hit)).collect();
        matched
            + remaining
                .iter()
                .filter(|term| tokens.iter().any(|word| word.starts_with(term.as_str())))
                .count()
    };
    let mut hits: Vec<_> = if !found.hits.is_empty() {
        found
            .hits
            .into_iter()
            .map(|hit| (rank(&hit, combined_count, &terms[combined_count..]), hit))
            .collect()
    } else {
        let mut by_row = BTreeMap::new();
        for term in &terms {
            if let Ok(found) = search(term.clone()).await {
                for hit in found.hits {
                    let entry = by_row
                        .entry((hit.agent_id.clone(), hit.row_id.clone()))
                        .or_insert_with(|| (HashSet::new(), hit));
                    entry.0.insert(term);
                }
            }
        }
        by_row
            .into_values()
            .map(|(matched, hit)| {
                // The index can match accented variants or words outside the displayed snippet.
                let remaining: Vec<_> = terms
                    .iter()
                    .filter(|term| !matched.contains(term))
                    .cloned()
                    .collect();
                (rank(&hit, matched.len(), &remaining), hit)
            })
            .collect()
    };
    hits.sort_by_key(|(score, hit)| std::cmp::Reverse((*score, hit.ts_ms)));
    hits.into_iter().map(|(_, hit)| hit).collect()
}

#[derive(Debug, Deserialize)]
struct RecallHit {
    host: String,
    source: String,
    path: String,
    #[serde(default)]
    ts: Option<String>,
    #[serde(default)]
    project: Option<String>,
    text: String,
}

fn recall_program() -> Option<PathBuf> {
    if env::var("CLARP_DELEGATOR_RECALL")
        .is_ok_and(|value| matches!(value.trim().to_ascii_lowercase().as_str(), "0" | "false"))
    {
        return None;
    }
    if let Some(path) = env::var_os("CLARP_RECALL_BIN").filter(|path| !path.is_empty()) {
        // An explicit relative path is relative to the Host, independent of PATH.
        return std::path::absolute(path).ok();
    }
    let mut dirs: Vec<_> = env::var_os("PATH")
        .iter()
        .flat_map(env::split_paths)
        .collect();
    dirs.extend(env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/bin")));
    for name in ["recall-fast", "recall"] {
        if let Some(path) = dirs.iter().map(|dir| dir.join(name)).find(|path| {
            path.metadata()
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        }) {
            return std::path::absolute(path).ok();
        }
    }
    None
}

fn parse_recall(output: &[u8]) -> Option<Vec<RecallHit>> {
    let output = std::str::from_utf8(output).ok()?.trim();
    let rows = output
        .match_indices('[')
        .find_map(|(at, _)| serde_json::from_str::<Vec<serde_json::Value>>(&output[at..]).ok())?;
    // The CLI can also prepend fact-bank records with a different schema.
    Some(
        rows.into_iter()
            .filter_map(|row| serde_json::from_value(row).ok())
            .collect(),
    )
}

async fn external(program: &Path, text: &str, within: Duration) -> Vec<RecallHit> {
    let mut command = Command::new(program);
    command
        .arg("search")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    if text.starts_with('-') {
        command.args(["--json", "--", text]);
    } else {
        command.args([text, "--json"]);
    }
    match timeout(within, command.output()).await {
        Ok(Ok(output)) if output.status.success() => {
            if let Some(hits) = parse_recall(&output.stdout) {
                return hits;
            }
            eprintln!("clarp-host: delegator recall returned invalid JSON");
        }
        Ok(_) => eprintln!("clarp-host: delegator recall unavailable"),
        Err(_) => eprintln!("clarp-host: delegator recall timed out"),
    }
    Vec::new()
}

/// Match full session IDs on path boundaries, including timestamp-prefixed filenames.
fn identifies(path: &str, id: &str) -> bool {
    !id.is_empty()
        && path.match_indices(id).any(|(at, _)| {
            !path[..at].ends_with(char::is_alphanumeric)
                && !path[at + id.len()..].starts_with(char::is_alphanumeric)
        })
}

#[derive(Default)]
pub(super) struct Evidence {
    local: Vec<Hit>,
    recall: Vec<RecallHit>,
}

impl Evidence {
    pub(super) fn for_directory(&self, directory: &Directory, only: Option<&[String]>) -> History {
        let mut history = History::default();
        let mut per_agent = BTreeMap::new();
        let mut local_seen = HashSet::new();
        for hit in &self.local {
            let Some(member) = directory.by_id(&hit.agent_id).filter(|m| eligible(m, only)) else {
                continue;
            };
            let record = &member.record;
            let count = per_agent.entry(&record.agent_id).or_insert(0);
            let snippet = compact(&snippet(hit), 280);
            if *count >= 2
                || snippet.is_empty()
                || !local_seen.insert((&record.agent_id, snippet.clone()))
            {
                continue;
            }
            *count += 1;
            history.promoted_agent_ids.push(record.agent_id.clone());
            history.history_matches.push(HistoryMatch {
                session: record.session.clone(),
                name: record.persona.clone(),
                role: hit.role.clone(),
                timestamp: hit.ts_ms,
                snippet,
            });
            if history.history_matches.len() == MOST_HITS {
                break;
            }
        }

        // Include ineligible contacts in correlation so their hits cannot appear as unowned.
        let identities: Vec<_> = directory
            .all()
            .map(|member| (member, member.agent.view().status.backend_session.clone()))
            .collect();
        let mut paths = HashSet::new();
        let mut sessions = HashSet::new();
        'hits: for hit in &self.recall {
            let mut owner = None;
            for (member, backend_session) in &identities {
                let record = &member.record;
                let in_bound_home = record.bound()
                    && [&record.codex_home, &record.agy_home]
                        .into_iter()
                        .any(|home| !home.is_empty() && Path::new(&hit.path).starts_with(home));
                if in_bound_home {
                    continue 'hits;
                }
                if identifies(&hit.path, &record.conversation_id)
                    || backend_session
                        .as_deref()
                        .is_some_and(|id| identifies(&hit.path, id))
                {
                    if !eligible(member, only) || owner.is_some() {
                        continue 'hits;
                    }
                    owner = Some(record);
                }
            }
            // A call's transcript evidence must be attributable to one of its participants.
            let snippet = compact(&hit.text, 320);
            if (only.is_some() && owner.is_none())
                || hit.path.is_empty()
                || snippet.is_empty()
                || !paths.insert((&hit.host, &hit.path))
            {
                continue;
            }
            let matched_session = if let Some(record) = owner {
                if !sessions.insert(&record.agent_id) {
                    continue;
                }
                history.promoted_agent_ids.push(record.agent_id.clone());
                Some(record.session.clone())
            } else {
                None
            };
            history.recall_matches.push(RecallMatch {
                host: hit.host.clone(),
                source: hit.source.clone(),
                ts: hit.ts.clone().unwrap_or_default(),
                project: hit.project.clone().unwrap_or_default(),
                matched_session,
                snippet,
            });
            if history.recall_matches.len() == MOST_HITS {
                break;
            }
        }
        history.promoted_agent_ids.sort_unstable();
        history.promoted_agent_ids.dedup();
        history
    }
}

fn recall_timeout() -> Duration {
    let cap = RECALL_TIMEOUT_MS.min(HISTORY_BUDGET_MS);
    let ms = env::var("CLARP_DELEGATOR_RECALL_TIMEOUT_MS")
        .ok()
        .and_then(|ms| ms.parse::<u64>().ok())
        .unwrap_or(cap)
        .min(cap);
    Duration::from_millis(ms)
}

pub(super) async fn collect(app: &App, text: &str, only: Option<&[String]>) -> Evidence {
    let budget = Duration::from_millis(HISTORY_BUDGET_MS);
    let recall = async {
        let Some(program) = recall_program() else {
            return Vec::new();
        };
        external(&program, text, recall_timeout()).await
    };
    let (local, recall) = tokio::join!(timeout(budget, local(app, text, only)), recall);
    Evidence {
        local: local.unwrap_or_default(),
        recall,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keywords_keep_unicode_content_and_drop_repeated_words_and_stopwords() {
        assert_eq!(
            keywords(
                "I want more from iHerb and CREATINE, creatine. Jeg vil ha blåbær på kjøkkenet og ølgjær, ærlig!"
            ),
            [
                "kjøkkenet",
                "creatine",
                "blåbær",
                "ølgjær",
                "iherb",
                "ærlig"
            ]
        );
        assert_eq!(
            keywords("the and will jeg kan på det"),
            Vec::<String>::new()
        );
        assert_eq!(
            keywords("alpha bravo bravo charlie delta echo foxtrot golf hotel india july").len(),
            8
        );
    }

    #[test]
    fn router_recall_parses_transcript_hits_after_preamble_and_facts() -> Result<(), &'static str> {
        let output = br#"[warming index]
[{"fact_text":"different schema"},
 {"host":"studio","source":"codex","path":"/old/session.jsonl","text":"alpha","ts":null}]
"#;
        let hits = parse_recall(output).ok_or("missing transcript hits")?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, "/old/session.jsonl");
        assert_eq!(hits[0].text, "alpha");
        assert!(parse_recall(b"[broken]").is_none());
        assert!(parse_recall(b"notice: []").is_some_and(|hits| hits.is_empty()));
        assert!(identifies(
            "/logs/rollout-2026-10-01-session-123.jsonl",
            "session-123"
        ));
        assert!(identifies("/logs/opencode.db#session-123", "session-123"));
        assert!(!identifies("/logs/session-1234.jsonl", "session-123"));
        assert!(!identifies("/logs/session-123.jsonl", ""));
        Ok(())
    }

    #[tokio::test]
    async fn slow_recall_times_out_fast_without_failing() -> std::io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        use std::time::Instant;

        let dir = std::env::temp_dir().join(format!(
            "clarp-slow-recall-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir)?;
        let script = dir.join("recall");
        std::fs::write(&script, "#!/bin/sh\nsleep 15\necho '[]'\n")?;
        let mut perms = std::fs::metadata(&script)?.permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms)?;

        let cap = recall_timeout();
        assert!(
            cap <= Duration::from_millis(RECALL_TIMEOUT_MS),
            "recall timeout should be capped at <= {RECALL_TIMEOUT_MS}ms, got {cap:?}"
        );

        let started = Instant::now();
        let hits = external(&script, "slow query", cap).await;
        let elapsed = started.elapsed();

        let _ = std::fs::remove_dir_all(&dir);
        assert!(hits.is_empty());
        assert!(
            elapsed <= Duration::from_secs(3),
            "slow recall must time out quickly without stalling delegation, took {elapsed:?}"
        );
        Ok(())
    }
}

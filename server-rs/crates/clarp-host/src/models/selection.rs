//! Proactive checks interpret catalogue.json in preference order, first to
//! last. Account offers establish availability. The catalogue supplies rank.
use clarp_backend::{agy_acp, catalogue};
use serde_json::Value;

use super::{ACP_EFFORTS, LoadedCatalogue, Shelf};

#[derive(Clone, Default)]
pub(crate) struct Offers {
    rows: Vec<Value>,
    order: Vec<String>,
    missing_tool: bool,
}

pub(crate) struct Choice {
    pub model: String,
    pub effort: String,
    pub next: Option<(String, String)>,
    pub reason: Option<&'static str>,
}

pub(super) struct Cached {
    generation: u64,
    login: ([u8; 32], String),
    offers: Offers,
}

// The account can change outside the picker, including while a finding is
// held overnight. Read only digests and keep them in memory.
async fn login() -> Option<([u8; 32], String)> {
    tokio::task::spawn_blocking(|| {
        let home = crate::config::home();
        (
            super::logins(&home),
            super::discovery::agy_cache_digest(&home, ""),
        )
    })
    .await
    .ok()
}

impl Shelf {
    pub(crate) async fn check_accounts(&self) {
        if self
            .checks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
        {
            return;
        }
        self.retain_for(login().await.as_ref());
    }

    fn retain_for(&self, current: Option<&([u8; 32], String)>) {
        self.checks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|_, cached| {
                cached.generation == self.generation() && current == Some(&cached.login)
            });
    }

    pub(crate) async fn offers(&self, app: &crate::edge::App, tool: &str) -> Offers {
        let Ok(_login) = crate::pool::Service::use_login(app, tool).await else {
            return Offers::new(tool, Some(vec![]), None);
        };
        let now = app.clock.now_ms();
        let generation = self.generation();
        let store = self.remote.clone();
        let dir = self.data_dir.clone();
        let remote = tokio::task::spawn_blocking(move || store.cached_sync(&dir, now));
        let before = login().await;
        let rows = self.check_list(tool, now).await;
        let after = login().await;
        self.retain_for(after.as_ref());
        let remote = remote.await.ok().flatten();
        let offers = Offers::new(tool, rows, remote.as_ref());
        if generation != self.generation() || before != after {
            return Offers::new(tool, Some(vec![]), None);
        }
        if !offers.rows.is_empty()
            && let Some(login) = after
        {
            self.checks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(
                    tool.to_owned(),
                    Cached {
                        generation,
                        login,
                        offers: offers.clone(),
                    },
                );
        }
        offers
    }

    /// Held and in-call judgments must not wait on a CLI.
    pub(crate) fn recent_offers(&self, tool: &str) -> Offers {
        self.checks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(tool)
            .filter(|cached| cached.generation == self.generation())
            .map(|cached| cached.offers.clone())
            .unwrap_or_else(|| Offers::new(tool, Some(vec![]), None))
    }
}

impl Offers {
    pub(super) fn new(
        tool: &str,
        rows: Option<Vec<Value>>,
        remote: Option<&LoadedCatalogue>,
    ) -> Self {
        let declared = catalogue::declared(tool);
        let key = declared["runs_through"].as_str().unwrap_or(tool);
        let remote = remote
            .filter(|source| source.freshness == "fresh")
            .and_then(|source| source.value[key]["models"].as_array());
        let order = remote
            .into_iter()
            .flatten()
            .chain(declared["models"].as_array().into_iter().flatten())
            .filter_map(|row| row["id"].as_str().map(str::to_owned))
            .collect();
        Self {
            missing_tool: rows.is_none(),
            rows: rows.unwrap_or_default(),
            order,
        }
    }

    pub(crate) fn strongest(&self, tool: &str, current: &str) -> Option<Choice> {
        if self.missing_tool {
            return None;
        }
        let mut ranked = self.order.iter().filter_map(|id| {
            self.rows
                .iter()
                .find(|row| {
                    row["alias"] == id.as_str()
                        || row["id"]
                            .as_str()
                            .is_some_and(|offer| family(tool, offer) == family(tool, id))
                })
                .and_then(|row| row["id"].as_str())
        });
        let first = ranked.next();
        let current = current.trim();
        let (id, reason) = match first {
            Some(id) => (id, None),
            None if !current.is_empty() => (
                current,
                Some(if self.rows.is_empty() {
                    "The account's list was unavailable, so I kept the chat model."
                } else {
                    "The catalogue could not rank the offers, so I kept the chat model."
                }),
            ),
            None if self.rows.is_empty() => (
                "",
                Some("The account's list was unavailable, so I used the tool's default model."),
            ),
            None => (
                "",
                Some(
                    "The catalogue could not rank the offers, so I used the tool's default model.",
                ),
            ),
        };
        let (model, effort) = self.at_max(tool, id);
        let next = ranked
            .find(|offer| family(tool, offer) != family(tool, id))
            .map(|offer| self.at_max(tool, offer));
        Some(Choice {
            model,
            effort,
            next,
            reason,
        })
    }

    pub(crate) fn at_max(&self, tool: &str, model: &str) -> (String, String) {
        let declared;
        let rows = if self.rows.is_empty() {
            declared = catalogue::declared(tool);
            declared["models"].as_array().map_or(&[][..], Vec::as_slice)
        } else {
            &self.rows
        };
        let base = family(tool, model);
        if tool == agy_acp::ID {
            // Folded thinking levels take precedence over the generic flag.
            for level in ACP_EFFORTS.iter().rev() {
                let folded = format!("{base}-{level}");
                if rows.iter().any(|row| row["id"] == folded) {
                    return (folded, (*level).to_owned());
                }
            }
        }
        let Some(row) = rows
            .iter()
            .find(|row| row["id"] == base || row["alias"] == base)
        else {
            return (model.to_owned(), String::new());
        };
        let levels = clarp_backend::efforts(tool);
        let depth = if tool == "codex" {
            let end = levels
                .iter()
                .position(|level| *level == "max")
                .map_or(0, |i| i + 1);
            &levels[..end]
        } else {
            levels
        };
        let highest = depth.iter().rev().find(|level| {
            row["supported_efforts"]
                .as_array()
                .is_some_and(|list| list.iter().any(|value| value.as_str() == Some(**level)))
        });
        (
            base.to_owned(),
            highest.copied().unwrap_or_default().to_owned(),
        )
    }
}

fn family<'a>(tool: &str, id: &'a str) -> &'a str {
    if tool == agy_acp::ID
        && let Some((base, level)) = id.rsplit_once('-')
        && ACP_EFFORTS.contains(&level)
    {
        return base;
    }
    id
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_held_check_cannot_inherit_another_logins_model() {
        let shelf = Shelf::default();
        let login = ([1; 32], String::new());
        let rows = vec![serde_json::json!({"id":"sonnet","supported_efforts":["high"]})];
        shelf.checks.lock().unwrap().insert(
            "claude".into(),
            Cached {
                generation: shelf.generation(),
                login: login.clone(),
                offers: Offers::new("claude", Some(rows), None),
            },
        );
        let selected = || {
            shelf
                .recent_offers("claude")
                .strongest("claude", "")
                .unwrap()
                .model
        };
        shelf.retain_for(Some(&login));
        assert_eq!(selected(), "sonnet");
        shelf.retain_for(Some(&([2; 32], String::new())));
        assert_eq!(selected(), "");
        shelf.retain_for(Some(&login));
        assert_eq!(selected(), "");
    }
}

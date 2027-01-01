//! When the Hotseat switcher may spend a banked reset, and what the reset tool answered.
//!
//! The owner's rule (23 Nov 2026), held here in code: a banked reset is spent only when ALL
//! accounts of a tool are exhausted AND the soonest natural reset among them is MORE than 48
//! hours away. An account whose reading or reset time is unknown makes that unprovable, and
//! nothing is spent. Which account and grant is the reset tool's choice (the owner's order:
//! the banked reset that expires soonest, then the account holding the most, then the one
//! whose natural reset is furthest away); the tool holds the same rule itself.
//!
//! The lane is the Python Host's (`server/lib/janitor_reset.py`): one JSON request on the
//! tool's stdin (`{"models": [...]}`, or `{"models": [], "reconcile_only": true}` to settle
//! an earlier attempt whose outcome is unknown), one JSON receipt on its stdout; a cap of
//! redemptions per 24 hours for Codex; what the tool claims was spent counts against the cap,
//! verified or not, since a spent reset cannot be given back.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How far away the soonest natural reset must be, at least, for a reset to be spent.
pub const LEAD_MS: i64 = 48 * 3600 * 1000;
/// A window used this far has no room left.
const SPENT: f64 = 0.99;
/// How long after a check the next one may run, and its doubling for a reconciliation.
pub const CHECK_INTERVAL_MS: i64 = 10 * 60_000;
/// How many reconciliations in a row are tried before the owner is asked to look.
pub const MAX_RECONCILE_ATTEMPTS: u32 = 6;
const DAY_MS: i64 = 24 * 3600 * 1000;
/// How long the reset tool may take, in seconds.
pub const TIMEOUT_SECONDS: u64 = 150;

/// A moment of the hotseat read (seconds, possibly fractional) in milliseconds.
fn ms(value: &Value) -> Option<i64> {
    let seconds = value.as_f64().filter(|s| s.is_finite() && *s > 0.0)?;
    Some((seconds * 1000.0).round() as i64)
}

/// The windows of one account of a hotseat read, each as (used fraction, reset in ms).
fn windows(tool: &str, row: &Value, model: Option<&str>) -> Option<Vec<(f64, Option<i64>)>> {
    let usage = &row["usage"];
    if !usage.is_object()
        || crate::python::truthy(&row["cached"])
        || crate::python::truthy(&row["error"])
        || crate::python::truthy(&usage["error"])
        || crate::python::truthy(&usage["degraded"])
    {
        return None;
    }
    let mut out = Vec::new();
    if tool == "codex" {
        for window in usage["windows"].as_array()? {
            if window["label"]
                .as_str()
                .and_then(|label| crate::seats::codex_kind("codex", label))
                .is_some_and(|(kind, _)| kind == "7d")
            {
                out.push((window["used"].as_f64()?, ms(&window["reset"])));
            }
        }
    } else {
        for (used, reset) in [("used_5h", "reset_5h"), ("used_7d", "reset_7d")] {
            if used == "used_7d"
                && (usage["extra_usage_enabled"] == true
                    || matches!(
                        usage["overage_status"].as_str(),
                        Some("allowed" | "allowed_warning")
                    ))
            {
                continue;
            }
            out.push((usage[used].as_f64()?, ms(&usage[reset])));
        }
        for scoped in usage["scoped"].as_array().into_iter().flatten() {
            if let Some((wanted, _)) = model.and_then(crate::seat_switch::spec)
                && scoped["model"]
                    .as_str()
                    .and_then(crate::seat_switch::spec)
                    .is_some_and(|(name, _)| name == wanted)
            {
                out.push((scoped["used"].as_f64()?, ms(&scoped["reset"])));
            }
        }
    }
    (!out.is_empty() && out.iter().all(|(used, _)| (0.0..=1.0).contains(used))).then_some(out)
}

/// When each account of a hotseat read gets room back by itself: the latest reset of the
/// windows that block it. `None` for the whole read when an account cannot be read, has room
/// now (no reset is due at all), or has a blocking window whose reset is unknown or past.
pub fn natural_resets(tool: &str, body: &Value, now_ms: i64) -> Option<BTreeMap<String, i64>> {
    natural_resets_for(tool, body, now_ms, None)
}

/// A separate model limit can only block a request for that same model.
/// Codex grants reset the main weekly window alone.
pub fn natural_resets_for(
    tool: &str,
    body: &Value,
    now_ms: i64,
    model: Option<&str>,
) -> Option<BTreeMap<String, i64>> {
    if body["quota_read"] == false || crate::python::truthy(&body["error"]) {
        return None;
    }
    let rows = body["accounts"]
        .as_array()
        .filter(|rows| !rows.is_empty())?;
    let mut back = BTreeMap::new();
    for row in rows {
        let alias = row["alias"].as_str()?.to_string();
        if alias.is_empty() || back.contains_key(&alias) {
            return None;
        }
        let limits = windows(tool, row, model)?;
        if tool == "codex" && limits.iter().any(|(used, _)| *used < SPENT) {
            return None;
        }
        let blocked: Vec<Option<i64>> = limits
            .into_iter()
            .filter(|(used, _)| *used >= SPENT)
            .map(|(_, reset)| reset)
            .collect();
        if blocked.is_empty() {
            return None;
        }
        let mut latest = 0;
        for reset in blocked {
            latest = latest.max(reset.filter(|at| *at > now_ms)?);
        }
        back.insert(alias, latest);
    }
    Some(back)
}

/// The owner's rule: every account is out, and the soonest natural reset among them all is
/// more than 48 hours away.
pub fn due(tool: &str, body: &Value, now_ms: i64) -> bool {
    natural_resets(tool, body, now_ms)
        .and_then(|back| back.values().min().copied())
        .is_some_and(|soonest| soonest > now_ms + LEAD_MS)
}

/// What one run of the reset tool came to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Receipt {
    pub status: String,
    pub verified: bool,
    /// The tool says a reset was spent, verified or not: it counts against the cap.
    pub claimed: bool,
    pub account: Option<String>,
    pub grant: Option<String>,
    pub resets_left: Option<i64>,
    pub needs_reconcile: bool,
    /// The tool returned an explicit unverified answer without claiming a spend.
    pub no_claim: bool,
}

const ALLOWED: [&str; 12] = [
    "no_pending",
    "cancelled",
    "disabled",
    "not_applicable",
    "no_owned_reset_accounts",
    "busy",
    "cooldown",
    "unverified",
    "no_eligible_grant",
    "eligible",
    "redeemed",
    "reconciled",
];

/// Reads the tool's answer. `ran`: it ended with exit 0 within its time (`false` for a timeout,
/// a kill or another exit). `saved`: the tool's accounts as the switcher read them; a receipt is
/// verified only when it names one of them.
pub fn receipt(ran: bool, printed: &str, saved: &[String], reconcile_only: bool) -> Receipt {
    let unverified = Receipt {
        status: "unverified".into(),
        needs_reconcile: true,
        ..Receipt::default()
    };
    let Ok(Value::Object(said)) = serde_json::from_str::<Value>(printed.trim()) else {
        return unverified;
    };
    let status = said.get("status").and_then(Value::as_str).unwrap_or("");
    let spent_statuses: &[&str] = if reconcile_only {
        &["reconciled"]
    } else {
        &["redeemed", "reconciled"]
    };
    let account = said.get("account").and_then(Value::as_str);
    let verified = ran
        && said.get("verified") == Some(&Value::Bool(true))
        && spent_statuses.contains(&status)
        && account.is_some_and(|account| saved.iter().any(|alias| alias == account));
    let claimed = matches!(status, "redeemed" | "reconciled");
    let no_claim = status == "unverified" && ran && account.is_none();
    let status = if !ALLOWED.contains(&status) || !ran || (claimed && !verified) {
        "unverified"
    } else {
        status
    };
    let left = said
        .get("resets_left")
        .and_then(Value::as_i64)
        .filter(|left| *left >= 0 && verified);
    Receipt {
        status: status.into(),
        verified,
        claimed,
        no_claim,
        account: account.filter(|_| verified).map(str::to_string),
        grant: said
            .get("grant_id")
            .and_then(Value::as_str)
            .filter(|_| verified)
            .map(str::to_string),
        resets_left: left,
        needs_reconcile: matches!(status, "unverified" | "cancelled")
            || (reconcile_only && !verified),
    }
}

/// Only the owner command knows which grant to use. A modern command
/// proposes a specific account before the Host authorizes the write.
/// A legacy command might spend on any account in the original reading.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Attempt {
    pub id: String,
    pub command_id: [u8; 32],
    pub models: Vec<String>,
    pub model: Option<String>,
    pub windows: BTreeMap<String, i64>,
    pub account: Option<String>,
    pub started: i64,
    #[serde(default)]
    pub no_claim: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Recheck {
    attempt: Attempt,
    next: i64,
    delay: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Hold {
    pub id: String,
    pub until: i64,
    pub unknown: bool,
    pub since: i64,
    pub model: Option<String>,
}

/// What the switcher keeps of one tool's reset lane, across restarts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ledger {
    #[serde(default)]
    pub pending: Option<Attempt>,
    #[serde(default)]
    pub holds: BTreeMap<String, Hold>,
    #[serde(default)]
    pub checks: BTreeMap<String, Recheck>,
    /// When resets were claimed spent, within the last 24 hours.
    #[serde(default)]
    pub redeemed: Vec<i64>,
    /// An earlier attempt's outcome is unknown: the next call only reconciles it.
    #[serde(default)]
    pub needs_reconcile: bool,
    /// No call before this moment.
    #[serde(default)]
    pub next_at: i64,
    /// Reconciliations tried in a row.
    #[serde(default)]
    pub attempts: u32,
    /// The present attempt's claimed spend is counted already.
    #[serde(default)]
    pub counted: bool,
}

/// Why no new reset is asked for now, or `None` when one may be.
pub fn refused(ledger: &Ledger, cap: Option<u32>, now_ms: i64) -> Option<&'static str> {
    if cap == Some(0) {
        return Some("off");
    }
    if now_ms < ledger.next_at {
        return Some("cooldown");
    }
    if ledger.pending.is_some() || ledger.legacy_pending() {
        return Some("reconcile_first");
    }
    let spent = ledger
        .redeemed
        .iter()
        .filter(|at| now_ms - DAY_MS < **at && **at <= now_ms)
        .count();
    cap.filter(|cap| spent >= *cap as usize)
        .map(|_| "daily_cap")
}

/// Whether an earlier attempt is to be reconciled now.
pub fn reconcile_due(ledger: &Ledger, now_ms: i64) -> bool {
    // A ledger written by an older Host may already be at its former
    // retry ceiling. That does not rule out a read under the new protocol.
    (ledger.pending.is_some() || ledger.legacy_pending()) && now_ms >= ledger.next_at
}

impl Ledger {
    // Older Hosts don't know about account-specific holds. Leave the old
    // reconciliation stop in place for them until every hold has ended.
    fn protect_holds(&mut self) {
        self.needs_reconcile = !self.holds.is_empty();
        self.attempts = if self.needs_reconcile {
            MAX_RECONCILE_ATTEMPTS
        } else {
            0
        };
    }

    pub fn begin(&mut self, attempt: Attempt) {
        self.pending = Some(attempt);
        self.needs_reconcile = true;
        self.counted = false;
        self.attempts = 0;
        self.next_at = 0;
    }

    /// Complete just this attempt. Spending and an unknown outcome both
    /// count once, on the day of the original call, even after a restart.
    pub fn settle(&mut self, reply: &Receipt, checking: bool, now: i64) {
        let Some(mut attempt) = self.pending.take() else {
            return;
        };
        self.next_at = now + CHECK_INTERVAL_MS;
        let unknown = !reply.verified
            && if checking {
                reply.status != "not_spent" && !(attempt.no_claim && reply.status == "no_pending")
            } else {
                reply.needs_reconcile
            };
        self.redeemed.retain(|at| *at > now - DAY_MS);
        if (reply.claimed || (unknown && checking))
            && !self.counted
            && attempt.started > now - DAY_MS
        {
            self.redeemed.push(attempt.started);
            self.counted = true;
        }
        if unknown && !checking {
            // Timeout or a lost response. Only a read can follow.
            attempt.no_claim = reply.no_claim;
            self.pending = Some(attempt);
            return;
        }
        if unknown || reply.verified {
            let affected = attempt.account.as_ref().or(reply.account.as_ref());
            for (account, until) in &attempt.windows {
                if *until > now && affected.is_none_or(|name| name == account) {
                    self.holds.insert(
                        account.clone(),
                        Hold {
                            id: attempt.id.clone(),
                            until: *until,
                            since: now,
                            unknown,
                            model: attempt.model.clone(),
                        },
                    );
                }
            }
        }
        if unknown && self.holds.values().any(|h| h.id == attempt.id) {
            self.checks.insert(
                attempt.id.clone(),
                Recheck {
                    attempt,
                    next: self.next_at,
                    delay: CHECK_INTERVAL_MS,
                },
            );
        }
        self.protect_holds();
    }

    /// Rechecks are reads only. They have their own clock and never occupy
    /// the spend slot while another account can serve a different need.
    pub fn to_check(&self, now: i64) -> Option<&Attempt> {
        if let Some(pending) = &self.pending {
            return (self.next_at <= now).then_some(pending);
        }
        self.checks
            .values()
            .filter(|c| {
                c.next <= now
                    && self
                        .holds
                        .values()
                        .any(|h| h.id == c.attempt.id && h.until > now)
            })
            .min_by_key(|c| c.next)
            .map(|c| &c.attempt)
    }

    pub fn looked_again(&mut self, attempt: &Attempt, reply: &Receipt, now: i64) -> bool {
        let Some(check) = self.checks.get_mut(&attempt.id) else {
            return false;
        };
        if check.attempt != *attempt {
            return false;
        }
        if !reply.verified && reply.status != "not_spent" {
            check.delay = check.delay.saturating_mul(2);
            check.next = now.saturating_add(check.delay);
            return true;
        }
        self.checks.remove(&attempt.id);
        if !reply.verified
            && let Some(pos) = self.redeemed.iter().position(|at| *at == attempt.started)
        {
            self.redeemed.remove(pos);
        }
        self.holds.retain(|name, h| {
            if h.id != attempt.id {
                return true;
            }
            if reply.account.as_ref() != Some(name) || !reply.verified {
                return false;
            }
            h.unknown = false;
            h.since = now;
            true
        });
        self.protect_holds();
        true
    }

    /// Unknown spends stay fenced until the original window rolls over.
    /// A confirmed refill can also end the need, but only on a later read.
    pub fn release(&mut self, tool: &str, body: &Value, read_started: i64) -> bool {
        if self.pending.is_some() || self.holds.is_empty() {
            return false;
        }
        let before = self.holds.len();
        self.holds.retain(|account, hold| {
            if hold.until <= read_started {
                return false;
            }
            if hold.unknown
                || read_started <= hold.since
                || body["quota_read"] == false
                || crate::python::truthy(&body["error"])
            {
                return true;
            }
            let mut rows = body["accounts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|r| r["alias"] == account.as_str());
            let Some(row) = rows.next() else { return true };
            rows.next().is_some()
                || row["usage"]["usable"] == false
                || row["usage"]["blocked"] == true
                || !windows(tool, row, hold.model.as_deref())
                    .is_some_and(|ws| ws.iter().all(|(used, _)| *used < SPENT))
        });
        self.checks
            .retain(|id, _| self.holds.values().any(|h| h.id == *id));
        self.protect_holds();
        before != self.holds.len()
    }

    /// A pre-upgrade unverified spend has no saved account inventory.
    pub fn legacy_pending(&self) -> bool {
        self.pending.is_none() && self.holds.is_empty() && self.needs_reconcile
    }
}

/// What the owner and the front desk are told of a reset that was spent.
pub fn told(tool: &str, receipt: &Receipt, natural_ms: Option<i64>, now_ms: i64) -> String {
    let name = if tool == "codex" { "Codex" } else { "Claude" };
    let account = receipt.account.as_deref().unwrap_or("an account");
    let grant = receipt
        .grant
        .as_deref()
        .map_or(String::new(), |grant| format!(" (grant {grant})"));
    let left = receipt
        .resets_left
        .map_or(String::new(), |left| format!(", {left} left there"));
    let natural = natural_ms.map_or(String::new(), |at| {
        let when = jiff::Timestamp::from_millisecond(at)
            .map(|at| at.strftime("%Y-%m-%d %H:%M UTC").to_string())
            .unwrap_or_default();
        format!(
            "; its own reset would have come {when}, {} h from now",
            (at - now_ms) / 3_600_000
        )
    });
    format!(
        "Hotseat spent a banked {name} reset on {account}{grant}{left}: every {name} account was \
         out{natural}."
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: i64 = 1_800_000_000_000;
    const H: i64 = 3_600_000;

    fn codex(accounts: &[(&str, f64, i64)]) -> Value {
        json!({"accounts": accounts.iter().map(|(alias, used, back)| json!({
            "alias": alias,
            "usage": {"windows": [
                {"label": "codex secondary weekly", "used": used, "reset": (NOW + back) as f64 / 1000.0},
                {"label": "codex primary 5-hour", "used": 0.1, "reset": (NOW + H) as f64 / 1000.0},
            ]},
        })).collect::<Vec<_>>()})
    }

    #[test]
    fn the_owners_48_hours_47_refuses_and_49_spends() {
        assert!(!due(
            "codex",
            &codex(&[("a", 1.0, 47 * H), ("b", 1.0, 100 * H)]),
            NOW
        ));
        assert!(due(
            "codex",
            &codex(&[("a", 1.0, 49 * H), ("b", 1.0, 100 * H)]),
            NOW
        ));
    }

    #[test]
    fn an_account_with_room_or_unreadable_means_no_reset_is_due() {
        assert!(!due(
            "codex",
            &codex(&[("a", 0.5, 100 * H), ("b", 1.0, 100 * H)]),
            NOW
        ));
        let mut body = codex(&[("a", 1.0, 100 * H), ("b", 1.0, 100 * H)]);
        body["accounts"][1]["usage"] = json!({"error": "auth"});
        assert!(!due("codex", &body, NOW));
        assert!(!due("codex", &json!({"accounts": []}), NOW));
    }

    #[test]
    fn claude_counts_only_windows_blocking_the_requested_model() {
        let seat = |alias: &str, week: f64, back: i64| {
            json!({"alias": alias, "usage": {
                "used_5h": 0.2, "reset_5h": (NOW + H) / 1000,
                "used_7d": week, "reset_7d": (NOW + back) / 1000,
                "scoped": [{"model": "Fable", "used": 1.0, "reset": (NOW + back) / 1000}]}})
        };
        let body = json!({"accounts": [seat("ai1", 1.0, 72 * H), seat("ai2", 1.0, 60 * H)]});
        assert!(!due("claude", &body, NOW));
        assert!(natural_resets_for("claude", &body, NOW, Some("opus")).is_none());
        let back = natural_resets_for("claude", &body, NOW, Some("claude-fable-5-2")).unwrap();
        assert_eq!(back["ai2"], NOW + 60 * H);
        let soon = json!({"accounts": [seat("ai1", 1.0, 72 * H), seat("ai2", 1.0, 40 * H)]});
        assert!(!due("claude", &soon, NOW));
    }

    #[test]
    fn extra_usage_or_a_different_models_week_cannot_extend_a_short_claude_wait() {
        let mut body = json!({"accounts":[{"alias":"first","usage":{
            "used_5h":1.0,"reset_5h":(NOW+H)/1000,"used_7d":1.0,
            "reset_7d":(NOW+120*H)/1000,"overage_status":"allowed",
            "scoped":[{"model":"Fable","used":1.0,"reset":(NOW+120*H)/1000}]
        }}]});
        assert_eq!(
            natural_resets_for("claude", &body, NOW, Some("opus")).unwrap()["first"],
            NOW + H
        );
        body["accounts"][0]["cached"] = json!(true);
        assert!(natural_resets_for("claude", &body, NOW, Some("Fable")).is_none());
    }

    #[test]
    fn other_models_and_short_windows_cannot_authorize_a_codex_reset() {
        let mut body = codex(&[("first", 0.2, 120 * H), ("second", 1.0, 120 * H)]);
        let windows = &mut body["accounts"][0]["usage"]["windows"];
        windows[1]["used"] = json!(1.0);
        windows.as_array_mut().unwrap().push(
            json!({"label":"codex_other primary weekly","used":1.0,"reset":(NOW+120*H)/1000}),
        );
        assert!(!due("codex", &body, NOW));
        body["accounts"][0]["usage"]["windows"][0]["label"] = json!("unknown");
        assert!(!due("codex", &body, NOW));
    }

    fn attempt(account: Option<&str>) -> Attempt {
        Attempt {
            id: "synthetic".into(),
            command_id: [1; 32],
            models: Vec::new(),
            model: None,
            account: account.map(str::to_owned),
            started: NOW,
            no_claim: false,
            windows: BTreeMap::from([
                ("first".into(), NOW + 60 * H),
                ("second".into(), NOW + 72 * H),
            ]),
        }
    }

    #[test]
    fn a_lost_reply_is_checked_once_and_counts_on_the_day_it_was_sent() {
        let mut ledger = Ledger::default();
        let saved = ["first".into()];
        assert_eq!(refused(&ledger, Some(0), NOW), Some("off"));
        ledger.begin(attempt(Some("first")));
        let timeout = receipt(false, "", &saved, false);
        ledger.settle(&timeout, false, NOW + 1);
        let mut ledger: Ledger = serde_json::from_value(json!(ledger)).unwrap();
        assert!(reconcile_due(&ledger, NOW + H));
        assert_eq!(refused(&ledger, None, NOW + H), Some("reconcile_first"));
        let missing = receipt(true, r#"{"status":"no_pending"}"#, &saved, true);
        ledger.settle(&missing, true, NOW + H);
        assert_eq!(ledger.redeemed, [NOW]);
        assert_eq!(refused(&ledger, Some(1), NOW + 2 * H), Some("daily_cap"));
        assert_eq!(refused(&ledger, Some(1), NOW + 24 * H), None);
        assert!(!reconcile_due(&ledger, NOW + 2 * H));
        assert!(ledger.needs_reconcile && ledger.attempts == MAX_RECONCILE_ATTEMPTS);
        assert!(ledger.holds["first"].unknown);
        assert!(!ledger.holds.contains_key("second"));
        let healthy = codex(&[("first", 0.1, 60 * H)]);
        assert!(!ledger.release("codex", &healthy, NOW + 2 * H));
        assert!(ledger.release("codex", &healthy, NOW + 60 * H));
        assert!(!ledger.needs_reconcile);
    }

    #[test]
    fn an_old_retry_ceiling_cannot_block_the_new_read_only_check() {
        let ledger: Ledger =
            serde_json::from_value(json!({"attempts":6,"needs_reconcile":true})).unwrap();
        assert!(ledger.legacy_pending() && reconcile_due(&ledger, NOW));
    }

    #[test]
    fn the_first_check_can_be_offline_and_the_second_can_settle_either_way() {
        for spent in [true, false] {
            let mut ledger = Ledger::default();
            let a = attempt(Some("first"));
            ledger.begin(a.clone());
            ledger.settle(&Receipt::default(), true, NOW);
            assert!(ledger.to_check(NOW + 1).is_none());
            let later = NOW + CHECK_INTERVAL_MS;
            assert_eq!(ledger.to_check(later), Some(&a));
            assert!(ledger.looked_again(&a, &Receipt::default(), later));
            assert!(ledger.to_check(later + CHECK_INTERVAL_MS).is_none());
            let mut kept: Ledger = serde_json::from_value(json!(ledger)).unwrap();
            let answer = if spent {
                receipt(
                    true,
                    r#"{"status":"reconciled","account":"first","verified":true}"#,
                    &["first".into()],
                    true,
                )
            } else {
                Receipt {
                    status: "not_spent".into(),
                    ..Receipt::default()
                }
            };
            assert!(kept.looked_again(&a, &answer, NOW + H));
            assert!(kept.to_check(NOW + 2 * H).is_none());
            assert_eq!(kept.redeemed.len(), usize::from(spent));
            assert_eq!(
                kept.holds.get("first").map(|h| h.unknown),
                spent.then_some(false)
            );
        }
    }

    #[test]
    fn a_verified_spend_waits_for_a_fresh_refill_and_is_never_counted_twice() {
        let mut ledger = Ledger::default();
        let saved = ["first".into()];
        ledger.begin(attempt(Some("first")));
        let claim = receipt(
            true,
            r#"{"status":"redeemed","verified":false}"#,
            &saved,
            false,
        );
        ledger.settle(&claim, false, NOW);
        let proof = receipt(
            true,
            r#"{"status":"reconciled","verified":true,"account":"first"}"#,
            &saved,
            true,
        );
        ledger.settle(&proof, true, NOW + H);
        assert_eq!(ledger.redeemed, [NOW]);
        assert_eq!(refused(&ledger, Some(2), NOW + 2 * H), None);
        let room = codex(&[("first", 0.1, 60 * H)]);
        assert!(!ledger.release("codex", &room, NOW));
        assert!(!ledger.release("codex", &codex(&[("first", 1.0, 60 * H)]), NOW + 2 * H));
        assert!(ledger.release("codex", &room, NOW + 2 * H));
        assert!(ledger.holds.is_empty());
    }

    #[test]
    fn unknown_legacy_target_holds_each_possible_account_until_its_own_turnover() {
        let mut ledger = Ledger::default();
        ledger.begin(attempt(None));
        ledger.settle(&Receipt::default(), true, NOW + H);
        assert_eq!(ledger.holds.len(), 2);
        assert_eq!(ledger.redeemed, [NOW]);
        assert!(ledger.release("claude", &Value::Null, NOW + 60 * H));
        assert_eq!(ledger.holds.len(), 1);
        assert!(ledger.release("claude", &Value::Null, NOW + 72 * H));
        assert!(ledger.holds.is_empty());
        assert_eq!(refused(&ledger, None, NOW + 73 * H), None);
    }

    #[test]
    fn a_receipt_that_names_no_saved_account_or_failed_is_not_verified() {
        let foreign = receipt(
            true,
            r#"{"status":"redeemed","verified":true,"account":"x"}"#,
            &["a".into()],
            false,
        );
        assert!(!foreign.verified && foreign.status == "unverified" && foreign.needs_reconcile);
        let timeout = receipt(false, "", &["a".into()], false);
        assert!(timeout.needs_reconcile);
        let wait = receipt(
            true,
            r#"{"status":"cooldown","verified":false,"reason":"natural_reset_within_48h"}"#,
            &[],
            false,
        );
        assert_eq!(wait.status, "cooldown");
        assert!(!wait.needs_reconcile && !wait.claimed);
        let none = receipt(
            true,
            r#"{"status":"no_pending","verified":false}"#,
            &[],
            true,
        );
        assert!(none.needs_reconcile);
    }

    #[test]
    fn the_owner_is_told_which_account_which_grant_and_when_its_own_reset_would_have_come() {
        let spent = Receipt {
            status: "redeemed".into(),
            verified: true,
            claimed: true,
            account: Some("ai2".into()),
            grant: Some("fable-launch".into()),
            resets_left: Some(0),
            needs_reconcile: false,
            no_claim: false,
        };
        let text = told("claude", &spent, Some(NOW + 60 * H), NOW);
        assert!(
            text.contains("ai2") && text.contains("fable-launch") && text.contains("60 h"),
            "{text}"
        );
    }
}

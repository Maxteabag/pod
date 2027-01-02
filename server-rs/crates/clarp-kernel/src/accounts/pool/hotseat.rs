//! When the Host has no selector, only a confirmed change of login or a
//! reset followed by a fresh reading can release waiting Codex work.
use super::*;
use crate::seats::codex_kind;

#[derive(Clone, Debug, Default)]
pub(super) struct Hotseat {
    target: Option<String>,
    reset: Option<i64>,
    full_week: Option<(String, i64)>,
    // Separate from the switch target: a late receipt may name an idle account.
    receipts: BTreeMap<String, (String, i64)>,
    reading_before_refill: bool,
}

impl Pool {
    pub fn hotseat_switched(&mut self, alias: &str, now: i64) -> Vec<Effect> {
        if self.parked_now().is_empty() {
            return Vec::new();
        }
        self.hotseat = Hotseat {
            target: Some(alias.to_owned()),
            ..Hotseat::default()
        };
        self.next_check_ms = now;
        self.recheck_available(true, now)
    }

    /// Replay confirmed holds when the reset book is reopened, and on
    /// confirmation. The receipt permits a new check, never a direct resume.
    pub fn hotseat_refills(
        &mut self,
        ledger: &crate::banked_reset::Ledger,
        now: i64,
    ) -> Vec<Effect> {
        if self.parked_now().is_empty() {
            return Vec::new();
        }
        let mut changed = false;
        for (alias, hold) in &ledger.holds {
            if hold.unknown
                || hold.until <= now
                || hold.since < self.parked_since_ms
                || self.last_resumed_ms.is_some_and(|at| at >= hold.since)
                || self
                    .hotseat
                    .receipts
                    .get(alias)
                    .is_some_and(|(id, _)| id == &hold.id)
            {
                continue;
            }
            self.hotseat
                .receipts
                .insert(alias.clone(), (hold.id.clone(), hold.until));
            changed = true;
        }
        if !changed {
            return Vec::new();
        }
        self.hotseat.reading_before_refill = self.pass == Some(Pass::Asking);
        self.next_check_ms = now;
        self.recheck_available(true, now)
    }

    pub fn hotseat_answer(&mut self, body: Option<&Value>, now: i64) -> Vec<Effect> {
        if self.pass != Some(Pass::Asking) {
            return self.answered(Verdict::NoAnswer, now);
        }
        // A provider confirmation can arrive while the quota read runs.
        // Let answered discard that reply and ask again after the receipt.
        if std::mem::take(&mut self.hotseat.reading_before_refill) {
            return self.answered(Verdict::NoAnswer, now);
        }
        // The caller holds the credential command lock from before this reading
        // through delivery. It already includes any intervening switch.
        self.login_changed_while_asking = false;
        let Some((alias, usage)) = body.and_then(active) else {
            return self.answered(Verdict::NoAnswer, now);
        };
        if self
            .hotseat
            .target
            .as_ref()
            .is_some_and(|target| target != alias)
        {
            return self.answered(Verdict::NoAnswer, now);
        }
        let Some(full) = exhausted(usage) else {
            return self.answered(Verdict::NoAnswer, now);
        };
        let week = weekly(usage, now);
        if full {
            if let Some((true, end)) = week {
                self.hotseat.full_week = Some((alias.to_owned(), end));
                if let Some((_, until)) = self.hotseat.receipts.get_mut(alias)
                    && moved(end, *until)
                {
                    // Keep the ID so that rereading the ledger cannot rearm it.
                    *until = 0;
                }
            }
            if let Some(reset) = exhausted_until(usage, now) {
                self.hotseat.reset = Some(reset);
                for attempt in self.attempts.iter_mut().filter(|a| a.parked && a.owned) {
                    // A quota estimate must never extend a reset Codex
                    // already gave this turn or another turn of its model.
                    let told = attempt
                        .resets_until_ms
                        .or_else(|| self.resets_by_model.get(&attempt.model).copied());
                    attempt.resets_until_ms = Some(told.map_or(reset, |at| at.min(reset)));
                }
            }
            return self.answered(Verdict::NoAccount, now);
        }
        let confirmed = self
            .hotseat
            .receipts
            .get(alias)
            .is_some_and(|(_, until)| now < *until);
        let manual = self.hotseat.full_week.as_ref().is_some_and(|(name, old)| {
            name == alias && week.is_some_and(|(full, end)| !full && moved(end, *old))
        });
        if !confirmed
            && !manual
            && (self.hotseat.reset.is_some_and(|at| now < at)
                || (self.hotseat.target.is_none() && self.hotseat.reset.is_none()))
        {
            return self.answered(Verdict::NoAnswer, now);
        }
        let served = self
            .checked_models
            .iter()
            .filter(|model| {
                !usage["blocked_models"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|v| v.as_str().is_some_and(|s| s.eq_ignore_ascii_case(model)))
                    && (usage["models"].is_null()
                        || usage["models"]
                            .as_array()
                            .is_some_and(|names| names.iter().any(|v| v == *model)))
            })
            .cloned()
            .collect::<BTreeSet<_>>();
        if served.is_empty() {
            return self.answered(Verdict::NoAnswer, now);
        }
        // No positive evidence for another model is not a plan refusal.
        self.checked_models.retain(|model| served.contains(model));
        self.answered(Verdict::Only(served), now)
    }
}

fn active(body: &Value) -> Option<(&str, &Value)> {
    if body["error"].is_string() || body["quota_read"] == false {
        return None;
    }
    let mut active = body["accounts"]
        .as_array()?
        .iter()
        .filter(|row| row["is_active"] == true);
    let row = active.next()?;
    if active.next().is_some() || row["error"].is_string() {
        return None;
    }
    let alias = row["alias"].as_str().filter(|s| !s.is_empty())?;
    let usage = &row["usage"];
    if crate::python::truthy(&usage["error"])
        || usage["degraded"] == true
        || row["cached"] == true
        || usage["cached"] == true
        || body["cached"] == true
    {
        return None;
    }
    Some((alias, usage))
}

// A separate limit for another model may dominate worst_used and reset.
// Only the account's own five-hour and weekly windows apply to every turn.
fn main_windows(usage: &Value) -> impl Iterator<Item = &Value> {
    usage["windows"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|w| {
            w["label"]
                .as_str()
                .and_then(|label| codex_kind("codex", label))
                .is_some_and(|(kind, _)| matches!(kind.as_str(), "5h" | "7d"))
        })
}

// Compare like windows only. Seconds of drift in reported reset times
// are not a new weekly allowance. Require at least an hour of movement.
fn moved(end: i64, old: i64) -> bool {
    end.saturating_sub(old) >= 3_600_000
}

fn weekly(usage: &Value, now: i64) -> Option<(bool, i64)> {
    let mut weeks = main_windows(usage).filter(|w| {
        w["label"]
            .as_str()
            .and_then(|label| codex_kind("codex", label))
            .is_some_and(|(kind, _)| kind == "7d")
    });
    let week = weeks.next()?;
    if weeks.next().is_some() {
        return None;
    }
    let at = (week["reset"].as_f64()? * 1000.0) as i64;
    (at > now && at <= now.saturating_add(crate::recovery::RESET_FURTHEST_MS))
        .then_some((week["used"].as_f64()? == 1.0, at))
}

fn exhausted(usage: &Value) -> Option<bool> {
    let fraction = |v: &Value| v.as_f64().filter(|n| (0.0..=1.0).contains(n));
    let used = if usage["windows"].as_array().is_some_and(|ws| !ws.is_empty()) {
        let mut windows = main_windows(usage);
        let first = fraction(&windows.next()?["used"])?;
        windows.try_fold(first, |worst, w| Some(worst.max(fraction(&w["used"])?)))?
    } else {
        fraction(&usage["worst_used"])?
    };
    if usage["blocked"] == true || used == 1.0 {
        Some(true)
    } else {
        (usage["usable"] != false).then_some(false)
    }
}

fn exhausted_until(usage: &Value, now: i64) -> Option<i64> {
    if usage["no_reset_reason"]
        .as_str()
        .is_some_and(|s| !s.is_empty())
    {
        return None;
    }
    let last = if usage["windows"].as_array().is_some_and(|ws| !ws.is_empty()) {
        main_windows(usage)
            .filter(|w| w["used"].as_f64() == Some(1.0))
            .filter_map(|w| w["reset"].as_f64())
            .max_by(f64::total_cmp)?
    } else {
        usage["reset"].as_f64()?
    };
    let at = (last * 1000.0) as i64;
    (at > now && at <= now.saturating_add(crate::recovery::RESET_FURTHEST_MS)).then_some(at)
}

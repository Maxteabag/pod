//! When the Host has no selector, only a confirmed change of login or a
//! reset followed by a fresh reading can release waiting Codex work.
use super::*;
use crate::seat_switch;

#[derive(Clone, Debug, Default)]
pub(super) struct Hotseat {
    target: Option<String>,
    reset: Option<i64>,
}

impl Pool {
    pub fn hotseat_switched(&mut self, alias: &str, now: i64) -> Vec<Effect> {
        if self.parked_now().is_empty() {
            return Vec::new();
        }
        self.hotseat = Hotseat {
            target: Some(alias.to_owned()),
            reset: None,
        };
        self.next_check_ms = now;
        self.recheck_available(true, now)
    }

    pub fn hotseat_answer(&mut self, body: Option<&Value>, now: i64) -> Vec<Effect> {
        if self.pass != Some(Pass::Asking) {
            return self.answered(Verdict::NoAnswer, now);
        }
        // The caller holds the switch queue from before this reading
        // through delivery. It already includes any intervening switch.
        self.login_changed_while_asking = false;
        let Some((seat, usage)) = body.and_then(active) else {
            return self.answered(Verdict::NoAnswer, now);
        };
        if self
            .hotseat
            .target
            .as_ref()
            .is_some_and(|target| target != &seat.alias)
        {
            return self.answered(Verdict::NoAnswer, now);
        }
        if seat.remaining == Some(0) {
            if let Some(reset) = exhausted_until(usage, now) {
                self.hotseat.reset = Some(reset);
                for attempt in self.attempts.iter_mut().filter(|a| a.parked && a.owned) {
                    attempt.resets_until_ms = Some(reset);
                }
            }
            return self.answered(Verdict::NoAccount, now);
        }
        if self.hotseat.reset.is_some_and(|at| now < at)
            || (self.hotseat.target.is_none() && self.hotseat.reset.is_none())
        {
            return self.answered(Verdict::NoAnswer, now);
        }
        let served = self
            .checked_models
            .iter()
            .filter(|model| {
                seat.serves(model)
                    && !usage["blocked_models"]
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

fn active(body: &Value) -> Option<(seat_switch::Seat, &Value)> {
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
    if !row["usage"]["worst_used"]
        .as_f64()
        .is_some_and(|used| (0.0..=1.0).contains(&used))
    {
        return None;
    }
    let seat = seat_switch::parse("codex", body)
        .into_iter()
        .find(|s| s.active && row["alias"] == s.alias)?;
    seat.remaining?;
    Some((seat, &row["usage"]))
}

fn exhausted_until(usage: &Value, now: i64) -> Option<i64> {
    if usage["no_reset_reason"]
        .as_str()
        .is_some_and(|s| !s.is_empty())
    {
        return None;
    }
    let last = usage["windows"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|w| w["used"].as_f64().is_some_and(|v| v >= 1.0))
        .filter_map(|w| w["reset"].as_f64())
        .max_by(f64::total_cmp)
        .or_else(|| usage["reset"].as_f64())?;
    let at = (last * 1000.0) as i64;
    (at > now && at <= now.saturating_add(crate::recovery::RESET_FURTHEST_MS)).then_some(at)
}

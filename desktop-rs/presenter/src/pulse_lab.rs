//! View-model formatting helpers for Pulse Lab settings cards.

use clarp_core::tr;
use clarp_engine::pulse_lab_api::PulseLabTier;

// i18n-screen: pulse_lab

/// What a tier gives you. The ones this app knows are said in its language;
/// a new one keeps the computer's own words.
pub fn what_you_get(tier: &PulseLabTier) -> String {
    match tier.id.as_str() {
        // i18n: Pulse Lab, what the item gives you
        "pulse" => tr!("A short briefing on recent work"),
        // i18n: Pulse Lab, what the item gives you
        "dynamic" => tr!("A page that changes shape with the day’s work"),
        // i18n: Pulse Lab, what the item gives you
        "fluid" => tr!("Finds what matters to you, whatever you do"),
        // i18n: Pulse Lab, what the item gives you
        "fantasy" => tr!("Surprise pieces in text, pictures or sound"),
        _ => tier.description.clone(),
    }
}

/// How much a Pulse Lab tier uses.
fn usage_label(usage_tier: &str) -> String {
    match usage_tier {
        // i18n: Pulse Lab, how much of the subscription an item uses
        "moderate" => tr!("Moderate use"),
        // i18n: Pulse Lab, how much of the subscription an item uses
        "high" => tr!("High use"),
        // i18n: Pulse Lab, how much of the subscription an item uses
        "very_high" => tr!("Very high use"),
        other => clarp_core::text::sentence_case(&other.replace('_', " ")),
    }
}

/// Compact relative time since `last_run_at_ms` relative to `now_ms`.
pub fn format_last_run(last_run_at_ms: Option<i64>, now_ms: i64) -> String {
    let Some(ts) = last_run_at_ms else {
        return tr!("Never run");
    };
    let delta_secs = now_ms.saturating_sub(ts).max(0) / 1000;
    if delta_secs < 60 {
        tr!("Just now")
    } else if delta_secs < 3600 {
        let mins = delta_secs / 60;
        tr!("{} min ago", mins)
    } else if delta_secs < 86_400 {
        let hours = delta_secs / 3600;
        tr!("{} h ago", hours)
    } else {
        let days = delta_secs / 86_400;
        tr!("{} d ago", days)
    }
}

/// What a tier costs: how much, how often, and when it last ran if it has.
pub fn cost_line(tier: &PulseLabTier, now_ms: i64) -> String {
    let usage = usage_label(&tier.usage_tier);
    let mins = tier.interval_mins;
    let cost = if mins > 0 && mins.is_multiple_of(60) {
        // i18n: Pulse Lab, what an item costs; {0} is "High use", {n} the hours between runs
        tr!(
            "{0}, every hour" | "{0}, every {n} hours" % mins / 60,
            usage
        )
    } else {
        // i18n: Pulse Lab, what an item costs; {0} is "High use", {n} the minutes between runs
        tr!("{0}, every minute" | "{0}, every {n} minutes" % mins, usage)
    };
    if tier.last_run_at_ms.is_none() {
        return cost;
    }
    let last = format_last_run(tier.last_run_at_ms, now_ms);
    // i18n: Pulse Lab, what an item costs and when it last ran; {0} is "High use, every 20 minutes", {1} "12 min ago"
    tr!("{0}. Last run: {1}", cost, last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_item_says_what_it_gives_and_what_it_costs() {
        let mut tier = PulseLabTier {
            id: "dynamic".into(),
            usage_tier: "high".into(),
            interval_mins: 20,
            ..Default::default()
        };
        assert_eq!(
            what_you_get(&tier),
            "A page that changes shape with the day’s work"
        );
        assert_eq!(cost_line(&tier, 0), "High use, every 20 minutes");
        tier.last_run_at_ms = Some(0);
        assert_eq!(
            cost_line(&tier, 20 * 60_000),
            "High use, every 20 minutes. Last run: 20 min ago"
        );
        tier.interval_mins = 60;
        tier.last_run_at_ms = None;
        tier.usage_tier = "very_high".into();
        assert_eq!(cost_line(&tier, 0), "Very high use, every hour");
    }

    #[test]
    fn formats_last_run_relative_time() {
        let now = 1_800_000_000_000;
        assert_eq!(format_last_run(None, now), "Never run");
        assert_eq!(format_last_run(Some(now - 15_000), now), "Just now");
        assert_eq!(format_last_run(Some(now - 12 * 60_000), now), "12 min ago");
        assert_eq!(format_last_run(Some(now - 3 * 3_600_000), now), "3 h ago");
    }
}

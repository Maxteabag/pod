//! View-model formatting helpers for Pulse Lab settings cards.

use clarp_core::tr;
use clarp_engine::pulse_lab_api::PulseLabTier;

/// How much a Pulse Lab tier uses.
pub fn usage_tier_label(usage_tier: &str) -> String {
    match usage_tier {
        // i18n: Pulse Lab, how many tokens a tier uses
        "moderate" => tr!("Moderate usage"),
        // i18n: Pulse Lab, how many tokens a tier uses
        "high" => tr!("High usage"),
        // i18n: Pulse Lab, how many tokens a tier uses
        "very_high" => tr!("Very high usage"),
        other => other.replace('_', " "),
    }
}

/// Compact token count string (`0`, `840`, `124K`, `1.4M`).
pub fn format_tokens(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        format!("{:.1}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{}K", (tokens + 500) / 1_000)
    } else {
        tokens.to_string()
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

/// Combined live telemetry line for a Pulse Lab tier card.
pub fn telemetry_line(tier: &PulseLabTier, now_ms: i64) -> String {
    let last = format_last_run(tier.last_run_at_ms, now_ms);
    let tokens = format_tokens(tier.tokens_24h);
    let cadence = tr!("Every {} min", tier.interval_mins);
    // i18n: Pulse Lab, facts about a tier; {} are when it last ran, the tokens it used in 24 hours, and "Every 30 min"
    tr!(
        "Last run: {}. {} tokens in 24 hours. {}",
        last,
        tokens,
        cadence
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_tokens() {
        assert_eq!(format_tokens(0), "0");
        assert_eq!(format_tokens(950), "950");
        assert_eq!(format_tokens(124_285), "124K");
        assert_eq!(format_tokens(1_420_000), "1.4M");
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

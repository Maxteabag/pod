//! Recurring Lockdown schedule validation and timezone-aware window evaluation.

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};

/// A recurring Lockdown schedule stored on the Host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockdownSchedule {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// ISO weekdays: 1 = Monday .. 7 = Sunday.
    pub days: Vec<u8>,
    /// Local wall-clock start time in `"HH:MM"` 24-hour format.
    pub start_time: String,
    /// Local wall-clock end time in `"HH:MM"` 24-hour format.
    /// When `end_time < start_time`, the window wraps overnight into the next day.
    pub end_time: String,
    /// IANA timezone name (e.g. `"Europe/Oslo"`, `"UTC"`), or empty for the Host's local zone.
    pub timezone: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Parses `"HH:MM"` in 24-hour format (`00:00`..=`23:59`).
pub(crate) fn parse_hhmm(raw: &str) -> Result<(i8, i8), String> {
    let trimmed = raw.trim();
    let Some((h_str, m_str)) = trimmed.split_once(':') else {
        return Err(format!("invalid time {raw:?}: expected HH:MM"));
    };
    if h_str.len() != 2 || m_str.len() != 2 {
        return Err(format!("invalid time {raw:?}: expected HH:MM"));
    }
    let hour: u8 = h_str
        .parse()
        .map_err(|_| format!("invalid hour in {raw:?}"))?;
    let minute: u8 = m_str
        .parse()
        .map_err(|_| format!("invalid minute in {raw:?}"))?;
    if hour > 23 || minute > 59 {
        return Err(format!("time out of range {raw:?}: expected 00:00..23:59"));
    }
    Ok((hour as i8, minute as i8))
}

/// Normalizes and validates ISO weekday numbers (`1..=7`, non-empty, sorted, deduplicated).
pub(crate) fn validate_days(days: &[u8]) -> Result<Vec<u8>, String> {
    if days.is_empty() {
        return Err("days must contain at least one weekday (1=Mon..7=Sun)".to_string());
    }
    let mut out = Vec::with_capacity(days.len());
    for &day in days {
        if !(1..=7).contains(&day) {
            return Err(format!(
                "invalid weekday {day}: expected 1 (Monday) through 7 (Sunday)"
            ));
        }
        if !out.contains(&day) {
            out.push(day);
        }
    }
    out.sort_unstable();
    Ok(out)
}

/// Validates an optional IANA timezone name; empty means the Host's local system timezone.
pub(crate) fn validate_timezone(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if TimeZone::get(trimmed).is_err() {
        return Err(format!("unknown IANA timezone {trimmed:?}"));
    }
    Ok(trimmed.to_string())
}

/// Validates a schedule's time window and fields.
pub(crate) fn validate_schedule_fields(
    days: &[u8],
    start_time: &str,
    end_time: &str,
    timezone: &str,
) -> Result<(Vec<u8>, String, String, String), String> {
    let days = validate_days(days)?;
    let (sh, sm) = parse_hhmm(start_time)?;
    let (eh, em) = parse_hhmm(end_time)?;
    if (sh, sm) == (eh, em) {
        return Err("start_time and end_time must differ".to_string());
    }
    let tz = validate_timezone(timezone)?;
    Ok((
        days,
        format!("{sh:02}:{sm:02}"),
        format!("{eh:02}:{em:02}"),
        tz,
    ))
}

/// Resolves a timezone string to a `jiff::tz::TimeZone`.
fn resolve_zone(timezone: &str) -> Option<TimeZone> {
    if timezone.is_empty() {
        Some(TimeZone::system())
    } else {
        TimeZone::get(timezone).ok()
    }
}

/// Returns `(window_start_ms, window_end_ms)` if `now_ms` currently falls inside an active
/// occurrence of `schedule` (`window_start_ms <= now_ms < window_end_ms`).
pub(crate) fn active_window_for(schedule: &LockdownSchedule, now_ms: i64) -> Option<(i64, i64)> {
    if !schedule.enabled {
        return None;
    }
    let (sh, sm) = parse_hhmm(&schedule.start_time).ok()?;
    let (eh, em) = parse_hhmm(&schedule.end_time).ok()?;
    if (sh, sm) == (eh, em) {
        return None;
    }
    let overnight = (eh, em) < (sh, sm);
    let zone = resolve_zone(&schedule.timezone)?;
    let now_ts = Timestamp::from_millisecond(now_ms).ok()?;
    let today = Date::from(zone.to_datetime(now_ts));

    let mut candidates = Vec::with_capacity(2);
    candidates.push(today);
    if overnight && let Ok(yesterday) = today.yesterday() {
        candidates.push(yesterday);
    }

    for anchor in candidates {
        let weekday = u8::try_from(anchor.weekday().to_monday_one_offset()).ok()?;
        if !schedule.days.contains(&weekday) {
            continue;
        }
        let end_date = if overnight {
            anchor.tomorrow().ok()?
        } else {
            anchor
        };
        let start_ms = zone
            .to_ambiguous_timestamp(anchor.at(sh, sm, 0, 0))
            .compatible()
            .ok()?
            .as_millisecond();
        let end_ms = zone
            .to_ambiguous_timestamp(end_date.at(eh, em, 0, 0))
            .compatible()
            .ok()?
            .as_millisecond();
        if start_ms <= now_ms && now_ms < end_ms {
            return Some((start_ms, end_ms));
        }
    }
    None
}

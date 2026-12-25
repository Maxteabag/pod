//! `pod-app audio history`: what the user played, and how much of it they have heard.
use super::*;
use crate::library::listening::{Asked, history};
use jiff::civil::{Date, DateTime};
use jiff::{Timestamp, ToSpan as _};
use std::fmt::Write;

pub(super) async fn read(
    app: &App,
    reader: &Reader,
    args: &mut Args<'_>,
    rest: &[&str],
) -> Result<Value> {
    let search = match rest {
        [] => String::new(),
        [title] => title.trim().to_owned(),
        _ => return Err(bad(USAGE)),
    };
    let zone = TimeZone::system();
    let (since_ms, until_ms) = window(args, &zone, app.clock.now_ms())?;
    let asked = Asked {
        artifact_id: args.flags.remove("artifact").map(str::to_owned),
        search,
        since_ms,
        until_ms,
        limit: Some(args.number("limit", 100usize)?),
    };
    args.done()?;
    history(app, reader, asked).await
}

fn window(args: &mut Args<'_>, zone: &TimeZone, now: i64) -> Result<(Option<i64>, Option<i64>)> {
    let since = args.flags.remove("since");
    let until = args.flags.remove("until");
    let Some(day) = args.flags.remove("day") else {
        let time = |given: Option<&str>| given.map(|text| at(text, zone)).transpose();
        return Ok((time(since)?, time(until)?));
    };
    if since.is_some() || until.is_some() {
        return Err(bad("expected --day, or --since and --until"));
    }
    let today = || {
        Timestamp::from_millisecond(now)
            .map(|now| now.to_zoned(zone.clone()).date())
            .map_err(|_| bad("invalid clock"))
    };
    let next = |date: Date, days: i64| {
        date.checked_add(days.days())
            .map_err(|_| bad("invalid --day"))
    };
    let date = match day {
        "today" => today()?,
        "yesterday" => next(today()?, -1)?,
        _ => day
            .parse()
            .map_err(|_| bad("expected --day as YYYY-MM-DD, today or yesterday"))?,
    };
    Ok((
        Some(start(date.into(), zone)?),
        Some(start(next(date, 1)?.into(), zone)?),
    ))
}

fn start(time: DateTime, zone: &TimeZone) -> Result<i64> {
    time.to_zoned(zone.clone())
        .map(|time| time.timestamp().as_millisecond())
        .map_err(|_| bad("invalid time"))
}

fn at(text: &str, zone: &TimeZone) -> Result<i64> {
    if let Ok(ms) = text.parse::<i64>() {
        return Ok(ms);
    }
    if let Ok(time) = text.parse::<Timestamp>() {
        return Ok(time.as_millisecond());
    }
    let local = text
        .parse::<DateTime>()
        .or_else(|_| text.parse::<Date>().map(DateTime::from))
        .map_err(|_| bad("expected a date, a date and time, or epoch milliseconds"))?;
    start(local, zone)
}

/// Hours, minutes and seconds, as a player shows them.
fn length(ms: &Value) -> String {
    let Some(ms) = ms.as_i64() else {
        return "?".into();
    };
    let seconds = ms / 1000;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

fn share(row: &Value) -> String {
    let heard = length(&row["heard_ms"]);
    let part = match row["heard_percent"].as_f64() {
        Some(percent) => format!(
            "{percent}% heard ({heard} of {})",
            length(&row["duration_ms"])
        ),
        None => format!("{heard} heard, length unknown"),
    };
    let done = if row["completed"] == true {
        ", completed"
    } else {
        ""
    };
    format!(
        "{part}{done}, {} spent listening",
        length(&row["listened_ms"])
    )
}

fn chapter(row: &Value) -> String {
    match row["chapter_index"].as_u64() {
        Some(index) => format!("chapter {index} {}", row["chapter_title"]),
        None => "no chapters".into(),
    }
}

pub(super) fn display(value: &Value, zone: &TimeZone) -> String {
    let rows = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let when = |ms: &Value, form: &str| {
        ms.as_i64()
            .and_then(|ms| Timestamp::from_millisecond(ms).ok())
            .map(|at| at.to_zoned(zone.clone()).strftime(form).to_string())
            .unwrap_or_default()
    };
    let mut out = String::new();
    for book in rows(&value["coverage"]) {
        let _ = writeln!(
            out,
            "{}  {}  {}",
            book["artifact_id"].as_str().unwrap_or_default(),
            book["artifact_title"],
            share(&book)
        );
        if book["chapter_count"] != 0 {
            let _ = writeln!(
                out,
                "  {} of {} chapters completed; played (index from zero):",
                book["chapters_completed"], book["chapter_count"]
            );
        }
        for part in rows(&book["chapters"]) {
            let _ = writeln!(out, "  {}  {}", chapter(&part), share(&part));
        }
    }
    if out.is_empty() {
        return "Nothing recorded.".into();
    }
    out.push_str("Sessions, latest first:\n");
    for s in rows(&value["sessions"]) {
        let _ = writeln!(
            out,
            "  {}-{}  {}  {}  {} to {}  {}",
            when(&s["started_at_ms"], "%a %Y-%m-%d %H:%M"),
            when(&s["ended_at_ms"], "%H:%M"),
            s["artifact_title"],
            chapter(&s),
            length(&s["position_start_ms"]),
            length(&s["position_end_ms"]),
            s["client"].as_str().unwrap_or_default(),
        );
    }
    if value["more"] == true {
        out.push_str("  Older sessions are left out: raise --limit.\n");
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn asked(words: &[&str]) -> Result<(Option<i64>, Option<i64>)> {
        let argv: Vec<_> = words.iter().map(|word| (*word).to_owned()).collect();
        let zone = TimeZone::get("Europe/Oslo").unwrap();
        // Thursday 25 December 2026, 00:30 there.
        window(&mut Args::parse(&argv)?, &zone, 1_798_155_000_000)
    }

    #[test]
    fn a_day_is_the_hosts_own_and_times_are_read_in_its_zone() {
        const DAY: i64 = 86_400_000;
        let midnight = 1_798_153_200_000;
        assert_eq!(asked(&[]).unwrap(), (None, None));
        let today = (Some(midnight), Some(midnight + DAY));
        assert_eq!(asked(&["--day", "today"]).unwrap(), today);
        assert_eq!(asked(&["--day", "2026-12-25"]).unwrap(), today);
        let yesterday = (Some(midnight - DAY), Some(midnight));
        assert_eq!(asked(&["--day", "yesterday"]).unwrap(), yesterday);
        // The clocks go forward: 23 hours.
        let (from, to) = asked(&["--day", "2026-03-29"]).unwrap();
        assert_eq!(to.unwrap() - from.unwrap(), DAY - 3_600_000);
        let hour = Some(midnight + 3_600_000);
        for since in ["2026-12-25T01:00", "2026-12-25T00:00:00Z", "1798156800000"] {
            assert_eq!(asked(&["--since", since]).unwrap().0, hour, "{since}");
        }
        assert_eq!(asked(&["--until", "2026-12-25"]).unwrap().1, Some(midnight));
        for bad in [
            &["--day", "sunday"][..],
            &["--since", "soon"],
            &["--day", "today", "--until", "5"],
        ] {
            assert!(asked(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_answer_reads_as_what_was_heard_and_when() {
        let part = json!({"chapter_index": 1, "chapter_title": "Breath", "duration_ms": 600_000,
            "heard_ms": 450_000, "heard_percent": 75.0, "listened_ms": 300_000, "completed": false});
        let mut book = part.clone();
        book["artifact_id"] = json!("a1");
        book["artifact_title"] = json!("Voice");
        book["chapter_count"] = json!(9);
        book["chapters_completed"] = json!(0);
        book["chapters"] = json!([part]);
        let session = json!({"artifact_title": "Voice", "chapter_index": 1, "chapter_title": "Breath",
            "started_at_ms": 1_798_155_000_000_i64, "ended_at_ms": 1_798_155_300_000_i64,
            "position_start_ms": 0, "position_end_ms": 450_000, "client": "ios"});
        let said = display(
            &json!({"coverage": [book], "sessions": [session], "more": false}),
            &TimeZone::UTC,
        );
        for expected in [
            "a1  \"Voice\"  75% heard (7:30 of 10:00), 5:00 spent listening",
            "0 of 9 chapters completed",
            "  chapter 1 \"Breath\"  75% heard",
            "Thu 2026-12-24 23:30-23:35  \"Voice\"  chapter 1 \"Breath\"  0:00 to 7:30  ios",
        ] {
            assert!(said.contains(expected), "{expected}\n{said}");
        }
        assert_eq!(display(&json!({}), &TimeZone::UTC), "Nothing recorded.");
    }
}

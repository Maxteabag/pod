//! A stored schedule in words: "Every night at 03:00" for `0 3 * * *`.

use chrono::{Days, NaiveDate, Utc};
use clarp_core::i18n::{self, format};
use clarp_core::{time_format, tr};

// i18n-screen: janitors

/// How often something runs when it waits a fixed time.
pub fn every(seconds: u64) -> String {
    match seconds {
        0 => String::new(),
        86_400 => tr!("Every day"),
        // i18n: Janitors, how often one runs, in hours
        n if n.is_multiple_of(3600) => tr!("Every hour" | "Every {n} hours" % n / 3600),
        // i18n: Janitors, how often one runs, in minutes
        n if n.is_multiple_of(60) => tr!("Every minute" | "Every {n} minutes" % n / 60),
        // i18n: Janitors, how often one runs, in seconds
        n => tr!("Every second" | "Every {n} seconds" % n),
    }
}

fn clock(hour: u32, minute: u32) -> String {
    time_format::clock_time(&format!("2026-01-01T{hour:02}:{minute:02}:00Z"), &Utc)
}

fn number(field: &str, most: u32) -> Option<u32> {
    field.parse().ok().filter(|n| *n <= most)
}

/// A five-field schedule in words, or nothing for one that takes more than a
/// line to say.
pub fn cron(expression: &str) -> Option<String> {
    let expression = match expression.trim() {
        "@hourly" => "0 * * * *",
        "@daily" | "@midnight" => "0 0 * * *",
        "@weekly" => "0 0 * * 0",
        "@monthly" => "0 0 1 * *",
        other => other,
    };
    let fields: Vec<&str> = expression.split_whitespace().collect();
    let [minute, hour, day, month, weekday] = fields[..] else {
        return None;
    };
    if month != "*" {
        return None;
    }
    if hour == "*" && day == "*" && weekday == "*" {
        if minute == "*" {
            return Some(every(60));
        }
        if let Some(step) = minute.strip_prefix("*/") {
            return number(step, 59)
                .filter(|n| *n > 0)
                .map(|n| every(u64::from(n) * 60));
        }
        return number(minute, 59).map(|_| every(3600));
    }
    let minute = number(minute, 59)?;
    if let Some(step) = hour.strip_prefix("*/") {
        let step = number(step, 23).filter(|n| *n > 0)?;
        return (day == "*" && weekday == "*").then(|| every(u64::from(step) * 3600));
    }
    let hour = number(hour, 23)?;
    let at = clock(hour, minute);
    match (day, weekday) {
        // i18n: Janitors, when one runs; {} is a clock time in the small hours ("03:00")
        ("*", "*") if hour < 5 => Some(tr!("Every night at {}", at)),
        // i18n: Janitors, when one runs; {} is a clock time ("14:00")
        ("*", "*") => Some(tr!("Every day at {}", at)),
        // i18n: Janitors, when one runs: Monday to Friday; {} is a clock time ("08:00")
        ("*", "1-5") => Some(tr!("Every weekday at {}", at)),
        ("*", one) => {
            let sunday = NaiveDate::from_ymd_opt(2026, 1, 4)?;
            let day = sunday.checked_add_days(Days::new(u64::from(number(one, 7)?)))?;
            let name = format::weekday(i18n::current(), day);
            // i18n: Janitors, when one runs; {0} is a day of the week ("Monday"), {1} a clock time ("08:00")
            Some(tr!("Every {0} at {1}", name, at))
        }
        (one, "*") => {
            let day = number(one, 31).filter(|n| *n > 0)?;
            // i18n: Janitors, when one runs; {0} is a day of the month (1 to 31), {1} a clock time ("08:00")
            Some(tr!("Day {0} of every month at {1}", day, at))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedules_read_as_words() {
        time_format::set_clock_24h(true);
        for (stored, words) in [
            ("0 3 * * *", "Every night at 03:00"),
            ("30 14 * * *", "Every day at 14:30"),
            ("0 8 * * 1-5", "Every weekday at 08:00"),
            ("0 8 1 * *", "Day 1 of every month at 08:00"),
            ("*/15 * * * *", "Every 15 minutes"),
            ("0 */6 * * *", "Every 6 hours"),
            ("@hourly", "Every hour"),
        ] {
            assert_eq!(cron(stored).as_deref(), Some(words), "{stored}");
        }
        assert!(cron("0 8 * * 1").unwrap().contains("Monday"));
        assert_eq!(cron("0 8 * * 7"), cron("0 8 * * 0"));
        for odd in [
            "",
            "0 3 * *",
            "0 3 1 6 *",
            "0 3,9 * * *",
            "61 * * * *",
            "0 3 13 * 5",
        ] {
            assert_eq!(cron(odd), None, "{odd}");
        }
        assert_eq!(every(1800), "Every 30 minutes");
        assert_eq!(every(86_400), "Every day");
    }
}

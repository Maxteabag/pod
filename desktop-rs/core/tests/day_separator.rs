//! The transcript's day lines, in every shipped language. One test: the
//! language is the process's own.

use chrono::{FixedOffset, TimeZone};
use clarp_core::{i18n, time_format::day_separator};

#[test]
fn day_lines_follow_the_readers_language_and_time_zone() {
    let zone = FixedOffset::east_opt(2 * 3600).unwrap();
    let now = zone.with_ymd_and_hms(2026, 12, 24, 9, 0, 0).unwrap();
    let expected = [
        ("en", ["Today", "Yesterday", "June 12", "Jun 12, 2025"]),
        ("nb", ["I dag", "I går", "12. juni", "12. juni 2025"]),
        ("zh-Hans", ["今天", "昨天", "6月12日", "2025年6月12日"]),
        ("hi", ["आज", "कल", "12 जून", "12 जून 2025"]),
        ("es", ["Hoy", "Ayer", "12 de junio", "12 jun 2025"]),
        ("fr", ["Aujourd’hui", "Hier", "12 juin", "12 juin 2025"]),
    ];
    assert_eq!(expected.len(), i18n::LANGUAGES.len());
    let mut wrong = Vec::new();
    for (tag, days) in expected {
        i18n::set_current(tag);
        assert_eq!(i18n::current(), tag);
        let shown = [
            "2026-12-24T06:00:00Z",
            "2026-12-23T12:00:00Z",
            "2026-06-12T12:00:00Z",
            "2025-06-12T12:00:00Z",
        ]
        .map(|at| day_separator(at, "", &now));
        if shown != days {
            wrong.push(format!("{tag}: {shown:?}, expected {days:?}"));
        }
    }
    i18n::set_current("en");
    assert!(wrong.is_empty(), "{wrong:#?}");

    // 22:30 UTC is already the next day two hours east.
    assert_eq!(
        day_separator("2026-12-23T22:30:00Z", "2026-12-23T21:30:00Z", &now),
        "Today"
    );
    assert_eq!(
        day_separator("2026-12-23T21:30:00Z", "2026-12-22T22:30:00Z", &now),
        ""
    );
}

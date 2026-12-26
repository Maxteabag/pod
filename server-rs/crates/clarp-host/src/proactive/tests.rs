use clarp_actor::conversation::{ReadAt, ReadInto, Versioned};
use clarp_kernel::conversation::{Entry, Message, Notice, Reply, ToolCall, ToolStatus};
use clarp_kernel::turn::Origin;
use serde_json::json;

use super::audit;
use super::exchanges::{self, Exchange};
use super::held::{self, Held};
use super::ledger::{self, Ledger, Said};
use super::lingering::{self, Answer};
use super::second_thought::{Thought, limits_told, released};
use super::*;

#[test]
fn both_tracks_are_off_and_on_a_frontier_model_until_the_owner_says_otherwise() {
    let settings = Settings::read(|_| None, || DEFAULT_PROVIDER);
    assert_eq!(settings, Settings::default());
    assert!(!settings.second_thought);
    assert!(!settings.lingering);
    assert_eq!(settings.provider, "claude");
    assert_eq!(settings.model, "claude-opus-5-6");
    assert_eq!((settings.quiet_start, settings.quiet_end), (22, 8));
    assert_eq!(settings.daily_budget, 4);
    // On a computer without that tool the one there is runs them, on its own model.
    let other = Settings::read(|_| None, || "codex");
    assert_eq!(
        (other.provider.as_str(), other.model.as_str()),
        ("codex", "")
    );
    let told = settings.told(0);
    assert_eq!(told["second_thought_enabled"], false);
    assert_eq!(told["lingering_enabled"], false);
    assert_eq!(told["taps_today"], 0);
}

#[test]
fn a_change_takes_what_it_names_keeps_the_rest_and_refuses_what_is_no_value() {
    let mut settings = Settings::default();
    settings
        .apply(&json!({"second_thought_enabled": true, "quiet_hours_end": 7, "taps_today": 3}))
        .unwrap();
    assert!(settings.second_thought);
    assert!(!settings.lingering);
    assert_eq!(settings.quiet_end, 7);
    let stored = settings.stored();
    let again = Settings::read(
        |key| {
            stored
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.as_str())
        },
        || DEFAULT_PROVIDER,
    );
    assert_eq!(again, settings);
    for bad in [
        json!({"second_thought_enabled": "yes"}),
        json!({"quiet_hours_start": 24}),
        json!({"daily_budget": 51}),
        json!({"provider": "grok"}),
        json!({"model": ""}),
        json!([1]),
    ] {
        let mut copy = settings.clone();
        assert!(copy.apply(&bad).is_err(), "{bad}");
    }
    // A model is its tool's: another tool starts with its own unless one is named with it.
    let mut other = settings.clone();
    other.apply(&json!({"provider": "codex"})).unwrap();
    assert_eq!(
        (other.provider.as_str(), other.model.as_str()),
        ("codex", "")
    );
    assert_eq!(other.model_asked(), None);
    let named = json!({"provider": "agy-acp", "model": "gemini-4-neon-high"});
    other.apply(&named).unwrap();
    assert_eq!(other.model, "gemini-4-neon-high");
    // Only what a request changed is stored: what nobody chose is not made a choice.
    let mut on = Settings::default();
    on.apply(&json!({"lingering_enabled": true, "model": DEFAULT_MODEL}))
        .unwrap();
    let writes = on.changed_since(&Settings::default());
    assert_eq!(
        writes,
        [("proactive.lingering_enabled".to_owned(), "true".to_owned())]
    );
    // What is stored badly reads as the default.
    let read = Settings::read(
        |key| (key == "proactive.quiet_hours_start").then_some("99"),
        || DEFAULT_PROVIDER,
    );
    assert_eq!(read.quiet_start, 22);
}

#[test]
fn an_agent_follows_the_global_switch_unless_it_chose_on_or_off() {
    for global in [false, true] {
        assert_eq!(Choice::Default.effective(global), global);
        assert!(Choice::On.effective(global));
        assert!(!Choice::Off.effective(global));
    }
    assert_eq!(Choice::parse("ON"), Some(Choice::On));
    assert_eq!(Choice::parse("default"), Some(Choice::Default));
    assert_eq!(Choice::parse("sometimes"), None);
}

#[test]
fn helpers_janitors_archived_internal_and_bound_agents_are_never_read() {
    let base = AgentRecord {
        agent_id: "a".into(),
        session: "a".into(),
        ..AgentRecord::default()
    };
    assert!(eligible(&base));
    let excluded: [fn(&mut AgentRecord); 7] = [
        |r| r.role = "helper".into(),
        |r| r.helper_chat = true,
        |r| r.is_janitor = true,
        |r| r.is_oracle_internal = true,
        |r| r.archived_at_ms = Some(1),
        |r| r.codex_provider = "own".into(),
        |r| r.agy_provider = "own".into(),
    ];
    for change in excluded {
        let mut record = base.clone();
        change(&mut record);
        assert!(!eligible(&record), "{record:?}");
    }
}

#[test]
fn quiet_hours_run_across_midnight_and_the_same_hour_twice_is_never_quiet() {
    let quiet_at: Vec<u8> = (0..24).filter(|hour| quiet(*hour, 22, 8)).collect();
    assert_eq!(quiet_at, vec![0, 1, 2, 3, 4, 5, 6, 7, 22, 23]);
    let day: Vec<u8> = (0..24).filter(|hour| quiet(*hour, 9, 17)).collect();
    assert_eq!(day, (9..17).collect::<Vec<u8>>());
    assert!((0..24).all(|hour| !quiet(hour, 5, 5)));
}

#[test]
fn the_fleet_gets_no_more_taps_a_day_than_the_budget_and_a_new_day_starts_at_none() {
    let mut ledger = Ledger::default();
    assert!((0..4).all(|_| ledger.take("2026-12-25", 4)));
    assert!(!ledger.take("2026-12-25", 4));
    assert_eq!(ledger.taps_on("2026-12-25"), 4);
    assert_eq!(ledger.taps_on("2026-12-26"), 0);
    assert!(ledger.take("2026-12-26", 4));
    assert_eq!(ledger.taps, 1);
    assert!(!Ledger::default().take("2026-12-26", 0));
}

#[test]
fn a_tap_that_reached_nobody_is_given_back_on_its_own_day_only_and_the_day_keeps_what_was_said() {
    let mut ledger = Ledger::default();
    assert!(ledger.take("2026-12-25", 1));
    ledger.give_back("2026-12-24");
    assert!(!ledger.take("2026-12-25", 1));
    ledger.give_back("2026-12-25");
    assert!(ledger.take("2026-12-25", 1));
    ledger.said.push(Said {
        text: "Ask first.".into(),
        ..Said::default()
    });
    assert_eq!(ledger.said_on("2026-12-25").len(), 1);
    assert!(ledger.said_on("2026-12-26").is_empty());
    assert!(ledger.take("2026-12-26", 1));
    assert!(ledger.said.is_empty());
}

#[test]
fn a_tap_is_limited_in_quiet_hours_and_once_the_budget_is_spent_and_at_no_other_time() {
    let settings = Settings::default();
    for hour in 0..24 {
        for taps in 0..6 {
            let expected = if settings.quiet_at(hour) {
                Some(Limit::QuietHours)
            } else if taps >= 4 {
                Some(Limit::BudgetSpent)
            } else {
                None
            };
            assert_eq!(Limit::now(&settings, hour, taps), expected, "{hour} {taps}");
        }
    }
}

fn finding(turn: u64, message: &str) -> Held {
    Held {
        agent_id: "a".into(),
        conversation_id: "c".into(),
        turn,
        ended_at_ms: 4_000,
        found_at_ms: 5_000,
        because: "quiet hours".into(),
        message: message.into(),
        note: "a new fact".into(),
        not_before_ms: 0,
    }
}

#[test]
fn held_findings_lie_in_a_private_file_one_a_turn_until_they_are_let_go() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = scratch("held");
    assert!(held::all(&dir).is_empty());
    held::keep(&dir, finding(1, "one"));
    held::keep(&dir, finding(2, "two"));
    held::keep(&dir, finding(1, "one, later"));
    // The turns of another conversation have the same numbers.
    let elsewhere = Held {
        conversation_id: "d".into(),
        ..finding(1, "elsewhere")
    };
    held::keep(&dir, elsewhere.clone());
    let waits = [
        finding(1, "one, later"),
        finding(2, "two"),
        elsewhere.clone(),
    ];
    assert_eq!(held::all(&dir), waits);
    let path = dir.join(held::HELD_FILE);
    assert_eq!(held::read_file(&path), waits);
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    held::let_go(&dir, &finding(1, ""));
    assert_eq!(held::read_file(&path), [finding(2, "two"), elsewhere]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_model_is_told_the_limits_as_they_stand() {
    let settings = Settings::default();
    let said = [Said {
        at_ms: 1_000,
        session: "aquaria".into(),
        text: "Ask first.".into(),
    }];
    let open = limits_told(&settings, 12, 1, &said);
    assert!(open.contains("at most 4 messages"), "{open}");
    assert!(open.contains("Today they got 1; 3 left."), "{open}");
    assert!(open.contains("#aquaria: Ask first."), "{open}");
    assert!(!open.contains("quiet hours"), "{open}");
    assert!(!open.contains("is kept"), "{open}");
    let quiet = limits_told(&settings, 23, 0, &[]);
    assert!(quiet.contains("quiet hours, until 08:00."), "{quiet}");
    assert!(quiet.contains("What you find now is kept"), "{quiet}");
    let spent = limits_told(&settings, 12, 4, &[]);
    assert!(spent.contains("0 left."), "{spent}");
    assert!(spent.contains("What you find now is kept"), "{spent}");
}

#[test]
fn a_held_finding_is_judged_by_what_it_checked_what_else_waits_and_what_was_said_since() {
    let rows = numbered(vec![
        said("m1", "Can I cancel now?", 1),
        answered("r1", "Yes.", 1, Origin::User),
        said("m2", "I sent the letter.", 2),
        answered("r2", "Good.", 2, Origin::User),
    ]);
    let mut found = finding(1, "Your contract says three months.");
    found.ended_at_ms = 2_000;
    let others = [finding(7, "The invoice is due.")];
    let read = released(&found, &others, &rows, true, "Saturday 08:00", "LIMITS");
    let part = |name: &str| {
        let after = read.split(&format!("<{name}")).nth(1).unwrap();
        after.split(&format!("</{name}>")).next().unwrap()
    };
    assert!(read.starts_with("It is now Saturday 08:00, local time. LIMITS"));
    assert!(
        part("also_waiting").contains("The invoice is due."),
        "{read}"
    );
    assert!(part("checked").contains("Can I cancel now?"), "{read}");
    assert!(!part("checked").contains("I sent the letter."), "{read}");
    assert!(
        part("found").contains("held_because=\"quiet hours\""),
        "{read}"
    );
    assert!(part("found").contains("three months."), "{read}");
    assert!(part("since").contains("I sent the letter."), "{read}");
    assert!(!part("since").contains("Can I cancel now?"), "{read}");

    // In a conversation begun since, its turn is none of the turns with the same number.
    let read = released(&found, &[], &rows, false, "Saturday 08:00", "LIMITS");
    assert!(read.contains("(nothing)"), "{read}");
    assert!(read.contains("(No longer among the newest messages of the chat.)"));
    assert!(read.contains("(The user began a new conversation with this agent.)"));
    assert!(read.contains("Can I cancel now?"), "{read}");
}

fn row(entry: Entry, revision: u64, turn: Option<u64>) -> Versioned {
    let mut row = Versioned::of(entry, revision, i64::try_from(revision).unwrap() * 1000);
    row.turn_number = turn;
    row
}

fn said(id: &str, text: &str, turn: u64) -> Versioned {
    row(
        Entry::Message(Message {
            id: id.into(),
            text: text.into(),
            ..Message::default()
        }),
        0,
        Some(turn),
    )
}

fn answered(id: &str, text: &str, turn: u64, origin: Origin) -> Versioned {
    row(
        Entry::Reply(Reply {
            id: id.into(),
            turn,
            text: text.into(),
            origin,
            ..Reply::default()
        }),
        0,
        Some(turn),
    )
}

fn tool(id: &str, turn: u64, command: &str, output: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        turn,
        name: "Bash".into(),
        input: json!({"command": command}),
        status: ToolStatus::Ok,
        output: Some(output.into()),
        ..ToolCall::default()
    }
}

/// Numbers the rows in their order, as a conversation's revisions are.
fn numbered(mut rows: Vec<Versioned>) -> Vec<Versioned> {
    for (at, row) in rows.iter_mut().enumerate() {
        row.revision = at as u64 + 1;
        row.ts_ms = (at as i64 + 1) * 1000;
    }
    rows
}

#[test]
fn rapid_messages_before_one_answer_are_one_exchange_and_other_agents_turns_are_no_answer() {
    let agent = Origin::Agent {
        agent_id: "other".into(),
    };
    let mut asked_by_agent = said("m-agent", "coordinate please", 3);
    if let Entry::Message(message) = &mut asked_by_agent.entry {
        message.origin = agent.clone();
    }
    let mut coordination = answered("r-coord", "done for the other agent", 3, agent.clone());
    coordination.coordination = Some("other".into());
    let rows = numbered(vec![
        said("m1", "Can I return a lamp within 14 days?", 1),
        said("m2", "I mean the one from Acme", 2),
        answered("r1", "Yes, 14 days.", 1, Origin::User),
        answered("r2", "The store policy says 14 days.", 2, Origin::User),
        asked_by_agent,
        coordination,
        answered("r-agent", "agent turn reply", 3, agent),
        said("m4", "Thanks", 4),
        answered("r4", "You're welcome.", 4, Origin::User),
    ]);
    let all = exchanges::pair(&rows);
    assert_eq!(all.len(), 2, "{all:?}");
    assert_eq!(
        all[0].user,
        "Can I return a lamp within 14 days?\nI mean the one from Acme"
    );
    assert_eq!(all[0].turns, vec![1, 2]);
    assert_eq!(
        all[0].reply(),
        "Yes, 14 days.\n\nThe store policy says 14 days."
    );
    assert_eq!(all[1].user, "Thanks");
    assert_eq!(all[1].reply(), "You're welcome.");
    assert_eq!(all[1].revision, 9);
}

#[test]
fn a_message_steered_into_a_running_turn_joins_its_exchange_and_the_tools_come_along() {
    let mut steered = said("m2", "also check the README", 2);
    steered.read_into = Some(ReadInto {
        trace_id: "t1".into(),
        turn: 1,
        at: ReadAt::Steer,
    });
    let mut working = answered("r1a", "Reading the files.", 1, Origin::User);
    working.commentary = true;
    working.tools = vec![tool("t-ls", 1, "ls -la", "a.txt README.md")];
    let mut running = tool("t-run", 1, "sleep 99", "");
    running.status = ToolStatus::Running;
    let rows = numbered(vec![
        said("m1", "What files are there?", 1),
        working,
        steered,
        row(
            Entry::Tool(tool("t-cat", 1, "cat README.md", "# Title")),
            0,
            Some(1),
        ),
        row(Entry::Tool(running), 0, Some(1)),
        answered("r1b", "Two files: a.txt and README.md.", 1, Origin::User),
    ]);
    let all = exchanges::pair(&rows);
    assert_eq!(all.len(), 1, "{all:?}");
    assert_eq!(all[0].user, "What files are there?\nalso check the README");
    assert_eq!(all[0].reply(), "Two files: a.txt and README.md.");
    assert_eq!(
        all[0].tools,
        vec![
            "Bash [ok]: ls -la -> a.txt README.md".to_owned(),
            "Bash [ok]: cat README.md -> # Title".to_owned(),
        ]
    );
    let shown = exchanges::transcript(&all, 0, |_| "2026-12-25 10:00".into());
    assert!(
        shown.contains("(Agent tool calls during this turn, abbreviated:)\n- Bash [ok]: ls -la")
    );
    assert!(shown.contains("Agent (the quick reply): Two files"));
}

/// The check was shown the first calls of a long turn and not told of the rest: its tests and
/// its push read as work the agent had skipped.
#[test]
fn a_second_thought_sees_how_a_long_turn_ended_and_what_it_is_not_shown() {
    let more = 5;
    let calls = exchanges::TOOLS_KEPT + more;
    let mut rows = vec![said("m1", "Fix it and push.", 1)];
    rows.extend((1..=calls).map(|at| {
        let call = tool(&format!("t-{at}"), 1, &format!("step {at} of it"), "done");
        row(Entry::Tool(call), 0, Some(1))
    }));
    rows.push(answered("r1", "Pushed.", 1, Origin::User));
    let all = exchanges::pair(&numbered(rows));
    let shown = exchanges::transcript(&all, 0, |_| "t".into());
    assert!(shown.contains(&format!("step {calls} of it")));
    assert!(shown.contains(&format!("(the {more} calls before these are not shown)")));
    assert!(!shown.contains(&format!("step {more} of it")));
    assert!(shown.contains(&format!("step {} of it", more + 1)));
}

#[test]
fn a_second_thought_sees_ten_exchanges_before_its_own_shortened() {
    let mut all: Vec<Exchange> = Vec::new();
    for at in 0..14 {
        let rows = numbered(vec![
            said("m", &format!("question {at}"), 1),
            answered("r", &"x".repeat(3000), 1, Origin::User),
        ]);
        all.extend(exchanges::pair(&rows));
    }
    let shown = exchanges::transcript(&all, 13, |_| "t".into());
    assert!(!shown.contains("question 2\n"));
    assert!(shown.contains("question 3"));
    assert!(shown.contains("[…500 chars cut]"));
    assert!(shown.ends_with(&"x".repeat(3000)));
}

#[test]
fn lingering_reads_what_is_new_since_its_cursor_and_a_new_chat_back_one_day() {
    let rows = numbered(vec![
        said("m1", "old", 1),
        answered("r1", "old answer", 1, Origin::User),
        said("m2", "new", 2),
        answered("r2", "new answer", 2, Origin::User),
        said("m3", "unanswered", 3),
    ]);
    let all = exchanges::pair(&rows);
    let new = lingering::fresh(all.clone(), Some(2), 0);
    assert_eq!(
        new.iter().map(|e| e.user.as_str()).collect::<Vec<_>>(),
        ["new"]
    );
    let day = 24 * 60 * 60 * 1000;
    assert_eq!(lingering::fresh(all.clone(), None, 2500 + day).len(), 1);
    assert_eq!(lingering::fresh(all, None, 0).len(), 2);
}

#[test]
fn lingering_is_told_the_date_with_its_day_and_time_zone_and_knows_a_new_day() {
    let oslo = jiff::tz::TimeZone::get("Europe/Oslo").unwrap();
    let at = |text: &str| {
        let at: jiff::Timestamp = text.parse().unwrap();
        (at.as_millisecond(), at.to_zoned(oslo.clone()))
    };
    let (_, summer) = at("2026-07-03T06:05:00Z");
    assert_eq!(
        lingering::moment(&summer),
        "Friday 3 July 2026, 08:05 (Europe/Oslo, UTC+02:00)"
    );
    // The day is the local one: 23:30 UTC is already the next day there.
    let (late, _) = at("2026-12-26T22:30:00Z");
    let (_, after_midnight) = at("2026-12-26T23:30:00Z");
    assert!(!lingering::same_day(late, &after_midnight));
    let (_, evening) = at("2026-12-26T22:45:00Z");
    assert!(lingering::same_day(late, &evening));
}

#[test]
fn lingering_reads_the_taps_that_were_delivered_and_whose_they_were() {
    let notice = |id: &str, text: &str| {
        Entry::Notice(Notice {
            id: id.into(),
            turn: None,
            code: Notice::SYSTEM.into(),
            text: text.into(),
            trace_id: None,
            kind: None,
        })
    };
    let rows = numbered(vec![
        row(
            notice("proactive-lingering-a-1", "A swing dance on Sunday."),
            0,
            None,
        ),
        row(notice("call:1", "The call ended."), 0, None),
        row(
            notice("proactive-second_thought-a-2", "The port is taken."),
            0,
            None,
        ),
    ]);
    let taps: Vec<String> = exchanges::taps(&rows).map(|(_, text)| text).collect();
    assert_eq!(
        taps,
        [
            "You told the user: A swing dance on Sunday.",
            "A check of the agent's answer told the user: The port is taken."
        ]
    );
}

/// A finding is weighed against all that came since, and against nothing where nothing did.
#[test]
fn what_came_after_a_checked_turn_is_the_exchanges_and_taps_since() {
    let notice = |id: &str, text: &str| {
        Entry::Notice(Notice {
            id: id.into(),
            turn: None,
            code: Notice::SYSTEM.into(),
            text: text.into(),
            trace_id: None,
            kind: None,
        })
    };
    let tap = notice("proactive-lingering-a-ff", "Worth a look: the README.");
    let call = notice("call:1", "The call ended.");
    let rows = numbered(vec![
        said("m1", "Which port?", 1),
        said("m2", "For the Host", 2),
        answered("r1", "8080.", 1, Origin::User),
        answered("r2", "7690 for the Host.", 2, Origin::User),
        row(tap, 0, None),
        row(call, 0, None),
        said("m3", "Now the tests", 3),
    ]);
    let since =
        |rows: &[Versioned], turn, ended| exchanges::since(rows, turn, ended, |ms| format!("{ms}"));
    assert_eq!(since(&rows[..4], 2, 4000), None);
    // What a later turn answered to the same words came after the turn that is checked.
    assert_eq!(
        since(&rows[..4], 1, 3000).unwrap(),
        "Agent, to the rest of the same words: 7690 for the Host."
    );
    assert_eq!(
        since(&rows, 2, 4000).unwrap(),
        "[5000] You told the user: Worth a look: the README.\n\n\
         [7000] User: Now the tests\n\nAgent: (has not answered this yet)"
    );
    // A turn that is no longer among the rows read has only newer ones after it.
    assert!(
        since(&rows[6..], 1, 3000)
            .unwrap()
            .contains("Now the tests")
    );
}

#[test]
fn both_tracks_are_told_the_time_they_have_the_helpers_and_what_they_never_do() {
    let minutes = format!("ended after {} minutes", WITHIN.as_secs() / 60);
    for said in [
        minutes.as_str(),
        "`pod-sub-agent`",
        "send an email or message to other people",
        "spend money",
        "force-push",
        "delete or overwrite",
        "files a running agent is working on",
    ] {
        assert!(REACH.contains(said), "{said}");
    }
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "clarp-proactive-{name}-{}-{}",
        std::process::id(),
        jiff::Timestamp::now().as_nanosecond()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn the_notebook_keeps_the_version_it_replaces_so_no_change_wipes_it() {
    let dir = scratch("notebook");
    assert_eq!(ledger::notebook(&dir), "");
    assert!(ledger::keep_notebook(&dir, "# Notes\n- first").unwrap());
    assert!(!dir.join(ledger::NOTEBOOK_BACKUP).exists());
    assert!(!ledger::keep_notebook(&dir, "# Notes\n- first").unwrap());
    assert!(ledger::keep_notebook(&dir, "# Notes\n- second").unwrap());
    assert_eq!(ledger::notebook(&dir), "# Notes\n- second");
    assert_eq!(
        std::fs::read_to_string(dir.join(ledger::NOTEBOOK_BACKUP)).unwrap(),
        "# Notes\n- first"
    );
    let leftovers: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn answers_are_read_as_silence_unless_they_speak_words_and_keep_the_models_note() {
    let read = |answer: &str| Thought::read(answer).map(|thought| (thought.message, thought.note));
    assert_eq!(
        read(
            r#"{"speak": true, "message": " On second thought: X. ", "private_note": "new fact"}"#
        ),
        Some((
            Some("On second thought: X.".to_owned()),
            "new fact".to_owned()
        ))
    );
    assert_eq!(
        read(r#"{"speak": true, "message": "", "private_note": ""}"#),
        Some((None, String::new()))
    );
    assert_eq!(
        read(r#"{"speak": false, "message": "x", "private_note": "nothing new"}"#),
        Some((None, "nothing new".to_owned()))
    );
    assert_eq!(read("not json"), None);
    let later = |answer: &str| Thought::read(answer).unwrap().later;
    assert!(later(r#"{"speak": false, "later": true, "message": ""}"#));
    assert!(!later(r#"{"speak": false, "message": ""}"#));
    let answer = Answer::read(
        r##"{"messages": [{"chat": "#aquaria", "text": "Ask first."}, {"chat": "", "text": "x"}],
            "notebook": "", "private_note": "worth one tap"}"##,
    )
    .unwrap();
    assert_eq!(
        answer.messages,
        vec![("#aquaria".to_owned(), "Ask first.".to_owned())]
    );
    assert!(answer.notebook.is_empty());
    assert_eq!(answer.note, "worth one tap");
}

fn audited(turn: u64, outcome: &str, note: &str) -> audit::Entry {
    audit::Entry {
        turn_id: Some(turn),
        outcome: outcome.into(),
        private_note: note.into(),
        ..audit::Entry::default()
    }
}

#[test]
fn the_audit_trail_is_off_until_the_owner_turns_it_on_and_writes_nothing_while_it_is_off() {
    let mut settings = Settings::read(|_| None, || DEFAULT_PROVIDER);
    assert!(!settings.audit_log);
    assert_eq!(settings.told(0)["audit_log"], false);
    let dir = scratch("audit-off");
    audit::keep(&dir, settings.audit_log, &audited(1, "silent", "n")).unwrap();
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

    assert!(settings.apply(&json!({"audit_log": "yes"})).is_err());
    settings.apply(&json!({"audit_log": true})).unwrap();
    assert!(settings.audit_log);
    assert!(!settings.second_thought && !settings.lingering);
    let stored = settings.stored();
    let again = Settings::read(
        |key| {
            let kept = stored.iter().find(|(stored, _)| stored == key);
            kept.map(|(_, value)| value.as_str())
        },
        || DEFAULT_PROVIDER,
    );
    assert_eq!(again, settings);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_audit_trail_keeps_the_last_checks_in_a_private_file_until_it_is_cleared() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = scratch("audit-on");
    let most = u64::try_from(audit::MOST_ENTRIES).unwrap();
    for turn in 0..most + 5 {
        let outcome = if turn % 2 == 0 { "spoke" } else { "silent" };
        audit::keep(&dir, true, &audited(turn, outcome, &format!("why {turn}"))).unwrap();
    }
    let path = dir.join(audit::AUDIT_FILE);
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let all = audit::newest(&dir, usize::MAX).unwrap();
    assert_eq!(all.len(), audit::MOST_ENTRIES);
    assert_eq!(
        all[0],
        audited(most + 4, "spoke", &format!("why {}", most + 4))
    );
    assert_eq!(all[all.len() - 1].turn_id, Some(5));
    assert_eq!(audit::newest(&dir, 2).unwrap(), all[..2]);

    // A line that is no entry costs no other entry.
    std::fs::write(&path, "{\"outcome\": \"silent\"}\nhalf a li").unwrap();
    assert_eq!(audit::newest(&dir, 9).unwrap().len(), 1);

    audit::clear(&dir).unwrap();
    audit::clear(&dir).unwrap();
    assert!(!path.exists());
    assert!(audit::newest(&dir, 9).unwrap().is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_audit_trail_cuts_long_words_and_takes_secrets_out_before_the_cut() {
    assert_eq!(audit::kept(" Nothing new. ", 40), "Nothing new.");
    assert_eq!(audit::kept(&"é".repeat(900), 500), "é".repeat(500));
    let note = "They pasted sk-test-abcdef0123456789 and token=hunter2hunter2.";
    let kept = audit::kept(note, 30);
    assert!(!kept.contains("abcdef"), "{kept}");
    assert!(!audit::kept(note, 500).contains("hunter2"));
}

#[test]
fn a_delivered_row_says_which_track_wrote_it() {
    assert_eq!(
        delivered_kind("proactive-second_thought-a-7"),
        Some("second_thought")
    );
    assert_eq!(
        delivered_kind("proactive-lingering-a-ff00aa"),
        Some("lingering")
    );
    assert_eq!(delivered_kind("proactive-other-a"), None);
    assert_eq!(delivered_kind("call:1"), None);
}

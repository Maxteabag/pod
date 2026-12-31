//! The audit trail: what each check kept, for the owner alone.

use super::super::audit;
use super::super::steps::{MOST_STEP, MOST_STEPS, Step, Steps};
use super::*;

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
    assert_eq!(
        audit::kept(&"é".repeat(900), 500),
        format!("{}…", "é".repeat(499))
    );
    // What is cut ends after a whole word.
    assert_eq!(audit::kept("The invoice is due", 18), "The invoice is due");
    assert_eq!(audit::kept("The invoice is due", 16), "The invoice is…");
    assert_eq!(audit::kept("The invoice is due", 15), "The invoice is…");
    let note = "They pasted sk-test-abcdef0123456789 and token=hunter2hunter2.";
    let kept = audit::kept(note, 30);
    assert!(!kept.contains("abcdef"), "{kept}");
    assert!(!audit::kept(note, 500).contains("hunter2"));
}

fn step(kind: &str, tool: &str, detail: &str) -> Step {
    Step {
        kind: kind.into(),
        tool: tool.into(),
        detail: detail.into(),
        failed: false,
    }
}

fn printed(events: &[serde_json::Value]) -> String {
    events.iter().map(|event| format!("{event}\n")).collect()
}

#[test]
fn the_steps_of_a_claude_run_are_its_calls_and_thoughts_in_order() {
    let call = |id: &str, name: &str, input: serde_json::Value| {
        json!({"type": "assistant", "message": {"id": format!("msg_{id}"), "content": [
            {"type": "tool_use", "id": id, "name": name, "input": input}]}})
    };
    let stream = |event: serde_json::Value| json!({"type": "stream_event", "event": event});
    let thinks = |message: &str, text: &str| {
        [
            stream(json!({"type": "message_start", "message": {"id": message}})),
            stream(json!({"type": "content_block_start", "index": 0,
                          "content_block": {"type": "thinking", "thinking": ""}})),
            stream(json!({"type": "content_block_delta", "index": 0,
                          "delta": {"type": "thinking_delta", "thinking": text}})),
            stream(json!({"type": "message_stop"})),
        ]
    };
    let mut events = thinks("msg_a", "The form may have changed.").to_vec();
    events.extend([
        call("t1", "WebSearch", json!({"query": "example form 2026"})),
        call(
            "t2",
            "WebFetch",
            json!({"url": "https://example.com/form", "prompt": "When?"}),
        ),
        call("t3", "Read", json!({"file_path": "/srv/example/notes.md"})),
        json!({"type": "user", "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": "t3", "is_error": true, "content": "SECRET OUTPUT"}]}}),
        call("t4", "Grep", json!({"pattern": "due", "path": "/srv/example"})),
        call("t5", "Bash", json!({"command": "make check TOKEN=hunter2hunter2"})),
        call("t6", "mcp__mail__find", json!({"about": "the form"})),
    ]);
    events.extend(thinks("msg_b", "I will tell it: Use /srv/anew."));
    let answer = r#"{"speak": true, "message": "m", "note_for_agent": "Use /srv/anew."}"#;
    let steps = Steps::read("claude", &printed(&events), answer);
    assert_eq!(steps.left_out, 0);
    let failed = Step {
        failed: true,
        ..step("read", "Read", "/srv/example/notes.md")
    };
    assert_eq!(
        steps.kept[..5],
        [
            step("thought", "", "The form may have changed."),
            step("web_search", "WebSearch", "example form 2026"),
            step("fetch", "WebFetch", "https://example.com/form"),
            failed,
            step("search", "Grep", "due in /srv/example"),
        ]
    );
    assert_eq!(steps.kept[5].kind, "exec");
    assert!(steps.kept[5].detail.starts_with("make check"));
    assert_eq!(
        steps.kept[6],
        step("mcp", "mcp__mail__find", r#"{"about":"the form"}"#)
    );
    assert_eq!(steps.kept.len(), 7);
    let told = serde_json::to_string(&steps.kept).unwrap();
    for private in ["/srv/anew", "SECRET OUTPUT", "hunter2"] {
        assert!(!told.contains(private), "{told}");
    }
    // A tool that printed its answer alone has told no steps.
    assert_eq!(Steps::read("claude", answer, answer), Steps::default());
}

#[test]
fn the_steps_of_a_codex_run_are_read_from_its_items() {
    let done = |item: serde_json::Value| json!({"type": "item.completed", "item": item});
    let events = [
        done(json!({"id": "i0", "type": "reasoning", "text": "Check the page."})),
        done(json!({"id": "i1", "type": "web_search", "query": "example form"})),
        done(json!({"id": "i2", "type": "web_search", "query": "https://example.com/form"})),
        json!({"type": "item.started", "item":
            {"id": "i3", "type": "command_execution", "command": "cat notes.md"}}),
        done(
            json!({"id": "i3", "type": "command_execution", "command": "cat notes.md",
                    "aggregated_output": "words", "exit_code": 0}),
        ),
        done(json!({"id": "i4", "type": "agent_message", "text": "{\"speak\": false}"})),
    ];
    let steps = Steps::read("codex", &printed(&events), r#"{"speak": false}"#);
    assert_eq!(
        steps.kept,
        [
            step("thought", "", "Check the page."),
            step("web_search", "web_search", "example form"),
            step("fetch", "web_search", "https://example.com/form"),
            step("read", "shell", "cat notes.md"),
        ]
    );
}

#[test]
fn a_long_run_keeps_what_it_looked_at_before_what_it_thought() {
    let mut events = Vec::new();
    for at in 0..MOST_STEPS {
        let query = format!("query {at} {}", "long ".repeat(200));
        for item in [
            json!({"id": format!("r{at}"), "type": "reasoning", "text": "Hm."}),
            json!({"id": format!("s{at}"), "type": "web_search", "query": query}),
        ] {
            events.push(json!({"type": "item.completed", "item": item}));
        }
    }
    let steps = Steps::read("codex", &printed(&events), "{}");
    assert_eq!((steps.kept.len(), steps.left_out), (MOST_STEPS, MOST_STEPS));
    for (at, step) in steps.kept.iter().enumerate() {
        assert!(step.detail.starts_with(&format!("query {at} ")));
        assert!(step.detail.ends_with("long…"));
        assert!(step.detail.chars().count() <= MOST_STEP);
    }
}

#[test]
fn an_entry_from_before_steps_were_kept_is_read_as_it_was_written() {
    let dir = scratch("audit-old");
    let old = r#"{"id":"a1","timestamp_ms":5,"track":"second_thought","session":"reader","agent_name":"Reader","turn_id":7,"outcome":"silent","private_note":"n","message_preview":"","provider":"claude","model":"m","duration_ms":9}"#;
    std::fs::write(dir.join(audit::AUDIT_FILE), format!("{old}\n")).unwrap();
    let mut new = audited(8, "spoke", "why");
    new.steps = vec![step("fetch", "WebFetch", "https://example.com")];
    new.steps_left_out = 2;
    audit::keep(&dir, true, &new).unwrap();
    let all = audit::newest(&dir, 9).unwrap();
    assert_eq!(all[0], new);
    assert!(all[1].effort.is_empty());
    assert_eq!((all[1].turn_id, all[1].steps.len()), (Some(7), 0));
    let written = std::fs::read_to_string(dir.join(audit::AUDIT_FILE)).unwrap();
    assert_eq!(written.lines().next(), Some(old));
    std::fs::remove_dir_all(dir).unwrap();
}

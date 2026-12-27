//! The audit trail: what each check kept, for the owner alone.

use super::super::audit;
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
    assert_eq!(audit::kept(&"é".repeat(900), 500), "é".repeat(500));
    let note = "They pasted sk-test-abcdef0123456789 and token=hunter2hunter2.";
    let kept = audit::kept(note, 30);
    assert!(!kept.contains("abcdef"), "{kept}");
    assert!(!audit::kept(note, 500).contains("hunter2"));
}

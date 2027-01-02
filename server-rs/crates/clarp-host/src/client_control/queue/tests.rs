use super::*;

#[test]
fn a_command_from_before_its_sender_was_kept_is_somebodys_but_not_the_users() {
    let told = |kept: Value, actor: &str| {
        let entry: Entry = serde_json::from_value(kept).unwrap();
        let told = entry.told(&HashSet::from(["Cedar".into()]), json!({"actor": actor}));
        (told["by_agent"].clone(), told["turn"].clone())
    };
    let old = json!({"id": "c", "device": "d", "created": 1, "pending": true});
    let script = clarp_kernel::conversation::SCRIPT_AUTHOR;
    let long = "n".repeat(90);
    for (actor, by) in [
        ("", script),
        ("user", script),
        ("nightly", "nightly"),
        // It goes by no agent's name, and by none that an organization would not take.
        ("cedar", script),
        ("nightly\nrun", "nightly run"),
        (&long, &long[..80]),
    ] {
        assert_eq!(told(old.clone(), actor), (json!(by), json!("person")));
    }
    // One that kept its sender, and not yet whether the user had asked for it.
    let mut kept = old;
    kept["source"] = json!({"session": "aster", "name": "Aster", "agent_id": "a1"});
    assert_eq!(
        told(kept.clone(), "user"),
        (json!("Aster"), json!("person"))
    );
    kept["source"] = Value::Null;
    assert_eq!(told(kept, "nightly"), (Value::Null, Value::Null));
}

#[test]
fn expiry_and_history_never_evict_live_pending() {
    let mut index = Index(
        (0..HISTORY + 4)
            .map(|i| Entry {
                id: i.to_string(),
                device: "d".into(),
                created: i as i64,
                pending: i < 2,
                source: None,
                asked_for: false,
                sign_in: None,
                delivered: false,
                narrowed: false,
                draft: false,
                agent_id: None,
                until: None,
                expired: false,
            })
            .collect(),
    );
    assert_eq!(
        index.prune(DAY),
        vec![
            (COMMANDS, "0".into()),
            (COMMANDS, "2".into()),
            (COMMANDS, "3".into())
        ]
    );
    assert_eq!(index.0.len(), HISTORY + 1);
    assert_eq!(index.0[0].id, "1");
}

#[test]
fn prune_keeps_delivered_expired_tail_out_of_history_cap_until_tail_ends() {
    let mut entries: Vec<Entry> = (0..HISTORY + 4)
        .map(|i| Entry {
            id: format!("done-{i}"),
            device: "d".into(),
            created: i as i64,
            pending: false,
            source: None,
            asked_for: false,
            sign_in: None,
            delivered: false,
            narrowed: false,
            draft: false,
            agent_id: None,
            until: None,
            expired: false,
        })
        .collect();
    entries.insert(
        0,
        Entry {
            id: "tail".into(),
            device: "d".into(),
            created: 1_000,
            pending: false,
            source: unknown_source(),
            asked_for: false,
            sign_in: Some("k".into()),
            delivered: true,
            narrowed: false,
            draft: false,
            agent_id: None,
            until: Some(1_300),
            expired: true,
        },
    );
    let mut index = Index(entries);
    let kept_deletes = index.prune(1_300 + EXPIRED_TAIL_MS - 1);
    assert!(!kept_deletes.iter().any(|(_, id)| id == "tail"));
    assert!(index.0.iter().any(|e| e.id == "tail"));
    // Once the tail elapses, the next overflow evicts it normally.
    index.0.push(Entry {
        id: "extra".into(),
        device: "d".into(),
        created: 2_000,
        pending: false,
        source: None,
        asked_for: false,
        sign_in: None,
        delivered: false,
        narrowed: false,
        draft: false,
        agent_id: None,
        until: None,
        expired: false,
    });
    let dropped = index.prune(1_300 + EXPIRED_TAIL_MS);
    assert!(dropped.iter().any(|(_, id)| id == "tail"));
    assert!(!index.0.iter().any(|e| e.id == "tail"));
}

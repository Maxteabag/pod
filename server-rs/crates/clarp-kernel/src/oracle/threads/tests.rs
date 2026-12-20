use super::*;

const INTERNAL_OPENING: Opening<'static> = Opening {
    owner: "phone",
    contact: INTERNAL_PRIMARY_SESSION,
    thread_id: Some("legacy"),
    connection: "new-connection",
    fresh: false,
    new_id: "new-thread",
};

fn legacy_thread() -> Value {
    json!({
        "thread_id": "legacy",
        "owner_principal": "phone",
        "contact": "",
        "active_connection": "old-connection",
        "revision": 7,
        "state": {"fragments": ["saved conversation"]},
        "created_at": 1,
        "updated_at": 2,
    })
}

#[test]
fn an_internal_call_resumes_and_migrates_a_legacy_thread() {
    for thread_id in [Some("legacy"), None] {
        let legacy = legacy_thread();
        let mut memory = Memory::kept([(THREADS, &legacy)]);
        let opening = Opening {
            thread_id,
            ..INTERNAL_OPENING
        };
        assert_eq!(
            memory.preview(&opening, ContactIdentity::default()),
            Ok(Some("legacy".into()))
        );
        assert!(memory.written().is_empty());
        assert_eq!(memory.open(&opening, 3), Ok("legacy".into()));
        assert_eq!(memory.threads().len(), 1);
        let written = memory.written();
        assert_eq!(written.len(), 1);
        let Some(row) = &written[0].row else {
            panic!("resuming must write the migrated thread");
        };
        assert_eq!(row["contact"], INTERNAL_PRIMARY_SESSION);
        assert_eq!(row["revision"], legacy["revision"]);
        assert_eq!(row["state"], legacy["state"]);
        assert_eq!(row["active_connection"], opening.connection);
    }
}

#[test]
fn a_legacy_internal_thread_cannot_be_opened_for_an_agent() {
    let legacy = legacy_thread();
    let mut memory = Memory::kept([(THREADS, &legacy)]);
    for (session, agent_id) in [
        ("theo", "theo-123"),
        ("theo", ""),
        (INTERNAL_PRIMARY_SESSION, "theo-123"),
    ] {
        let opening = Opening {
            contact: session,
            ..INTERNAL_OPENING
        };
        let contact = ContactIdentity {
            agent_id,
            ..ContactIdentity::default()
        };
        assert_eq!(
            memory.open_for_agent(&opening, 3, contact),
            Err(OTHER_CONTACT)
        );
        assert!(memory.written().is_empty());
    }
}

#[test]
fn a_fresh_internal_call_releases_only_its_owners_legacy_connection() {
    let legacy = legacy_thread();
    let mut other = legacy.clone();
    other["thread_id"] = json!("other-thread");
    other["owner_principal"] = json!("other-phone");
    let mut memory = Memory::kept([(THREADS, &legacy), (THREADS, &other)]);
    let opening = Opening {
        thread_id: None,
        fresh: true,
        ..INTERNAL_OPENING
    };
    assert_eq!(memory.open(&opening, 3), Ok(opening.new_id.into()));
    let written = memory.written();
    assert_eq!(written.len(), 2);
    let Some(row) = written
        .iter()
        .find(|row| row.id == "legacy")
        .and_then(|row| row.row.as_ref())
    else {
        panic!("opening a fresh thread must write the released legacy thread");
    };
    assert_eq!(row["active_connection"], "");
    assert_eq!(row["contact"], "");
    assert_eq!(memory.threads()[1].active_connection, "old-connection");
}

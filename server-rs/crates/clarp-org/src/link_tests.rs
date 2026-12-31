use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::link::{Begun, Conflict, INTERNAL, OrgLink, Pending, Role, State, Upload};
use crate::said::TakenOut;

fn shared() -> OrgLink {
    OrgLink {
        org_artifact_id: "art_1".into(),
        revision: 4,
        sharing_revision: 2,
        state: State::Live,
        ..OrgLink::begun("org-alpha", true, true, begun())
    }
}

fn begun() -> Begun {
    let asked = json!({ "scope": "org" });
    Begun {
        since: 10,
        asked: asked.as_object().cloned().unwrap_or_default(),
    }
}

fn pending(base_revision: u64, author: &str, since: i64) -> Pending {
    Pending {
        base_revision,
        author: author.into(),
        since,
        sent: None,
    }
}

fn wire(link: &OrgLink) -> Value {
    let mut wire = serde_json::to_value(link).unwrap_or_default();
    if let Some(fields) = wire.as_object_mut() {
        fields.remove(INTERNAL);
    }
    wire
}

fn read_back(link: &OrgLink) -> Option<OrgLink> {
    serde_json::from_value(serde_json::to_value(link).ok()?).ok()
}

#[test]
fn a_change_made_here_waits_on_the_revision_it_was_made_from() {
    let mut link = shared();
    link.edited("human", 20);
    assert_eq!(link.state, State::Sending(pending(4, "human", 20)));
    assert_eq!(wire(&link)["state"], "sending");
    // The next one replaces it: it waits since the first, and is by whoever wrote it.
    link.edited("agent:agent-alice", 30);
    assert_eq!(
        link.state,
        State::Sending(pending(4, "agent:agent-alice", 20))
    );
    link.taken(5);
    assert_eq!((link.revision, &link.state), (5, &State::Live));
    assert_eq!(wire(&link)["state"], "live");
    assert_eq!(wire(&link).get("pending"), None);
}

/// An answer that never came, because the Host was stopped or something was written meanwhile, is
/// no reason to send the same twice or to take one's own words for somebody else's.
#[test]
fn what_was_sent_is_accepted_and_what_was_written_since_waits_on_it() {
    let mut link = shared();
    link.edited("human", 20);
    link.sends(7);
    let sent = |link: &OrgLink| link.pending().and_then(|pending| pending.sent);
    assert_eq!(read_back(&link).as_ref().and_then(sent), Some(7));
    let told = json!({ "base_revision": 4, "author": "human", "since": 20 });
    assert_eq!(wire(&link)["pending"], told);
    link.edited("agent:agent-alice", 30);
    assert_eq!(sent(&link), Some(7));
    link.accepted(5, 8, 40);
    assert_eq!(link.state, State::Sending(pending(5, "agent:agent-alice", 40)));
    link.sends(8);
    link.accepted(6, 8, 50);
    assert_eq!((link.revision, &link.state), (6, &State::Live));
}

#[test]
fn a_change_that_does_not_go_together_with_another_waits_for_a_person() {
    let mut link = shared();
    link.edited("human", 20);
    link.conflicted(6, vec!["content".into()]);
    let conflict = Conflict {
        org_revision: 6,
        places: vec!["content".into()],
    };
    assert_eq!(
        link.state,
        State::Conflict(pending(4, "human", 20), conflict.clone())
    );
    assert_eq!(
        wire(&link)["conflict"],
        json!({ "org_revision": 6, "places": ["content"] })
    );
    // What is written on meanwhile stays on this side of it.
    link.edited("agent:agent-alice", 30);
    assert_eq!(
        link.state,
        State::Conflict(pending(4, "agent:agent-alice", 20), conflict)
    );
    assert_eq!(link.revision, 4, "what is shown is still made from this one");
}

/// Somebody else wrote where a change was made. The server that has both is asked what they come
/// to, and it has to know what the change was made from.
#[test]
fn a_change_can_wait_on_an_earlier_revision_than_the_one_that_is_shown() {
    let mut link = shared();
    link.edited("human", 20);
    link.sends(7);
    link.based_on(2);
    assert_eq!(link.state, State::Sending(pending(2, "human", 20)));
    assert_eq!(link.revision, 4);
    let mut live = shared();
    live.based_on(2);
    assert_eq!(live, shared(), "nothing waits");
}

#[test]
fn what_is_on_its_way_out_or_gone_is_not_waiting_to_be_sent() {
    for state in [
        State::Beginning(begun()),
        State::Stopping { private: false },
        State::Revoked,
        State::Uncompared { conflict: None },
    ] {
        let mut link = OrgLink {
            state: state.clone(),
            ..shared()
        };
        link.edited("human", 20);
        assert_eq!(link.state, state);
    }
}

#[test]
fn a_link_is_kept_whole_and_told_without_what_is_only_for_this_computer() {
    let taken_out = TakenOut {
        count: 2,
        kinds: ["email".to_owned()].into(),
    };
    let upload = Upload {
        media_id: "med_1".into(),
        taken_out: taken_out.clone(),
    };
    for state in [
        State::Live,
        State::Sending(pending(4, "human", 20)),
        State::Conflict(
            pending(4, "human", 20),
            Conflict {
                org_revision: 6,
                places: Vec::new(),
            },
        ),
        State::Beginning(begun()),
        State::Stopping { private: false },
        State::Stopping { private: true },
        State::Revoked,
    ] {
        let link = OrgLink {
            state,
            role: Role::Edit,
            taken_out: taken_out.clone(),
            files: BTreeMap::from([("asset_a".to_owned(), upload.clone())]),
            failed: Some("org_unreachable".into()),
            ..shared()
        };
        assert_eq!(read_back(&link).as_ref(), Some(&link));
        let told = wire(&link).to_string();
        assert!(!told.contains("asset_a"), "{told}");
    }
    let told = wire(&OrgLink {
        taken_out,
        ..shared()
    });
    let expected = json!({
        "org_id": "org-alpha", "org_artifact_id": "art_1", "auto_push": true, "revision": 4,
        "last_pushed_revision": 4, "role": "owner", "sharing_revision": 2, "state": "live",
        "taken_out": { "count": 2, "kinds": ["email"] },
    });
    assert_eq!(told, expected);
}

#[test]
fn one_that_cannot_be_reached_says_so_unless_there_is_more_to_say() {
    let mut link = OrgLink {
        failed: Some("org_unreachable".into()),
        ..shared()
    };
    assert_eq!(wire(&link)["state"], "unreachable");
    link.edited("human", 20);
    assert_eq!(wire(&link)["state"], "sending");
    link.state = State::Stopping { private: false };
    assert_eq!(wire(&link)["state"], "stopping");
    link.taken(5);
    assert_eq!((wire(&link)["state"].as_str(), link.failed), (Some("live"), None));
}

/// What the Host before this one wrote.
#[test]
fn a_link_of_an_older_host_is_one_that_was_never_compared() {
    let old = json!({
        "org_id": "org-alpha", "org_artifact_id": "art_1", "auto_push": false,
        "last_pushed_revision": 3, "last_pushed_sha256": "aa", "media": { "asset_a": "med_1" },
    });
    let mut link: OrgLink = serde_json::from_value(old.clone()).expect("an older row is read");
    assert_eq!(link.state, State::Uncompared { conflict: None });
    assert_eq!((link.revision, link.auto_push), (3, false));
    assert_eq!(link.files["asset_a"].media_id, "med_1");
    assert_eq!(wire(&link)["state"], "unreachable");
    assert_eq!(read_back(&link).as_ref(), Some(&link), "and stays one until it is");
    link.edited("human", 20);
    assert_eq!(link.state, State::Uncompared { conflict: None });

    let mut apart = old;
    apart["conflict"] = json!({ "org_revision": 7 });
    let link: OrgLink = serde_json::from_value(apart).expect("an older row is read");
    assert_eq!(link.state, State::Uncompared { conflict: Some(7) });
    assert_eq!(wire(&link)["state"], "conflict");
    assert_eq!(wire(&link)["conflict"]["org_revision"], 7);
    assert_eq!(read_back(&link), Some(link));
}

/// A Host from before this reads what this one wrote, should the owner go back to it.
#[test]
fn an_older_host_finds_the_fields_it_needs() {
    let mut link = shared();
    link.edited("human", 20);
    link.conflicted(6, Vec::new());
    let written = serde_json::to_value(&link).expect("a link is written");
    assert!(written["org_id"].is_string() && written["org_artifact_id"].is_string());
    assert!(written["auto_push"].is_boolean());
    assert_eq!(written["last_pushed_revision"], 4);
    assert_eq!(written["conflict"]["org_revision"], 6);
}

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::link::{Begun, Conflict, First, OrgLink, Pending, Role, State, Upload};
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
        sent: Some(First {
            name: Some("a-name-of-its-own".into()),
            number: 3,
            title: "The plan".into(),
            sha256: "0".repeat(64),
            media_id: None,
            known: vec!["art_before".into()],
        }),
        ends: false,
        refused: false,
    }
}

fn pending(base_revision: u64, author: &str, since: i64) -> Pending {
    Pending {
        base_revision,
        author: author.into(),
        since,
    }
}

fn wire(link: &OrgLink) -> Value {
    link.told()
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

#[test]
fn what_was_sent_is_accepted_and_what_was_written_since_waits_on_it() {
    let mut link = shared();
    link.edited("human", 20);
    link.edited("agent:agent-alice", 30);
    link.accepted(5, Some("human"), 40);
    assert_eq!(link.state, State::Sending(pending(5, "human", 40)));
    link.accepted(6, None, 50);
    assert_eq!((link.revision, &link.state), (6, &State::Live));
    // So it is with the first one that is sent, which waited on no revision.
    let mut first = OrgLink::begun("org-alpha", true, true, begun());
    first.accepted(1, Some("human"), 60);
    assert_eq!(
        (first.revision, &first.state),
        (1, &State::Sending(pending(1, "human", 60)))
    );
}

/// What others made is told here first. What waits is then made on top of that, whether the two
/// had been apart or not.
#[test]
fn what_waits_goes_on_top_of_what_others_made_since() {
    let mut link = shared();
    link.follows(5);
    assert_eq!((link.revision, &link.state), (5, &State::Live));
    link.edited("human", 20);
    link.follows(6);
    assert_eq!(
        (link.revision, &link.state),
        (6, &State::Sending(pending(6, "human", 20)))
    );
    link.conflicted("human", 30, apart(8));
    link.follows(8);
    assert_eq!(link.state, State::Sending(pending(8, "human", 20)));
}

/// What nobody had changed may turn out not to be what was sent. It is kept, by whoever wrote it.
#[test]
fn what_is_shown_waits_too_where_the_two_turn_out_to_be_apart() {
    for state in [State::Live, State::Uncompared { conflict: None }] {
        let mut link = OrgLink { state, ..shared() };
        link.conflicted("agent:agent-alice", 30, apart(6));
        let waits = pending(4, "agent:agent-alice", 30);
        assert_eq!(link.state, State::Conflict(waits, apart(6)));
    }
}

fn apart(org_revision: u64) -> Conflict {
    Conflict {
        org_revision,
        places: vec!["content".into()],
    }
}

/// What the desk looks at by itself: a change that is sent by hand waits for that, and what does
/// not go together for a person.
#[test]
fn what_a_person_has_to_decide_does_not_go_on_by_itself() {
    let waits = |state: State, auto_push: bool| {
        let link = OrgLink {
            state,
            auto_push,
            ..shared()
        };
        link.waits()
    };
    let change = || pending(4, "human", 20);
    assert!(waits(State::Sending(change()), true) && !waits(State::Sending(change()), false));
    let unknown = OrgLink {
        failed: Some("org_unreachable".into()),
        ..shared()
    };
    assert!(unknown.waits(), "it says so until it is asked about again");
    for state in [
        State::Beginning(begun()),
        State::Stopping { private: false },
        State::Stopping { private: true },
        State::Uncompared { conflict: None },
        State::Uncompared { conflict: Some(7) },
    ] {
        assert!(waits(state.clone(), false), "{state:?}");
    }
    for state in [
        State::Live,
        State::Revoked,
        State::Conflict(change(), apart(6)),
    ] {
        assert!(!waits(state.clone(), true), "{state:?}");
    }
}

/// What was refused when it was to be shared stays as it was wanted, and is not asked for again
/// and again. What is to be taken back is, whatever was said to it before.
#[test]
fn a_share_that_was_refused_waits_for_somebody_to_want_it_anew() {
    let with = |begun: Begun| OrgLink {
        state: State::Beginning(begun),
        ..shared()
    };
    let refused = Begun {
        refused: true,
        sent: None,
        ..begun()
    };
    let link = with(refused.clone());
    assert!(link.is_refused() && !link.waits());
    assert_eq!(wire(&link)["state"], "sending");
    assert_eq!(read_back(&link), Some(link));
    let taken_back = with(Begun {
        ends: true,
        ..refused
    });
    assert!(!taken_back.is_refused() && taken_back.waits());
    assert!(!with(begun()).is_refused());
}

/// A change is told of once. What others make there meanwhile changes nothing about that; once it
/// is through, the next one is another.
#[test]
fn what_its_owner_was_told_of_is_known_until_it_is_through() {
    let told = || {
        let mut link = shared();
        link.edited("human", 20);
        link.told_of = Some("artifact_too_large".into());
        link
    };
    let mut link = told();
    link.follows(5);
    assert_eq!(link.told_of.as_deref(), Some("artifact_too_large"));
    link.accepted(6, Some("human"), 30);
    assert_eq!(link.told_of, None);
    let mut live = OrgLink {
        told_of: Some("artifact_too_large".into()),
        ..shared()
    };
    live.follows(5);
    assert_eq!(live.told_of, None, "nothing waits");
}

#[test]
fn a_change_that_does_not_go_together_with_another_waits_for_a_person() {
    let mut link = shared();
    link.edited("human", 20);
    let conflict = apart(6);
    link.conflicted("agent:agent-alice", 25, conflict.clone());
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
    assert_eq!(
        link.revision, 4,
        "what is shown is still made from this one"
    );
}

/// Somebody else wrote where a change was made. The server that has both is asked what they come
/// to, and it has to know what the change was made from.
#[test]
fn a_change_can_wait_on_an_earlier_revision_than_the_one_that_is_shown() {
    let mut link = shared();
    link.edited("human", 20);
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
        kinds: [("email".to_owned(), 2)].into(),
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
            told_of: Some("artifact_too_large".into()),
            written_over: Some(3),
            own_revision: Some(2),
            ..shared()
        };
        assert_eq!(read_back(&link).as_ref(), Some(&link));
        let told = wire(&link).to_string();
        let only_here = ["asset_a", "art_before", "artifact_too_large"];
        assert!(!only_here.iter().any(|word| told.contains(word)), "{told}");
    }
    let told = wire(&OrgLink {
        taken_out,
        ..shared()
    });
    let expected = json!({
        "org_id": "org-alpha", "org_artifact_id": "art_1", "auto_push": true, "revision": 4,
        "last_pushed_revision": 4, "role": "owner", "sharing_revision": 2, "state": "live",
        "taken_out": { "count": 2, "kinds": ["email"], "by_kind": { "email": 2 } },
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
    assert_eq!(
        (wire(&link)["state"].as_str(), link.failed),
        (Some("live"), None)
    );
}

/// Nobody is told that something is over before it is, nor that it is shared once nobody else can
/// read it.
#[test]
fn an_end_is_told_as_far_as_it_came() {
    let with = |state: State| OrgLink { state, ..shared() }.told();
    let taken_back = State::Beginning(Begun {
        ends: true,
        ..begun()
    });
    assert_eq!(with(State::Beginning(begun()))["state"], "sending");
    assert_eq!(with(taken_back)["state"], "stopping");
    assert_eq!(
        with(State::Stopping { private: false })["state"],
        "stopping"
    );
    assert_eq!(with(State::Stopping { private: true }), Value::Null);
}

/// What is thrown away here is asked about there only where there is something of it.
#[test]
fn what_an_organization_may_have_is_known_by_how_far_it_came() {
    let never_sent = State::Beginning(Begun {
        sent: None,
        ..begun()
    });
    let closed = State::Stopping { private: true };
    for (state, is_there, is_shared, is_closed) in [
        (never_sent, false, true, false),
        (State::Beginning(begun()), true, true, false),
        (State::Live, true, true, false),
        (State::Stopping { private: false }, true, true, false),
        (closed, true, false, true),
        (State::Revoked, false, false, false),
    ] {
        let link = OrgLink { state, ..shared() };
        assert_eq!(
            (link.is_there(), link.is_shared(), link.is_closed()),
            (is_there, is_shared, is_closed),
            "{:?}",
            link.state
        );
    }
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
    assert_eq!(
        read_back(&link).as_ref(),
        Some(&link),
        "and stays one until it is"
    );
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
    link.conflicted("human", 20, apart(6));
    let written = serde_json::to_value(&link).expect("a link is written");
    assert!(written["org_id"].is_string() && written["org_artifact_id"].is_string());
    assert!(written["auto_push"].is_boolean());
    assert_eq!(written["last_pushed_revision"], 4);
    assert_eq!(written["conflict"]["org_revision"], 6);
}

/// As it starts, it sends what stands in the artifact's own fields on top of the revision it
/// finds, and it knows of no end that is under way, nor of one that is not there yet.
#[test]
fn an_older_host_finds_nothing_that_has_it_write_over_others_or_go_on_with_what_ends() {
    let both = |link: &Value| {
        let (last, sends) = (&link["last_pushed_revision"], &link["auto_push"]);
        (last.as_u64(), sends.as_bool())
    };
    let finds = |link: &OrgLink| both(&serde_json::to_value(link).unwrap_or_default());
    let others = |own_revision: Option<u64>| OrgLink {
        own_revision,
        ..shared()
    };
    for (own, last) in [(None, 4), (Some(2), 2), (Some(0), 0)] {
        let link = others(own);
        assert_eq!(finds(&link), (Some(last), Some(true)));
        assert_eq!(both(&wire(&link)), (Some(4), Some(true)));
        assert_eq!(read_back(&link), Some(link));
    }
    let taken_back = Begun {
        ends: true,
        ..begun()
    };
    for (state, sends) in [
        (State::Beginning(begun()), false),
        (State::Beginning(taken_back), false),
        (State::Stopping { private: false }, false),
    ] {
        let link = OrgLink {
            state,
            ..others(Some(2))
        };
        assert_eq!(finds(&link), (Some(2), Some(sends)));
        assert_eq!(both(&wire(&link)), (Some(4), Some(true)));
        assert_eq!(read_back(&link), Some(link));
    }
}

/// Such a Host may change the artifact and leave its link as it finds it: where it is not to send
/// by itself, and where somebody else has changed it. What others had made is not in that text.
#[test]
fn what_an_older_host_changed_was_made_from_what_its_agent_had() {
    let waits = || pending(4, "human", 20);
    let of = |own_revision, state| OrgLink {
        own_revision,
        state,
        ..shared()
    };
    let never = |conflict| State::Uncompared { conflict };
    let ends = || State::Stopping { private: false };
    for (link, revision, state) in [
        (of(None, State::Live), 4, never(None)),
        (of(Some(2), State::Live), 2, never(None)),
        (of(Some(2), State::Sending(waits())), 2, never(None)),
        (
            of(Some(2), State::Conflict(waits(), apart(6))),
            2,
            never(Some(6)),
        ),
        // That it ends stays as its owner said.
        (of(Some(2), ends()), 2, ends()),
    ] {
        let left = link.left_behind().expect("there is something to be said");
        let then = OrgLink {
            revision,
            ..of(None, state)
        };
        assert_eq!(left, then, "{link:?}");
        assert_eq!(left.left_behind(), None, "it is said once: {link:?}");
    }
    for link in [
        of(None, State::Sending(waits())),
        of(None, State::Conflict(waits(), apart(6))),
        of(None, ends()),
        of(None, never(None)),
        of(None, State::Beginning(begun())),
        of(Some(2), State::Revoked),
    ] {
        assert_eq!(link.left_behind(), None, "{link:?}");
    }
}

use std::collections::BTreeSet;

use serde_json::json;

use crate::follow::{By, Following, Hears, Placed, Span, To, Wakes};

/// Nothing is left for later.
const ALL: &BTreeSet<String> = &BTreeSet::new();

fn next(following: &Following) -> Option<(String, u64, u64)> {
    following
        .next(ALL)
        .map(|(id, span)| (id.to_owned(), span.seen, span.now))
}

fn is(id: &str, seen: u64, now: u64) -> Option<(String, u64, u64)> {
    Some((id.to_owned(), seen, now))
}

#[test]
fn only_what_is_published_is_followed_as_a_scope() {
    for named in ["org", " org ", "group:design"] {
        assert_eq!(To::scope(named), Some(To::Scope(named.trim().to_owned())));
    }
    for named in [
        "",
        "private",
        "room:r1",
        "group:",
        "group:a b",
        "group:a/../b",
        "everything",
    ] {
        assert_eq!(To::scope(named), None, "{named}");
    }
}

#[test]
fn what_is_followed_has_its_own_and_nothing_else() {
    let (one, room) = (To::Artifact("art_1".into()), To::Room("r1".into()));
    let (org, group) = (To::Scope("org".into()), To::Scope("group:ops".into()));
    for (id, scope, from_room, has) in [
        ("art_1", "org", None, [true, false, true, false]),
        ("art_2", "org", None, [false, false, true, false]),
        ("art_2", "group:ops", None, [false, false, false, true]),
        ("art_2", "private", None, [false; 4]),
        ("art_2", "room:r1", None, [false, true, false, false]),
        ("art_2", "room:r2", None, [false; 4]),
        // Published out of the chat, for everybody or for the group whose chat it is.
        ("art_2", "org", Some("r1"), [false, true, true, false]),
        ("art_2", "group:ops", Some("r1"), [false, true, false, true]),
        ("art_2", "org", Some("r2"), [false, false, true, false]),
        // Made in the chat, and kept to somebody or to another group: the chat does not have it.
        ("art_2", "private", Some("r1"), [false; 4]),
        ("art_2", "group:design", Some("r1"), [false; 4]),
        ("art_2", "room:r2", Some("r1"), [false; 4]),
    ] {
        let placed = Placed {
            id,
            scope,
            from_room,
        };
        let found = [&one, &room, &org, &group].map(|to| to.has(&placed, Some("ops")));
        assert_eq!(found, has, "{id} {scope} {from_room:?}");
    }
    let of_a_group = Placed {
        id: "art_2",
        scope: "group:ops",
        from_room: Some("r1"),
    };
    assert!(!room.has(&of_a_group, None), "the chat is no group's");
}

#[test]
fn many_changes_are_one_to_look_at() {
    let mut following = Following::default();
    for revision in 4..=53 {
        assert_eq!(following.hears("art_1", revision), Hears::News);
    }
    assert_eq!(following.hears("art_1", 20), Hears::Known, "told once more");
    assert_eq!(
        (next(&following), following.waiting()),
        (is("art_1", 52, 53), 1)
    );
    following.saw("art_1", 40);
    assert_eq!(next(&following), is("art_1", 40, 53));
    // Something came while it looked.
    assert_eq!(following.hears("art_1", 54), Hears::News);
    following.saw("art_1", 53);
    assert_eq!(next(&following), is("art_1", 53, 54));
    following.saw("art_1", 54);
    assert_eq!((next(&following), following.waiting()), (None, 0));
    assert_eq!(
        following.hears("art_1", 54),
        Hears::Known,
        "told once more after a restart"
    );
    // What was missed in between is not skipped.
    assert!(following.is_behind("art_1", 57) && !following.is_behind("art_1", 54));
    assert!(!following.is_behind("art_2", 57), "it never saw that one");
    assert_eq!(following.hears("art_1", 57), Hears::News);
    assert_eq!(next(&following), is("art_1", 54, 57));
}

/// However much goes on around it, what is known of what it follows stays.
#[test]
fn what_is_not_followed_is_not_remembered() {
    let mut following = Following::default();
    following.saw("art_1", 3);
    for nth in 0..1_000 {
        let id = format!("art_other_{nth}");
        assert_eq!(following.hears(&id, 1), Hears::News);
        following.is_none_of_it(&id);
    }
    assert_eq!((next(&following), following.waiting()), (None, 0));
    following.hears("art_1", 9);
    assert_eq!(next(&following), is("art_1", 3, 9));
    // It is followed no more, whatever was heard of it before.
    following.is_none_of_it("art_1");
    assert_eq!(next(&following), None);
    assert!(!following.is_behind("art_1", 9));
}

/// Whoever changes one thing over and over does not keep an agent from the others.
#[test]
fn each_has_its_turn() {
    let mut following = Following::default();
    for id in ["art_1", "art_2", "art_3"] {
        following.hears(id, 1);
    }
    let mut order = Vec::new();
    for revision in 2..8 {
        let (id, _, now) = next(&following).unwrap();
        following.saw(&id, now);
        order.push(id);
        following.hears("art_1", revision);
    }
    assert_eq!(
        order,
        ["art_1", "art_2", "art_3", "art_1", "art_1", "art_1"]
    );
}

#[test]
fn an_agent_is_not_woken_for_what_it_made_itself() {
    let mut following = Following::default();
    let mut counts = |made: &[(u64, By)]| following.counts("art_1", made, 9);
    assert_eq!(counts(&[(1, By::Itself), (2, By::Itself)]), Wakes::Own);
    assert_eq!(counts(&[(1, By::Itself), (2, By::Person)]), Wakes::Yes);
    assert_eq!(counts(&[(1, By::Agent), (2, By::Itself)]), Wakes::Yes);
    // Nobody can say who made it.
    assert_eq!(counts(&[]), Wakes::Yes);
}

/// Two agents that answer each change of the other's come to an end, and go on when a person
/// makes a change.
#[test]
fn agents_do_not_go_on_among_themselves() {
    for max_hops in [0, 1, 2, 5] {
        let mut both = [Following::default(), Following::default()];
        // The first change is a person's. Each hears every change, and one that is woken makes the
        // next.
        let (mut revision, mut maker) = (1, None);
        loop {
            let mut woken = None;
            for (one, following) in both.iter_mut().enumerate() {
                let by = match maker {
                    None => By::Person,
                    Some(maker) if maker == one => By::Itself,
                    Some(_) => By::Agent,
                };
                assert_eq!(following.hears("art_1", revision), Hears::News);
                if following.counts("art_1", &[(revision, by)], max_hops) == Wakes::Yes {
                    woken = Some(one);
                }
                following.saw("art_1", revision);
            }
            if woken.is_none() || revision > 50 {
                break;
            }
            (revision, maker) = (revision + 1, woken);
        }
        assert_eq!(revision - 1, max_hops, "of {max_hops}");
    }
}

/// What was not shown for the limit is shown with the next change that is, and counts once.
#[test]
fn what_was_passed_over_is_shown_later() {
    let mut following = Following::default();
    following.hears("art_1", 4);
    following.saw("art_1", 4);
    let agents = [(5, By::Agent), (6, By::Agent)];
    following.hears("art_1", 6);
    assert_eq!(following.counts("art_1", &agents, 2), Wakes::HopLimit);
    following.is_past("art_1", 6);
    assert_eq!(following.waiting(), 0);
    assert_eq!(following.hears("art_1", 6), Hears::Known);

    // A person says something in the chat. What agents did before that is over.
    following.a_person_acted();
    following.hears("art_1", 7);
    assert_eq!(next(&following), is("art_1", 4, 7));
    let since = [agents[0], agents[1], (7, By::Agent)];
    assert_eq!(following.counts("art_1", &since, 2), Wakes::Yes);
    assert_eq!(following.hops(), 1);
    following.saw("art_1", 7);
    following.hears("art_1", 9);
    let since = [(8, By::Agent), (9, By::Person)];
    assert_eq!(following.counts("art_1", &since, 2), Wakes::Yes);
    assert_eq!(following.hops(), 0);
}

/// One that was never shown, and passed over: of that too the last change is shown later.
#[test]
fn one_that_was_passed_over_at_first_is_shown_from_there() {
    let mut following = Following::default();
    following.hears("art_1", 8);
    following.is_past("art_1", 8);
    following.hears("art_1", 9);
    assert_eq!(next(&following), is("art_1", 7, 9));
}

#[test]
fn a_transcript_is_told_of_once() {
    let mut following = Following::default();
    assert_eq!(following.hears_call("call_1"), Hears::News);
    assert_eq!(following.hears_call("call_1"), Hears::Known);
    assert_eq!(
        (following.next_call(ALL), following.waiting()),
        (Some("call_1"), 1)
    );
    following.is_past_call("call_1");
    assert_eq!((following.next_call(ALL), following.waiting()), (None, 0));
    assert_eq!(following.hears_call("call_1"), Hears::Known);
}

#[test]
fn what_is_remembered_has_an_end_and_is_kept() {
    let mut following = Following::default();
    for n in 0..2_000 {
        let id = format!("art_{n}");
        following.hears(&id, 2);
        following.saw(&id, 2);
        following.hears_call(&format!("call_{n}"));
        following.is_past_call(&format!("call_{n}"));
    }
    let kept = serde_json::to_vec(&following).unwrap();
    assert!(kept.len() < 40_000, "{} bytes", kept.len());
    assert_eq!(following.hears("art_1999", 2), Hears::Known);
    assert_eq!(following.hears("art_0", 3), Hears::News);
    assert_eq!(
        following.next(ALL),
        Some(("art_0", Span { seen: 2, now: 3 }))
    );
    let read: Following = serde_json::from_slice(&serde_json::to_vec(&following).unwrap()).unwrap();
    assert_eq!(read, following);
    assert_eq!(
        serde_json::from_value::<Following>(json!({})).unwrap(),
        Following::default()
    );

    // Whoever makes a thousand of them does not have a thousand looked at.
    let heard = (0..1_000).map(|n| following.hears(&format!("new_{n}"), 1));
    assert!(heard.filter(|heard| *heard == Hears::TooMany).count() >= 500);
    let calls = (0..1_000).map(|n| following.hears_call(&format!("new_{n}")));
    assert_eq!(calls.filter(|heard| *heard == Hears::TooMany).count(), 500);
    assert_eq!(following.waiting(), 1_000);
}

#[test]
fn what_cannot_be_read_now_holds_back_nothing_else() {
    let mut following = Following::default();
    for id in ["art_1", "art_2"] {
        following.hears(id, 3);
    }
    for call in ["call_1", "call_2"] {
        following.hears_call(call);
    }
    let mut later = BTreeSet::new();
    let mut found = Vec::new();
    while let Some(id) = following
        .next_call(&later)
        .or(following.next(&later).map(|(id, _)| id))
    {
        found.push(id.to_owned());
        later.insert(id.to_owned());
    }
    assert_eq!(found, ["call_1", "call_2", "art_1", "art_2"]);
    assert_eq!(following.waiting(), 4);
}

use super::super::tests::{asks, get, post, told};
use super::*;

const ORG: [&str; 2] = ["--org", "org-alpha"];

/// A command line about org-alpha.
fn line<'a>(words: &[&'a str]) -> Vec<&'a str> {
    [words, &ORG[..]].concat()
}

#[test]
fn people_are_looked_for_by_their_names_and_one_by_their_id() {
    let list = line(&["org", "member", "list"]);
    assert_eq!(get(&list), "/orgs/org-alpha/members");
    let some = ["--query", "bo & co", "--after", "at/7", "--limit", "20"];
    assert_eq!(
        get(&[&list[..], &some].concat()),
        "/orgs/org-alpha/members?q=bo+%26+co&after=at%2F7&limit=20"
    );
    assert!(asks(&[&list[..], &["--limit", "some"]].concat()).is_err());
    let show = line(&["org", "member", "show", "--user", "usr/bob"]);
    assert_eq!(get(&show), "/orgs/org-alpha/members/usr%2Fbob");
    let nobody = asks(&line(&["org", "member", "show"]));
    assert!(nobody.unwrap_err().contains("--user"));
    // An agent means the organization it works for.
    let own = told(&["org", "member", "list"], "agent-alice", Some("org-alpha"));
    assert_eq!(own.unwrap().path, "/orgs/org-alpha/members");
    assert!(
        asks(&["org", "member", "list"])
            .unwrap_err()
            .contains("--org")
    );
}

#[test]
fn a_profile_is_shown_and_changed_by_what_is_named() {
    let path = "/orgs/org-alpha/profile";
    assert_eq!(get(&line(&["org", "profile", "show"])), path);
    let set = line(&["org", "profile", "set"]);
    for (more, body) in [
        (
            &["--name", "Alice A."][..],
            json!({ "display_name": "Alice A." }),
        ),
        // Who says nothing of themselves any more names that.
        (&["--bio", ""], json!({ "bio": "" })),
        (
            &["--name", "Alice", "--bio", "Release notes."],
            json!({ "display_name": "Alice", "bio": "Release notes." }),
        ),
        (&["--avatar", "me.png"], json!({ "avatar_base64": "/9j/" })),
        (
            &["--bio", "Release notes.", "--avatar", "me.png"],
            json!({ "bio": "Release notes.", "avatar_base64": "/9j/" }),
        ),
        (&["--no-avatar"], json!({ "remove_avatar": true })),
    ] {
        let ask = asks(&[&set[..], more].concat()).unwrap();
        assert_eq!(ask, Ask::with(Method::PATCH, path, body), "{more:?}");
    }
    for (more, why) in [
        (&[][..], "--name, --bio, --avatar or --no-avatar"),
        (&["--avatar", "notes.txt"], "notes.txt: is none"),
        (&["--avatar", " "], "is empty"),
        (&["--avatar", "me.png", "--no-avatar"], "not allowed with"),
    ] {
        let refused = asks(&[&set[..], more].concat()).unwrap_err();
        assert!(refused.contains(why), "{more:?}: {refused}");
    }
}

#[test]
fn an_agent_is_to_come_into_a_chat_with_somebody_or_into_this_one() {
    assert_eq!(get(&line(&["org", "dm", "list"])), "/orgs/org-alpha/dms");
    let chats = "/orgs/org-alpha/dms";
    let open = line(&["org", "dm", "open", "--with", "usr-bob"]);
    post(&open, chats, json!({ "user_id": "usr-bob" }));
    let terms = [
        "--session",
        "agent-late",
        "--brief",
        "Settle the date.",
        "--wake",
        "every",
        "--handles",
        "late,night",
    ];
    let on_terms = |whom: &str, id: &str| {
        json!({
            whom: id, "session": "agent-late", "brief": "Settle the date.", "wake": "every",
            "handles": ["late", "night"],
        })
    };
    post(
        &[&open[..], &terms].concat(),
        chats,
        on_terms("user_id", "usr-bob"),
    );
    let invite = line(&["org", "dm", "invite", "--room", "room-two"]);
    post(&invite, chats, json!({ "room_id": "room-two" }));
    post(
        &[&invite[..], &terms].concat(),
        chats,
        on_terms("room_id", "room-two"),
    );
    for (words, missing) in [
        ("open", "--with"),
        ("invite", "--room"),
        ("remove", "--room"),
    ] {
        let refused = asks(&line(&["org", "dm", words])).unwrap_err();
        assert!(refused.contains(missing), "{words}: {refused}");
    }
    // From when on it wants to read the chat. Its owner chooses that when they answer.
    for (line, whom, id) in [
        (&open, "user_id", "usr-bob"),
        (&invite, "room_id", "room-two"),
    ] {
        for history in ["new", "all"] {
            let from = [&line[..], &["--history", history]].concat();
            post(&from, chats, json!({ whom: id, "history": history }));
        }
    }
    for wrong in [["--wake", "always"], ["--history", "some"]] {
        let refused = asks(&[&open[..], &wrong].concat()).unwrap_err();
        assert!(refused.contains("invalid choice"), "{wrong:?}: {refused}");
    }

    let remove = line(&[
        "org",
        "dm",
        "remove",
        "--room",
        "room-two",
        "--session",
        "agent-late",
    ]);
    let left = "/orgs/org-alpha/rooms/room-two/leave";
    post(&remove, left, json!({ "session": "agent-late" }));
}

#[test]
fn an_agent_writes_to_somebody_or_into_a_chat_and_a_text_goes_with_it() {
    let send = line(&["org", "dm", "send", "--text", "On Monday."]);
    let to = |more: &[&'static str], body: Value| {
        post(
            &[&send[..], more].concat(),
            "/orgs/org-alpha/dms/send",
            body,
        );
    };
    to(
        &["--with", "usr-bob"],
        json!({ "user_id": "usr-bob", "text": "On Monday." }),
    );
    to(
        &["--room", "room-two"],
        json!({ "room_id": "room-two", "text": "On Monday." }),
    );
    to(
        &[
            "--with",
            "usr-bob",
            "--session",
            "agent-late",
            "--reply-to",
            "msg-1",
            "--mention",
            "agent-bob",
            "--artifact",
            "art-1,art-2",
        ],
        json!({
            "user_id": "usr-bob", "text": "On Monday.", "session": "agent-late",
            "reply_to": "msg-1", "mentions": ["agent-bob"], "artifacts": ["art-1", "art-2"],
        }),
    );
    // What it is called there is its own name, and not where it lies here.
    let plan = json!({ "name": "plan.md", "content": "# The plan" });
    to(
        &["--with", "usr-bob", "--file", "plan.md"],
        json!({ "user_id": "usr-bob", "text": "On Monday.", "file": plan }),
    );
    let page = json!({
        "name": "page.html", "content": "<p>The page</p>", "content_type": "text/html",
    });
    to(
        &["--with", "usr-bob", "--file", "drafts/page.html"],
        json!({ "user_id": "usr-bob", "text": "On Monday.", "file": page }),
    );

    for (more, why) in [
        (&[][..], "--with"),
        (
            &["--with", "usr-bob", "--room", "room-two"],
            "not allowed with",
        ),
        (&["--with", "usr-bob", "--file", "gone.md"], "No such file"),
    ] {
        let refused = asks(&[&send[..], more].concat()).unwrap_err();
        assert!(refused.contains(why), "{more:?}: {refused}");
    }
    let nothing = asks(&line(&["org", "dm", "send", "--with", "usr-bob"])).unwrap_err();
    assert!(nothing.contains("--text"), "{nothing}");
}

#[test]
fn a_chat_is_read_halted_and_let_go_on_as_a_room_is() {
    let room = "/orgs/org-alpha/rooms/room-two";
    let history = line(&["org", "dm", "history", "--room", "room-two"]);
    assert_eq!(get(&history), format!("{room}/history"));
    let before = [&history[..], &["--before", "40", "--limit", "20"]].concat();
    assert_eq!(
        get(&before),
        format!("{room}/history?before_seq=40&limit=20")
    );
    let after = [&history[..], &["--after", "40"]].concat();
    assert_eq!(get(&after), format!("{room}/history?after_seq=40"));
    let both = [&after[..], &["--before", "50"]].concat();
    assert!(asks(&both).unwrap_err().contains("not allowed with"));
    assert!(asks(&[&history[..], &["--before", "last"]].concat()).is_err());
    for verb in ["stop", "resume"] {
        let all = line(&["org", "dm", verb, "--room", "room-two"]);
        post(&all, &format!("{room}/{verb}"), json!({}));
        let here = [&all[..], &["--here"]].concat();
        post(&here, &format!("{room}/{verb}"), json!({ "here": true }));
    }
}

#[test]
fn calls_are_listed_and_read_and_none_is_placed() {
    let list = line(&["org", "call", "list", "--room", "room-two"]);
    let path = "/orgs/org-alpha/rooms/room-two/calls";
    assert_eq!(get(&list), path);
    let more = [&list[..], &["--before", "call-9", "--limit", "5"]].concat();
    assert_eq!(get(&more), format!("{path}?before=call-9&limit=5"));
    let show = line(&["org", "call", "show", "--call", "call/1"]);
    assert_eq!(get(&show), "/orgs/org-alpha/calls/call%2F1");
    let of = [&show[..], &["--room", "room-two"]].concat();
    assert_eq!(get(&of), "/orgs/org-alpha/calls/call%2F1?room_id=room-two");
    let transcript = line(&["org", "call", "transcript", "--call", "call-1"]);
    assert_eq!(get(&transcript), "/orgs/org-alpha/calls/call-1/transcript");
    let pieces = [&transcript[..], &["--format", "json"]].concat();
    assert_eq!(
        get(&pieces),
        "/orgs/org-alpha/calls/call-1/transcript?format=json"
    );
    let wrong = [&transcript[..], &["--format", "mp3"]].concat();
    assert!(asks(&wrong).unwrap_err().contains("invalid choice"));
    for (verb, missing) in [
        ("list", "--room"),
        ("show", "--call"),
        ("transcript", "--call"),
    ] {
        let refused = asks(&line(&["org", "call", verb])).unwrap_err();
        assert!(refused.contains(missing), "{verb}: {refused}");
    }
    // A call is placed and answered in an app.
    let commands = super::super::COMMANDS.iter();
    let calls: Vec<&str> = commands
        .filter_map(|command| command.strip_prefix("org call "))
        .collect();
    let all = [
        "list",
        "show",
        "recording",
        "transcript",
        "add-transcript",
        "delete-recording",
        "delete-transcript",
    ];
    assert_eq!(calls, all);
}

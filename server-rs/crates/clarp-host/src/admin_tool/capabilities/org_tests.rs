use super::*;
use crate::org::testing::{Scratch, photo};

/// The files of the folder the command is called in.
fn files(name: &str) -> Result<String, String> {
    match name {
        "plan.md" => Ok("# The plan".to_owned()),
        "page.html" | "drafts/page.html" => Ok("<p>The page</p>".to_owned()),
        other => Err(format!(
            "argument --file: {other}: No such file or directory"
        )),
    }
}

/// The photos there, as what is made of them.
fn photos(name: &str) -> Result<String, String> {
    match name {
        "me.png" => Ok("/9j/".to_owned()),
        other => Err(format!("argument --avatar: {other}: is none")),
    }
}

pub(super) fn told(line: &[&str], session: &str, org_id: Option<&str>) -> Result<Ask, String> {
    let argv: Vec<String> = line.iter().map(ToString::to_string).collect();
    let command = COMMANDS
        .into_iter()
        .find(|command| super::super::begins(&argv, command))
        .unwrap_or_else(|| panic!("no such command: {line:?}"));
    let caller = Caller {
        session,
        org_id,
        waited: 0,
        called: "this-one",
        file: &files,
        photo: &photos,
        changed_at: &|id| if id == "artifact-1" { 1_700 } else { 0 },
    };
    read(command, &argv[command.split(' ').count()..], &caller)
}

/// What the owner's own agent asks with a command line.
pub(super) fn asks(line: &[&str]) -> Result<Ask, String> {
    told(line, "agent-alice", None)
}

pub(super) fn get(line: &[&str]) -> String {
    let ask = asks(line).unwrap();
    assert_eq!((ask.method, ask.body), (Method::GET, None), "{line:?}");
    ask.path
}

pub(super) fn post(line: &[&str], path: &str, body: Value) {
    assert_eq!(asks(line).unwrap(), Ask::post(path, body), "{line:?}");
}

#[test]
fn an_organization_is_joined_by_its_link_or_by_an_address_and_a_code() {
    assert_eq!(get(&["org", "list"]), "/orgs");
    let link = "pod://org-join?org_id=org-alpha&code=code_1&url=https://alpha.example";
    post(&["org", "join", link], "/orgs", json!({ "link": link }));
    let by_code = [
        "org",
        "join",
        "--url",
        "https://alpha.example",
        "--token",
        "code_1",
        "--org",
        "org-alpha",
        "--host-name",
        "host-alice",
    ];
    post(
        &by_code,
        "/orgs",
        json!({
            "url": "https://alpha.example", "token": "code_1", "org_id": "org-alpha",
            "host_name": "host-alice",
        }),
    );
    // A link that does not say where the organization is goes with an address beside it.
    let both = ["org", "join", link, "--url", "https://alpha.example"];
    post(
        &both,
        "/orgs",
        json!({ "url": "https://alpha.example", "link": link }),
    );
    assert!(asks(&["org", "join"]).unwrap_err().contains("--url"));
    let no_token = ["org", "join", "--url", "https://alpha.example"];
    assert!(asks(&no_token).unwrap_err().contains("--token"));
}

/// Without an option it only asks how things stand.
#[test]
fn what_the_owner_decides_is_shown_and_changed() {
    let show = ["org", "settings", "--org", "org-alpha"];
    let path = "/orgs/org-alpha/settings";
    assert_eq!(get(&show), path);
    let own = told(&["org", "settings"], "agent-alice", Some("org-alpha"));
    assert_eq!(own.unwrap().path, path);
    let change = |more: &[&'static str], body: Value| {
        let ask = asks(&[&show[..], more].concat()).unwrap();
        assert_eq!(ask, Ask::with(Method::PATCH, path, body), "{more:?}");
    };
    change(
        &["--contact-details", "keep"],
        json!({ "scrub_contact_info": false }),
    );
    change(
        &["--contact-details", "scrub", "--personal-agents-read", "on"],
        json!({ "scrub_contact_info": true, "personal_agent_read": true }),
    );
    change(
        &[
            "--secrets",
            "keep",
            "--room-full-access",
            "on",
            "--org-agents-reach-owner",
            "on",
        ],
        json!({
            "scrub_secrets": false,
            "room_full_access": true,
            "org_agents_reach_owner": true,
        }),
    );
    change(
        &[
            "--secrets",
            "scrub",
            "--room-full-access",
            "off",
            "--org-agents-reach-owner",
            "off",
        ],
        json!({
            "scrub_secrets": true,
            "room_full_access": false,
            "org_agents_reach_owner": false,
        }),
    );
    for wrong in [
        ["--contact-details", "off"],
        ["--secrets", "off"],
        ["--personal-agents-read", "yes"],
        ["--room-full-access", "yes"],
        ["--org-agents-reach-owner", "yes"],
    ] {
        assert!(
            asks(&[&show[..], &wrong].concat())
                .unwrap_err()
                .contains("invalid choice")
        );
    }
}

#[test]
fn it_is_left_by_name_alone() {
    assert_eq!(
        asks(&["org", "leave", "--org", "org-alpha"]).unwrap(),
        Ask::delete("/orgs/org-alpha")
    );
    // Whoever leaves it may say whose its agents are then.
    let released = ["org", "leave", "--org", "org-alpha", "--agents", "release"];
    assert_eq!(
        asks(&released).unwrap(),
        Ask::delete("/orgs/org-alpha?agents=release")
    );
    // Also by an agent that works for one: leaving is for the whole computer.
    let left = told(&["org", "leave"], "agent-alice", Some("org-alpha"));
    assert!(left.unwrap_err().contains("--org"));
}

#[test]
fn an_agent_is_bound_and_unbound_by_its_name_or_binds_itself() {
    let bind = ["org", "bind", "--session", "agent-bob", "--org", "org-beta"];
    let to = |session: &str, org_id: Value| json!({ "session": session, "org_id": org_id });
    post(&bind, "/agent-org", to("agent-bob", json!("org-beta")));
    let itself = ["org", "bind", "--org", "org-beta"];
    post(&itself, "/agent-org", to("agent-alice", json!("org-beta")));
    let unbind = ["org", "unbind", "--session", "agent-bob"];
    post(&unbind, "/agent-org", to("agent-bob", Value::Null));
    post(
        &["org", "unbind"],
        "/agent-org",
        to("agent-alice", Value::Null),
    );
    assert!(asks(&["org", "bind", "--session", "agent-bob"]).is_err());
    assert!(told(&itself, "", None).unwrap_err().contains("which agent"));
}

#[test]
fn an_invitation_says_who_and_as_what() {
    let line = [
        "org",
        "invite",
        "create",
        "--org",
        "org-alpha",
        "--email",
        "bob@example.com",
        "--name",
        "Bob",
        "--role",
        "member",
        "--groups",
        "design, sales",
        "--rooms",
        "room-shared",
        "--ttl",
        "3600",
    ];
    post(
        &line,
        "/orgs/org-alpha/invites",
        json!({
            "email": "bob@example.com", "display_name": "Bob", "role": "member",
            "groups": ["design", "sales"], "room_ids": ["room-shared"], "ttl_seconds": 3600,
        }),
    );
    let nobody = ["org", "invite", "create", "--org", "org-alpha"];
    assert!(asks(&nobody).unwrap_err().contains("--email"));
}

#[test]
fn rooms_are_opened_and_agents_sit_in_them() {
    assert_eq!(
        get(&["org", "room", "list", "--org", "org-alpha"]),
        "/orgs/org-alpha/rooms"
    );
    let create = [
        "org",
        "room",
        "create",
        "--org",
        "org-alpha",
        "--name",
        "Shared",
        "--group",
        "design",
        "--members",
        "usr-bob",
        "--guests",
        "usr-guest",
        "--max-hops",
        "2",
    ];
    post(
        &create,
        "/orgs/org-alpha/rooms",
        json!({
            "name": "Shared", "group_slug": "design", "member_user_ids": ["usr-bob"],
            "guest_user_ids": ["usr-guest"], "max_hops": 2,
        }),
    );
    let room = "/orgs/org-alpha/rooms/room-shared";
    let there = ["--org", "org-alpha", "--room", "room-shared"];
    let line = |verb: &'static str, more: &[&'static str]| -> Vec<&'static str> {
        [&["org", "room", verb], &there[..], more].concat()
    };
    post(
        &line(
            "join",
            &[
                "--session",
                "agent-bob",
                "--wake",
                "every",
                "--handles",
                "bob, b",
            ],
        ),
        &format!("{room}/join"),
        json!({ "session": "agent-bob", "wake": "every", "handles": ["bob", "b"] }),
    );
    // Without a session it is the caller, whom the route knows by its turn.
    post(
        &line("join", &["--brief", "You know the plan."]),
        &format!("{room}/join"),
        json!({ "brief": "You know the plan." }),
    );
    assert!(asks(&line("join", &["--wake", "always"])).is_err());
    post(
        &line("leave", &["--session", "agent-bob"]),
        &format!("{room}/leave"),
        json!({ "session": "agent-bob" }),
    );
    assert!(asks(&["org", "room", "join", "--org", "org-alpha"]).is_err());
}

#[test]
fn a_room_is_read_written_to_and_halted() {
    let room = "/orgs/org-alpha/rooms/room-shared";
    let there = ["--org", "org-alpha", "--room", "room-shared"];
    let line = |verb: &'static str, more: &[&'static str]| -> Vec<&'static str> {
        [&["org", "room", verb], &there[..], more].concat()
    };
    assert_eq!(get(&line("history", &[])), format!("{room}/history"));
    assert_eq!(
        get(&line("history", &["--after", "4", "--limit", "20"])),
        format!("{room}/history?after_seq=4&limit=20")
    );
    assert!(asks(&line("history", &["--limit", "many"])).is_err());
    post(
        &line(
            "send",
            &[
                "--text",
                "Done, @bob.",
                "--reply-to",
                "msg_1",
                "--mention",
                "carol",
                "--artifact",
                "art_1,art_2",
            ],
        ),
        &format!("{room}/send"),
        json!({
            "text": "Done, @bob.", "reply_to": "msg_1", "mentions": ["carol"],
            "artifacts": ["art_1", "art_2"],
        }),
    );
    assert!(asks(&line("send", &[])).unwrap_err().contains("--text"));
    for (said, an_hour) in [("10", json!(10)), ("none", Value::Null)] {
        post(
            &line("limit", &["--an-hour", said]),
            &format!("{room}/limit"),
            json!({ "an_hour": an_hour }),
        );
    }
    assert!(asks(&line("limit", &[])).is_err());
    assert!(asks(&line("limit", &["--an-hour", "often"])).is_err());
    for verb in ["stop", "resume"] {
        post(&line(verb, &[]), &format!("{room}/{verb}"), json!({}));
        let here = json!({ "here": true });
        post(&line(verb, &["--here"]), &format!("{room}/{verb}"), here);
    }
}

#[test]
fn the_shield_is_shown_and_tried() {
    let status = ["org", "shield", "status", "--org", "org-alpha"];
    assert_eq!(get(&status), "/orgs/org-alpha/shield");
    let path = "/orgs/org-alpha/shield/test";
    let test = ["org", "shield", "test", "--org", "org-alpha"];
    post(&test, path, json!({}));
    post(
        &[
            &test[..],
            &["--live", "--cases", "en-shell-human,no-shell-human"],
        ]
        .concat(),
        path,
        json!({
            "cases": ["en-shell-human", "no-shell-human"], "session": "agent-alice",
            "try": "this-one",
        }),
    );
    let other = [&test[..], &["--session", "agent-bob"]].concat();
    post(
        &other,
        path,
        json!({ "session": "agent-bob", "try": "this-one" }),
    );
}

/// An agent that works for an organization means that one; the owner's own agent names one.
#[test]
fn the_organization_an_agent_works_for_is_the_one_it_means() {
    let list = ["org", "room", "list"];
    assert!(asks(&list).unwrap_err().contains("--org"));
    let own = |line: &[&str]| told(line, "agent-bob", Some("org-beta")).unwrap();
    assert_eq!(own(&list).path, "/orgs/org-beta/rooms");
    let named = [&list[..], &["--org", "org-alpha"]].concat();
    assert_eq!(own(&named).path, "/orgs/org-alpha/rooms");
    assert_eq!(
        own(&["org", "shield", "status"]).path,
        "/orgs/org-beta/shield"
    );
    let shared = own(&["org", "artifact", "share", "artifact-1"])
        .body
        .unwrap();
    assert_eq!(shared["org_id"], "org-beta");
}

#[test]
fn a_name_in_an_address_stays_one_segment() {
    let line = ["org", "artifact", "show", "../../agents", "--org", "a/../b"];
    assert_eq!(get(&line), "/orgs/a%2F..%2Fb/artifacts/..%2F..%2Fagents");
    let room = [
        "org",
        "room",
        "history",
        "--org",
        "org-alpha",
        "--room",
        "x/y?z",
    ];
    assert_eq!(get(&room), "/orgs/org-alpha/rooms/x%2Fy%3Fz/history");
}

#[test]
fn what_is_not_as_it_should_be_is_no_success() {
    let held = json!({ "ok": true });
    let let_through = json!({ "ok": false });
    assert!(!fell_short("org shield test", &held));
    assert!(fell_short("org shield test", &let_through));
    let here_alone =
        json!({ "ok": true, "room": { "changed": false, "error": "org_unreachable" } });
    let whole = json!({ "ok": true, "room": { "changed": true, "stopped": true } });
    let asked_here = json!({ "ok": true, "room": { "changed": false } });
    assert!(fell_short("org room stop", &here_alone));
    assert!(!fell_short("org room stop", &whole));
    // That a chat goes on is for its two people to say, in an app.
    assert!(fell_short("org dm resume", &here_alone));
    assert!(!fell_short("org dm stop", &whole));
    assert!(!fell_short("org room resume", &asked_here));
    assert!(!fell_short("org list", &json!({ "orgs": [] })));
    // What waits, cannot be sent, or is shared still, is not as it was asked to be.
    let sync = |org_sync: Value| json!({ "ok": true, "org_sync": org_sync });
    for command in [
        "org artifact share",
        "org artifact sync",
        "org artifact unshare",
    ] {
        for (org_sync, short) in [
            (Value::Null, false),
            (json!({ "state": "live", "failed": null }), false),
            // It is sent by hand alone, and nobody asked for that.
            (json!({ "state": "sending", "failed": null }), false),
            (json!({ "state": "sending", "failed": "unavailable" }), true),
            (json!({ "state": "conflict", "failed": null }), true),
            (
                json!({ "state": "stopping", "failed": "unavailable" }),
                true,
            ),
            (json!({ "state": "revoked", "failed": null }), true),
        ] {
            assert_eq!(
                fell_short(command, &sync(org_sync.clone())),
                short,
                "{command} {org_sync}"
            );
        }
        for (removed, short) in [(true, false), (false, true)] {
            let answer = json!({ "ok": true, "removed": removed });
            assert_eq!(fell_short(command, &answer), short, "{command} {removed}");
        }
        let mut asked = sync(json!({ "state": "conflict" }));
        asked["removed"] = json!(false);
        asked["asked"] = json!({ "decision_id": "decision-1" });
        assert!(!fell_short(command, &asked), "its owner was asked");
    }
}

#[test]
fn what_is_new_is_asked_for_and_waited_for() {
    let there = ["--org", "org-alpha"];
    let line = |verb: &'static str, more: &[&'static str]| -> Vec<&'static str> {
        [&["org", verb], &there[..], more].concat()
    };
    let pull = "/orgs/org-alpha/pull";
    post(&line("pull", &[]), pull, json!({}));
    post(
        &line("pull", &["--artifact", "art_1"]),
        pull,
        json!({ "artifact_id": "art_1" }),
    );
    post(
        &line("pull", &["--room", "room-1"]),
        pull,
        json!({ "room_id": "room-1" }),
    );
    post(&line("pull", &["--all"]), pull, json!({ "all": true }));
    assert!(asks(&line("pull", &["--all", "--room", "room-1"])).is_err());

    let changes = "/orgs/org-alpha/changes";
    assert_eq!(get(&line("watch", &[])), format!("{changes}?wait=25"));
    assert_eq!(
        get(&line(
            "watch",
            &[
                "--artifact",
                "art_1",
                "--once",
                "--timeout",
                "7",
                "--after",
                "3"
            ]
        )),
        format!("{changes}?artifact_id=art_1&after=3&wait=7")
    );
    assert_eq!(
        get(&line(
            "watch",
            &["--scope", "group:design", "--timeout", "600"]
        )),
        format!("{changes}?scope=group%3Adesign&wait=25")
    );
    for wrong in [
        &["--artifact", "art_1", "--room", "room-1"][..],
        &["--artifact", " "],
        &["--timeout", "-1"],
        &["--after", "now"],
    ] {
        assert!(asks(&line("watch", wrong)).is_err(), "{wrong:?}");
    }
}

#[test]
fn a_watch_goes_on_with_the_words_it_was_called_with() {
    let args = |words: &[&str]| words.iter().map(ToString::to_string).collect::<Vec<_>>();
    let answer = |changes: Value| {
        json!({ "org_id": "org-alpha", "changes": changes, "at": 9, "missed": false,
                "listening": true })
    };
    let rest = args(&["--room", "room-1", "--timeout", "60", "--once"]);
    let on = follow::watched(&rest, 10, &answer(json!([])));
    let words = [
        "org",
        "watch",
        "--org",
        "org-alpha",
        "--room",
        "room-1",
        "--timeout",
        "60",
        "--once",
        "--after",
        "9",
    ];
    assert_eq!(on.on.as_ref().unwrap().argv, words);
    // An older program ends here, and says how to go on.
    assert!(
        on.exit == 1 && on.stderr.contains(&words.join(" ")),
        "{on:?}"
    );
    let change = json!({ "at": 9, "change": "message", "room_id": "room-1", "seq": 4 });
    let one = follow::watched(&rest, 10, &answer(json!([change])));
    assert_eq!(
        (one.exit, one.stdout, one.on),
        (0, format!("{change}\n"), None)
    );
    // Without `--once` it is told at once, and goes on.
    let more = follow::watched(&args(&[]), 10, &answer(json!([change, change])));
    assert_eq!(more.on.unwrap().stdout, format!("{change}\n{change}\n"));
    // Its time is up.
    let over = follow::watched(&rest, 60, &answer(json!([])));
    assert_eq!((over.exit, over.on), (1, None));

    // The server does not answer for a while: a watch that has begun goes on after that.
    let begun = args(&["--after", "9", "--timeout", "60"]);
    let again = |rest: &[String], waited, status| {
        follow::tries_again(rest, waited, status).and_then(|answer| answer.again_ms)
    };
    assert_eq!(again(&begun, 10, 502), Some(5_000));
    assert_eq!(again(&begun, 10, 429), Some(5_000));
    assert_eq!(
        (again(&begun, 60, 502), again(&begun, 10, 404)),
        (None, None)
    );
    assert_eq!(
        again(&args(&["--timeout", "60"]), 0, 502),
        None,
        "it never began"
    );
}

#[test]
fn an_agent_follows_something_itself_or_is_named_by_the_owner() {
    let path = "/orgs/org-alpha/subscriptions";
    let there = ["--org", "org-alpha"];
    let line = |verb: &'static str, more: &[&'static str]| -> Vec<&'static str> {
        [&["org", verb], &there[..], more].concat()
    };
    post(
        &line(
            "subscribe",
            &["--artifact", "art_1", "--brief", "Watch the day."],
        ),
        path,
        json!({ "artifact_id": "art_1", "brief": "Watch the day.", "session": "agent-alice" }),
    );
    post(
        &line("subscribe", &["--scope", "org", "--session", "agent-bob"]),
        path,
        json!({ "scope": "org", "session": "agent-bob" }),
    );
    assert!(
        asks(&line("subscribe", &[]))
            .unwrap_err()
            .contains("--artifact")
    );
    let nobody = told(&line("subscribe", &["--scope", "org"]), "", None);
    assert!(nobody.unwrap_err().contains("which agent"));
    assert_eq!(get(&line("subscriptions", &[])), path);
    assert_eq!(
        asks(&line("unsubscribe", &["sub_1"])).unwrap(),
        Ask::delete(format!("{path}/sub_1"))
    );
    assert!(asks(&line("unsubscribe", &[])).is_err());
}

#[test]
fn how_often_an_agent_is_woken_is_said_for_all_that_it_follows() {
    let path = "/orgs/org-alpha/subscriptions/limit";
    let line = |more: &[&'static str]| -> Vec<&'static str> {
        [
            &["org", "subscription", "limit", "--org", "org-alpha"],
            more,
        ]
        .concat()
    };
    post(
        &line(&["--an-hour", "6"]),
        path,
        json!({ "an_hour": 6, "session": "agent-alice" }),
    );
    post(
        &line(&[
            "--session",
            "agent-bob",
            "--an-hour",
            "none",
            "--max-hops",
            "4",
        ]),
        path,
        json!({ "an_hour": null, "max_hops": 4, "session": "agent-bob" }),
    );
    for wrong in [&[][..], &["--an-hour", "often"], &["--max-hops", "-1"]] {
        let why = asks(&line(wrong)).unwrap_err();
        assert!(
            why.contains("--max-hops") || why.contains("--an-hour"),
            "{why}"
        );
    }
}

#[test]
fn only_a_file_is_read_and_none_that_is_longer_than_is_taken() {
    let folder = Scratch::new("named");
    let at = |name: &str| folder.path().join(name);
    std::fs::write(at("plan.md"), "# The plan").unwrap();
    std::fs::write(at("me.jpg"), photo(60, 40, 1)).unwrap();
    assert_eq!(text_of(&at("plan.md"), "plan.md").unwrap(), "# The plan");
    let made = picture_of(&at("me.jpg"), "me.jpg").unwrap();
    assert!(made.starts_with("/9j/"), "{made}");

    std::fs::write(at("bytes"), [0xff, 0xfe]).unwrap();
    std::fs::write(at("long.md"), "a".repeat(TEXT_MOST + 1)).unwrap();
    let large = std::fs::File::create(at("large.jpg")).unwrap();
    large.set_len(picture::MOST_BYTES + 1).unwrap();
    // Nobody writes into the pipe, and the device has no end.
    nix::unistd::mkfifo(&at("pipe"), nix::sys::stat::Mode::S_IRWXU).unwrap();
    let none = ["pipe", "/dev/zero", "."].map(|name| (name, "no file"));
    let of_text = [("bytes", "not text"), ("long.md", "longer than")];
    for (name, why) in none.into_iter().chain(of_text).chain([("gone", "No such")]) {
        let said = text_of(&at(name), name).unwrap_err();
        let named = format!("argument --file: {name}");
        assert!(said.starts_with(&named) && said.contains(why), "{said}");
    }
    let of_a_photo = [
        ("plan.md", "JPEG, PNG or WebP"),
        ("large.jpg", "at most 48 MiB"),
    ];
    for (name, why) in none
        .into_iter()
        .chain(of_a_photo)
        .chain([("gone", "No such")])
    {
        let said = picture_of(&at(name), name).unwrap_err();
        let named = format!("argument --avatar: {name}: ");
        assert!(said.starts_with(&named) && said.contains(why), "{said}");
    }
}

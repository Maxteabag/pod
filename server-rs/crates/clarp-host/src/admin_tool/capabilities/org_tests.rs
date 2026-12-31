use super::*;

/// The files of the folder the command is called in.
fn files(name: &str) -> Result<String, String> {
    match name {
        "plan.md" => Ok("# The plan".to_owned()),
        "page.html" => Ok("<p>The page</p>".to_owned()),
        other => Err(format!(
            "argument --file: {other}: No such file or directory"
        )),
    }
}

fn told(line: &[&str], session: &str, org_id: Option<&str>) -> Result<Ask, String> {
    let argv: Vec<String> = line.iter().map(ToString::to_string).collect();
    let command = COMMANDS
        .into_iter()
        .find(|command| super::super::begins(&argv, command))
        .unwrap_or_else(|| panic!("no such command: {line:?}"));
    let caller = Caller {
        session,
        org_id,
        file: &files,
    };
    read(command, &argv[command.split(' ').count()..], &caller)
}

/// What the owner's own agent asks with a command line.
fn asks(line: &[&str]) -> Result<Ask, String> {
    told(line, "agent-alice", None)
}

fn get(line: &[&str]) -> String {
    let ask = asks(line).unwrap();
    assert_eq!((ask.method, ask.body), (Method::GET, None), "{line:?}");
    ask.path
}

fn post(line: &[&str], path: &str, body: Value) {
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

#[test]
fn it_is_left_by_name_alone() {
    assert_eq!(
        asks(&["org", "leave", "--org", "org-alpha"]).unwrap(),
        Ask::delete("/orgs/org-alpha")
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
    for verb in ["stop", "resume"] {
        post(&line(verb, &[]), &format!("{room}/{verb}"), json!({}));
        let here = json!({ "here": true });
        post(&line(verb, &["--here"]), &format!("{room}/{verb}"), here);
    }
}

#[test]
fn what_is_published_there_is_read_made_and_changed() {
    let all = "/orgs/org-alpha/artifacts";
    assert_eq!(get(&["org", "artifact", "list", "--org", "org-alpha"]), all);
    let sought = [
        "org",
        "artifact",
        "list",
        "--org",
        "org-alpha",
        "--query",
        "the plan",
        "--scope",
        "group:design",
    ];
    assert_eq!(
        get(&sought),
        format!("{all}?q=the+plan&scope=group%3Adesign")
    );
    let show = ["org", "artifact", "show", "art_1", "--org", "org-alpha"];
    assert_eq!(get(&show), format!("{all}/art_1"));
    let before = [&show[..], &["--revision", "2"]].concat();
    assert_eq!(get(&before), format!("{all}/art_1?revision=2"));
    let revisions = [
        "org",
        "artifact",
        "revisions",
        "art_1",
        "--org",
        "org-alpha",
    ];
    assert_eq!(get(&revisions), format!("{all}/art_1/revisions"));

    let create = [
        "org",
        "artifact",
        "create",
        "--org",
        "org-alpha",
        "--title",
        "Plan",
    ];
    post(
        &[
            &create[..],
            &[
                "--content",
                "Text",
                "--summary",
                "Short",
                "--room",
                "room-shared",
            ],
        ]
        .concat(),
        all,
        json!({
            "title": "Plan", "summary": "Short", "content": "Text",
            "source_room_id": "room-shared",
        }),
    );
    post(
        &[
            &create[..],
            &["--file", "page.html", "--scope", "group:design"],
        ]
        .concat(),
        all,
        json!({
            "title": "Plan", "content": "<p>The page</p>", "content_type": "text/html",
            "scope": "group:design",
        }),
    );
    assert!(asks(&create).unwrap_err().contains("--content, --file"));
    let twice = [&create[..], &["--content", "a", "--file", "plan.md"]].concat();
    assert!(asks(&twice).unwrap_err().contains("not allowed"));
    let gone = [&create[..], &["--file", "gone.md"]].concat();
    assert!(asks(&gone).unwrap_err().contains("gone.md"));

    let update = ["org", "artifact", "update", "art_1", "--org", "org-alpha"];
    assert_eq!(
        asks(&[&update[..], &["--revision", "3", "--file", "plan.md"]].concat()).unwrap(),
        Ask::with(
            Method::PUT,
            format!("{all}/art_1"),
            json!({ "content": "# The plan", "expected_revision": 3 }),
        )
    );
    let blind = [&update[..], &["--content", "Text"]].concat();
    assert!(asks(&blind).unwrap_err().contains("--revision"));
    let nothing = [&update[..], &["--revision", "3"]].concat();
    assert!(asks(&nothing).unwrap_err().contains("what to change"));
}

#[test]
fn an_artifact_of_ones_own_is_shared_and_kept_up_to_date() {
    let share = [
        "org",
        "artifact",
        "share",
        "artifact-1",
        "--org",
        "org-alpha",
    ];
    let path = "/artifacts/artifact-1/share-to-org";
    post(
        &share,
        path,
        json!({ "org_id": "org-alpha", "auto_push": true }),
    );
    let once = [
        &share[..],
        &["--no-auto", "--scope", "private", "--room", "room-shared"],
    ];
    post(
        &once.concat(),
        path,
        json!({
            "scope": "private", "source_room_id": "room-shared", "org_id": "org-alpha",
            "auto_push": false,
        }),
    );
    assert!(asks(&["org", "artifact", "share", "artifact-1"]).is_err());

    let sync = |more: &[&'static str], body: Value| {
        let line = [&["org", "artifact", "sync", "artifact-1"], more].concat();
        post(&line, "/artifacts/artifact-1/org-sync", body);
    };
    sync(&[], json!({}));
    sync(&["--org", "org-alpha"], json!({ "org_id": "org-alpha" }));
    sync(&["--over"], json!({ "over": true }));
    sync(&["--stop"], json!({ "stop": true }));
    sync(&["--auto", "off"], json!({ "auto_push": false }));
    let both = ["org", "artifact", "sync", "artifact-1", "--over", "--stop"];
    assert!(asks(&both).unwrap_err().contains("not allowed"));
    let ends = [
        "org",
        "artifact",
        "sync",
        "artifact-1",
        "--stop",
        "--auto",
        "on",
    ];
    assert!(asks(&ends).unwrap_err().contains("not allowed"));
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
        json!({ "cases": ["en-shell-human", "no-shell-human"], "session": "agent-alice" }),
    );
    let other = [&test[..], &["--session", "agent-bob"]].concat();
    post(&other, path, json!({ "session": "agent-bob" }));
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
    assert!(!fell_short("org room resume", &asked_here));
    assert!(!fell_short("org list", &json!({ "orgs": [] })));
}

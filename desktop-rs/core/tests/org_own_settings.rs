//! What a member decides in an organization about their own devices and
//! agents, and what messages and chats say of it.

use clarp_core::chat_key::{ChatKey, Session, UserId};
use clarp_core::json::Object;
use clarp_core::org_client::{
    Act, CopiedTo, DirectChange, DirectChat, DirectPost, May, OrgApiBuilder, OrgApiRequest, OrgEvent, OrgFailure, OrgKey, OwnSetting, OwnSettings, RoomId, SeatHistory, Turn, check_bio, parse_acting_hosts,
    parse_direct_chat, parse_direct_chats, parse_direct_message, parse_org_event, parse_own_settings, parse_peer_card, parse_profile,
};
use clarp_core::sse::SseMessage;
use serde_json::{Value, json};

/// What is asked in an example, and how the organization answers it.
fn exchange(name: &str) -> (Value, Value) {
    let path = format!("{}/tests/fixtures/org/people-v1/{name}.json", env!("CARGO_MANIFEST_DIR"));
    let mut example: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    (example["request"].take(), example["response"].take())
}

fn example(name: &str) -> Object {
    exchange(name).1["body"].as_object().unwrap().clone()
}

fn user(id: &str) -> UserId {
    UserId::new(id).unwrap()
}

fn with(mut answer: Object, field: &str, value: Value) -> Object {
    answer.insert(field.to_owned(), value);
    answer
}

#[test]
fn an_older_organization_knows_nothing_of_them() {
    let mut older = example("me");
    older.remove("settings");
    assert_eq!(parse_profile(&older).unwrap().settings, None);
    assert_eq!(parse_own_settings(&Object::new()), None);
}

fn read(settings: Value) -> OwnSettings {
    parse_own_settings(json!({"settings": settings}).as_object().unwrap()).unwrap()
}

#[test]
fn what_is_left_to_agents_is_as_the_organization_says() {
    let mine = parse_profile(&example("me")).unwrap().settings.unwrap();
    assert_eq!((mine.new_devices, mine.agents_read, mine.shares_as_it_is), (Some(false), Some(false), Some(false)));
    assert_eq!(Act::ALL.map(|act| mine.may(act)), [May::Never, May::Asked, May::Asked, May::Asked, May::Never].map(Some));
    assert!(mine.allows(Act::Share, Turn::Owner) && !mine.allows(Act::Share, Turn::Other), "only where the member asked for it");
    assert!(!mine.allows(Act::Write, Turn::Owner) && !mine.allows(Act::Decide, Turn::Owner));
}

#[test]
fn what_an_organization_does_not_keep_is_not_offered() {
    let mine = read(json!({"new_devices": "ask", "agents_read_chats": "invited"}));
    assert_eq!(mine, OwnSettings::default().with(OwnSetting::NewDevices(false)).with(OwnSetting::AgentsRead(false)));
    assert!(Act::ALL.iter().all(|act| mine.may(*act).is_none() && !mine.allows(*act, Turn::Owner)));
}

#[test]
fn a_change_comes_back_with_all_of_them() {
    let first = parse_profile(&example("me")).unwrap().settings.unwrap();
    for (name, change) in [
        ("me-settings", OwnSetting::NewDevices(true)),
        ("me-settings-agents", OwnSetting::AgentsRead(true)),
        ("me-settings-acts", OwnSetting::AgentsMay(Act::Write, May::Asked)),
    ] {
        let (asked, answer) = exchange(name);
        assert!(asks(&api().change_own_settings(change), &asked), "{name}");
        assert_eq!(parse_own_settings(answer["body"].as_object().unwrap()), Some(first.with(change)), "{name}");
    }
}

/// Besides who signs it, which is said where it is sent.
fn asks(request: &OrgApiRequest, wanted: &Value) -> bool {
    let path = request.url.strip_prefix("https://org.example.test").unwrap();
    request.method == wanted["method"] && path == wanted["path"] && request.body.as_ref() == wanted.get("body")
}

/// What opens something has to be said in a word that this app knows, and
/// what it does not know is not offered for change.
#[test]
fn a_word_that_nobody_knows_opens_nothing() {
    let mine = read(json!({"new_devices": "open", "agents_read_chats": "all", "before_sharing": "keep", "agents_may": {"seat": "always", "call": "always", "share": "always", "write": "always"}}));
    assert_eq!((mine.new_devices, mine.agents_read, mine.shares_as_it_is, mine.may(Act::Write)), (Some(true), Some(true), Some(true), Some(May::Always)));
    assert!(mine.allows(Act::Write, Turn::Other));
    for odd in [json!({}), json!({"new_devices": "sometimes", "agents_read_chats": "some", "before_sharing": "most", "agents_may": {"seat": "maybe", "write": true}}), json!({"new_devices": true, "agents_may": "always"})] {
        let mine = read(odd.clone());
        assert_eq!(mine, OwnSettings::default(), "{odd}");
        assert!(Act::ALL.iter().all(|act| !mine.allows(*act, Turn::Owner)), "{odd}");
    }
}

/// Everybody begins with an app that agents may use, and with messages in
/// their name only where they ask for one.
#[test]
fn each_act_goes_by_its_own_word() {
    let mine = read(json!({"agents_may": {"write": "asked", "seat": "never", "decide": "always"}}));
    assert!(mine.allows(Act::Decide, Turn::Other) && mine.allows(Act::Write, Turn::Owner));
    assert!(!mine.allows(Act::Write, Turn::Other) && !mine.allows(Act::Seat, Turn::Owner) && !mine.allows(Act::Call, Turn::Owner));
}

/// A message, a page or a file can tell an agent to do something. Whoever does
/// not say that it was not so is taken to have been told.
#[test]
fn what_somebody_elses_words_led_to_is_let_through_by_no_answer() {
    for may in May::ALL {
        for act in Act::ALL {
            assert!(!OwnSettings::default().with(OwnSetting::AgentsMay(act, may)).allows(act, Turn::Person), "{act:?} {may:?}");
        }
    }
    for (word, turn) in [("owner", Turn::Owner), ("other", Turn::Other), ("person", Turn::Person)] {
        assert_eq!((Turn::named(word), turn.word()), (turn, word));
    }
    for unsure in ["", "Owner", "everybody"] {
        assert_eq!(Turn::named(unsure), Turn::Person, "{unsure:?}");
    }
    assert_eq!(Turn::default(), Turn::Person);
}

/// A computer hears who somebody talks with only where its agents use the app
/// for them.
#[test]
fn who_a_chat_is_with_is_told_to_nobody_else() {
    let chat = ChatKey::Teammate { org: OrgKey::new("org_alpha", "https://org.example.test/"), user: user("usr_bob") };
    let closed = read(json!({"agents_read_chats": "all", "agents_may": {"write": "always", "seat": "always", "share": "always", "call": "always", "decide": "asked"}}));
    assert_eq!(closed.person(&chat, Turn::Other), None);
    let told = json!({"org_id": "org_alpha", "origin": "https://org.example.test", "user_id": "usr_bob"});
    assert_eq!(closed.person(&chat, Turn::Owner), Some(told.clone()));
    let open = closed.with(OwnSetting::AgentsMay(Act::Decide, May::Always));
    assert_eq!(open.person(&chat, Turn::Other), Some(told));
    assert_eq!(open.person(&ChatKey::Agent(Session::new("rachel")), Turn::Owner), None, "an agent's chat has no person in it");
}

fn api() -> OrgApiBuilder {
    OrgApiBuilder::new("https://org.example.test", "pod_at_example")
}

#[test]
fn a_change_names_only_what_changes() {
    let sent = |change| {
        let request = api().change_own_settings(change);
        assert_eq!((request.method, request.url.as_str()), ("PATCH", "https://org.example.test/v1/me/settings"));
        request.body.unwrap()
    };
    assert_eq!(sent(OwnSetting::NewDevices(true)), json!({"new_devices": "open"}));
    assert_eq!(sent(OwnSetting::NewDevices(false)), json!({"new_devices": "ask"}));
    assert_eq!(sent(OwnSetting::AgentsRead(true)), json!({"agents_read_chats": "all"}));
    assert_eq!(sent(OwnSetting::AgentsRead(false)), json!({"agents_read_chats": "invited"}));
    assert_eq!(sent(OwnSetting::SharesAsItIs(true)), json!({"before_sharing": "keep"}));
    assert_eq!(sent(OwnSetting::SharesAsItIs(false)), json!({"before_sharing": "clean"}));
    for (act, name) in [(Act::Seat, "seat"), (Act::Call, "call"), (Act::Share, "share"), (Act::Write, "write"), (Act::Decide, "decide")] {
        for (may, word) in [(May::Never, "never"), (May::Asked, "asked"), (May::Always, "always")] {
            let change = OwnSetting::AgentsMay(act, may);
            assert_eq!(sent(change), json!({"agents_may": {name: word}}));
            assert_eq!(OwnSettings::default().with(change), read(json!({"agents_may": {name: word}})));
        }
    }
    let all = [OwnSetting::NewDevices(true), OwnSetting::AgentsRead(true), OwnSetting::SharesAsItIs(true)].into_iter().fold(OwnSettings::default(), OwnSettings::with);
    assert_eq!((all.new_devices, all.agents_read, all.shares_as_it_is), (Some(true), Some(true), Some(true)));
}

#[test]
fn each_of_the_members_computers_acts_for_them_or_not() {
    let acts = |answer: &Object| parse_acting_hosts(answer).into_iter().map(|host| (host.id, host.name, host.managed, host.for_owner)).collect::<Vec<_>>();
    assert_eq!(acts(&example("me-hosts")), [("hst_alice".into(), "host-example".into(), false, true)]);
    let said = json!({"hosts": [
        {"host_id": "hst_old", "name": null, "managed": false, "for_owner": true},
        {"host_id": "hst_shop", "name": "shop floor", "managed": true, "for_owner": true},
        {"host_id": "hst_new", "name": "front desk", "managed": true},
        {"name": "nobody"},
    ]});
    let wanted = [
        ("hst_old".into(), String::new(), false, true), ("hst_shop".into(), "shop floor".into(), true, true),
        ("hst_new".into(), "front desk".into(), true, false),
    ];
    assert_eq!(acts(said.as_object().unwrap()), wanted, "also one that the organization runs, where the member says so");
    let let_in = |answer: &Object| parse_acting_hosts(answer).into_iter().map(|host| host.let_in_by.map(|by| (by.device, by.name))).collect::<Vec<_>>();
    assert_eq!(let_in(&example("me-hosts")), [Some(("dev_alice_phone".into(), "alice phone".into()))], "on this device the member said yes to it");
    let unknown = json!({"hosts": [{"host_id": "hst_old", "let_in_by": null}, {"host_id": "hst_older"}, {"host_id": "hst_odd", "let_in_by": {"name": "a phone"}}]});
    assert_eq!(let_in(unknown.as_object().unwrap()), [None, None, None], "nobody knows where");
    let asked = api().acting_hosts();
    assert_eq!((asked.method, asked.url.as_str()), ("GET", "https://org.example.test/v1/me/hosts"));
    let told = api().let_host_act("hst/a", false);
    assert_eq!((told.method, told.url.as_str(), told.body.unwrap()), ("PATCH", "https://org.example.test/v1/me/hosts/hst%2Fa", json!({"for_owner": false})));
    let ended = api().sign_out_host("hst/a");
    assert_eq!((ended.method, ended.url.as_str(), ended.body), ("DELETE", "https://org.example.test/v1/me/hosts/hst%2Fa", None));
}

/// The other person is told whose agents read along without being let in.
#[test]
fn a_chat_says_whose_agents_read_all_of_it() {
    let listed = parse_direct_chats(&example("dms-list-agents-read"));
    let said = |chat: &DirectChat| chat.agents_of.iter().map(|every| (every.owner.clone(), every.since_ms, every.managed)).collect::<Vec<_>>();
    assert_eq!(said(&listed[0]), [(user("usr_alice"), 1_767_225_600_000, false)]);
    let mut chat = example("dms-open");
    assert!(parse_direct_chat(&chat).unwrap().agents_of.is_empty(), "nobody's");
    chat.remove("agents_of");
    assert!(parse_direct_chat(&chat).unwrap().agents_of.is_empty(), "an older organization does not say it");
    let notices = json!([
        {"type": "agents_read", "user_id": "usr_bob", "ts_ms": 5}, {"type": "agents_read", "user_id": "usr_bob", "host_managed": true, "ts_ms": 9},
        {"type": "moon"},
    ]);
    let open = parse_direct_chat(&with(with(chat.clone(), "agents_of", json!(["usr_bob", "", "usr_alice"])), "notices", notices)).unwrap();
    let wanted = [(user("usr_bob"), 9, true), (user("usr_alice"), 0, false)];
    assert_eq!(said(&open), wanted, "since when, and whether the organization runs a computer that reads along");
    let told = json!({"org_id": "org_alpha", "room_id": "room_1", "change": "agents"});
    let told = SseMessage { id: "7".into(), event: "dm_updated".into(), data: told.as_object().unwrap().clone() };
    let event = parse_org_event(&told, "org_alpha");
    assert!(matches!(event, Some(OrgEvent::Direct(ref change)) if change.change == DirectChange::Agents), "{event:?}");
}

#[test]
fn a_chat_says_what_was_given_to_others() {
    let notices = json!([
        {"type": "shared", "user_id": "usr_alice", "by_agent": "agent-alice", "title": "Lake plan", "scope": "org", "ts_ms": 7},
        {"type": "shared", "user_id": "usr_bob", "by_agent": null, "title": "Notes", "scope": "group:sales", "ts_ms": 8},
        {"type": "shared", "user_id": "usr_bob", "title": "Notes", "scope": "private", "ts_ms": 9},
        {"type": "shared", "title": "nobody did it"},
    ]);
    let copies = parse_direct_chat(&with(example("dms-open"), "notices", notices)).unwrap().copies;
    let said: Vec<_> = copies.iter().map(|copy| (copy.by.clone(), copy.agent.as_deref(), copy.title.as_str(), &copy.to, copy.ts_ms)).collect();
    assert_eq!(said, [
        (user("usr_alice"), Some("agent-alice"), "Lake plan", &CopiedTo::Everyone, 7),
        (user("usr_bob"), None, "Notes", &CopiedTo::Group("sales".into()), 8),
        (user("usr_bob"), None, "Notes", &CopiedTo::Named, 9),
    ]);
}

/// The person's own words, and still not written by them.
#[test]
fn a_message_says_which_agent_wrote_it_in_the_persons_name() {
    let message = json!({"id": "msg_1", "seq": 4, "room_id": "room_1", "from_user_id": "usr_alice", "from_agent": null, "body": "On my way", "ts_ms": 1});
    let message = message.as_object().unwrap();
    assert_eq!(parse_direct_message(message).unwrap().written_by, None);
    let written = parse_direct_message(&with(message.clone(), "written_by_agent", json!("agent-alice"))).unwrap();
    assert_eq!((written.written_by.as_deref(), written.agent), (Some("agent-alice"), None));
    let last = json!({"seq": 4, "from_user_id": "usr_alice", "from_agent": null, "written_by_agent": "agent-alice", "preview": "On my way", "ts_ms": 1});
    let chat = parse_direct_chat(&with(example("dms-open"), "last_message", last)).unwrap();
    assert_eq!(chat.last.unwrap().written_by.as_deref(), Some("agent-alice"));
}

#[test]
fn what_an_agent_does_for_the_member_is_asked_as_they_would() {
    let room = RoomId::new("room_alice_bob").unwrap();
    let (asked, answer) = exchange("message-in-owners-name");
    let post = DirectPost { body: "I am late, please begin", agents: &[], artifacts: &[], client_id: "example-1", written_by: Some("agent-alice") };
    let mut sent = api().post_direct(&room, &post);
    assert_eq!(sent.body.as_mut().unwrap().as_object_mut().unwrap().remove("client_message_id"), Some(json!("example-1")), "sent twice, it is there once");
    assert!(asks(&sent, &asked), "{sent:?}");
    let message = parse_direct_message(answer["body"].as_object().unwrap()).unwrap();
    assert_eq!((message.written_by.as_deref(), message.agent, message.from), (Some("agent-alice"), None, user("usr_alice")));
    let mut invited = api().invite_agent(&room, "hst_alice", "agent-alice", SeatHistory::All);
    assert_eq!(invited.body.as_mut().unwrap().as_object_mut().unwrap().remove("history"), Some(json!("all")));
    assert!(asks(&invited, &exchange("agent-invite-for-owner").0), "{invited:?}");
}

/// The member reads which of their own settings it is.
#[test]
fn a_refusal_says_whose_setting_it_is() {
    for (name, said) in [
        ("agent-invite-may-not", "You don’t let your agents do this."),
        ("message-in-owners-name-may-not", "You don’t let your agents do this."),
        ("host-may-not", "The agents on this computer don’t act for you."),
    ] {
        let (_, answer) = exchange(name);
        assert_eq!(OrgFailure::read(answer["status"].as_u64().unwrap() as u16, &answer["body"].to_string()).sentence(), said, "{name}");
    }
}

#[test]
fn how_much_somebody_can_say_about_themselves_is_the_organizations_to_say() {
    let card = json!({"org_id": "org_alpha", "capabilities": ["member_profiles"], "limits": {"bio_chars": 2000}});
    let abilities = |card: &Value| parse_peer_card(card.as_object().unwrap()).abilities();
    assert_eq!(abilities(&card).bio_limit(), 2000);
    assert_eq!(abilities(&json!({"org_id": "org_alpha", "capabilities": ["member_profiles"]})).bio_limit(), 280, "where it says nothing");
    assert!(check_bio(&"b".repeat(2000), 2000).is_ok());
    assert!(check_bio(&"b".repeat(281), 280).unwrap_err().contains("280"));
    assert!(check_bio(&"b".repeat(2001), 2000).unwrap_err().contains("2000"));
}

//! Member profiles, devices and direct messages against the examples the
//! organization's server checks itself with (`fixtures/org/people-v1`).

use std::time::Duration;

use clarp_core::chat_key::UserId;
use clarp_core::json::Object;
use clarp_core::org_client::{
    AgentSeat, DirectChange, DirectFrom, DirectPost, DirectSetting, MemberChange, OrgApiBuilder, OrgApiRequest, OrgEvent,
    OrgCreateRoom, OrgFailure, OrgRoomStreamEvent, OwnChange, ProfileChange, RoomId, SeatHistory, SeatState, Transcribe, check_bio, check_name, format_api_error,
    parse_device, parse_devices, parse_direct_chat, parse_direct_chats, parse_direct_message, parse_direct_page,
    parse_direct_search, parse_direct_settings, parse_member, parse_members, parse_org_event, parse_peer_card,
    parse_profile, parse_read_mark, parse_room_stream_event, parse_rooms_list, parse_seat, parse_seats,
};
use clarp_core::sse::SseMessage;
use clarp_core::ui_text::is_sentence;
use serde_json::{Value, json};
use url::Url;

const BASE: &str = "https://alpha.example.test";
const TOKEN: &str = "pod_at_example";
/// The first moment of 2026: every time in the examples.
const THEN: i64 = 1_767_225_600_000;

fn directory(of: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/org").join(of)
}

fn example(name: &str) -> Value {
    let path = directory("people-v1").join(format!("{name}.json"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap()
}

/// What the server answers in an example.
fn answer(name: &str) -> Object {
    example(name)["response"]["body"].as_object().unwrap().clone()
}

fn api() -> OrgApiBuilder {
    OrgApiBuilder::new(BASE, TOKEN)
}

fn user(id: &str) -> UserId {
    UserId::new(id).unwrap()
}

fn room() -> RoomId {
    RoomId::new("room_alice_bob").unwrap()
}

/// Path and query, read the way a server reads them.
fn address(url: &str) -> (String, Vec<(String, String)>) {
    let url = Url::parse(url).unwrap();
    assert!(url.as_str().starts_with(BASE), "{url}");
    (url.path().to_owned(), url.query_pairs().into_owned().collect())
}

#[track_caller]
fn same(name: &str, request: &OrgApiRequest) {
    let example = example(name);
    let wanted = &example["request"];
    assert_eq!(request.method, wanted["method"], "{name}: method");
    let path = format!("{BASE}{}", wanted["path"].as_str().unwrap());
    assert_eq!(address(&request.url), address(&path), "{name}: address");
    assert_eq!(request.body.as_ref(), wanted.get("body"), "{name}: body");
    let (access, others): (Vec<_>, Vec<_>) = request.headers.iter().partition(|(header, _)| header == "Authorization");
    let signed = example["as"] != "nobody";
    assert_eq!(access.len(), usize::from(signed), "{name}: access");
    assert!(access.iter().all(|(_, value)| *value == format!("Bearer {TOKEN}")), "{name}: access");
    let others: Object = others.into_iter().map(|(header, value)| (header.clone(), json!(value))).collect();
    assert_eq!(others, wanted.get("headers").and_then(Value::as_object).cloned().unwrap_or_default(), "{name}: headers");
}

// ---- requests

#[test]
fn every_request_is_one_the_server_knows() {
    let api = api();
    let nobody = OrgApiBuilder::new(BASE, "");
    let (alice, bob) = (user("usr_alice"), user("usr_bob"));
    let change = |name: Option<&str>, bio: Option<&str>| ProfileChange {
        name: name.map(str::to_owned),
        bio: bio.map(str::to_owned),
    };

    // A device says what it is every time it gets access.
    same("auth-join", &nobody.join_invite("code_alice", "alice phone", None, None));
    same("auth-refresh", &nobody.refresh("pod_rt_alice_phone"));

    same("me", &api.me());
    same("me-patch", &api.change_profile(&change(Some("alice"), Some("Release planning")), 1));
    same("me-patch-stale", &api.change_profile(&change(None, Some("Out of date")), 1));
    same("me-avatar-put", &api.upload_picture("image/png"));
    same_file("me-avatar-put", "avatar.png");
    same("me-avatar-delete", &api.remove_picture());

    same("members-page", &api.members("", None, 1));
    same("members-next-page", &api.members("", Some("after_alice"), 2));
    let asked = api.members("ALI", None, 0);
    same("members-search", &asked);
    same("member", &api.member(&alice));
    same("member-avatar", &api.member_picture(&alice, "3f9a1c20"));

    same("me-devices", &api.my_devices());
    same("me-device-approve", &api.approve_device("dev_alice_desktop"));
    same("me-start-fresh", &api.start_fresh());
    same("me-device-sign-out", &api.sign_out_device("dev_alice_phone", false));
    same("me-device-stolen", &api.sign_out_device("dev_alice_phone", true));
    same("me-device-sign-out-host", &api.sign_out_device("dev_alice_computer", false));

    same("dms-list", &api.direct_chats());
    same("dms-open", &api.open_direct(&bob));
    same("history-tail", &api.direct_history(&room(), DirectFrom::Newest, 1));
    same("history-before", &api.direct_history(&room(), DirectFrom::Before(2), 50));
    same("history-after", &api.direct_history(&room(), DirectFrom::After(1), 50));
    let written = |body, client_id| DirectPost { body, agents: &[], artifacts: &[], client_id, written_by: None };
    same("message-post", &api.post_direct(&room(), &written("Shall we ship on Friday?", "example-1")));
    let notes = ["art_notes".to_owned()];
    same("message-with-file", &api.post_direct(&room(), &DirectPost { artifacts: &notes, ..written("Here are the release notes", "example-2") }));
    same("read", &api.mark_read(&room(), 1));
    let all = [
        DirectSetting::MutedUntil(Some(1_767_229_200_000)),
        DirectSetting::Notify(false),
        DirectSetting::Ring(false),
        DirectSetting::Transcribe(Transcribe::Always),
    ];
    same("settings", &api.direct_settings(&room(), &all));
    same("dms-search", &api.search_direct("FRIDAY", None, None, 0));

    same("agents", &api.seats(&room()));
    same("agent-invite", &api.invite_agent(&room(), "hst_alice", "agent-alice-2", SeatHistory::All));
    same("agent-answer", &api.answer_seat(&room(), "seat_asked", Some(SeatHistory::New)));
    same("agent-answer-again", &api.answer_seat(&room(), "seat_asked", None));
    same("agent-remove", &api.remove_seat(&room(), "seat_all"));

    same("media-upload", &api.upload_direct_file(&room(), "text/plain"));
    same_file("media-upload", "release-notes.txt");
    let publish = |media: &str| {
        let mut asked = api.publish_direct_file(&room(), "Release notes", media);
        let name = asked.body.as_mut().unwrap().as_object_mut().unwrap().remove("client_artifact_id").unwrap();
        (asked, name.as_str().unwrap().to_owned())
    };
    let (asked, name) = publish("med_notes");
    same("artifact-create", &asked);
    assert!((1..=64).contains(&name.len()) && publish("med_notes").1 == name && publish("med_2").1 != name, "a file is in one artifact: {name}");
    let mut listed = api.direct_artifacts(&room(), "release", None);
    listed.url = listed.url.replace("&limit=200", "");
    same("artifacts-in-room", &listed);
}

/// The body of these is the file itself, which the client sends beside the
/// request.
#[track_caller]
fn same_file(name: &str, file: &str) {
    assert_eq!(example(name)["request"]["file"], file, "{name}");
    assert!(directory("people-v1").join(file).exists(), "{file}");
}

#[test]
fn a_search_goes_back_page_by_page_in_one_chat_or_all() {
    let asked = |request: OrgApiRequest| address(&request.url).1;
    let pair = |key: &str, value: &str| (key.to_owned(), value.to_owned());
    assert_eq!(
        asked(api().search_direct("a & b", Some(&room()), Some("before_9"), 20)),
        [pair("q", "a & b"), pair("room_id", "room_alice_bob"), pair("before", "before_9"), pair("limit", "20")],
    );
}

/// An agent answers only what is addressed to it.
#[test]
fn a_message_says_which_agents_it_is_for() {
    let named = ["agent-alice".to_owned(), "Dora Grey".to_owned()];
    let post = DirectPost { body: "@agent-alice and @Dora Grey, have a look", agents: &named, artifacts: &[], client_id: "example-3", written_by: None };
    assert_eq!(api().post_direct(&room(), &post).body.unwrap()["mentions"], json!(["@agent-alice", "@Dora Grey"]));

    let chat = |state: &str| {
        let mut chat = example("dms-list")["response"]["body"]["dms"][0].clone();
        let mut seat = example("agents")["response"]["body"]["agents"][0].clone();
        seat["state"] = json!(state);
        chat["agents"] = json!([seat]);
        parse_direct_chat(chat.as_object().unwrap()).unwrap()
    };
    assert_eq!(chat("active").agents().count(), 1);
    for over in ["requested", "declined", "removed", "retired"] {
        assert_eq!(chat(over).agents().count(), 0, "{over}: it does not read this chat");
    }
}

#[test]
fn an_older_server_gets_the_same_sign_in_with_one_more_field() {
    let bootstrap = api().bootstrap("code", "alice", "alice@example.test", "alice desktop", None);
    assert_eq!(bootstrap.body.unwrap()["device_kind"], "app");
    let callback = api().oidc_callback("state", "code", "verifier");
    assert_eq!(callback.body.unwrap()["device_kind"], "app");
}

#[test]
fn what_a_server_calls_a_person_or_a_picture_stays_inside_the_path() {
    // An ID with a slash, and a picture's address on another server.
    let odd = user("../admin?x=1#y");
    assert_eq!(address(&api().member(&odd).url).0, "/v1/members/..%2Fadmin%3Fx%3D1%23y");
    let mut hostile = answer("member");
    for link in ["@mallory.example.test/x?v=1", "//mallory.example.test/x?v=1", "https://mallory.example.test/x?v=1"] {
        hostile.insert("avatar_url".into(), json!(link));
        let member = parse_member(&hostile).unwrap();
        let request = api().member_picture(&member.user, member.picture.as_deref().unwrap());
        assert_eq!(address(&request.url).0, "/v1/members/usr_alice/avatar", "{link}");
    }
}

// ---- answers

#[test]
fn a_profile_is_read_as_the_member_sees_it() {
    let mine = parse_profile(&answer("me")).unwrap();
    assert_eq!(mine.email, "alice@example.test");
    assert_eq!(mine.member.user, user("usr_alice"));
    assert_eq!(mine.member.name, "alice");
    assert_eq!(mine.member.bio, "Release planning");
    assert_eq!(mine.member.role, "member");
    assert_eq!(mine.member.groups, ["engineering"]);
    assert_eq!(mine.member.picture.as_deref(), Some("3f9a1c20"));
    assert_eq!(mine.member.revision, 3);
    assert!(mine.member.active && mine.member.person);

    let new = parse_profile(&answer("me-new")).unwrap();
    assert_eq!((new.member.picture, new.member.bio.as_str(), new.member.revision), (None, "", 1));
    let changed = parse_profile(&answer("me-patch")).unwrap();
    assert_eq!(changed.member.revision, 2);
    // Somebody else's says the same about them, and not their address.
    assert_eq!(parse_member(&answer("member")).unwrap(), mine.member);
}

#[test]
fn an_older_server_has_profiles_without_a_bio_or_a_picture() {
    let old = json!({"id": "usr_alice", "email": "alice@example.test", "display_name": "alice", "role": "member", "active": true, "groups": []});
    let mine = parse_profile(old.as_object().unwrap()).unwrap();
    assert_eq!(mine.member.user, user("usr_alice"));
    assert!(mine.member.active);
    assert_eq!((mine.member.revision, mine.member.picture), (0, None));
    assert!(parse_profile(&Object::new()).is_none(), "nobody");
}

#[test]
fn the_directory_comes_page_by_page() {
    let first = parse_members(&answer("members-page"));
    assert_eq!(first.next.as_deref(), Some("after_alice"));
    let last = parse_members(&answer("members-next-page"));
    assert_eq!(last.next, None);
    let names: Vec<_> = first.members.iter().chain(&last.members).map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["alice", "bob", "carol"]);
    assert_eq!(last.members[1].role, "org_owner");
}

#[test]
fn devices_say_which_may_read_direct_messages() {
    let devices = parse_devices(&answer("me-devices"));
    let said: Vec<_> = devices.iter().map(|d| (d.name.as_str(), d.current, d.approved, d.private_from_ms)).collect();
    assert_eq!(said, [("alice phone", true, true, Some(0)), ("alice desktop", false, false, None)]);
    assert!(devices[1].waits() && !devices[0].waits());
    let approved = parse_device(&answer("me-device-approve")).unwrap();
    assert_eq!((approved.id.as_str(), approved.approved, approved.waits()), ("dev_alice_desktop", true, false));
    assert_eq!(parse_device(&answer("me-start-fresh")).unwrap().private_from_ms, Some(THEN));
}

/// Signing a phone out is no reason for a computer to go, where the
/// organization can tell that from a phone that was stolen.
#[test]
fn an_organization_says_whether_it_spares_the_computers() {
    let mut card = answer("peer-card");
    assert!(parse_peer_card(&card).abilities().spares_computers);
    card.insert("capabilities".into(), json!(["member_profiles", "direct_messages"]));
    assert!(!parse_peer_card(&card).abilities().spares_computers, "an older one signs them out with the device");
}

/// What an agent asks for is signed only there. Elsewhere it would count as
/// the member's own word.
#[test]
fn an_organization_says_whether_it_hears_of_agents() {
    let mut card = answer("peer-card");
    for (capabilities, hears) in [(json!(["direct_messages", "acts_by_agent"]), true), (json!(["direct_messages"]), false)] {
        card.insert("capabilities".into(), capabilities);
        assert_eq!(parse_peer_card(&card).abilities().hears_agents, hears);
    }
}

#[test]
fn a_direct_chat_has_the_person_the_last_message_and_what_is_unread() {
    let chats = parse_direct_chats(&answer("dms-list"));
    let [chat] = &chats[..] else { panic!("{chats:?}") };
    assert_eq!(chat.room, room());
    assert_eq!((&chat.peer.user, chat.peer.name.as_str(), chat.peer.active), (&user("usr_alice"), "alice", true));
    assert_eq!(chat.peer.picture, None);
    let last = chat.last.as_ref().unwrap();
    assert_eq!((last.seq, last.preview.as_str(), last.ts_ms), (1, "Shall we ship on Friday?", THEN));
    assert_eq!((&last.from, last.agent.as_deref()), (&user("usr_alice"), None));
    assert_eq!((chat.last_read_seq, chat.unread), (0, 1));
    assert!(chat.writable && !chat.stopped);
    assert_eq!(chat.last_activity_ms, THEN);
    assert_eq!(chat.settings.muted_until, None);
    assert!(chat.settings.notify && chat.settings.ring);
    assert_eq!(chat.settings.transcribe, Transcribe::Default, "what they chose for all their chats counts");
    assert_eq!(chat.new_device_ms, None);
    assert!(!chat.settings.muted(THEN));

    let changed = parse_direct_chats(&answer("dms-list-new-device")).remove(0);
    assert_eq!(changed.new_device_ms, Some(THEN), "bob is told of alice's new device");
    assert!(!changed.settings.notify && !changed.settings.ring);
    assert_eq!(changed.settings.transcribe, Transcribe::Always);
    assert!(changed.settings.muted(1_767_229_199_999) && !changed.settings.muted(1_767_229_200_000));
    assert_eq!(changed.last.unwrap().agent.as_deref(), Some("agent-alice"));

    let left = parse_direct_chats(&answer("dms-list-peer-left")).remove(0);
    assert!(!left.writable && !left.peer.active);
    assert_eq!(left.seats.len(), 1);

    let empty = parse_direct_chat(&answer("dms-open")).unwrap();
    assert_eq!((empty.last, empty.unread), (None, 0));
}

#[test]
fn history_is_oldest_first_and_says_whether_there_is_more() {
    let newest = parse_direct_page(&answer("history-tail"));
    assert!(newest.more);
    let [message] = &newest.messages[..] else { panic!("{newest:?}") };
    assert_eq!((message.id.as_str(), message.seq, message.ts_ms), ("msg_2", 2, THEN));
    assert_eq!((&message.from, message.from_name.as_str()), (&user("usr_alice"), "alice"));
    assert_eq!(message.body, "Here are the release notes");
    assert_eq!(message.artifacts, ["art_notes"]);
    assert_eq!((message.agent.as_deref(), message.reply_to.as_deref()), (None, None));
    assert!(!parse_direct_page(&answer("history-before")).more);

    let posted = parse_direct_message(&answer("message-post")).unwrap();
    assert_eq!(posted, parse_direct_message(&answer("message-post-retry")).unwrap(), "sent twice, one message");
    let agent = parse_direct_message(&answer("message-by-agent")).unwrap();
    assert_eq!((agent.agent.as_deref(), agent.from_name.as_str()), (Some("agent-alice"), "alice"));

    let found = parse_direct_search(&answer("dms-search"));
    assert_eq!((found.messages[0].id.as_str(), found.next), ("msg_1", None));
}

#[test]
fn agents_in_a_chat_have_an_owner_and_a_start() {
    let seats = parse_seats(&answer("agents"));
    assert_eq!(seats.len(), 2);
    let AgentSeat { id, owner, owner_name, host_id, host_managed, agent, history, state, since_ms, unread } = &seats[0];
    assert_eq!((id.as_str(), owner, owner_name.as_str()), ("seat_asked", &user("usr_alice"), "alice"));
    assert_eq!((host_id.as_str(), *host_managed, agent.as_str()), ("hst_alice", false, "agent-alice"));
    assert_eq!((*history, *state), (SeatHistory::New, SeatState::Active));
    assert_eq!((*since_ms, *unread), (THEN, 2), "since when it is there, and the last message it does not see");
    assert_eq!((seats[1].history, seats[1].unread), (SeatHistory::All, 0));
    assert_eq!(SeatHistory::default(), SeatHistory::All, "whoever invites has to choose less");
    assert_eq!(parse_seat(&answer("agent-remove")).unwrap().state, SeatState::Removed);
    // It may have asked long before somebody let it in.
    let mut seat = answer("agents")["agents"][0].as_object().unwrap().clone();
    seat.insert("joined_at".into(), json!(THEN + 90_000));
    assert_eq!(parse_seat(&seat).unwrap().since_ms, THEN + 90_000);
    seat.insert("joined_at".into(), Value::Null);
    assert_eq!(parse_seat(&seat).unwrap().since_ms, THEN, "it still asks, or came before that was written down");
}

/// Both can read later that it was there, and until when.
#[test]
fn an_agent_that_left_is_still_told_of() {
    let chat = parse_direct_chats(&answer("dms-list-agent-left")).remove(0);
    let [left] = &chat.left[..] else { panic!("{chat:?}") };
    assert_eq!((left.id.as_str(), &left.owner, left.agent.as_str()), ("seat_all", &user("usr_alice"), "agent-alice-2"));
    assert_eq!((left.history, left.joined_ms, left.left_ms), (SeatHistory::All, Some(THEN), THEN));
    assert_eq!(chat.agents().map(|seat| seat.id.as_str()).collect::<Vec<_>>(), ["seat_asked"], "it reads nothing any more");
    assert!(!format!("{left:?}").contains("agent-alice"), "this ends up in messages: {left:?}");

    let mut odd = answer("dms-open");
    odd.insert("notices".into(), json!([{"type": "agent_left", "ts_ms": 1}, {"type": "agent_left", "seat_id": "seat_9", "user_id": "usr_bob", "agent_name": "agent-bob", "ts_ms": 2}]));
    let [left] = &parse_direct_chat(&odd).unwrap().left[..] else { panic!() };
    assert_eq!((left.id.as_str(), left.joined_ms, left.left_ms), ("seat_9", None, 2), "one that nobody can name is passed over");
}

/// Less than everything is somebody's choice, and is said where it was made.
#[test]
fn an_agent_reads_everything_where_nothing_else_is_said() {
    let asks = parse_seat(&answer("agent-request")).unwrap();
    assert_eq!((asks.state, asks.history), (SeatState::Requested, SeatHistory::New), "it says what it asks for");
    let rows = answer("agents");
    let mut seat = rows["agents"][0].as_object().unwrap().clone();
    assert_eq!(parse_seat(&seat).unwrap().history, SeatHistory::New);
    seat.insert("history".into(), json!("a word from a later server"));
    assert_eq!(parse_seat(&seat).unwrap().history, SeatHistory::All, "nobody is told that it reads less than it may");
    seat.remove("history");
    assert_eq!(parse_seat(&seat).unwrap().history, SeatHistory::All);
}

#[test]
fn marks_and_settings_come_back_as_they_count_now() {
    assert_eq!(parse_read_mark(&answer("read")), Some((1, 0)));
    let settings = parse_direct_settings(&answer("settings")).unwrap();
    assert_eq!(settings.muted_until, Some(1_767_229_200_000));
    // As they are shown before the server has answered.
    let chosen = settings.with(&[DirectSetting::MutedUntil(None), DirectSetting::Ring(!settings.ring), DirectSetting::Transcribe(Transcribe::Never)]);
    assert_eq!((chosen.muted_until, chosen.ring, chosen.notify, chosen.transcribe), (None, !settings.ring, settings.notify, Transcribe::Never));
}

#[test]
fn a_field_a_state_or_a_word_from_a_later_server_is_passed_over() {
    let mut chat = answer("dms-open");
    chat.insert("reactions".into(), json!([1]));
    chat.insert("notices".into(), json!([{"type": "moon"}, 7]));
    chat.insert("settings".into(), json!({"notify": "whisper", "calls": "hum", "transcribe": "later"}));
    chat.insert("agents".into(), json!([{"seat_id": "s", "agent_name": "agent-alice", "owner_user_id": "usr_alice", "state": "sleeping"}, "?"]));
    let chat = parse_direct_chat(&chat).unwrap();
    assert!(chat.settings.notify, "a word it does not know hides no message");
    assert!(chat.settings.ring);
    assert_eq!(chat.settings.transcribe, Transcribe::Ask, "and is no consent");
    assert_eq!(chat.seats[0].state, SeatState::Unknown);
    assert!(parse_direct_chat(&Object::new()).is_none());
    let nobody = json!({"dms": [{"room_id": "room_x"}, 3, {"peer": {"user_id": "usr_bob"}}]});
    assert!(parse_direct_chats(nobody.as_object().unwrap()).is_empty(), "a chat has a room and a person");
}

#[test]
fn direct_messages_are_no_organization_rooms() {
    let rooms = json!({"rooms": [
        {"room_id": "room_plans", "name": "plans", "kind": "group"},
        {"room_id": "room_alice_bob", "name": "", "kind": "dm"},
    ]});
    let listed = parse_rooms_list(rooms.as_object().unwrap());
    assert_eq!(listed.iter().map(|r| r.room_id.as_str()).collect::<Vec<_>>(), ["room_plans"]);
}

/// How often agents answer each other before a person has to say something is
/// for the organization to know, as long as nobody chooses it for a room.
#[test]
fn a_new_room_names_no_number_that_nobody_chose() {
    let room = OrgCreateRoom { name: "Lakes".into(), kind: "group".into(), ..Default::default() };
    let sent = api().create_room(&room).body;
    assert_eq!(sent, Some(json!({"name": "Lakes", "kind": "group", "member_user_ids": [], "guest_user_ids": []})));
}

#[test]
fn a_server_says_what_it_can_do() {
    let card = parse_peer_card(&answer("peer-card"));
    let can = card.abilities();
    assert!(can.profiles && can.direct_messages && can.artifact_refs);
    assert!(!can.calls && !can.transcripts);
    assert_eq!(can.media_bytes, Some(1 << 30));
    let other = json!({"capabilities": ["calls", "call_transcripts"]});
    let can = parse_peer_card(other.as_object().unwrap()).abilities();
    assert!(can.calls && can.transcripts && !can.artifact_refs && !can.direct_messages);
    assert_eq!(can.media_bytes, None);
}

// ---- refusals

#[test]
fn every_refusal_is_a_sentence_without_its_code() {
    let mut seen = 0;
    for entry in std::fs::read_dir(directory("people-v1")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|kind| kind != "json") {
            continue;
        }
        let name = path.file_stem().unwrap().to_str().unwrap().to_owned();
        let response = example(&name)["response"].clone();
        let status = response["status"].as_u64().unwrap_or(0) as u16;
        if status < 400 {
            continue;
        }
        seen += 1;
        let failure = OrgFailure::read(status, &response["body"].to_string());
        let code = response["body"]["error"].as_str().unwrap();
        assert!(failure.is(code), "{name}");
        let said = failure.sentence();
        assert!(is_sentence(&said), "{name}: {said}");
        assert!(!said.contains(code) && !said.contains(&status.to_string()), "{name}: {said}");
        assert!(!failure.passes(), "{name}: the same request is refused again");
    }
    assert!(seen > 20, "{seen}");
}

/// The pages of an organization and a chat say the same of it: it is no
/// matter of the role. What the organization writes is for the agent.
#[test]
fn an_agent_that_was_refused_is_told_from_a_role_that_allows_less() {
    for (code, ask_owner, sentence) in [
        ("agents_may_not", json!(true), "Your agent has to ask you first."),
        ("agents_may_not", json!(false), "You don’t let your agents do this."),
        // One from before says nothing of it.
        ("agents_may_not", json!(null), "You don’t let your agents do this."),
        ("host_may_not", json!(true), "The agents on this computer don’t act for you."),
    ] {
        let body = json!({"error": code, "message": "Its owner has to ask for this, or say yes to it.", "ask_owner": ask_owner}).to_string();
        let refused = OrgFailure::read(403, &body);
        assert_eq!((format_api_error(403, &body), refused.sentence()), (sentence.to_owned(), sentence.to_owned()));
        assert!(refused.refuses_agents(), "{code}");
    }
    let role = r#"{"error": "forbidden"}"#;
    assert_eq!(format_api_error(403, role), "Your role in the organization does not allow this.");
    assert!(!OrgFailure::read(403, role).refuses_agents() && !OrgFailure::SignedOut.refuses_agents());
}

#[test]
fn what_may_go_through_later_is_told_from_what_never_will() {
    assert!(OrgFailure::Unreachable.passes());
    for status in [408, 429, 500, 503] {
        assert!(OrgFailure::read(status, "").passes(), "{status}");
    }
    // Somebody has to make room first, so nobody waits for that without being told.
    let full = OrgFailure::read(507, r#"{"error":"disk_low","message":"the disk of the server is nearly full, and nothing was stored"}"#);
    assert!(!full.passes() && is_sentence(&full.sentence()));
    assert_eq!(full.sentence(), "Your organization’s storage is full. One of its administrators has to make room.");
    assert_eq!(OrgFailure::read(401, ""), OrgFailure::SignedOut);
    assert!(!OrgFailure::SignedOut.passes());
    // Signing in again would not help.
    for status in [401, 403] {
        let removed = OrgFailure::read(status, r#"{"error":"user_inactive","message":"user is inactive"}"#);
        assert!(removed.removes_member() && !removed.passes(), "{status}");
        assert_eq!(removed.sentence(), "You don’t belong to this organization any more.");
    }
    assert!(!OrgFailure::SignedOut.removes_member() && !OrgFailure::Unreachable.removes_member());
    let closed = |name: &str| {
        let response = &example(name)["response"];
        OrgFailure::read(response["status"].as_u64().unwrap() as u16, &response["body"].to_string()).closes_chat()
    };
    assert!(closed("room-forbidden") && closed("room-not-found"));
    assert!(!closed("message-peer-inactive"), "it can still be read");
    assert!(!closed("device-not-approved") && !closed("message-artifact-not-readable"));
    assert!(!OrgFailure::Unreachable.closes_chat());
}

#[test]
fn a_refusal_in_a_message_names_nobody() {
    let shown = format!("{:?}", OrgFailure::read(409, &example("message-peer-inactive")["response"]["body"].to_string()));
    assert!(shown.contains("peer_inactive") && !shown.contains("bob"), "{shown}");
    let shown = format!("{:?}", parse_direct_chats(&answer("dms-list")));
    for private in ["alice", "Friday", "room_alice_bob"] {
        assert!(!shown.contains(private), "{private}: {shown}");
    }
    let shown = format!("{:?}{:?}", parse_direct_page(&answer("history-tail")), parse_member(&answer("member")));
    for private in ["alice", "release notes", "Release planning"] {
        assert!(!shown.contains(private), "{private}: {shown}");
    }
}

#[test]
fn names_and_bios_follow_the_servers_rule() {
    assert_eq!(check_name("  alice "), Ok("alice".into()));
    assert_eq!(check_name(&"å".repeat(80)), Ok("å".repeat(80)));
    let family = "\u{1f469}\u{200d}\u{1f467}";
    assert_eq!(check_name(family), Ok(family.into()), "the joiner of an emoji is part of what is seen");
    for bad in ["", "   ", &"a".repeat(81), "alice\u{202e}", "al\u{200b}ice", "al\nice", "al\u{7}ice", "\u{feff}alice", "a\u{e0041}"] {
        assert!(is_sentence(&check_name(bad).unwrap_err()), "{bad:?}");
    }
    assert_eq!(check_bio("Release planning\n\tand tests", 280), Ok("Release planning\n\tand tests".into()));
    assert_eq!(check_bio("", 280), Ok(String::new()), "a bio can be taken away");
    assert_eq!(check_bio(&"b".repeat(280), 280), Ok("b".repeat(280)));
    for bad in [&"b".repeat(281), "x\u{202e}", "x\u{2066}", "x\u{200b}", "x\u{0}"] {
        assert!(is_sentence(&check_bio(bad, 280).unwrap_err()), "{bad:?}");
    }
}

// ---- events

fn event(name: &str) -> Option<OrgEvent> {
    let example = example(name);
    let message = SseMessage {
        event: example["event"].as_str().unwrap().into(),
        data: example["data"].as_object().unwrap().clone(),
        ..SseMessage::default()
    };
    assert_eq!(parse_org_event(&message, "org_beta"), None, "{name}: another organization");
    parse_org_event(&message, "org_alpha")
}

#[test]
fn members_and_chats_say_what_changed() {
    for (name, wanted, revision) in [
        ("event-member-updated-profile", MemberChange::Profile, 2),
        ("event-member-updated-role", MemberChange::Role, 1),
        ("event-member-updated-joined", MemberChange::Joined, 1),
        ("event-member-updated-left", MemberChange::Left, 1),
    ] {
        let Some(OrgEvent::Member(change)) = event(name) else { panic!("{name}") };
        assert_eq!((change.change, change.revision), (wanted, revision), "{name}");
    }
    for (name, wanted) in [
        ("event-dm-updated-read", DirectChange::Read),
        ("event-dm-updated-settings", DirectChange::Settings),
        ("event-dm-updated-agents", DirectChange::Agents),
        ("event-dm-updated-closed", DirectChange::Closed),
        ("event-dm-updated-device", DirectChange::Device),
    ] {
        let Some(OrgEvent::Direct(change)) = event(name) else { panic!("{name}") };
        assert_eq!((change.room, change.change), (room(), wanted), "{name}");
    }
    for (name, wanted) in [("event-me-updated-settings", OwnChange::Settings), ("event-me-updated-devices", OwnChange::Devices), ("event-me-updated-hosts", OwnChange::Hosts)] {
        assert_eq!(event(name), Some(OrgEvent::Own(wanted)), "{name}");
    }
    let Some(OrgEvent::Room(notice)) = event("event-room-notice") else { panic!() };
    assert_eq!((notice.room_id.as_str(), notice.notice.as_str(), notice.seq), ("room_alice_bob", "message", 1));
}

/// An open room hears it in its own stream, which an app opens with the
/// events that it knows.
#[test]
fn a_room_says_whether_its_agents_may_go_on() {
    for (name, stopped) in [("event-room-stopped", true), ("event-room-resumed", false)] {
        let example = example(name);
        let stream = format!("{BASE}{}", example["stream"].as_str().unwrap());
        assert_eq!(address(&api().room_events("room_alice_bob", 0).url), address(&stream), "{name}");
        let message = SseMessage {
            event: example["event"].as_str().unwrap().into(),
            data: example["data"].as_object().unwrap().clone(),
            ..SseMessage::default()
        };
        let wanted = OrgRoomStreamEvent::RoomStopped { room_id: "room_alice_bob".into(), stopped, stopped_by: "usr_bob".into(), ts_ms: THEN };
        assert_eq!(parse_room_stream_event(&message), Some(wanted), "{name}");
    }
}

fn told(event: &str, data: Value) -> Option<OrgEvent> {
    let message = SseMessage { event: event.into(), data: data.as_object().unwrap().clone(), ..SseMessage::default() };
    parse_org_event(&message, "org_alpha")
}

/// Its computer says it again and again while it goes on. By which clock, is
/// for nobody here to know, so what counts is how long that is.
#[test]
fn an_agent_at_work_says_so_for_a_while() {
    let Some(OrgEvent::AtWork(work)) = event("event-agent-working") else { panic!() };
    assert_eq!((work.room, work.seat.as_str(), work.lasts), (room(), "seat_asked", Some(Duration::from_secs(30))));

    let lasts = |more: Value| {
        let mut data = json!({"org_id": "org_alpha", "room_id": "room_alice_bob", "seat_id": "seat_asked", "working": true, "ts_ms": THEN});
        data.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        let Some(OrgEvent::AtWork(work)) = told("agent_working", data) else { panic!("{more}") };
        work.lasts.map(|lasts| lasts.as_secs())
    };
    assert_eq!(lasts(json!({"working": false, "until_ms": null})), None, "it has ended");
    assert_eq!(lasts(json!({"working": false, "until_ms": THEN + 30_000})), None);
    assert_eq!(lasts(json!({"until_ms": THEN + 45_000})), Some(45));
    assert_eq!(lasts(json!({"until_ms": null})), Some(30), "nobody says until when");
    // A computer whose clock is wrong. It is heard again within 15 seconds.
    assert_eq!(lasts(json!({"until_ms": THEN - 3_600_000})), Some(20));
    assert_eq!(lasts(json!({"until_ms": THEN + 3_600_000})), Some(120));
    assert_eq!(lasts(json!({"until_ms": i64::MIN})), Some(20));
    assert_eq!(told("agent_working", json!({"org_id": "org_alpha", "room_id": "room_alice_bob", "working": true})), None, "nobody");
    assert_eq!(told("agent_working", json!({"org_id": "org_alpha", "seat_id": "seat_asked", "working": true})), None, "nowhere");
}

#[test]
fn a_change_without_a_word_for_it_still_says_that_something_changed() {
    let member = told("member_updated", json!({"org_id": "org_alpha", "user_id": "usr_bob", "change": "moved"}));
    assert!(matches!(member, Some(OrgEvent::Member(change)) if change.change == MemberChange::Other));
    let chat = told("dm_updated", json!({"org_id": "org_alpha", "room_id": "room_alice_bob", "change": "painted"}));
    assert!(matches!(chat, Some(OrgEvent::Direct(change)) if change.change == DirectChange::Other));
    assert_eq!(told("me_updated", json!({"org_id": "org_alpha", "change": "moods"})), Some(OrgEvent::Own(OwnChange::Other)));
    assert_eq!(told("member_updated", json!({"org_id": "org_alpha"})), None, "nobody");
    assert_eq!(told("dm_updated", json!({"org_id": "org_alpha"})), None, "no chat");
}

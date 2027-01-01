//! What a teammate's profile and the menu of their chat say and offer.

use clarp_core::chat_key::{Session, UserId};
use clarp_core::org_client::{
    ActingHost, AgentSeat, DirectChat, DirectPeer, DirectSettings, EveryAgent, MUTED_FOR_GOOD, OwnSetting, OwnSettings, RoomId, SeatHistory, SeatState,
};
use clarp_presenter::mentions::{TriggerKind, compute_open, seated};
use clarp_presenter::people::{Offer, Seat, device_note, invitation, mute_choices, mute_label, muted_until, offers, readers, seats, stop_label};

const HOUR: i64 = 3_600_000;
const NOW: i64 = 1_798_700_000_000;

fn user(name: &str) -> UserId {
    UserId::new(&format!("usr_{name}")).unwrap()
}

fn chat(seats: Vec<AgentSeat>) -> DirectChat {
    DirectChat {
        room: RoomId::new("room_alice_bob").unwrap(),
        peer: DirectPeer { user: user("bob"), name: "bob".into(), active: true, picture: None },
        last: None,
        last_read_seq: 0,
        unread: 0,
        writable: true,
        stopped: false,
        settings: DirectSettings::default(),
        seats,
        active_call: None,
        last_call: None,
        left: Vec::new(),
        agents_of: Vec::new(),
        copies: Vec::new(),
        new_device_ms: None,
        last_activity_ms: NOW,
    }
}

fn seat(id: &str, owner: &str, history: SeatHistory, state: SeatState) -> AgentSeat {
    AgentSeat {
        id: id.into(),
        owner: user(owner),
        owner_name: owner.into(),
        host_id: format!("hst_{owner}"),
        host_managed: false,
        agent: format!("agent-{owner}"),
        history,
        state,
        since_ms: NOW,
        unread: 0,
    }
}

fn labels(until: Option<i64>) -> Vec<(String, bool)> {
    mute_choices(until, NOW).into_iter().map(|choice| (choice.label, choice.current)).collect()
}

// ---- mute

#[test]
fn a_chat_that_is_not_muted_says_so() {
    let choices = labels(None);
    let words: Vec<_> = choices.iter().map(|(label, _)| label.as_str()).collect();
    assert_eq!(words, ["Off", "For an hour", "For 8 hours", "Until I turn it on"]);
    assert_eq!(choices.iter().position(|(_, current)| *current), Some(0));
    assert_eq!(mute_label(None, NOW), "Off");
}

/// A time that has passed is as good as none.
#[test]
fn a_mute_that_is_over_is_off() {
    assert_eq!(labels(Some(NOW - 1)), labels(None));
    assert_eq!(mute_label(Some(NOW), NOW), "Off");
}

#[test]
fn until_when_it_is_muted_is_the_current_choice() {
    let until = Some(NOW + HOUR);
    let choices = mute_choices(until, NOW);
    let current: Vec<_> = choices.iter().filter(|choice| choice.current).collect();
    assert_eq!(current.len(), 1);
    assert!(current[0].label.starts_with("Until "), "{}", current[0].label);
    assert_eq!(current[0].label, mute_label(until, NOW));
    assert_eq!(muted_until(current[0].value, NOW), None, "choosing what already holds changes nothing");
    assert_eq!(choices.len(), 5);
    assert_eq!(choices[0].value, "off", "turning it off is the first choice still");
}

#[test]
fn muted_for_good_is_no_time() {
    let choices = labels(Some(MUTED_FOR_GOOD));
    assert_eq!(choices.len(), 4);
    assert_eq!(choices.last(), Some(&("Until I turn it on".into(), true)));
    assert_eq!(mute_label(Some(MUTED_FOR_GOOD), NOW), "Until I turn it on");
}

#[test]
fn every_choice_says_what_it_does() {
    for (value, wanted) in [
        ("off", Some(None)),
        ("hour", Some(Some(NOW + HOUR))),
        ("hours", Some(Some(NOW + 8 * HOUR))),
        ("good", Some(Some(MUTED_FOR_GOOD))),
        ("", None),
        ("until", None),
        ("something", None),
    ] {
        assert_eq!(muted_until(value, NOW), wanted, "{value}");
    }
    let offered: Vec<_> = mute_choices(None, NOW).into_iter().map(|choice| choice.value).collect();
    assert_eq!(offered, ["off", "hour", "hours", "good"]);
}

// ---- agents

/// Either person takes any agent out. An agent is never named as a person.
#[test]
fn an_agent_in_the_chat_is_somebodys_agent() {
    let listed = seats(
        &chat(vec![
            seat("seat_1", "alice", SeatHistory::New, SeatState::Active),
            seat("seat_2", "bob", SeatHistory::All, SeatState::Active),
        ]),
        &user("alice"),
        "org-alpha",
    );
    assert_eq!(
        listed,
        [
            Seat { id: "seat_1".into(), name: "alice’s agent “agent-alice”".into(), note: "Reads new messages only.".into(), asks: false, asks_less: false, removable: true },
            Seat { id: "seat_2".into(), name: "bob’s agent “agent-bob”".into(), note: "Reads everything in this chat.".into(), asks: false, asks_less: false, removable: true },
        ]
    );
}

/// The other person learns nothing of a request, and cannot answer it.
#[test]
fn only_ones_own_agent_asks_for_a_yes() {
    let asking = |owner| seats(&chat(vec![seat("seat_1", owner, SeatHistory::All, SeatState::Requested)]), &user("alice"), "org-alpha");
    let own = asking("alice");
    assert_eq!((own.len(), own[0].asks, own[0].asks_less, own[0].removable), (1, true, false, false));
    assert_eq!(own[0].note, "Asks to join and read everything in this chat. “Allow everything” includes what bob wrote before.");
    let less = seats(&chat(vec![seat("seat_1", "alice", SeatHistory::New, SeatState::Requested)]), &user("alice"), "org-alpha");
    assert_eq!(less[0].note, "Asks to join and read new messages only. “Allow everything” includes what bob wrote before.", "it can be let into more than it asks for");
    assert!(less[0].asks_less, "and what it asks for is the first answer");
    assert!(asking("bob").is_empty());
}

#[test]
fn seats_that_are_over_are_not_listed() {
    for state in [SeatState::Declined, SeatState::Removed, SeatState::Unknown] {
        assert!(seats(&chat(vec![seat("seat_1", "alice", SeatHistory::New, state)]), &user("alice"), "org-alpha").is_empty(), "{state:?}");
    }
}

/// Whoever runs a computer can see what the agents on it read.
#[test]
fn an_agent_on_a_computer_of_the_organization_says_so() {
    let mut managed = seat("seat_1", "bob", SeatHistory::New, SeatState::Active);
    managed.host_managed = true;
    let listed = seats(&chat(vec![managed]), &user("alice"), "org-alpha");
    assert_eq!(listed[0].note, "Reads new messages only. org-alpha runs its computer and can see what it reads.");
}

/// The list that opens with "@": the agents that read this chat, and whose
/// they are. Nobody else can be asked here.
#[test]
fn a_message_can_name_the_agents_in_the_chat() {
    let with = chat(vec![
        seat("seat_1", "alice", SeatHistory::New, SeatState::Active),
        seat("seat_2", "bob", SeatHistory::All, SeatState::Active),
        seat("seat_3", "alice", SeatHistory::New, SeatState::Requested),
        seat("seat_4", "bob", SeatHistory::New, SeatState::Removed),
    ]);
    let typed = clarp_core::mention::active("ask @", 5);
    let open = compute_open(None, None, typed, None, &seated(&with), &[]).0.expect("a list");
    assert_eq!(open.kind, TriggerKind::Agent);
    let listed: Vec<_> = open.entries.iter().map(|row| (row.id.as_str(), row.name.as_str(), row.detail.as_str())).collect();
    assert_eq!(listed, [("seat_1", "agent-alice", "alice’s agent"), ("seat_2", "agent-bob", "bob’s agent")]);
    assert!(compute_open(None, None, clarp_core::mention::active("@", 1), None, &seated(&chat(Vec::new())), &[]).0.is_none());
}

/// Nobody stops a person: without an agent there is nothing to stop.
#[test]
fn stopping_is_offered_while_an_agent_is_there() {
    let mut with = chat(vec![seat("seat_1", "bob", SeatHistory::New, SeatState::Active)]);
    assert_eq!(stop_label(&with).as_deref(), Some("Stop agents here"));
    with.stopped = true;
    assert_eq!(stop_label(&with).as_deref(), Some("Let agents answer again"));
    for state in [SeatState::Requested, SeatState::Removed, SeatState::Declined] {
        assert_eq!(stop_label(&chat(vec![seat("seat_1", "alice", SeatHistory::New, state)])), None, "{state:?}");
    }
}

fn offer(session: &str, name: &str, computer: &str) -> Offer {
    Offer { agent: Session::new(session), name: name.into(), computer: computer.into(), host_id: format!("hst_{computer}"), managed_by: None }
}

#[test]
fn one_can_invite_the_agents_that_are_not_in_the_chat_yet() {
    let mut there = seat("seat_1", "alice", SeatHistory::New, SeatState::Active);
    (there.agent, there.host_id) = ("Rachel".into(), "hst_workstation".into());
    let mut gone = seat("seat_2", "alice", SeatHistory::New, SeatState::Removed);
    (gone.agent, gone.host_id) = ("Mike".into(), "hst_workstation".into());
    let chat = chat(vec![there, gone]);
    let labels = |own: Vec<Offer>| offers(own, &chat).into_iter().map(|(_, label)| label).collect::<Vec<_>>();
    let here = || vec![offer("rachel", "Rachel", "workstation"), offer("mike", "Mike", "workstation"), offer("ada", "ada", "workstation")];
    assert_eq!(labels(here()), ["ada", "Mike"]);
    // Another computer can have an agent of the same name.
    let laptop = offer("@laptop/rachel", "Rachel", "laptop");
    assert_eq!(labels(here().into_iter().chain([laptop]).collect()), ["ada on workstation", "Mike on workstation", "Rachel on laptop"]);
    assert_eq!(labels(Vec::new()), [""; 0]);
}

#[test]
fn an_invitation_says_what_the_agent_gets_to_read() {
    let new = invitation("agent-alice", "bob", "workstation", None, SeatHistory::New);
    assert_eq!(new, "agent-alice runs on workstation. It reads what you and bob write from now on.");
    let all = invitation("agent-alice", "bob", "workstation", None, SeatHistory::All);
    assert_eq!(all, "agent-alice runs on workstation. It reads everything in this chat: messages, files and call transcripts, also what bob wrote before.");
    let managed = invitation("agent-alice", "bob", "workstation", Some("org-alpha"), SeatHistory::New);
    assert!(managed.ends_with(" org-alpha runs that computer and can see what it reads."), "{managed}");
}

// ---- who reads along

#[test]
fn a_new_device_of_theirs_is_said() {
    let mut chat = chat(Vec::new());
    assert_eq!(device_note(&chat), None);
    chat.new_device_ms = Some(NOW);
    assert_eq!(device_note(&chat).as_deref(), Some("bob is using a new device that no earlier device confirmed."));
}

#[test]
fn it_says_who_can_read_the_chat() {
    let me = user("alice");
    // What the member wants of all their chats is not the word of this one yet.
    let own = Some(OwnSettings::default().with(OwnSetting::AgentsRead(true)));
    let readers = |chat: &DirectChat| readers(Some(chat), own, &[], &me, "bob");
    assert_eq!(readers(&chat(Vec::new())), "Only the two of you and agents you allow can read this in Pod. Your organization stores it. Administrators can see that you talk, not what you say.");
    let every = |who: &str| EveryAgent { owner: user(who), since_ms: NOW, managed: false };
    for (who, told) in [
        (vec!["alice"], "all your agents and those bob allows"),
        (vec!["bob"], "all of bob’s agents and those you allow"),
        (vec!["bob", "alice"], "all your agents and bob’s"),
    ] {
        let open = DirectChat { agents_of: who.into_iter().map(every).collect(), ..chat(Vec::new()) };
        assert!(readers(&open).contains(told), "{told}");
    }
    // They see what is said after all, where the organization runs a
    // computer that reads along.
    let managed = EveryAgent { managed: true, ..every("bob") };
    let seat = AgentSeat { host_managed: true, ..seat("seat_1", "bob", SeatHistory::All, SeatState::Active) };
    for open in [DirectChat { agents_of: vec![managed], ..chat(Vec::new()) }, chat(vec![seat.clone()])] {
        let said = readers(&open);
        assert!(said.ends_with("Administrators can see that you talk, and read what agents on the organization’s own computers read here."), "{said}");
    }
    let gone = chat(vec![AgentSeat { state: SeatState::Removed, ..seat }]);
    assert!(readers(&gone).ends_with("not what you say."));
}

/// What bob lets their agents do is known once the chat has begun.
#[test]
fn before_a_chat_has_begun_nothing_is_promised_for_the_other_one() {
    let own = |all: bool| Some(OwnSettings::default().with(OwnSetting::AgentsRead(all)));
    let host = |managed, for_owner| ActingHost { id: "hst_desk".into(), name: "desk".into(), managed, for_owner, let_in_by: None };
    let said = |own, hosts: &[ActingHost]| readers(None, own, hosts, &user("alice"), "bob");
    let either_way = "Your organization stores it. Administrators can see that you talk, and what you say only if a computer they run reads along.";
    let invited = format!("Only the two of you and agents you allow can read this in Pod. {either_way}");
    for own in [None, Some(OwnSettings::default()), own(false)] {
        assert_eq!(said(own, &[host(true, true)]), invited, "{own:?}");
    }
    let all = format!("Only the two of you, all your agents and those bob allows can read this in Pod. {either_way}");
    for hosts in [vec![], vec![host(false, true)], vec![host(true, false)]] {
        assert_eq!(said(own(true), &hosts), all, "{hosts:?}");
    }
    let overseen = said(own(true), &[host(false, true), host(true, true)]);
    assert!(overseen.ends_with("read what agents on the organization’s own computers read here."), "{overseen}");
}

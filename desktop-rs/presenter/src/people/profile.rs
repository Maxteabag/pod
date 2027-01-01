//! What a teammate's profile and the menu of their chat say and offer.

use clarp_core::chat_key::{Session, UserId};
use clarp_core::org_client::{ActingHost, DirectChat, MUTED_FOR_GOOD, OwnSettings, SeatHistory, SeatState};
use clarp_core::people::agents_name;
use clarp_core::tr;

use crate::triage::{self, Snooze};

// i18n-screen: Colleague's profile

const HOUR: i64 = 3_600_000;

/// One of the choices of a menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// What the menu answers with.
    pub value: &'static str,
    pub label: String,
    pub current: bool,
}

/// Until when somebody's messages are quiet, in words.
pub fn mute_label(until: Option<i64>, now_ms: i64) -> String {
    match until.filter(|until| *until > now_ms) {
        // i18n: chat menu and colleague's profile, value of the Mute row: their messages are not quiet (adjective)
        None => tr!("mute" => "Off"),
        // i18n: chat menu and colleague's profile, Mute choice: their messages stay quiet for good
        Some(MUTED_FOR_GOOD..) => tr!("Until I turn it on"),
        // i18n: chat menu, Snooze row value: snoozed until a time or event; {} is "14:05" or "next message"
        Some(until) => tr!("Until {}", triage::label(&Snooze { until, message: String::new() })),
    }
}

/// For how long somebody's messages can stay quiet. A time that was chosen
/// before is among them, since none of the others says it.
pub fn mute_choices(until: Option<i64>, now_ms: i64) -> Vec<Choice> {
    let until = until.filter(|until| *until > now_ms);
    let good = until.is_some_and(|until| until >= MUTED_FOR_GOOD);
    let mut choices = vec![
        Choice { value: "off", label: mute_label(None, now_ms), current: until.is_none() },
        // i18n: chat menu and row menu, Snooze choice: quiet for one hour
        Choice { value: "hour", label: tr!("For an hour"), current: false },
        // i18n: chat menu and colleague's profile, Mute choice: their messages stay quiet for eight hours
        Choice { value: "hours", label: tr!("For 8 hours"), current: false },
        Choice { value: "good", label: mute_label(Some(MUTED_FOR_GOOD), now_ms), current: good },
    ];
    if until.is_some() && !good {
        choices.insert(1, Choice { value: "until", label: mute_label(until, now_ms), current: true });
    }
    choices
}

/// Until when the chat is muted by the choice `value`. None for one that
/// changes nothing.
pub fn muted_until(value: &str, now_ms: i64) -> Option<Option<i64>> {
    Some(match value {
        "off" => None,
        "hour" => Some(now_ms + HOUR),
        "hours" => Some(now_ms + 8 * HOUR),
        "good" => Some(MUTED_FOR_GOOD),
        _ => return None,
    })
}

/// An agent in the chat, or one that asks to join.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Seat {
    pub id: String,
    pub name: String,
    pub note: String,
    /// It waits for this member's answer.
    pub asks: bool,
    /// It asks for no more than the new messages. Of the two answers that let
    /// it in, the one that it asks for comes first.
    pub asks_less: bool,
    /// This member can take it out.
    pub removable: bool,
}

/// The agents in the chat, for `me`. Either person takes any of them out, and
/// only its owner answers one that asks.
pub fn seats(chat: &DirectChat, me: &UserId, organization: &str) -> Vec<Seat> {
    let shown = chat.seats.iter().filter(|seat| match seat.state {
        SeatState::Active => true,
        SeatState::Requested => seat.owner == *me,
        _ => false,
    });
    shown.map(|seat| {
        let asks = seat.state == SeatState::Requested;
        let mut note = match seat.history {
            // i18n: colleague's profile, under one's own agent that wants to come into the chat and see only what is written after that
            SeatHistory::New if asks => tr!("Asks to join and read new messages only."),
            // i18n: colleague's profile, under one's own agent that wants to come into the chat and see everything in it, also from before
            SeatHistory::All if asks => tr!("Asks to join and read everything in this chat."),
            // i18n: colleague's profile, under an agent in the chat: it sees only what was written after it came
            SeatHistory::New => tr!("Reads new messages only."),
            // i18n: colleague's profile, under an agent in the chat: it sees everything, also from before it came
            SeatHistory::All => tr!("Reads everything in this chat."),
        };
        if asks {
            note.push(' ');
            // i18n: colleague's profile, under one's own agent that wants to come into the chat. The words in quotation marks are the button below it; {} is the colleague's name
            note.push_str(&tr!("“Allow everything” includes what {} wrote before.", chat.peer.name));
        }
        if seat.host_managed {
            note.push(' ');
            // i18n: colleague's profile, under an agent in the chat; {} is the organization's name. "Its" is the agent's
            note.push_str(&tr!("{} runs its computer and can see what it reads.", organization));
        }
        Seat { id: seat.id.clone(), name: agents_name(&seat.owner_name, &seat.agent), note, asks, asks_less: asks && seat.history == SeatHistory::New, removable: !asks }
    }).collect()
}

/// Stops the agents in the chat, or lets them go on. None without one:
/// nobody stops a person.
pub fn stop_label(chat: &DirectChat) -> Option<String> {
    chat.agents().next().map(|_| {
        if chat.stopped {
            // i18n: chat menu and colleague's profile, button: agents in this chat were stopped and may answer again (verb phrase)
            tr!("Let agents answer again")
        } else {
            // i18n: chat menu and colleague's profile, button: the agents in this chat stop working and stay quiet (verb phrase)
            tr!("Stop agents here")
        }
    })
}

/// One's own agent that works for the organization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub agent: Session,
    pub name: String,
    /// Where it runs, and what the organization calls that computer.
    pub computer: String,
    pub host_id: String,
    /// The organization that runs that computer, where one does.
    pub managed_by: Option<String>,
}

/// Those of `own` that are not in the chat already, by name, with what the
/// choice of them says.
pub fn offers(mut own: Vec<Offer>, chat: &DirectChat) -> Vec<(Offer, String)> {
    let several = own.iter().any(|offer| offer.host_id != own[0].host_id);
    own.retain(|offer| !chat.agents().any(|seat| seat.host_id == offer.host_id && seat.agent == offer.name));
    own.sort_by_cached_key(|offer| (offer.name.to_lowercase(), offer.computer.to_lowercase()));
    own.into_iter().map(|offer| {
        // i18n: colleague's profile, one of one's own agents to choose from; {0} is its name, {1} the name of the computer it runs on
        let label = if several { tr!("{0} on {1}", offer.name, offer.computer) } else { offer.name.clone() };
        (offer, label)
    }).collect()
}

/// What an invitation of `agent` means, before it is sent. `computer` is
/// where it runs, and `managed` the organization that runs that computer.
pub fn invitation(agent: &str, peer: &str, computer: &str, managed: Option<&str>, history: SeatHistory) -> String {
    let reads = match history {
        // i18n: colleague's profile, before an agent is invited into the chat; {0} is the agent's name, {1} the name of its computer, {2} the colleague's name
        SeatHistory::New => tr!("{0} runs on {1}. It reads what you and {2} write from now on.", agent, computer, peer),
        // i18n: colleague's profile, before an agent is invited into the chat; {0} is the agent's name, {1} the name of its computer, {2} the colleague's name
        SeatHistory::All => tr!("{0} runs on {1}. It reads everything in this chat: messages, files and call transcripts, also what {2} wrote before.", agent, computer, peer),
    };
    match managed {
        // i18n: colleague's profile, before an agent is invited into the chat; {} is the organization's name
        Some(organization) => format!("{reads} {}", tr!("{} runs that computer and can see what it reads.", organization)),
        None => reads,
    }
}

/// Said when somebody signed in as the other person on a device that none of
/// theirs confirmed.
pub fn device_note(chat: &DirectChat) -> Option<String> {
    chat.new_device_ms.map(|_| super::transcript::new_device(&chat.peer.name))
}

/// Who can read the chat of `me` with the person called `name`. What that
/// person lets their agents do is known once the chat has begun. Until then
/// it says what holds either way, and what `me` decided for all their chats.
pub fn readers(chat: Option<&DirectChat>, own: Option<OwnSettings>, hosts: &[ActingHost], me: &UserId, name: &str) -> String {
    let (mine, theirs, overseen) = match chat {
        Some(chat) => {
            let every = |mine: bool| chat.agents_of.iter().any(|every| (every.owner == *me) == mine);
            // Whoever runs the computer that an agent is on reads what it reads.
            let overseen = chat.agents_of.iter().any(|every| every.managed) || chat.agents().any(|seat| seat.host_managed);
            (every(true), every(false), overseen)
        }
        None => {
            let mine = own.and_then(|own| own.agents_read) == Some(true);
            (mine, false, mine && hosts.iter().any(|host| host.managed && host.for_owner))
        }
    };
    let in_pod = match (mine, theirs) {
        // i18n: colleague's profile, under "Who can read this chat?". The two of you: you and that person. "Agents you allow": both of you
        (false, false) => tr!("Only the two of you and agents you allow can read this in Pod."),
        // i18n: colleague's profile, under "Who can read this chat?". The two of you: you and that person, whose name is {}. Those: agents
        (true, false) => tr!("Only the two of you, all your agents and those {} allows can read this in Pod.", name),
        // i18n: colleague's profile, under "Who can read this chat?". The two of you: you and that person, whose name is {}. Those: agents
        (false, true) => tr!("Only the two of you, all of {}’s agents and those you allow can read this in Pod.", name),
        // i18n: colleague's profile, under "Who can read this chat?". The two of you: you and that person, whose name is {}
        (true, true) => tr!("Only the two of you and all your agents and {}’s can read this in Pod.", name),
    };
    let stored = if overseen {
        // i18n: colleague's profile, under "Who can read this chat?", after the sentence about the two of you: "it" is what they write, and the organization runs a computer with an agent that reads along
        tr!("Your organization stores it. Administrators can see that you talk, and read what agents on the organization’s own computers read here.")
    } else if chat.is_none() {
        // i18n: colleague's profile, under "Who can read this chat?", before the first message: "it" is what you write, "they" are the administrators
        tr!("Your organization stores it. Administrators can see that you talk, and what you say only if a computer they run reads along.")
    } else {
        // i18n: colleague's profile, under "Who can read this chat?", after the sentence about the two of you: "it" is what they write
        tr!("Your organization stores it. Administrators can see that you talk, not what you say.")
    };
    format!("{in_pod} {stored}")
}

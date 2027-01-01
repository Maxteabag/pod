//! What the window says of calls with teammates.

use clarp_core::chat_key::UserId;
use clarp_core::org_client::{Call, CallState, OrgFailure, Standing, StandingAnswer, Transcribe, TranscriptState, TranscriptWhy};
use clarp_core::people::{CALL_TEXT, Note, agents_name};
use clarp_core::time_format::spoken_duration;
use clarp_core::tr;
use clarp_engine::people::{CallOver, CallStage, Them, Trouble, Whose};

use super::Choice;

// i18n-screen: Call with a colleague

/// A call as the window has it before it.
#[derive(Clone, Copy)]
pub struct Shown<'a> {
    pub stage: &'a CallStage,
    /// The teammate's name.
    pub name: &'a str,
    pub organization: &'a str,
    /// This person called.
    pub outgoing: bool,
    pub muted: bool,
    pub them: Option<Them>,
    pub trouble: Option<Trouble>,
}

/// What stands under the name, and whether something is not as it should be.
/// Nothing while the two talk and all is well.
pub fn call_status(call: &Shown<'_>) -> (String, bool) {
    let name = call.name;
    match call.stage {
        // i18n: call with a colleague: the call is on its way and does not ring yet (verb, progressive)
        CallStage::Asking => (tr!("Calling…"), false),
        // i18n: call with a colleague: it rings at the other person (verb, progressive)
        CallStage::Ringing => (tr!("Ringing…"), false),
        // i18n: call with a colleague: somebody answered, and the sound is not there yet (verb, progressive)
        CallStage::Connecting => (tr!("Connecting…"), false),
        CallStage::Talking => talking(call),
        // i18n: call with a colleague: this computer lost the connection and looks for it (verb, progressive)
        CallStage::Reconnecting(Whose::Mine) => (tr!("Reconnecting…"), true),
        // i18n: call with a colleague: the other person lost the connection and is coming back; {} is their name
        CallStage::Reconnecting(Whose::Theirs) => (tr!("{} is reconnecting…", name), true),
        CallStage::Over(why) => (ended(why, call), !matches!(why, CallOver::HungUp | CallOver::Declined | CallOver::NotAnswered)),
    }
}

fn talking(call: &Shown<'_>) -> (String, bool) {
    match call.trouble {
        // i18n: call with a colleague: this computer has no microphone that works, so nobody can hear you
        Some(Trouble::NoMicrophone) => (tr!("Your microphone is not available."), true),
        // i18n: call with a colleague: this computer has no speaker that works, so you hear nobody
        Some(Trouble::NoSpeaker) => (tr!("Your speaker is not available."), true),
        // i18n: Calls, your own microphone is off (a state)
        _ if call.muted => (tr!("Microphone muted"), true),
        // i18n: call with a colleague: this computer has no camera that works, so nobody can see you
        Some(Trouble::NoCamera) => (tr!("Your camera is not available."), true),
        // i18n: call with a colleague: the other person turned their microphone off; {} is their name (a state)
        None if call.them.is_some_and(|them| them.muted) => (tr!("{} is muted", call.name), false),
        None => (String::new(), false),
    }
}

fn ended(why: &CallOver, call: &Shown<'_>) -> String {
    match why {
        // i18n: call with a colleague, why it is over: the other person did not take it; {} is their name
        CallOver::Declined if call.outgoing => tr!("{} declined", call.name),
        // i18n: call with a colleague: it is over
        CallOver::HungUp | CallOver::Declined => tr!("Call ended"),
        // i18n: call with a colleague, why it is over: nobody took it (noun)
        CallOver::NotAnswered => tr!("No answer"),
        // i18n: a call was answered on another device of this person
        CallOver::Elsewhere => tr!("You answered on another device."),
        // i18n: call with a colleague, why it is over: one of the two was cut off and did not come back
        CallOver::Lost => tr!("The connection was lost"),
        // i18n: call with a colleague, why it is over: nobody could hear anybody
        CallOver::NotConnected => tr!("The call could not connect"),
        // i18n: call with a colleague, why it is over: somebody else came in under the name of one of the two
        CallOver::Security => tr!("Ended for security: the call was opened twice"),
        // i18n: call with a colleague, why it is over; {} is the organization's name
        CallOver::Removed => tr!("One of you is no longer in {}", call.organization),
        // i18n: call with a colleague, why it did not begin: this version of the app has no part that carries sound and pictures
        CallOver::NoEngine => tr!("Calls don’t work on this computer."),
        CallOver::SignedOut => OrgFailure::SignedOut.sentence(),
        CallOver::Refused(why) => why.clone(),
    }
}

/// What kind of call it is.
pub fn call_kind(video: bool) -> String {
    if video {
        // i18n: a call with a colleague with picture and sound (noun)
        tr!("Video call")
    } else {
        // i18n: a call with a colleague with sound only (noun)
        tr!("Audio call")
    }
}

/// It was an agent that asked for a call. `owner` is who called, and `mine`:
/// that is this person, who knows their agents.
pub fn asked_for_call(agent: &str, owner: &str, mine: bool) -> String {
    if mine {
        // i18n: call with a colleague: your agent of this name had the app call them
        tr!("“{}” asked for this call", agent)
    } else {
        // i18n: call with a colleague: it was an agent that had their app call; {} is “alice’s agent “Name””
        tr!("{} asked for this call", agents_name(owner, agent))
    }
}

/// Somebody called, and nobody took it.
pub fn missed_call(video: bool) -> String {
    if video {
        // i18n: a call in the chat with a colleague, and the title of a notification: you did not take it (noun)
        tr!("Missed video call")
    } else {
        // i18n: a call in the chat with a colleague, and the title of a notification: you did not take it (noun)
        tr!("Missed call")
    }
}

/// A call as it stands among the messages of a chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallLine {
    pub text: String,
    /// What became of its transcript, where its card does not say it.
    pub transcript: Option<String>,
    /// The artifact that has what was said.
    pub artifact: Option<String>,
}

/// None for one that rings: that is said where it can be answered.
pub fn call_line(call: &Call, me: &UserId) -> Option<CallLine> {
    let kind = call_kind(call.video);
    let text = match (call.state, call.active_ms, call.ended_ms) {
        (CallState::Ringing, ..) => return None,
        // i18n: a call in the chat with a colleague that goes on now; {} is "Audio call" or "Video call"
        (CallState::Connecting | CallState::Active, ..) => tr!("{}, in progress", kind),
        // i18n: a call in the chat with a colleague; {0} is "Audio call" or "Video call", {1} how long it was, like "12 min"
        (_, Some(from), Some(to)) => tr!("{0}, {1}", kind, spoken_duration(to - from)),
        // i18n: a call in the chat with a colleague that was not taken; {} is "Audio call" or "Video call"
        (CallState::Declined, ..) => tr!("{}, declined", kind),
        // i18n: a call in the chat with a colleague that nobody took; {} is "Audio call" or "Video call"
        (CallState::Missed | CallState::Cancelled, ..) if call.caller == *me => tr!("{}, no answer", kind),
        (CallState::Missed | CallState::Cancelled, ..) => missed_call(call.video),
        // i18n: a call in the chat with a colleague in which nobody heard anybody; {} is "Audio call" or "Video call"
        _ => tr!("{}, not connected", kind),
    };
    let artifact = call.transcript.artifact.clone().filter(|_| matches!(call.transcript.state, TranscriptState::Ready | TranscriptState::Partial));
    Some(CallLine { text, transcript: transcript(call), artifact })
}

pub fn transcript_deleted() -> String {
    // i18n: under a call in the chat, and to whoever was reading it: one of the two deleted what was written down
    tr!("Transcript deleted")
}

fn transcript(call: &Call) -> Option<String> {
    Some(match call.transcript.state {
        // i18n: under a call in the chat: what was said in it was written down, and parts are missing (noun)
        TranscriptState::Partial => tr!("Transcript with gaps"),
        // i18n: under a call in the chat: what makes text of it cannot be reached, and is tried again
        TranscriptState::Processing if call.transcript.why == Some(TranscriptWhy::WaitingForTranscriber) => tr!("The transcript is delayed"),
        // i18n: under a call in the chat: what was said in it becomes text now (verb, progressive)
        TranscriptState::Processing => tr!("Writing the transcript…"),
        // i18n: under a call in the chat: making text of it did not work
        TranscriptState::Failed => tr!("There is no transcript: it could not be written"),
        TranscriptState::Deleted => transcript_deleted(),
        TranscriptState::Ready | TranscriptState::Off | TranscriptState::Waiting | TranscriptState::Recording => return None,
    })
}

// ---- having a call written down

pub fn call_note(note: Note, name: &str) -> String {
    match note {
        // i18n: call with a colleague: nothing of it is written down, because one of the two did not agree
        Note::NotTranscribed => tr!("Not transcribed"),
        // i18n: call with a colleague: nothing of it is written down, because the person has not read yet what that means. “Organization” is the name of the page that says it
        Note::Undecided => tr!("Not transcribed. You can turn it on under Organization."),
        // i18n: call with a colleague: both agreed, and the other person's app does not show the red sign "Transcribing" yet; {} is their name
        Note::UntilTheirSign => tr!("Not transcribed until {} sees the sign too", name),
    }
}

/// What the person can answer once for all calls in an organization. That
/// they did not answer yet is among it, since none of the others says so.
pub fn standing_choices(standing: &StandingAnswer) -> Vec<Choice> {
    if !standing.available {
        return Vec::new();
    }
    let is = |answer| standing.answer == Some(answer);
    let mut choices = vec![
        // i18n: Account, Transcription: the person's calls are turned into text (a state)
        Choice { value: "always", label: tr!("On for my calls"), current: is(Standing::Always) },
        // i18n: Account, Transcription: the person's calls are not turned into text (a state)
        Choice { value: "off", label: tr!("transcription" => "Off"), current: is(Standing::Off) },
    ];
    match standing.answer {
        // i18n: Account, Transcription: the person has not decided whether their calls are turned into text (a state)
        None => choices.insert(0, Choice { value: "", label: tr!("Not answered yet"), current: true }),
        // i18n: Account, Transcription: the person decides in each call whether it is turned into text
        Some(Standing::Ask) => choices.insert(1, Choice { value: "ask", label: tr!("Ask in each call"), current: true }),
        Some(Standing::Always | Standing::Off) => {}
    }
    // Nobody agrees to words that this app cannot show them.
    if standing.text != CALL_TEXT {
        choices.retain(|choice| choice.current || choice.value == "off");
    }
    choices
}

/// What the person can choose for the calls of one chat.
pub fn transcribe_choices(setting: Transcribe) -> Vec<Choice> {
    let choice = |value, label, of| Choice { value, label, current: setting == of };
    vec![
        // i18n: colleague's profile, Transcription: calls in this chat become text or not as the person decided for all their calls
        choice("default", tr!("As for all my calls"), Transcribe::Default),
        // i18n: colleague's profile, Transcription: calls in this chat become text (a state)
        choice("always", tr!("transcription" => "On"), Transcribe::Always),
        // i18n: Account, Transcription: the person decides in each call whether it is turned into text
        choice("ask", tr!("Ask in each call"), Transcribe::Ask),
        // i18n: colleague's profile, Transcription: calls in this chat do not become text (a state)
        choice("never", tr!("transcription" => "Off"), Transcribe::Never),
    ]
}

/// What the value of such a choice stands for.
pub fn transcribe_setting(value: &str) -> Transcribe {
    match value {
        "default" => Transcribe::Default,
        "always" => Transcribe::Always,
        "never" => Transcribe::Never,
        _ => Transcribe::Ask,
    }
}

/// Why there is nothing to choose, or not all of it.
pub fn standing_note(standing: &StandingAnswer, organization: &str) -> Option<String> {
    if !standing.available {
        // i18n: Account, Transcription: the organization does not turn calls into text; {} is its name
        return Some(tr!("Calls at {} are not transcribed.", organization));
    }
    // i18n: Account, Transcription: what is to be agreed to has changed, and this version of the app does not have the new text
    (standing.text != CALL_TEXT).then(|| tr!("What this means has changed. Update Pod to read it and turn it on."))
}

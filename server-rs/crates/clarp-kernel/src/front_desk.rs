//! What a worker is told of the words said while it worked.
//!
//! In Casual view, and in Conversation view with conversation forks on, a front desk answers the
//! user in the agent's name while the agent's tool works. To the user the two are one, so the tool is told, when it takes the user's words up
//! again, what was said in its name, what the user wrote meanwhile, and what became of it. It
//! is read from the log each time: nothing has to remember that it is still to be told.

use serde::Serialize;

use crate::conversation::Message;
use crate::turn::{FRONT_DESK, Origin};

const REPLY: &str = "director-";
const WORK: &str = "director-work-";

/// The most the lines come to together, in bytes: past what any conversation comes to, and
/// within what a tool reads. Every line is whole. Where they do not all fit, one says how long
/// its words are and under which id they stand in the chat, so nothing is left out unsaid: first
/// the words the worker has elsewhere, then the oldest.
const ALL_MOST: usize = 1_000_000;
/// The most of it, in bytes, that repeats words the worker has whole elsewhere: twice in one
/// prompt, a very long message could be more than its model reads.
const KNOWN_MOST: usize = 32_000;

/// The id of the front desk's reply to the message with this id.
pub fn reply_id(message: &str) -> String {
    format!("{REPLY}{message}")
}

/// The id under which the message with this id is handed to the worker.
pub fn work_id(message: &str) -> String {
    format!("{WORK}{message}")
}

/// The user's message as the worker is handed it: word for word, under an id of its own. The
/// user's own row shows these words already, so no chat view shows them a second time.
pub fn handover(message: &Message) -> Message {
    Message {
        id: work_id(&message.id),
        marked: false,
        unminted: true,
        origin: Origin::Trigger {
            name: FRONT_DESK.to_owned(),
        },
        ..message.clone()
    }
}

/// Whether the row with this id is something the front desk said.
pub fn is_reply(id: &str) -> bool {
    id.starts_with(REPLY) && !id.starts_with(WORK)
}

/// The message a reply of the front desk's answers, where it answers one.
pub fn answers(reply: &str) -> Option<&str> {
    is_reply(reply).then(|| &reply[REPLY.len()..])
}

/// The message a handover to the worker is, where the id names one.
pub fn handed_over(work: &str) -> Option<&str> {
    work.strip_prefix(WORK)
}

/// What became of a message of the user's at the worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Became {
    Waiting,
    InWork,
    /// The turn that took it up came to its own end.
    Finished,
    StoppedBeforeAnAnswer,
    FailedBeforeAnAnswer,
    /// It was taken out of the queue unread.
    TakenBack,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    /// The user's words. `None`: the front desk alone dealt with them.
    User(Option<Became>),
    /// The user's words that the prompt itself holds.
    AskedNow,
    /// The front desk's, in the agent's name.
    FrontDesk,
    /// The worker came to the end of the turn about these words of the user's.
    Finished,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// The id of the row it is of.
    pub id: String,
    pub at_ms: i64,
    pub said: Said,
    pub text: String,
}

impl Line {
    fn is_cut_short(&self) -> bool {
        matches!(
            self.said,
            Said::User(Some(
                Became::StoppedBeforeAnAnswer | Became::FailedBeforeAnAnswer
            ))
        )
    }

    /// Whether the worker has these words also without the note: in the prompt, or read before.
    fn is_known(&self) -> bool {
        matches!(self.said, Said::AskedNow | Said::Finished)
    }

    /// The same line with where its words stand instead of them.
    fn referred_to(&self) -> Self {
        let long = self.text.trim().len();
        Self {
            text: format!(
                "({long} bytes, too long to repeat: row {} of this chat)",
                self.id
            ),
            ..self.clone()
        }
    }

    fn written(&self, now_ms: i64) -> String {
        let ago = ago(now_ms.saturating_sub(self.at_ms));
        let text = self.text.trim();
        match &self.said {
            Said::FrontDesk => format!("- {ago}, said to the user in your name: {text}"),
            Said::Finished => format!("- {ago}, you finished your turn on: {text}"),
            Said::AskedNow => format!("- {ago}, the user: {text} [asked of you now, below]"),
            Said::User(became) => {
                let became = match became {
                    None => "",
                    Some(Became::Waiting) => " [waits its turn with you]",
                    Some(Became::InWork) => " [you are on it]",
                    Some(Became::Finished) => " [you finished a turn on this]",
                    Some(Became::StoppedBeforeAnAnswer) => {
                        " [you were stopped before you answered this]"
                    }
                    Some(Became::FailedBeforeAnAnswer) => {
                        " [your turn on this failed before an answer]"
                    }
                    Some(Became::TakenBack) => {
                        " [taken out of your queue, as the user took it back]"
                    }
                };
                format!("- {ago}, the user: {text}{became}")
            }
        }
    }
}

/// The note, from the lines in any order. `None` where the worker's own session holds all there
/// is to know: nobody spoke in its name, and (`tells_of_stops`) no work of its was cut short.
/// `most`: the bytes there is room for, where the tool takes its prompt on its command line.
pub fn note(
    mut lines: Vec<Line>,
    tells_of_stops: bool,
    most: Option<usize>,
    now_ms: i64,
) -> Option<String> {
    let most = most.map_or(ALL_MOST, |most| most.min(ALL_MOST));
    let spoken_for = lines.iter().any(|line| line.said == Said::FrontDesk);
    let cut_short = lines.iter().any(Line::is_cut_short);
    if !spoken_for && !(tells_of_stops && cut_short) {
        return None;
    }
    lines.sort_by_key(|line| line.at_ms);
    let mut kept = vec![String::new(); lines.len()];
    let (mut size, mut repeated) = (0, 0);
    let newest_first = || lines.iter().enumerate().rev();
    let told_here_only = newest_first().filter(|(_, line)| !line.is_known());
    let known = newest_first().filter(|(_, line)| line.is_known());
    for (at, line) in told_here_only.chain(known) {
        let mut written = line.written(now_ms);
        let twice = if line.is_known() { written.len() } else { 0 };
        if size + written.len() > most || repeated + twice > KNOWN_MOST {
            written = line.referred_to().written(now_ms);
        } else {
            repeated += twice;
        }
        size += written.len();
        kept[at] = written;
    }
    let mut note = String::from(
        "What was said in this chat since your last finished turn, oldest first. To the user, \
         whoever answers here is you.\n",
    );
    for line in &kept {
        note.push_str(line);
        note.push('\n');
    }
    if spoken_for {
        note.push_str(
            "What was said in your name counts as yours: stand by it, and where it is wrong, say \
             so plainly. Do not repeat an answer the user already has.\n",
        );
    }
    if cut_short {
        note.push_str(
            "Work that was stopped may be half done: look at what is there before you change \
             anything more. A question that got no answer is still open, unless the user has \
             let it go.\n",
        );
    }
    note.push_str("Where the user's words conflict, the newest count.");
    Some(note)
}

pub(crate) fn ago(ms: i64) -> String {
    let seconds = ms.max(0) / 1_000;
    match seconds {
        0..60 => format!("{seconds} s ago"),
        60..3_600 => format!("{} min ago", seconds / 60),
        3_600..172_800 => format!("{} h ago", seconds / 3_600),
        _ => format!("{} days ago", seconds / 86_400),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn line(at_s: i64, said: Said, text: &str) -> Line {
        Line {
            id: format!("u-{at_s}"),
            at_ms: at_s * 1_000,
            said,
            text: text.into(),
        }
    }

    #[test]
    fn the_worker_reads_the_thread_in_order_with_ages_and_what_became_of_each_word() {
        let note = note(
            vec![
                line(340, Said::Finished, "Remove the pill's icon"),
                line(
                    0,
                    Said::User(Some(Became::StoppedBeforeAnAnswer)),
                    "Did the lab run?",
                ),
                line(62, Said::AskedNow, "Oops /srv/shot.jpg"),
                line(64, Said::FrontDesk, "Stopped. Looking at it."),
                line(70, Said::User(None), "Hi"),
            ],
            false,
            None,
            362_000,
        )
        .unwrap();
        let lines: Vec<&str> = note.lines().filter(|line| line.starts_with('-')).collect();
        assert_eq!(
            lines,
            [
                "- 6 min ago, the user: Did the lab run? [you were stopped before you answered this]",
                "- 5 min ago, the user: Oops /srv/shot.jpg [asked of you now, below]",
                "- 4 min ago, said to the user in your name: Stopped. Looking at it.",
                "- 4 min ago, the user: Hi",
                "- 22 s ago, you finished your turn on: Remove the pill's icon",
            ]
        );
        assert!(note.contains("half done") && note.contains("in your name"));
    }

    #[test]
    fn nothing_is_told_that_the_worker_knows_itself() {
        let asked = || line(1, Said::AskedNow, "Tidy up");
        let stopped = || line(0, Said::User(Some(Became::StoppedBeforeAnAnswer)), "Report");
        assert_eq!(note(vec![asked()], true, None, 2_000), None);
        assert_eq!(note(vec![stopped(), asked()], false, None, 2_000), None);
        let told = note(vec![stopped(), asked()], true, None, 2_000).unwrap();
        assert!(!told.contains("in your name"), "nobody spoke for it");
    }

    #[test]
    fn long_words_are_told_whole_and_only_an_extreme_one_by_where_it_stands() {
        let long = |mark: &str| format!("{mark} {} END-{mark}", "å".repeat(30_000));
        let told = note(
            vec![
                line(1, Said::User(None), &long("ASKED")),
                line(2, Said::FrontDesk, &long("SAID")),
                line(3, Said::AskedNow, &"n".repeat(2_000)),
                line(4, Said::AskedNow, &long("NOW")),
                line(5, Said::Finished, &"d".repeat(2_000)),
            ],
            false,
            None,
            6_000,
        )
        .unwrap();
        for words in [
            long("ASKED"),
            long("SAID"),
            "n".repeat(2_000),
            "d".repeat(2_000),
        ] {
            assert!(told.contains(&words), "every sign of it is told");
        }
        assert!(
            told.contains("too long to repeat: row u-4 of this chat) [asked of you now, below]"),
            "it stands whole in the prompt itself"
        );

        let extreme = "x".repeat(ALL_MOST);
        let told = note(
            vec![
                line(1, Said::User(None), "EARLIER"),
                line(2, Said::User(None), &extreme),
                line(3, Said::FrontDesk, "SAID"),
            ],
            false,
            None,
            4_000,
        )
        .unwrap();
        assert!(told.contains("the user: EARLIER") && told.contains("SAID"));
        assert!(
            told.contains("(1000000 bytes, too long to repeat: row u-2 of this chat)"),
            "{told}"
        );

        // Where a tool has little room, what it reads nowhere else has it first.
        let told = note(
            vec![
                line(1, Said::FrontDesk, "ONLY HERE"),
                line(2, Said::AskedNow, &"y".repeat(100)),
            ],
            false,
            Some(120),
            4_000,
        )
        .unwrap();
        assert!(
            told.contains("ONLY HERE") && told.contains("(100 bytes, too long to repeat"),
            "{told}"
        );
    }

    #[test]
    fn a_reply_names_the_message_it_answers_and_a_handover_is_no_reply() {
        assert_eq!(answers(&reply_id("u-hi")), Some("u-hi"));
        assert_eq!(answers(&work_id("u-hi")), None);
        assert_eq!(handed_over(&work_id("u-hi")), Some("u-hi"));
        assert!(is_reply("director-progress-7-1") && !is_reply("u-hi"));
    }
}

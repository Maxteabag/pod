//! What a worker is told of the words said while it worked.
//!
//! In a casual chat a front desk answers the user in the agent's name while the agent's tool
//! works. To the user the two are one, so the tool is told, when it takes the user's words up
//! again, what was said in its name, what the user wrote meanwhile, and what became of it. It
//! is read from the log each time: nothing has to remember that it is still to be told.

use std::fmt::Write as _;

use serde::Serialize;

const REPLY: &str = "director-";
const WORK: &str = "director-work-";

/// The longest text of a line that only points at a text the worker has.
const POINTER_MOST: usize = 240;
/// The most the lines come to together. The newest are kept, each of them whole.
const ALL_MOST: usize = 48_000;

/// The id of the front desk's reply to the message with this id.
pub fn reply_id(message: &str) -> String {
    format!("{REPLY}{message}")
}

/// The id under which the message with this id is handed to the worker.
pub fn work_id(message: &str) -> String {
    format!("{WORK}{message}")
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

    fn written(&self, now_ms: i64) -> String {
        let ago = ago(now_ms.saturating_sub(self.at_ms));
        let text = match self.said {
            Said::AskedNow | Said::Finished => pointer(self.text.trim()),
            _ => self.text.trim().to_owned(),
        };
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
pub fn note(mut lines: Vec<Line>, tells_of_stops: bool, now_ms: i64) -> Option<String> {
    let spoken_for = lines.iter().any(|line| line.said == Said::FrontDesk);
    let cut_short = lines.iter().any(Line::is_cut_short);
    if !spoken_for && !(tells_of_stops && cut_short) {
        return None;
    }
    lines.sort_by_key(|line| line.at_ms);
    let mut kept = Vec::new();
    let mut size = 0;
    for line in lines.iter().rev() {
        let line = line.written(now_ms);
        size += line.len();
        if size > ALL_MOST && !kept.is_empty() {
            break;
        }
        kept.push(line);
    }
    let left_out = lines.len() - kept.len();
    let mut note = String::from(
        "What was said in this chat since your last finished turn, oldest first. To the user, \
         whoever answers here is you.\n",
    );
    if left_out > 0 {
        let _ = writeln!(
            note,
            "({left_out} earlier lines left out; they stand in this chat)"
        );
    }
    for line in kept.iter().rev() {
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

fn pointer(text: &str) -> String {
    match text.char_indices().nth(POINTER_MOST) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text.to_owned(),
    }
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
        assert_eq!(note(vec![asked()], true, 2_000), None);
        assert_eq!(note(vec![stopped(), asked()], false, 2_000), None);
        let told = note(vec![stopped(), asked()], true, 2_000).unwrap();
        assert!(!told.contains("in your name"), "nobody spoke for it");
    }

    #[test]
    fn a_long_thread_keeps_its_newest_lines_and_says_how_many_it_left_out() {
        let lines = (0..30)
            .map(|n| {
                let text = format!("N{n}. {} END{n}.", "å".repeat(2_000));
                line(n, Said::FrontDesk, &text)
            })
            .collect();
        let told = note(lines, false, 30_000).unwrap();
        assert!(told.contains("N29. ") && !told.contains("N0. "));
        assert!(told.contains("END29."), "a line that is kept is kept whole");
        assert!(told.contains("earlier lines left out"));
        assert!(told.len() < ALL_MOST + 2_000, "{}", told.len());
    }

    #[test]
    fn a_reply_names_the_message_it_answers_and_a_handover_is_no_reply() {
        assert_eq!(answers(&reply_id("u-hi")), Some("u-hi"));
        assert_eq!(answers(&work_id("u-hi")), None);
        assert_eq!(handed_over(&work_id("u-hi")), Some("u-hi"));
        assert!(is_reply("director-progress-7-1") && !is_reply("u-hi"));
    }
}

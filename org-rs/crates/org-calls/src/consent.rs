//! Whether somebody agreed to being recorded. No answer is a no, and what somebody agreed to holds
//! for the text they were shown.

/// Words that are the same in the database, on the wire and in here.
macro_rules! words {
    ($(#[$meta:meta])* $name:ident { $($(#[$inner:meta])* $variant:ident = $word:literal),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name { $($(#[$inner])* $variant),* }

        impl $name {
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $word),* }
            }

            /// `None` for a word that this server does not know.
            pub fn parse(word: &str) -> Option<Self> {
                match word { $($word => Some(Self::$variant),)* _ => None }
            }
        }
    };
}
pub(crate) use words;

/// How long a recording is kept after the call. The text below says it too.
pub const KEPT_MS: i64 = 7 * 24 * 3_600_000;

/// The text that says what becomes of a call. Another text is another question, and what somebody
/// said to an earlier one does not answer it.
pub const TEXT_VERSION: i64 = 3;

/// It stands above the button that joins, in an app as on the page of an invitation.
pub const TEXT: &str =
    "The sound of calls in this organization is recorded. Both people in a call can play and \
    download the recording, and so can the agents they allow. Either of them can have it turned \
    into text by a speech service of their own choice, and both can then read the text. The \
    recording is deleted after 7 days, or earlier if one of them deletes it. The text stays. By \
    joining you agree to this. You can turn it off for yourself later in Account.";

/// What somebody is told, or was, by the number of the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Terms {
    pub text_version: i64,
}

impl Terms {
    pub const CURRENT: Self = Self {
        text_version: TEXT_VERSION,
    };
}

words! {
    /// What a person said once and for all.
    Answer { Always = "always", Ask = "ask", Off = "off" }
}

words! {
    /// What a person decided for one conversation.
    Setting { Default = "default", Ask = "ask", Always = "always", Never = "never" }
}

words! {
    /// Where a yes came from.
    Source { Call = "call", ChatSetting = "chat_setting", Standing = "standing" }
}

/// What a person said beforehand, and which terms they had before them then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Said<T> {
    pub what: T,
    /// `None`: they were told nothing that could be agreed to.
    pub terms: Option<Terms>,
}

impl<T> Said<T> {
    /// Whether they had before them what is current now.
    pub(crate) fn holds(&self, current: Terms) -> bool {
        self.terms == Some(current)
    }
}

impl Said<Answer> {
    /// A no needs no text, and so it stays one when there is another.
    pub(crate) fn counts(&self, current: Terms) -> bool {
        self.what == Answer::Off || self.holds(current)
    }
}

/// What it means for a call, before the person says anything in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    /// They have not been told yet what becomes of a call. Nothing they said anywhere counts until
    /// they have, and neither does a yes in the call.
    Unanswered,
    /// They were told something else than what holds now, and that is as good as nothing.
    Outdated,
    /// They want none, and a yes in the call is not theirs either.
    Never,
    Ask,
    Agreed(Source),
}

/// `standing` is the latest answer to the question itself. The setting of the conversation takes
/// its place, but only for somebody who has answered it.
pub fn rule(standing: Option<Said<Answer>>, chat: Said<Setting>, current: Terms) -> Rule {
    let Some(standing) = standing else {
        return Rule::Unanswered;
    };
    match (chat.what, standing.what) {
        (Setting::Never, _) | (Setting::Default, Answer::Off) => Rule::Never,
        _ if !standing.holds(current) => Rule::Outdated,
        (Setting::Always, _) if chat.holds(current) => Rule::Agreed(Source::ChatSetting),
        (Setting::Default, Answer::Always) => Rule::Agreed(Source::Standing),
        (Setting::Always | Setting::Ask, _) | (Setting::Default, Answer::Ask) => Rule::Ask,
    }
}

/// What a person has said in a call, or what stands for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Consent {
    Unasked,
    Yes { source: Source, terms: Terms },
    No,
    Withdrawn,
}

impl Consent {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unasked => "unasked",
            Self::Yes { .. } => "yes",
            Self::No => "no",
            Self::Withdrawn => "withdrawn",
        }
    }

    pub fn is_yes(self) -> bool {
        matches!(self, Self::Yes { .. })
    }

    /// What is left of it under what the person has said beforehand by now. A no in the call
    /// stays one, whatever they said before or say elsewhere.
    pub fn under(self, rule: Rule, current: Terms) -> Self {
        let from_before = matches!(
            self,
            Self::Yes {
                source: Source::ChatSetting | Source::Standing,
                ..
            }
        );
        let outdated = matches!(self, Self::Yes { terms, .. } if terms != current);
        match rule {
            Rule::Never if self.is_yes() => Self::Withdrawn,
            Rule::Unanswered | Rule::Outdated if self.is_yes() => Self::Unasked,
            Rule::Ask if from_before || outdated => Self::Unasked,
            Rule::Agreed(source) if self == Self::Unasked || from_before || outdated => Self::Yes {
                source,
                terms: current,
            },
            _ => self,
        }
    }
}

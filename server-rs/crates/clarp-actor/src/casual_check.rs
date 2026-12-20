//! Split a user's explicit check-before-edit sequence. The provider runs the
//! check. The Host never interprets or executes the command itself.
use super::{Actor, ActorError, read_message_at};

pub(super) fn split(text: &str) -> Option<(&str, &str)> {
    let text = text.trim();
    let lower = text.to_ascii_lowercase();
    if !lower.starts_with("run ") || text.contains(['\n', '\r']) {
        return None;
    }
    let (first, rest) = lower.split_once(". then ")?;
    if rest.trim().is_empty()
        || ![
            "let it finish before editing",
            "let it finish before making any edits",
        ]
        .iter()
        .any(|end| first.ends_with(end))
    {
        return None;
    }
    Some((&text[..=first.len()], &text[first.len() + 2..]))
}

#[derive(serde::Deserialize)]
struct Flags {
    #[serde(default)]
    _casual_check: bool,
    #[serde(default)]
    _wait_for_turn: bool,
}

impl Actor {
    pub(super) fn checking(&self, seq: u64, text: &str) -> Result<bool, ActorError> {
        Ok(self.recorder.agent().casual_writer().is_none()
            && split(text).is_some()
            && read_message_at::<Flags>(self.recorder.log(), seq)?._casual_check)
    }

    pub(super) fn explicitly_waits(&self, seq: u64) -> Result<bool, ActorError> {
        Ok(read_message_at::<Flags>(self.recorder.log(), seq)?._wait_for_turn)
    }

    /// Scope corrections can wait for this check. A user Stop still cuts it.
    pub fn casual_check_active(&self) -> bool {
        self.live
            .as_ref()
            .is_some_and(|live| live.checking && !live.over)
    }
}

#[cfg(test)]
mod tests {
    use super::split;

    #[test]
    fn casual_check_preserves_unicode_and_requires_an_explicit_boundary() {
        assert_eq!(
            split("Run café and let it finish before editing. Then fix Δ."),
            Some(("Run café and let it finish before editing.", "Then fix Δ."))
        );
        assert!(split("Run tests. Then edit this file.").is_none());
        assert!(split("Run tests and let it finish before editing.").is_none());
        assert!(
            split("Run tests and let it finish before making any edits. Then patch.").is_some()
        );
    }
}

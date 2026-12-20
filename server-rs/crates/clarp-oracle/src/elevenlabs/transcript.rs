//! Only hold prefixes of known expression cues. Bracketed code, links,
//! indices and incomplete literals must survive streaming unchanged.
const CUES: &[&str] = &[
    "[lively]",
    "[concerned]",
    "[reassuring]",
    "[friendly]",
    "[gentle]",
    "[calm]",
    "[sighs]",
    "[sigh]",
    "[laughs]",
    "[chuckles]",
    "[giggles]",
    "[whispers]",
    "[whispering]",
    "[excited]",
    "[happy]",
    "[sad]",
    "[angry]",
    "[curious]",
    "[surprised]",
    "[thoughtful]",
    "[warm]",
    "[cheerful]",
    "[serious]",
    "[playful]",
    "[nervous]",
    "[confused]",
    "[empathetic]",
    "[apologetic]",
    "[softly]",
    "[sarcastic]",
    "[amused]",
    "[enthusiastic]",
    "[relieved]",
    "[hesitant]",
    "[clears throat]",
    "[exhales]",
    "[gasps]",
    "[laughing]",
    "[smiling]",
];

#[derive(Debug, Default)]
pub(super) struct Transcript {
    pub(super) pending: String,
    skip_space: bool,
    after_word: bool,
}

impl Transcript {
    pub(super) fn push(&mut self, delta: &str) -> String {
        let mut output = String::new();
        for ch in delta.chars() {
            if std::mem::take(&mut self.skip_space) && ch == ' ' {
                continue;
            }
            if ch == '[' {
                output.push_str(&self.pending);
                self.pending.clear();
                self.pending.push(ch);
                continue;
            }
            if !self.pending.is_empty() {
                self.pending.push(ch);
                if CUES.contains(&self.pending.as_str()) {
                    self.pending.clear();
                    self.skip_space = !self.after_word;
                    continue;
                }
                if CUES.iter().any(|cue| cue.starts_with(&self.pending)) {
                    continue;
                }
                output.push_str(&self.pending);
                self.pending.clear();
            } else {
                output.push(ch);
            }
            self.after_word = !ch.is_whitespace();
        }
        output
    }
}

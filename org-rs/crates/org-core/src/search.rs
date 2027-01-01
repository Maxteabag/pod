//! What somebody looks for in the texts of the organization.

/// Words, each by itself: in which order they stand in a text does not matter, nor does their case.
pub struct Sought(Vec<String>);

impl Sought {
    pub fn new(words: &str) -> Self {
        Self(words.split_whitespace().map(str::to_lowercase).collect())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether all of them are in this text.
    pub fn is_in(&self, text: &str) -> bool {
        let text = text.to_lowercase();
        self.0.iter().all(|word| text.contains(word))
    }
}

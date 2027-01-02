//! What the person writes about themselves, while it can be changed on their
//! other devices too.

use clarp_core::org_client::ProfileChange;

/// What the fields hold.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Words {
    pub name: String,
    pub bio: String,
}

impl Words {
    /// What is different from what the organization has.
    pub fn change(&self, saved: &Self) -> ProfileChange {
        let new = |written: &str, saved: &str| (written.trim() != saved.trim()).then(|| written.trim().to_owned());
        ProfileChange { name: new(&self.name, &saved.name), bio: new(&self.bio, &saved.bio) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Field {
    now: String,
    /// What stood there when the person began to change it.
    before: String,
}

impl Field {
    fn new(shown: &str) -> Self {
        Self { now: shown.to_owned(), before: shown.to_owned() }
    }

    /// The organization has this now. It is shown where the person changed
    /// nothing.
    fn follow(&mut self, saved: &str) {
        if self.now == self.before {
            *self = Self::new(saved);
        }
    }

    /// Both the person and somebody else, or they on another device, changed
    /// it, and not to the same.
    fn is_outrun(&self, saved: &str) -> bool {
        self.now != self.before && self.before != saved && self.now.trim() != saved.trim()
    }
}

/// What is written and not saved yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Written {
    name: Field,
    bio: Field,
    /// The version of the profile that the person began with.
    revision: i64,
}

impl Written {
    pub fn new(shown: &Words, revision: i64) -> Self {
        Self { name: Field::new(&shown.name), bio: Field::new(&shown.bio), revision }
    }

    pub fn types(&mut self, name: &str, bio: &str) {
        name.clone_into(&mut self.name.now);
        bio.clone_into(&mut self.bio.now);
    }

    pub fn words(&self) -> Words {
        Words { name: self.name.now.clone(), bio: self.bio.now.clone() }
    }

    pub fn follow(&mut self, saved: &Words) {
        self.name.follow(&saved.name);
        self.bio.follow(&saved.bio);
    }

    /// The version that it is to be held against where it would write over
    /// what somebody did since: the organization refuses it then, and the
    /// person is told. From then on they know, and what they wrote stands.
    pub fn goes_out(&mut self, saved: &Words) -> Option<i64> {
        let outrun = self.name.is_outrun(&saved.name) || self.bio.is_outrun(&saved.bio);
        self.stands_on(saved);
        outrun.then_some(self.revision)
    }

    /// The person knows what the organization has.
    pub fn stands_on(&mut self, saved: &Words) {
        self.name.before.clone_from(&saved.name);
        self.bio.before.clone_from(&saved.bio);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(name: &str, bio: &str) -> Words {
        Words { name: name.into(), bio: bio.into() }
    }

    fn change(name: Option<&str>, bio: Option<&str>) -> ProfileChange {
        ProfileChange { name: name.map(str::to_owned), bio: bio.map(str::to_owned) }
    }

    #[test]
    fn only_what_is_different_is_saved() {
        let saved = words("alice", "Counts herons");
        assert!(words("alice ", "Counts herons").change(&saved).is_empty(), "a space is no change");
        assert_eq!(words("alice a.", "Counts herons").change(&saved), change(Some("alice a."), None));
        assert_eq!(words("alice", "").change(&saved), change(None, Some("")), "it can be taken away");
    }

    #[test]
    fn what_was_changed_elsewhere_is_not_written_back() {
        let mut written = Written::new(&words("alice", "Counts herons"), 4);
        written.types("alice a.", "Counts herons");
        // Meanwhile they wrote something else about themselves on their phone.
        let now = words("alice", "Counts owls");
        written.follow(&now);
        assert_eq!(written.words(), words("alice a.", "Counts owls"), "a field they left alone shows it");
        assert_eq!(written.words().change(&now), change(Some("alice a."), None));
        assert_eq!(written.goes_out(&now), None, "neither is in the way of the other");
    }

    /// Nothing is written over that the person has not seen, and nothing that
    /// they wrote is lost.
    #[test]
    fn the_same_field_changed_twice_is_told_once() {
        let mut written = Written::new(&words("alice", "Counts herons"), 4);
        written.types("alice", "Counts ducks");
        let now = words("alice", "Counts owls");
        written.follow(&now);
        assert_eq!(written.words(), words("alice", "Counts ducks"));
        assert_eq!(written.goes_out(&now), Some(4), "the organization has a newer one and refuses it");
        assert_eq!(written.words(), words("alice", "Counts ducks"));
        assert_eq!(written.goes_out(&now), None, "now they know");
        // The same words are no clash.
        let mut same = Written::new(&words("alice", "Counts herons"), 4);
        same.types("alice", "Counts owls ");
        assert_eq!(same.goes_out(&now), None);
    }

    #[test]
    fn what_is_typed_while_it_is_saved_stays() {
        let mut written = Written::new(&words("alice", ""), 1);
        written.types("alice a.", "");
        let sent = written.words();
        written.types("alice a. b.", "Herons");
        // The organization has what was sent.
        written.stands_on(&sent);
        written.follow(&sent);
        assert_eq!(written.words(), words("alice a. b.", "Herons"));
        assert_eq!(written.words().change(&sent), change(Some("alice a. b."), Some("Herons")));
    }
}

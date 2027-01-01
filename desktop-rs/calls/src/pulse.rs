//! Notices that nothing comes any more. The library says that a line broke
//! only after a quarter of a minute, and of the other person the media server
//! says it even later.

/// How much has come so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Arrived {
    /// Of anything, from the media server itself too.
    pub all: u64,
    /// Of the other person's voice. Something of it comes several times a
    /// second, also while they say nothing. None while it is turned off.
    pub theirs: Option<u64>,
}

/// On whose line nothing comes any more.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Dead {
    pub mine: bool,
    pub theirs: bool,
}

/// So many times in a row nothing came. While both are quiet, the media
/// server itself is heard only every second or third time.
const MINE: u32 = 4;
/// So many times something came, and nothing of the other person.
const THEIRS: u32 = 3;

/// It is told once a second how much has come.
#[derive(Default)]
pub(crate) struct Pulse {
    last: Option<Arrived>,
    mine: u32,
    theirs: u32,
}

impl Pulse {
    pub fn beat(&mut self, now: Arrived) -> Dead {
        let before = self.last.replace(now);
        if before.is_some_and(|before| before.all == now.all) {
            // How the other person is, nobody can tell while nothing comes.
            self.mine += 1;
        } else {
            self.mine = 0;
            let quiet = now.theirs.is_some() && before.is_some_and(|before| before.theirs == now.theirs);
            self.theirs = if quiet { self.theirs + 1 } else { 0 };
        }
        Dead { mine: self.mine >= MINE, theirs: self.theirs >= THEIRS }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What it says each time.
    fn said(beats: &[(u64, Option<u64>)]) -> Vec<&'static str> {
        let mut pulse = Pulse::default();
        let mut beat = |(all, theirs): &(u64, Option<u64>)| match pulse.beat(Arrived { all: *all, theirs: *theirs }) {
            Dead { mine: true, .. } => "mine",
            Dead { theirs: true, .. } => "theirs",
            Dead { .. } => "",
        };
        beats.iter().map(&mut beat).collect()
    }

    #[test]
    fn a_line_on_which_nothing_comes_is_dead_until_something_does() {
        let there = Some(9);
        let beats = [(10, Some(5)), (20, there), (20, there), (20, there), (20, there), (20, there), (20, there), (31, Some(12)), (40, Some(20))];
        assert_eq!(said(&beats), ["", "", "", "", "", "mine", "mine", "", ""]);
    }

    #[test]
    fn the_other_one_is_cut_off_when_everything_comes_but_them() {
        let gone = Some(5);
        let beats = [(10, gone), (20, gone), (30, gone), (40, gone), (50, gone), (60, Some(9))];
        assert_eq!(said(&beats), ["", "", "", "theirs", "theirs", ""]);
    }

    /// When the line is back, the other person is heard a moment later.
    #[test]
    fn nobody_is_said_to_be_gone_for_what_this_line_did() {
        let there = Some(5);
        let beats = [(10, there), (10, there), (10, there), (10, there), (12, there), (30, Some(9))];
        assert_eq!(said(&beats), [""; 6]);
    }

    #[test]
    fn quiet_is_no_loss() {
        let beats = [(10, Some(5)), (10, Some(5)), (11, Some(6)), (11, Some(6)), (11, Some(6)), (12, Some(7))];
        assert_eq!(said(&beats), [""; 6]);
    }

    /// Nothing comes of somebody who turned their microphone off.
    #[test]
    fn a_microphone_that_is_off_is_no_loss() {
        let beats = [(10, Some(5)), (20, None), (30, None), (40, None), (50, None), (60, Some(5)), (70, Some(5)), (80, Some(5)), (90, Some(6))];
        assert_eq!(said(&beats), [""; 9]);
    }

    /// Another way in counts from the beginning.
    #[test]
    fn less_than_before_is_something_new() {
        let beats = [(900, Some(500)), (3, Some(1)), (20, Some(9))];
        assert_eq!(said(&beats), [""; 3]);
    }
}

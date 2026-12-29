//! A single pending snapshot per reader. Persistence of settled words and the
//! decision to await a reading belong to the adapter.
pub(crate) mod brief;
pub(crate) mod inspector;
pub(crate) use brief::{Brief, Reading};

#[derive(Default)]
pub(crate) struct Stream<T> {
    pub revision: u64,
    pub unsettled: String,
    pending: Option<T>,
}

impl<T> Stream<T> {
    pub fn offer(&mut self, revision: u64, unsettled: &str, value: T) -> bool {
        if revision <= self.revision {
            return false;
        }
        self.revision = revision;
        self.unsettled = unsettled.to_owned();
        self.pending = Some(value);
        true
    }

    pub fn take(&mut self) -> Option<(u64, T)> {
        self.pending.take().map(|v| (self.revision, v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_snapshots_replace_interim_and_only_latest_is_taken() {
        let mut stream = Stream::default();
        assert!(stream.offer(1, "first", 1));
        assert_eq!(stream.take(), Some((1, 1)));
        assert!(stream.offer(2, "wrong", 2));
        assert!(stream.offer(4, "corrected", 4));
        assert!(!stream.offer(3, "late", 3));
        assert_eq!(stream.take(), Some((4, 4)));
        assert_eq!(stream.unsettled, "corrected");
        assert_eq!(stream.take(), None);
        assert!(stream.offer(5, "", 5));
        assert!(stream.unsettled.is_empty());
    }

    #[test]
    fn immutable_brief_excludes_superseded_work() {
        let mut brief = Brief::default();
        let old = brief.start(1, "read", "old", None);
        let child = brief.start(2, "delegate", "verify", None);
        let file = brief.start(2, "read", "fact", None);
        brief.finish(&file, Ok("evidence".into()));
        brief.finish(&old, Ok("stale".into()));
        let frozen = brief.snapshot(2);
        assert_eq!(frozen["pending"], serde_json::json!([child]));
        assert!(frozen.to_string().contains("evidence"));
        assert!(!frozen.to_string().contains("stale"));
        brief.finish(&child, Ok("done".into()));
        assert_ne!(frozen, brief.snapshot(2));
        assert_eq!(frozen["pending"][0], child);
    }
}

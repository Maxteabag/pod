//! Who had a part in what a page of one's own says. Its Host shows its owner
//! what others in an organization made of it too, also once it is shared no
//! more, and says of each version whether they had a part in it. The row says
//! no more than which version it is of. So a later version is read as what it
//! is, and that it is somebody else's is kept beside its text, never in the
//! row, where the page could say it of itself.

use clarp_core::artifact_summary as summary;
use clarp_core::json::Object;
use clarp_core::own_sharing::OwnShare;
use clarp_core::versions::later_version;
use serde_json::Value;

use super::id_of;
use crate::Engine;

/// Nobody else had a part in a first version. Of a later one this says nothing.
pub(super) fn of_row(row: &Value) -> Option<bool> {
    later_version(row).is_none().then_some(false)
}

/// What the answer about one version says.
pub(crate) fn of_version(answer: &Object) -> bool {
    answer.get("revision").is_some_and(|version| version["others"] == true)
}

/// Where nobody says it, they may have had for as long as they can change it,
/// and never in the first version.
pub(super) fn where_unsaid(row: &Value) -> bool {
    later_version(row).is_some() && OwnShare::of(row).is_some()
}

impl Engine {
    /// Whether somebody else may have written what this artifact of this Host
    /// says.
    pub fn may_be_by_others(&self, row: &Value) -> bool {
        let Some(marker) = summary::content_marker(row) else { return where_unsaid(row) };
        let s = &self.artifact_summary;
        let key = summary::content_key(&s.scope, id_of(row), marker.updated_at, &marker.version);
        later_version(row).is_some() && s.cache.peek(&key).and_then(|entry| entry.others) != Some(false)
    }

    /// The version of a page that is open, just read whole because it changed.
    /// What stands there stays until it is known who wrote this one.
    pub(crate) fn version_to_ask_about(&self, item: &Value) -> Option<u64> {
        let (s, id) = (&self.artifact_summary, id_of(item));
        let open = s.wanted.contains(id) || s.in_view.as_deref() == Some(id);
        later_version(item).filter(|_| open && self.puts_aside(item))
    }
}

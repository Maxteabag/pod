//! What is known better of a membership than when it was joined.

use serde_json::Value;

use super::{Joined, Membership, Orgs, held};
use crate::org::server::OrgRefusal;

impl Orgs {
    /// Takes down what the owner is called in an organization, and is there, as its server tells
    /// of them. For the one the Host was started for it is known until the Host ends.
    pub(in crate::org) fn is_called(
        &self,
        member: &Membership,
        me: &Value,
    ) -> Result<(), OrgRefusal> {
        self.amended(member, |joined| {
            let known = (joined.display_name.clone(), joined.role.clone());
            if me["user_id"].as_str() != Some(&joined.user_id) {
                return false;
            }
            for (now, key) in [
                (&mut joined.display_name, "display_name"),
                (&mut joined.role, "role"),
            ] {
                if let Some(said) = me[key].as_str() {
                    said.clone_into(now);
                }
            }
            known != (joined.display_name.clone(), joined.role.clone())
        })
    }

    /// Takes down what this computer is known by in an organization, where that was not said when
    /// it signed in.
    pub(in crate::org) fn is_known_as(
        &self,
        member: &Membership,
        host_id: &str,
    ) -> Result<(), OrgRefusal> {
        self.amended(member, |joined| {
            let unknown = joined.host_id.is_none();
            joined.host_id.get_or_insert_with(|| host_id.to_owned());
            unknown
        })
    }

    /// Writes down what is known better of a membership. `change` says whether anything is.
    fn amended(
        &self,
        member: &Membership,
        change: impl FnOnce(&mut Joined) -> bool,
    ) -> Result<(), OrgRefusal> {
        let one = held(&self.0.writing);
        let mut joined = member.joined();
        if member.has_left() || !change(&mut joined) {
            return Ok(());
        }
        if self.member(&joined.org_id).is_some() {
            self.keep(&one, |file| {
                file.orgs.insert(joined.org_id.clone(), joined.clone());
            })?;
        }
        member.joined_as(joined);
        Ok(())
    }
}

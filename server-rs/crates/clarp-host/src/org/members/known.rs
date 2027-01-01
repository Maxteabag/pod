//! What is known better of a membership than when it was joined.

use serde_json::Value;

use super::{Joined, Membership, Orgs, held};
use crate::org::server::OrgRefusal;

impl Orgs {
    /// Takes down what the owner is called in an organization, and is there, and what this computer
    /// is known by, as its server tells of them. For the one the Host was started for it is known
    /// until the Host ends.
    pub(in crate::org) fn is_called(
        &self,
        member: &Membership,
        me: &Value,
    ) -> Result<(), OrgRefusal> {
        self.amended(member, |joined| {
            let told = |joined: &Joined| {
                let (name, role) = (joined.display_name.clone(), joined.role.clone());
                (name, role, joined.host_id.clone())
            };
            let known = told(joined);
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
            // It is said to this computer's own sign-in, and not to one of the owner in person.
            if let Some(said) = me["host_id"].as_str() {
                joined.host_id = Some(said.to_owned());
            }
            known != told(joined)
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

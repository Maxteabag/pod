//! What an organization is called, for the owner of this computer to read: its id says nothing to
//! them. Whoever sets one up chooses its name, and may take the name of another.

use clarp_org::{NAME_CHARS, plain_name};

use super::Orgs;
use crate::org::left;
use crate::org::says::alike;

impl Orgs {
    /// Of several here that go by one name, each is told with where it is reached.
    /// One that was left has the name that it had, for as long as an agent here works for it.
    pub(crate) fn called(&self, org_id: &str) -> Option<String> {
        let Some(here) = self.reach(org_id) else {
            return left::name(&self.folder(org_id)?);
        };
        let here = here.joined();
        let name = Some(here.org_name).filter(|name| !name.trim().is_empty())?;
        let others = self.all().into_iter().map(|other| other.joined());
        let mut others = others.filter(|other| other.org_id != org_id);
        match others.any(|other| alike(&other.org_name) == alike(&name)) {
            true => Some(at(&name, &here.url)),
            false => Some(name),
        }
    }
}

/// A name with where that is reached. Where both are too long for a name ([`plain_name`]), the name
/// is what gives way: the other one tells two of them apart.
fn at(name: &str, url: &str) -> String {
    let Some(there) = reached_at(url) else {
        return name.to_owned();
    };
    let room = NAME_CHARS.saturating_sub(there.chars().count() + 3);
    let name: String = plain_name(name).chars().take(room).collect();
    format!("{} ({there})", name.trim_end())
}

fn reached_at(url: &str) -> Option<String> {
    let url = url::Url::parse(url).ok()?;
    let port = url.port().map(|port| format!(":{port}"));
    let (host, port) = (url.host_str()?, port.unwrap_or_default());
    Some(format!("{host}{port}{}", url.path().trim_end_matches('/')))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use axum::http::Method;
    use serde_json::Value;

    use super::*;
    use crate::org::testing::{Host, OrgServer, done};

    #[tokio::test]
    async fn two_organizations_of_one_name_are_told_apart_by_where_they_are_reached() {
        let host = Host::new("orgs-one-name").await;
        let orgs = [
            ("org-alpha", "Acme"),
            ("org-beta", " ACME"),
            ("org-gamma", "Gamma"),
        ];
        let orgs = orgs.map(|(org_id, name)| {
            let org = OrgServer::start(org_id);
            org.goes_by_name(name);
            org.person("alice", "member");
            org
        });
        for org in &orgs {
            host.joins(org, "usr-alice").await;
        }
        let called = |org_id: &str| host.app.org.called(org_id).unwrap();
        let there = |org: &OrgServer| org.url.replace("http://", "");
        let [alpha, beta, _] = &orgs;
        assert_eq!(called("org-alpha"), format!("Acme ({})", there(alpha)));
        assert_eq!(called("org-beta"), format!("ACME ({})", there(beta)));
        assert_eq!(called("org-gamma"), "Gamma");
        assert_eq!(host.app.org.called("org-other"), None);

        // Once one of them is left, the other is the only one of that name.
        done(
            host.asks(Method::DELETE, "/orgs/org-beta", Value::Null)
                .await,
        );
        assert_eq!(called("org-alpha"), "Acme");
    }

    #[test]
    fn where_it_is_reached_is_told_whole_beside_a_long_name() {
        let long = "An organization with a name ".repeat(4);
        let told = at(&long, "https://pod.acme.example.test:8443/one/");
        assert!(
            told.ends_with(" (pod.acme.example.test:8443/one)"),
            "{told}"
        );
        assert!(told.starts_with("An organization with a name An"), "{told}");
        assert_eq!(plain_name(&told), told);
        assert_eq!(
            at("Acme", "https://acme.example.test"),
            "Acme (acme.example.test)"
        );
        assert_eq!(at("Acme", "nowhere"), "Acme");
    }
}

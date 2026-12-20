//! Authenticated janitor attribution and residency admission.

use axum::http::HeaderMap;
use org_core::models::Tier;
use org_core::{ApiError, Principal};
use rusqlite::Connection;

use super::{config::Adapter, forbidden, Service};

#[derive(Clone)]
pub(super) struct Tag {
    pub module: String,
    pub janitor: String,
    pub tier: Tier,
    ceiling: Tier,
}

impl Tag {
    pub fn read(headers: &HeaderMap, service: Service) -> Result<Option<Self>, ApiError> {
        const NAMES: [&str; 4] = [
            "x-pod-module-id",
            "x-pod-janitor-id",
            "x-pod-janitor-tier",
            "x-pod-janitor-ceiling",
        ];
        if !NAMES.iter().any(|name| headers.contains_key(*name)) {
            return Ok(None);
        }
        let read = |name| {
            let mut values = headers.get_all(name).iter();
            let value = values.next().and_then(|value| value.to_str().ok());
            value
                .filter(|_| values.next().is_none())
                .ok_or_else(forbidden)
        };
        let module = read(NAMES[0])?;
        let janitor = read(NAMES[1])?;
        let tier = parse_tier(read(NAMES[2])?).ok_or_else(forbidden)?;
        let ceiling = parse_tier(read(NAMES[3])?).ok_or_else(forbidden)?;
        if service != Service::Chat
            || !matches!(
                (module, janitor),
                ("intentions", "capture") | ("stories", "storyteller")
            )
            || tier > ceiling
        {
            return Err(forbidden());
        }
        Ok(Some(Self {
            module: module.into(),
            janitor: janitor.into(),
            tier,
            ceiling,
        }))
    }

    pub fn check(
        &self,
        conn: &Connection,
        principal: &Principal,
        adapter: &Adapter,
        profile: &org_core::ModelProfile,
        org_name: &str,
    ) -> Result<(), ApiError> {
        let inferred = |local_only, residency: Option<Tier>| {
            if local_only {
                Tier::Local
            } else {
                residency.unwrap_or(Tier::Global)
            }
        };
        if inferred(adapter.local_only, adapter.residency) != self.tier
            || inferred(profile.local_only, profile.residency) != self.tier
            || (self.tier == Tier::Local && !adapter.local_only)
            || self.tier > self.ceiling
        {
            return Err(forbidden());
        }
        let policies = crate::policy::resolve_modules(conn, principal, org_name)?;
        if policies.get(&self.module).is_some_and(|policy| {
            policy.management == org_core::models::Management::OrgBlocked
                || !policy.permits_tier(self.tier)
        }) {
            return Err(forbidden());
        }
        Ok(())
    }
}

fn parse_tier(raw: &str) -> Option<Tier> {
    match raw {
        "local" => Some(Tier::Local),
        "eu" => Some(Tier::Eu),
        "global" => Some(Tier::Global),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storyteller_requires_its_own_module_and_an_admitted_chat_tier() {
        let mut headers = HeaderMap::new();
        headers.insert("x-pod-module-id", "stories".parse().unwrap());
        headers.insert("x-pod-janitor-id", "storyteller".parse().unwrap());
        headers.insert("x-pod-janitor-tier", "eu".parse().unwrap());
        headers.insert("x-pod-janitor-ceiling", "eu".parse().unwrap());
        let tag = Tag::read(&headers, Service::Chat).unwrap().unwrap();
        assert_eq!(tag.module, "stories");
        assert_eq!(tag.janitor, "storyteller");
        assert!(Tag::read(&headers, Service::Stt).is_err());
        headers.insert("x-pod-janitor-ceiling", "local".parse().unwrap());
        assert!(Tag::read(&headers, Service::Chat).is_err());
        headers.insert("x-pod-janitor-ceiling", "eu".parse().unwrap());
        headers.insert("x-pod-module-id", "intentions".parse().unwrap());
        assert!(Tag::read(&headers, Service::Chat).is_err());
        headers.insert("x-pod-janitor-id", "capture".parse().unwrap());
        assert!(Tag::read(&headers, Service::Chat).is_ok());
    }
}

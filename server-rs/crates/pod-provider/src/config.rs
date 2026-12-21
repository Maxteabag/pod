use crate::{Error, Result, https};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{collections::HashSet, fs, path::Path};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub connectors: Vec<Connector>,
    #[serde(default)]
    pub prune: bool,
}
fn yes() -> bool {
    true
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Connector {
    id: String,
    #[serde(default)]
    name: String,
    url: String,
    client_id: Option<String>,
    issuer: Option<String>,
    #[serde(default)]
    scopes: Vec<String>,
    #[serde(default)]
    read_only_tools: Vec<String>,
    #[serde(default = "yes")]
    require_approval_for_writes: bool,
}
fn connector_id(s: &str) -> bool {
    !matches!(s, "" | "." | "..")
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}
impl Catalog {
    pub fn validate(&self) -> Result<()> {
        let mut unique = HashSet::new();
        for c in &self.connectors {
            if !connector_id(&c.id)
                || c.id == "apply"
                || !unique.insert(&c.id)
                || c.name.len() > 256
                || c.name.chars().any(char::is_control)
                || c.client_id
                    .as_ref()
                    .is_some_and(|s| s.is_empty() || s.chars().any(char::is_control))
                || c.read_only_tools.iter().any(|id| !connector_id(id))
                || c.scopes.iter().any(|s| {
                    s.is_empty() || !s.bytes().all(|b| matches!(b,0x21|0x23..=0x5b|0x5d..=0x7e))
                })
                || std::iter::once(&c.url)
                    .chain(&c.issuer)
                    .any(|s| !https(s) || s.contains('?'))
            {
                return Err(Error::Invalid);
            }
        }
        Ok(())
    }
}
pub fn load<T: DeserializeOwned>(path: impl AsRef<Path>) -> Result<T> {
    let s = fs::read_to_string(&path).map_err(|_| Error::Storage)?;
    if path.as_ref().extension().is_some_and(|x| x == "json") {
        serde_json::from_str(&s).map_err(|_| Error::Invalid)
    } else {
        toml::from_str(&s).map_err(|_| Error::Invalid)
    }
}

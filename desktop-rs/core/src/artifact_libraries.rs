//! Wire contract for Host-wide artifact libraries.

use serde_json::Value;

use crate::json::Object;

pub const PATH: &str = "/artifact-libraries";
pub const FEATURE: &str = "artifact_libraries";
pub const CHANGED: &str = "artifact_libraries_changed";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Library {
    pub library_id: String,
    pub kind: Kind,
    pub name: String,
    pub artifact_count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Custom,
    Agent,
}

impl Library {
    pub fn from_wire(row: &Value) -> Option<Self> {
        let kind = match row["kind"].as_str()? {
            "custom" => Kind::Custom,
            "agent" => Kind::Agent,
            _ => return None,
        };
        Some(Self {
            library_id: row["library_id"].as_str()?.to_owned(),
            kind,
            name: row["name"].as_str()?.to_owned(),
            artifact_count: usize::try_from(row["artifact_count"].as_u64()?).ok()?,
        })
    }
}

pub fn offered(info: &Object) -> bool {
    info.get("contract")
        .and_then(|contract| contract["host"].as_u64())
        .is_some_and(|v| v >= 268)
        && info
            .get("capabilities")
            .and_then(|caps| caps["features"].as_array())
            .is_some_and(|flags| flags.iter().any(|flag| flag == FEATURE))
}

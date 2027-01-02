//! Portable source only. No deployment or execution happens during review.
use super::*;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Definition {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub personality: String,
    #[serde(default)]
    pub voice_id: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub requirements: Requirements,
    pub schedule: Option<Task>,
}
#[derive(Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(super) struct Requirements {
    #[serde(default)]
    programs: Vec<String>,
    #[serde(default)]
    logins: Vec<String>,
    #[serde(default)]
    paid_services: Vec<String>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Task {
    pub name: String,
    pub cron: String,
    pub prompt: String,
}
pub(crate) struct Reviewed {
    pub(super) manifest: Definition,
    pub(crate) files: Files,
    pub(crate) digest: String,
    pub(super) text: BTreeMap<String, String>,
}

impl Reviewed {
    pub(crate) fn parse(files: Files) -> Result<Self> {
        let mut names = BTreeSet::new();
        let mut text = BTreeMap::new();
        let mut hash = Sha256::new();
        let mut size = 0;
        for (name, encoded) in &files {
            if !package::valid_path(name)
                || !names.insert(name.to_ascii_lowercase())
                || !matches!(
                    name.as_str(),
                    "agent.toml" | "instructions.md" | "first.md" | "picture.png" | "CHANGELOG.md"
                ) && !["skills/", "files/", "dashboard/"]
                    .iter()
                    .any(|prefix| name.starts_with(prefix))
            {
                return Err(bad("invalid_agent_file"));
            }
            let bytes = decode(encoded)?;
            size += bytes.len();
            if size > package::LIMIT {
                return Err(bad("package_too_large"));
            }
            if name == "picture.png" {
                if !package::picture(name, &bytes, &mut 67_108_864) {
                    return Err(bad("invalid_agent_picture"));
                }
                clarp_kernel::personas::picture(encoded).map_err(bad)?;
            } else if let Some(value) = package::plain(&bytes) {
                text.insert(name.clone(), value.to_owned());
            } else if !name.starts_with("files/") && !name.starts_with("dashboard/assets/") {
                return Err(bad("unreadable_agent_source"));
            }
            for part in [name.as_bytes(), bytes.as_slice()] {
                hash.update((part.len() as u64).to_be_bytes());
                hash.update(part);
            }
        }
        for name in &names {
            if name
                .match_indices('/')
                .any(|(i, _)| names.contains(&name[..i]))
            {
                return Err(bad("overlapping_files"));
            }
        }
        let manifest: Definition = toml::from_str(
            text.get("agent.toml")
                .ok_or_else(|| bad("agent.toml required"))?,
        )
        .map_err(|e| bad(e.to_string()))?;
        if manifest.name.trim().is_empty()
            || manifest.version.trim().is_empty()
            || !package::readable(&json!(manifest))
        {
            return Err(bad("invalid_agent_definition"));
        }
        clarp_kernel::personas::whole_personality(&manifest.personality).map_err(bad)?;
        if let Some(task) = &manifest.schedule {
            clarp_schedules::parse(&task.cron).map_err(bad)?;
            if task.prompt.trim().is_empty() {
                return Err(bad("schedule prompt required"));
            }
        }
        if files.keys().any(|s| s.starts_with("dashboard/")) {
            let source = text
                .get("dashboard/dashboard.json")
                .ok_or_else(|| bad("dashboard/dashboard.json required"))?;
            clarp_dashboards::store::parse_upsert(source.as_bytes())
                .map_err(|_| bad("invalid dashboard"))?;
        }
        for path in files.keys().filter(|p| p.starts_with("skills/")) {
            let skill = path.split('/').nth(1).unwrap_or_default();
            if !text.contains_key(&format!("skills/{skill}/SKILL.md")) {
                return Err(bad("skill needs SKILL.md"));
            }
        }
        Ok(Self {
            files,
            manifest,
            text,
            digest: format!("{:x}", hash.finalize()),
        })
    }
    pub(crate) fn view(&self) -> Value {
        json!({"manifest":self.manifest,"digest":self.digest,"files":self.files,"text":self.text,
            "request_id":crate::ids::hex(16),"author_verified":false,
            "access":"This agent can use your usual tools, change files, run commands and send information through your accounts.",
            "schedule_enabled_on_add":self.manifest.schedule.is_some()})
    }
}

pub(crate) fn decode(s: &str) -> Result<Vec<u8>> {
    STANDARD.decode(s).map_err(|_| bad("invalid_base64"))
}

pub(crate) fn initial(name: &str, personality: &str, voice: &str) -> Result<Files> {
    let manifest = Definition {
        name: name.into(),
        version: "1.0.0".into(),
        personality: personality.into(),
        voice_id: voice.into(),
        tags: vec![],
        requirements: Requirements::default(),
        schedule: None,
    };
    let source = toml::to_string_pretty(&manifest).map_err(disk)?;
    Ok(Files::from([
        ("agent.toml".into(), STANDARD.encode(source)),
        ("first.md".into(), String::new()),
        ("instructions.md".into(), String::new()),
        ("CHANGELOG.md".into(), String::new()),
    ]))
}

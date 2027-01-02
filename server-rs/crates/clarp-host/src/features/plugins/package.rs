//! Never extract an archive. The approved object is the sorted map of exact file contents,
//! independent of compression, timestamps and the root folder name.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use std::io::{Cursor, Read, Write};
use std::path::Path;
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

pub(crate) type Files = BTreeMap<String, String>;
const ROOT: &str = "pod-plugin.toml";
pub(crate) const LIMIT: usize = 16 * 1024 * 1024;

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct Package {
    pub schema: u32,
    // Reserved for a future verified envelope. Never accept an unverified signature.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub icon: String,
    pub access: Access,
    pub janitors: Vec<Job>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dashboards: Vec<Dashboard>,
}
#[derive(Deserialize, Serialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Dashboard {
    pub id: String,
    pub kind: String,
    pub generator: String,
    pub refresh: String,
    pub actions: Vec<String>,
    pub history_hours: u32,
    #[serde(default)]
    pub default_backend: String,
    #[serde(default)]
    pub default_model: String,
    #[serde(default)]
    pub default_effort: String,
    #[serde(default)]
    pub git_commits: bool,
}
#[derive(Deserialize, Serialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Access {
    #[serde(default)]
    pub read: Vec<String>,
    #[serde(default)]
    pub wake: Vec<String>,
    #[serde(default)]
    pub web: bool,
}
impl Access {
    pub fn background(&self) -> bool {
        self.read.iter().any(|v| v == "background_work")
    }
}
#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct Job {
    pub id: String,
    pub hook: String,
    pub interval_seconds: u64,
    pub default_tier: String,
    pub prompt_file: String,
    #[serde(default)]
    pub options: Vec<Value>,
}
pub(super) struct Bundle {
    pub files: Files,
    pub package: Package,
    pub prompt: String,
    pub digest: String,
}
pub(crate) fn valid_path(name: &str) -> bool {
    !name.is_empty()
        && name.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with('.')
                && !part.ends_with('.')
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
        })
}
fn hidden() -> Option<&'static regex::Regex> {
    static INVISIBLE: std::sync::OnceLock<std::result::Result<regex::Regex, regex::Error>> =
        std::sync::OnceLock::new();
    INVISIBLE
        .get_or_init(|| {
            regex::Regex::new(
                r"[\p{Default_Ignorable_Code_Point}\p{Cf}\p{Cc}&&[^\n\r\t\u{200C}\u{200D}]]",
            )
        })
        .as_ref()
        .ok()
}
pub(crate) fn visible(text: &str) -> String {
    let Some(pattern) = hidden() else {
        return text.escape_debug().to_string();
    };
    pattern
        .replace_all(text, |m: &regex::Captures<'_>| {
            format!("[U+{:04X}]", m[0].chars().next().unwrap_or_default() as u32)
        })
        .into_owned()
}
pub(crate) fn plain(bytes: &[u8]) -> Option<&str> {
    let pattern = hidden()?;
    std::str::from_utf8(bytes)
        .ok()
        .filter(|s| !pattern.is_match(s))
}
pub(crate) fn readable(value: &Value) -> bool {
    match value {
        Value::String(v) => plain(v.as_bytes()).is_some(),
        Value::Object(m) => m
            .iter()
            .all(|(k, v)| plain(k.as_bytes()).is_some() && readable(v)),
        Value::Array(a) => a.iter().all(readable),
        _ => true,
    }
}
pub(crate) fn picture(name: &str, bytes: &[u8], remaining: &mut u64) -> bool {
    let Some(format) = image::ImageFormat::from_path(name).ok() else {
        return false;
    };
    if !matches!(
        format,
        image::ImageFormat::Png | image::ImageFormat::Jpeg | image::ImageFormat::WebP
    ) || image::guess_format(bytes).ok() != Some(format)
    {
        return false;
    }
    let Ok((width, height)) =
        image::ImageReader::with_format(Cursor::new(bytes), format).into_dimensions()
    else {
        return false;
    };
    let Some(left) = remaining.checked_sub(u64::from(width) * u64::from(height)) else {
        return false;
    };
    *remaining = left;
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(64 * 1024 * 1024);
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    reader.limits(limits);
    reader.decode().is_ok()
}
fn decode(s: &str) -> Result<Vec<u8>> {
    STANDARD.decode(s).map_err(|_| bad("invalid_base64"))
}
pub(super) fn extract(files: &Files, key: &str) -> Result<String> {
    let bytes = decode(files.get(key).ok_or_else(|| bad("missing_file"))?)?;
    plain(&bytes)
        .map(str::to_owned)
        .ok_or_else(|| bad("unreadable_text"))
}
impl Bundle {
    pub fn parse(files: Files) -> Result<Self> {
        let b = Self::inspect(files, true)?;
        if !b.package.dashboards.is_empty() {
            return Err(bad("Dashboard code must come from your own Host folder"));
        }
        Ok(b)
    }
    pub fn inspect(files: Files, validate_assets: bool) -> Result<Self> {
        let text = extract(&files, ROOT)?;
        let package: Package =
            toml::from_str(&text).map_err(|e| bad(&format!("Invalid pod-plugin.toml: {e}")))?;
        if !readable(&json!(package)) {
            return Err(bad("The manifest contains invisible text"));
        }
        if package.signature.is_some() {
            return Err(bad("This Pod cannot verify signatures"));
        }
        // V1 understands one scheduled janitor. Future package parts can share
        // the file review and access diff, but unknown parts never install.
        let [j] = package.janitors.as_slice() else {
            return Err(bad("unsupported_janitors"));
        };
        let valid = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b))
        };
        if package.schema != 1
            || !package.id.contains('.')
            || !package.id.split('.').all(valid)
            || !valid(&j.id)
            || package.name.trim().is_empty()
            || package.name.chars().any(char::is_control)
            || package.version.trim().is_empty()
            || package.version.chars().any(char::is_control)
            || !package
                .access
                .read
                .iter()
                .any(|v| v == "personal_chat_messages")
            || j.hook != "interval"
            || j.default_tier != "deep"
            || j.interval_seconds == 0
            || i64::try_from(j.interval_seconds)
                .ok()
                .and_then(|v| v.checked_mul(1000))
                .is_none()
            || !j.prompt_file.ends_with(".md")
            || package.access.read.iter().any(|s| {
                s != "personal_chat_messages"
                    && (s != "background_work" || package.dashboards.is_empty())
            })
            || package
                .access
                .wake
                .iter()
                .any(|s| s != "source_agent" || package.access.read.is_empty())
        {
            return Err(bad("unsupported_manifest"));
        }
        let generator = match package.dashboards.as_slice() {
            [] => None,
            [page]
                if clarp_dashboards::valid_id(&page.id)
                    && page.history_hours > 0
                    && (page.default_backend.is_empty()
                        || crate::proactive::PROVIDERS
                            .contains(&page.default_backend.as_str()))
                    && package.access.wake.is_empty()
                    && !package.access.web
                    && page.kind == "native"
                    && page.refresh == "on_publish"
                    && page.generator.ends_with(".sh")
                    && !page.generator.contains('/')
                    && page.actions.iter().all(|a| valid(a))
                    && !extract(&files, &page.generator)?.trim().is_empty() =>
            {
                Some(&page.generator)
            }
            _ => return Err(bad("Invalid native dashboard declaration")),
        };
        super::options::validate(&j.options)?;
        let prompt = extract(&files, &j.prompt_file)?;
        if prompt.trim().is_empty() {
            return Err(bad("empty_prompt"));
        }
        let mut hash = Sha256::new();
        let mut total = 0;
        // The same aggregate decoded RGBA budget as a single image.
        let mut pixels = 64 * 1024 * 1024 / 4u64;
        let mut names = std::collections::BTreeSet::new();
        for (name, encoded) in &files {
            let bytes = decode(encoded)?;
            total += bytes.len();
            if total > LIMIT || !valid_path(name) || !names.insert(name.to_ascii_lowercase()) {
                return Err(bad("invalid_package_path_or_size"));
            }
            if name != ROOT
                && name != &j.prompt_file
                && Some(name) != generator
                && !(name.starts_with("assets/")
                    && (!validate_assets || picture(name, &bytes, &mut pixels)))
            {
                return Err(bad("unsupported_file"));
            }
            for value in [name.as_bytes(), bytes.as_slice()] {
                hash.update((value.len() as u64).to_be_bytes());
                hash.update(value);
            }
        }
        Ok(Self {
            package,
            files,
            prompt,
            digest: format!("{:x}", hash.finalize()),
        })
    }
    pub fn source(&self) -> Value {
        let text: BTreeMap<_, _> = self
            .files
            .iter()
            .filter_map(|(name, encoded)| {
                let bytes = STANDARD.decode(encoded).ok()?;
                Some((name, plain(&bytes)?.to_owned()))
            })
            .collect();
        let visible: BTreeMap<_, _> = text
            .iter()
            .map(|(k, v)| {
                (
                    k,
                    v.replace('\u{200c}', "[ZWNJ]").replace('\u{200d}', "[ZWJ]"),
                )
            })
            .collect();
        json!({"digest":self.digest,"files":self.files,"text":text,"visible_text":visible})
    }
    pub fn preview(&self, previous: Option<&Bundle>) -> Value {
        let mut changes = Vec::new();
        let old = previous.map(|b| &b.files);
        for (path, data) in &self.files {
            let before = old.and_then(|m| m.get(path));
            if before != Some(data) {
                changes.push(json!({"path":path,"change":if before.is_none(){"added"}else{"modified"},"before":before,"after":data}));
            }
        }
        if let Some(old) = old {
            for (path, data) in old {
                if !self.files.contains_key(path) {
                    changes.push(json!({"path":path,"change":"removed","before":data}));
                }
            }
        }
        let access = &self.package.access;
        let mut grants = Vec::new();
        if access.web && previous.is_none_or(|b| !b.package.access.web) {
            grants.push(
                "Search the web and read public pages. Queries and page addresses leave Pod.",
            );
        }
        if !access.read.is_empty() && previous.is_none_or(|b| b.package.access.read.is_empty()) {
            grants
                .push("Read new personal messages except private, organization and excluded chats");
        }
        let background = "It can read work by your helpers, scheduled tasks and goals.";
        if access.background() && previous.is_none_or(|b| !b.package.access.background()) {
            grants.push(background);
        }
        if !access.wake.is_empty() && previous.is_none_or(|b| b.package.access.wake.is_empty()) {
            grants.push("Wake your agent in the original chat during allowed hours");
        }
        let seconds = self.package.janitors[0].interval_seconds;
        let cadence = match seconds {
            1 => "second".to_owned(),
            60 => "minute".to_owned(),
            n if n.is_multiple_of(60) => format!("{} minutes", n / 60),
            n => format!("{n} seconds"),
        };
        let mut disclosures=vec![
            format!("{} · Unverified",self.package.version),
            "Claude or Codex reads your messages and the replies, except in private, organization and excluded chats.".to_string(),
            format!("Every {cadence} it looks for new messages and updates its private notes."),
        ];
        if access.web {
            disclosures.push("It searches the web and opens public pages.".into());
        }
        if access.web && !access.read.is_empty() {
            disclosures.push(
                "Can read your chats and open web pages, so it could send what it reads to others."
                    .into(),
            );
        }
        if !access.wake.is_empty() {
            disclosures.push(if access.web {
                "It can write to one of your agents, and that agent can use all its tools. Web pages and other chats can influence what it writes."
            }else{
                "It can write to one of your agents, and that agent can use all its tools. Other chats can influence what it writes."
            }.into());
        }
        if let Some(page) = self.package.dashboards.first() {
            disclosures[1] = format!(
                "The first briefing can read {} hours of personal chats before activation. Every {cadence} it checks for new activity. Private, organization and excluded chats stay out.",
                page.history_hours
            );
            disclosures[2]="Claude, Codex or Gemini through Antigravity can prepare the briefing. Antigravity can search the web.".to_owned();
            if access.background() {
                disclosures.push(background.to_owned());
            }
            if page.git_commits {
                disclosures
                    .push("Git history is per folder. Commits from other agents, including private or excluded agents sharing a folder, can appear.".into());
            }
            disclosures.insert(0,"Your dashboard code runs with your usual access on this computer. It can read files, use accounts and run commands.".to_owned());
        }
        if previous.is_none() {
            disclosures.push("Stays off until you turn it on.".into());
        }
        let source = self.source();
        let change = previous.map(|old| {
            let version = |v: &str| {
                v.split('.')
                    .map(str::parse::<u64>)
                    .collect::<std::result::Result<Vec<_>, _>>()
            };
            match (
                version(&self.package.version),
                version(&old.package.version),
            ) {
                (Ok(next), Ok(last)) if next < last => "Older version",
                (Ok(next), Ok(last)) if next == last => "Same version",
                (Ok(_), Ok(_)) => "Newer version",
                _ => "Compare version labels",
            }
        });
        json!({
            "disclosures":disclosures, "author_verified":false, "version_change":change,"installed_version":previous.map(|v|&v.package.version),
            "visible_text":source["visible_text"],
            "digest":self.digest, "manifest":self.package, "new_access":grants,
            "ui_surfaces":self.package.dashboards,"requires_own_dashboard":!self.package.dashboards.is_empty(), "changes":changes, "files":self.files,
            "installed_digest":previous.map(|b|&b.digest), "text":source["text"],
            "previous_text":previous.map(|b|b.source()["text"].clone())
        })
    }
}
fn archive_error(_: impl std::fmt::Display) -> ApiError {
    bad("invalid_archive")
}
pub(crate) fn unzip(encoded: &str) -> Result<Files> {
    unzip_with(encoded, ROOT, valid_path)
}
pub(crate) fn unzip_with(encoded: &str, root: &str, valid: fn(&str) -> bool) -> Result<Files> {
    let data = decode(encoded)?;
    let mut archive = ZipArchive::new(Cursor::new(data)).map_err(archive_error)?;
    if archive.has_duplicate_names() || archive.has_overlapping_entries().map_err(archive_error)? {
        return Err(bad("duplicate_or_overlapping_entries"));
    }
    let mut out = Files::new();
    let mut left = LIMIT;
    for i in 0..archive.len() {
        let file = archive.by_index(i).map_err(archive_error)?;
        let path = std::str::from_utf8(file.name_raw())
            .map_err(archive_error)?
            .to_owned();
        if file.is_symlink() || !valid(path.strip_suffix('/').unwrap_or(&path)) {
            return Err(bad("invalid_archive_entry"));
        }
        if file.is_dir() {
            continue;
        }
        if !file.is_file() || file.size() > left as u64 {
            return Err(bad("invalid_archive_file"));
        }
        let mut bytes = Vec::new();
        file.take(left as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(archive_error)?;
        left = left
            .checked_sub(bytes.len())
            .ok_or_else(|| bad("package_too_large"))?;
        out.insert(path, STANDARD.encode(bytes));
    }
    // File managers often zip the enclosing folder as well.
    if !out.contains_key(root)
        && let Some((root, _)) = out.keys().next().and_then(|s| s.split_once('/'))
    {
        let prefix = format!("{root}/");
        if out.keys().all(|s| s.starts_with(&prefix)) {
            return Ok(out
                .into_iter()
                .map(|(k, v)| (k[prefix.len()..].to_owned(), v))
                .collect());
        }
    }
    Ok(out)
}
pub(crate) fn folder(root: &Path) -> std::result::Result<Files, String> {
    folder_with(root, valid_path, |_| false)
}
pub(crate) fn folder_with(
    root: &Path,
    valid: fn(&str) -> bool,
    skip: fn(&str) -> bool,
) -> std::result::Result<Files, String> {
    fn walk(
        root: &Path,
        dir: &Path,
        files: &mut Files,
        left: &mut usize,
        valid: fn(&str) -> bool,
        skip: fn(&str) -> bool,
    ) -> std::io::Result<()> {
        for item in std::fs::read_dir(dir)? {
            let item = item?;
            let path = item.path();
            if item.file_name().to_str().is_some_and(skip) {
                continue;
            }
            let kind = item.file_type()?;
            if kind.is_dir() {
                walk(root, &path, files, left, valid, skip)?;
                continue;
            }
            let name = path
                .strip_prefix(root)
                .ok()
                .and_then(|p| p.to_str())
                .filter(|s| valid(s));
            let invalid = || {
                std::io::Error::other(format!(
                    "{}: invalid path or not an ordinary file",
                    path.display()
                ))
            };
            if !kind.is_file() {
                return Err(invalid());
            }
            let mut bytes = Vec::new();
            std::fs::File::open(path.as_path())?
                .take(*left as u64 + 1)
                .read_to_end(&mut bytes)?;
            *left = left.checked_sub(bytes.len()).ok_or_else(|| {
                std::io::Error::other(format!(
                    "{}: folder size exceeds {LIMIT} bytes",
                    path.display()
                ))
            })?;
            files.insert(name.ok_or_else(invalid)?.to_owned(), STANDARD.encode(bytes));
        }
        Ok(())
    }
    let mut files = Files::new();
    let mut left = LIMIT;
    if root.is_symlink() {
        return Err("Link refused".into());
    }
    walk(root, root, &mut files, &mut left, valid, skip).map_err(|e| e.to_string())?;
    Ok(files)
}
pub(crate) fn pack(files: Files) -> std::result::Result<(Vec<u8>, String), String> {
    let bundle = Bundle::parse(files).map_err(|e| e.message().to_string())?;
    Ok((archive(bundle.files)?, bundle.digest))
}
pub(crate) fn archive(files: Files) -> std::result::Result<Vec<u8>, String> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in files {
        writer
            .start_file(name, SimpleFileOptions::default())
            .map_err(|e| e.to_string())?;
        writer
            .write_all(&STANDARD.decode(data).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    }
    Ok(writer.finish().map_err(|e| e.to_string())?.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn folder_and_archive_install_identical_bytes() -> std::result::Result<(), String> {
        let files =
            folder(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../plugins/follow-up"))?;
        let (archive, digest) = pack(files.clone())?;
        let read = unzip(&STANDARD.encode(archive)).map_err(|e| e.message().to_owned())?;
        assert_eq!(read, files);
        let reopened = Bundle::parse(read).map_err(|e| e.message().to_owned())?;
        assert_eq!(reopened.digest, digest);
        assert!(unzip(&STANDARD.encode(b"not a package")).is_err());
        Ok(())
    }
}

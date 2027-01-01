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
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub icon: String,
    pub access: Access,
    pub janitors: [Job; 1],
}
#[derive(Deserialize, Serialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Access {
    #[serde(default)]
    pub read: Vec<String>,
    #[serde(default)]
    pub wake: Vec<String>,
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
fn valid_path(name: &str) -> bool {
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
fn plain(bytes: &[u8]) -> Option<&str> {
    std::str::from_utf8(bytes).ok().filter(|s| {
        !s.chars().any(|c| {
            (c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
                || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
        })
    })
}
fn picture(name: &str, bytes: &[u8]) -> bool {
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
fn extract(files: &Files, key: &str) -> Result<String> {
    let bytes = decode(files.get(key).ok_or_else(|| bad("missing_file"))?)?;
    plain(&bytes)
        .map(str::to_owned)
        .ok_or_else(|| bad("unreadable_text"))
}
impl Bundle {
    pub fn parse(files: Files) -> Result<Self> {
        let package: Package =
            toml::from_str(&extract(&files, ROOT)?).map_err(|_| bad("invalid_manifest"))?;
        let j = &package.janitors[0];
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
            || j.hook != "interval"
            || j.default_tier != "deep"
            || !(60..=86400).contains(&j.interval_seconds)
            || !j.prompt_file.ends_with(".md")
            || package
                .access
                .read
                .iter()
                .any(|s| s != "personal_chat_messages")
            || package
                .access
                .wake
                .iter()
                .any(|s| s != "source_agent" || package.access.read.is_empty())
        {
            return Err(bad("unsupported_manifest"));
        }
        super::options::validate(&j.options)?;
        let prompt = extract(&files, &j.prompt_file)?;
        if prompt.trim().is_empty() {
            return Err(bad("empty_prompt"));
        }
        let mut hash = Sha256::new();
        let mut total = 0;
        let mut names = std::collections::BTreeSet::new();
        for (name, encoded) in &files {
            let bytes = decode(encoded)?;
            total += bytes.len();
            if total > LIMIT || !valid_path(name) || !names.insert(name.to_ascii_lowercase()) {
                return Err(bad("invalid_package_path_or_size"));
            }
            if name != ROOT
                && name != &j.prompt_file
                && !(name.starts_with("assets/") && picture(name, &bytes))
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
        json!({"digest":self.digest,"files":self.files,"text":text})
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
        if !access.read.is_empty() && previous.is_none_or(|b| b.package.access.read.is_empty()) {
            grants
                .push("Read new personal messages except private, organization and excluded chats");
        }
        if !access.wake.is_empty() && previous.is_none_or(|b| b.package.access.wake.is_empty()) {
            grants.push("Wake your agent in the original chat during allowed hours");
        }
        json!({"digest":self.digest,"manifest":self.package,"new_access":grants,"changes":changes,"files":self.files,"installed_digest":previous.map(|b|&b.digest),"text":self.source()["text"],"previous_text":previous.map(|b|b.source()["text"].clone())})
    }
}
fn archive_error(_: impl std::fmt::Display) -> ApiError {
    bad("invalid_archive")
}
pub(super) fn unzip(encoded: &str) -> Result<Files> {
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
        if file.is_symlink() || !valid_path(path.strip_suffix('/').unwrap_or(&path)) {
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
    if !out.contains_key(ROOT)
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
    fn walk(root: &Path, dir: &Path, files: &mut Files, left: &mut usize) -> std::io::Result<()> {
        for item in std::fs::read_dir(dir)? {
            let item = item?;
            let path = item.path();
            let kind = item.file_type()?;
            if kind.is_dir() {
                walk(root, &path, files, left)?;
                continue;
            }
            let name = path
                .strip_prefix(root)
                .ok()
                .and_then(|p| p.to_str())
                .filter(|s| valid_path(s));
            let invalid = || std::io::Error::other("Expected regular package files");
            if !kind.is_file() {
                return Err(invalid());
            }
            let mut bytes = Vec::new();
            std::fs::File::open(path.as_path())?
                .take(*left as u64 + 1)
                .read_to_end(&mut bytes)?;
            *left = left.checked_sub(bytes.len()).ok_or_else(invalid)?;
            files.insert(name.ok_or_else(invalid)?.to_owned(), STANDARD.encode(bytes));
        }
        Ok(())
    }
    let mut files = Files::new();
    let mut left = LIMIT;
    if root.is_symlink() {
        return Err("Link refused".into());
    }
    walk(root, root, &mut files, &mut left).map_err(|e| e.to_string())?;
    Ok(files)
}
pub(crate) fn pack(files: Files) -> std::result::Result<(Vec<u8>, String), String> {
    let bundle = Bundle::parse(files).map_err(|e| e.message().to_string())?;
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in bundle.files {
        writer
            .start_file(name, SimpleFileOptions::default())
            .map_err(|e| e.to_string())?;
        writer
            .write_all(&STANDARD.decode(data).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    }
    Ok((
        writer.finish().map_err(|e| e.to_string())?.into_inner(),
        bundle.digest,
    ))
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

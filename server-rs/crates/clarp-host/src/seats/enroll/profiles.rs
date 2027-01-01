//! A new login is kept in a private, disposable home until it has been checked.
//! No writes to the live login. Existing profiles are never replaced.
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use rustix::fs::{CWD, RenameFlags, renameat_with};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::super::bundled;
use super::{CHANGED, FAILED, Result};

// A crash can leave an isolated CLI home behind. Reclaim only this Host's
// recorded directory, never a directory found by scanning a provider's home.
pub(super) struct Private(pub PathBuf, Option<PathBuf>);
fn recover(root: &Path, receipt: &Path) -> Result<()> {
    if !receipt.try_exists().map_err(|_| FAILED)? {
        return Ok(());
    }
    let name = fs::read_to_string(receipt).map_err(|_| FAILED)?;
    let suffix = name.strip_prefix(".pod-enroll-").ok_or(FAILED)?;
    if suffix.len() != 32 || !suffix.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(FAILED);
    }
    let dir = root.join(name);
    if dir.try_exists().map_err(|_| FAILED)? {
        directory(&dir)?;
        fs::remove_dir_all(dir).map_err(|_| FAILED)?;
    }
    fs::remove_file(receipt).map_err(|_| FAILED)
}

impl Private {
    fn new(parent: &Path) -> Result<Self> {
        let dir = parent.join(format!(".pod-enroll-{}", crate::ids::hex(16)));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|_| FAILED)?;
        Ok(Self(dir, None))
    }
}

impl Drop for Private {
    fn drop(&mut self) {
        if fs::remove_dir_all(&self.0).is_ok()
            && let Some(receipt) = &self.1
        {
            let _ = fs::remove_file(receipt);
        }
    }
}

fn directory(path: &Path) -> Result<()> {
    if !path.is_absolute() || path.canonicalize().map_err(|_| FAILED)? != path || !path.is_dir() {
        return Err(FAILED);
    }
    Ok(())
}

fn read(path: &Path) -> Result<Vec<u8>> {
    let meta = path.symlink_metadata().map_err(|_| FAILED)?;
    if !meta.is_file() || meta.len() > 4 * 1024 * 1024 {
        return Err(FAILED);
    }
    fs::read(path).map_err(|_| FAILED)
}

fn field<'a>(doc: &'a Value, key: &str) -> Result<&'a str> {
    doc[key]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or(FAILED)
}

fn object(path: &Path) -> Result<Value> {
    serde_json::from_slice(&read(path)?).map_err(|_| FAILED)
}

struct Account {
    email: String,
    identity: String,
    workspace: String,
    files: Vec<(&'static str, Vec<u8>)>,
}

impl Account {
    fn load(root: &Path, codex: bool, saved: bool) -> Result<Self> {
        directory(root)?;
        let (email, identity, workspace, files) = if codex {
            let bytes = read(&root.join("auth.json"))?;
            let login: Value = serde_json::from_slice(&bytes).map_err(|_| FAILED)?;
            let tokens = &login["tokens"];
            field(tokens, "refresh_token")?;
            field(tokens, "access_token")?;
            let claims = crate::logins::jwt_payload(field(tokens, "id_token")?).ok_or(FAILED)?;
            let auth = &claims["https://api.openai.com/auth"];
            let who = field(auth, "chatgpt_user_id").or_else(|_| field(&claims, "sub"))?;
            let workspace = field(tokens, "account_id")?;
            if auth["chatgpt_account_id"]
                .as_str()
                .is_some_and(|id| id != workspace)
            {
                return Err(FAILED);
            }
            (
                field(&claims, "email")?.to_lowercase(),
                who.to_owned(),
                workspace.to_owned(),
                vec![("auth.json", bytes)],
            )
        } else {
            let bytes = read(&root.join(if saved {
                "credentials.json"
            } else {
                ".credentials.json"
            }))?;
            let login: Value = serde_json::from_slice(&bytes).map_err(|_| FAILED)?;
            let oauth = &login["claudeAiOauth"];
            field(oauth, "accessToken")?;
            field(oauth, "refreshToken")?;
            let identity = if saved {
                object(&root.join("oauthAccount.json"))?
            } else {
                let path = if root == crate::config::home().join(".claude") {
                    crate::config::home().join(".claude.json")
                } else {
                    root.join(".claude.json")
                };
                object(&path)?["oauthAccount"].take()
            };
            let email = field(&identity, "emailAddress")?.to_lowercase();
            let org = field(&identity, "organizationUuid")?;
            let who = field(&identity, "accountUuid")?;
            let meta = json!({"email":email, "org":identity["organizationName"], "orgUuid":org});
            (
                email,
                who.to_owned(),
                org.to_owned(),
                vec![
                    ("credentials.json", bytes),
                    ("meta.json", meta.to_string().into_bytes()),
                    ("oauthAccount.json", identity.to_string().into_bytes()),
                ],
            )
        };
        if !codex && saved {
            let meta = object(&root.join("meta.json"))?;
            if field(&meta, "email")?.to_lowercase() != email
                || field(&meta, "orgUuid")? != workspace
            {
                return Err(FAILED);
            }
        }
        if !email.contains('@') || email.chars().any(char::is_control) {
            return Err(FAILED);
        }
        Ok(Self {
            email,
            identity,
            workspace,
            files,
        })
    }

    fn same(&self, other: &Self) -> bool {
        self.workspace == other.workspace
            && (self.identity == other.identity || self.email == other.email)
    }

    fn stamp(&self) -> Vec<u8> {
        let mut hash = Sha256::new();
        for (_, data) in &self.files {
            hash.update(Sha256::digest(data));
        }
        hash.finalize().to_vec()
    }

    fn publish(&self, profiles: &Path) -> Result<String> {
        let stage = Private::new(profiles.parent().ok_or(FAILED)?)?;
        for (file, bytes) in &self.files {
            write_new(&stage.0.join(file), bytes)?;
        }
        let suggested: String = self
            .email
            .chars()
            .take_while(|c| *c != '@')
            .filter(char::is_ascii_alphanumeric)
            .take(32)
            .collect();
        let base = if suggested.is_empty() {
            "account"
        } else {
            &suggested
        };
        let mut name = base.to_string();
        loop {
            match renameat_with(
                CWD,
                &stage.0,
                CWD,
                profiles.join(&name),
                RenameFlags::NOREPLACE,
            ) {
                Ok(()) => return Ok(name),
                Err(rustix::io::Errno::EXIST) => name = format!("{base}-{}", crate::ids::hex(4)),
                Err(_) => return Err(FAILED),
            }
        }
    }
}

fn write_new(path: &Path, data: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .map_err(|_| CHANGED)?;
    file.write_all(data)
        .and_then(|()| file.sync_all())
        .map_err(|_| FAILED)
}

pub(super) struct Plan {
    root: PathBuf,
    codex: bool,
    before: Vec<u8>,
    profiles: std::collections::BTreeMap<String, Vec<u8>>,
    marker: Option<Vec<u8>>,
    pub home: Private,
}

fn marker(root: &Path) -> Result<Option<Vec<u8>>> {
    let path = root.join("profiles/.current_profile");
    match path.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        _ => read(&path).map(Some),
    }
}

fn inventory(root: &Path, codex: bool) -> Result<std::collections::BTreeMap<String, Vec<u8>>> {
    let profiles = root.join("profiles");
    let mut found = std::collections::BTreeMap::new();
    if !profiles.try_exists().map_err(|_| FAILED)? {
        return Ok(found);
    }
    directory(&profiles)?;
    for entry in fs::read_dir(profiles).map_err(|_| FAILED)? {
        let entry = entry.map_err(|_| FAILED)?;
        let name = entry.file_name().into_string().map_err(|_| FAILED)?;
        if name.starts_with('.') {
            continue;
        }
        let kind = entry.file_type().map_err(|_| FAILED)?;
        if kind.is_symlink() {
            return Err(FAILED);
        }
        if kind.is_dir() {
            found.insert(name, Account::load(&entry.path(), codex, true)?.stamp());
        }
    }
    Ok(found)
}

impl Plan {
    pub fn begin(codex: bool, data: &Path) -> Result<Self> {
        let root = if codex {
            bundled::root("CODEX_HOME", ".codex")
        } else {
            bundled::root("CLAUDE_CONFIG_DIR", ".claude")
        };
        if root.is_symlink() || !root.is_absolute() {
            return Err(FAILED);
        }
        let root = root.canonicalize().map_err(|_| FAILED)?;
        let receipt = data.join(if codex {
            "codex-enrollment.tmp"
        } else {
            "claude-enrollment.tmp"
        });
        recover(&root, &receipt)?;
        let before = Account::load(&root, codex, false)?.stamp();
        let profiles = root.join("profiles");
        if profiles.symlink_metadata().is_ok() {
            directory(&profiles)?;
        }
        let marker = marker(&root)?;
        let profiles = inventory(&root, codex)?;
        let mut home = Private::new(&root)?;
        write_new(
            &receipt,
            home.0.file_name().ok_or(FAILED)?.as_encoded_bytes(),
        )?;
        home.1 = Some(receipt);
        Ok(Self {
            root,
            codex,
            before,
            profiles,
            marker,
            home,
        })
    }

    pub fn finish(self) -> Result<String> {
        let next = Account::load(&self.home.0, self.codex, false)?;
        let profiles = self.root.join("profiles");
        directory(&self.root)?;
        if !profiles.exists() {
            fs::DirBuilder::new()
                .mode(0o700)
                .create(&profiles)
                .map_err(|_| FAILED)?;
        }
        directory(&profiles)?;
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
            .open(profiles.join(".activation.lock"))
            .map_err(|_| FAILED)?;
        lock.try_lock().map_err(|_| CHANGED)?;
        let live = Account::load(&self.root, self.codex, false)?;
        if live.stamp() != self.before || marker(&self.root)? != self.marker {
            return Err(CHANGED);
        }
        if live.same(&next) {
            return Err(
                "You signed in to the account already in use. Sign out in the browser or use a private window, then try again.",
            );
        }
        if inventory(&self.root, self.codex).map_err(|_| CHANGED)? != self.profiles {
            return Err(CHANGED);
        }
        let mut existing = None;
        for entry in fs::read_dir(&profiles).map_err(|_| FAILED)? {
            let entry = entry.map_err(|_| FAILED)?;
            let name = entry.file_name().into_string().map_err(|_| FAILED)?;
            if name.starts_with('.') {
                continue;
            }
            let ty = entry.file_type().map_err(|_| FAILED)?;
            if ty.is_symlink() {
                return Err(FAILED);
            }
            if !ty.is_dir() {
                continue;
            }
            let account = Account::load(&entry.path(), self.codex, true)?;
            if account.same(&next) {
                return Err("That account is already saved.");
            }
            if account.same(&live) {
                existing = Some(name);
            }
        }
        if let Some(marker) = &self.marker
            && existing.as_deref() != Some(std::str::from_utf8(marker).map_err(|_| CHANGED)?.trim())
        {
            return Err(CHANGED);
        }
        if Account::load(&self.root, self.codex, false)?.stamp() != self.before
            || marker(&self.root)? != self.marker
            || inventory(&self.root, self.codex).map_err(|_| CHANGED)? != self.profiles
        {
            return Err(CHANGED);
        }
        let original = match existing {
            Some(name) => name,
            None => live.publish(&profiles)?,
        };
        // Only mark the original login. An interrupted save is safe to retry:
        // the identity scan above reuses the complete, already published profile.
        if self.marker.is_none() {
            let temp = self.home.0.join("original");
            write_new(&temp, original.as_bytes())?;
            fs::hard_link(temp, profiles.join(".current_profile")).map_err(|_| CHANGED)?;
        }
        if Account::load(&self.root, self.codex, false)?.stamp() != self.before
            || marker(&self.root)?
                .as_deref()
                .and_then(|s| std::str::from_utf8(s).ok())
                .map(str::trim)
                != Some(original.as_str())
        {
            return Err(CHANGED);
        }
        let name = next.publish(&profiles)?;
        File::open(profiles)
            .and_then(|f| f.sync_all())
            .map_err(|_| FAILED)?;
        Ok(name)
    }
}

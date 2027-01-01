//! A lane takes the same shared login lock as a turn of its own process while it owns a turn,
//! and leaves once the tool's login changed since it started (`lane-login-changed`).

use std::fs::{self, File, OpenOptions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};

use clarp_shim::lane::key;
use serde_json::Value;

/// Names the account of a tool's login file, when it names one: what a lane compares, so a token
/// refreshed within the same account does not retire it.
pub(super) type Account = fn(&Value) -> Option<String>;

pub(super) struct Login {
    lock: Option<PathBuf>,
    auth: Option<PathBuf>,
    original: Option<u64>,
    held: Option<File>,
    account: Account,
}

impl Login {
    pub(super) fn read(options: &mut Value, account: Account) -> io::Result<Self> {
        let lock = options[key::LOGIN_LOCK].take().as_str().map(PathBuf::from);
        let auth = options[key::LOGIN_FILE].take().as_str().map(PathBuf::from);
        if let Some(fields) = options.as_object_mut() {
            fields.remove(key::LOGIN_LOCK);
            fields.remove(key::LOGIN_FILE);
        }
        let original = auth
            .as_deref()
            .map(|path| identity(path, account))
            .transpose()?
            .flatten();
        Ok(Self {
            lock,
            auth,
            original,
            held: None,
            account,
        })
    }

    /// False means a known login change since this process started. The lane
    /// retires before handing another attempt to the provider under that login.
    pub(super) fn acquire(&mut self) -> io::Result<bool> {
        if self.held.is_some() {
            return Ok(true);
        }
        let held = if let Some(path) = &self.lock {
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)?;
            file.try_lock_shared().map_err(io::Error::other)?;
            Some(file)
        } else {
            None
        };
        if !self.same()? {
            return Ok(false);
        }
        self.held = held;
        Ok(true)
    }

    /// Whether the login there now is the one the lane started with.
    pub(super) fn same(&self) -> io::Result<bool> {
        let current = self
            .auth
            .as_deref()
            .map(|path| identity(path, self.account))
            .transpose()?
            .flatten();
        Ok(current == self.original)
    }

    /// Acquires this login and the one kept beside it. Only while both are the ones the lane
    /// started with does it hold this one's lock: it is let go when the other changed or could
    /// not be read, so that an idle lane never keeps a new login out.
    pub(super) fn acquire_with(&mut self, beside: &mut Self) -> io::Result<bool> {
        if !self.acquire()? {
            return Ok(false);
        }
        let same = beside.acquire();
        if !matches!(same, Ok(true)) {
            self.release();
        }
        same
    }

    pub(super) fn release(&mut self) {
        self.held = None;
    }
}

fn identity(path: &Path, account: Account) -> io::Result<Option<u64>> {
    let text = match fs::read(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let value: Value = serde_json::from_slice(&text).map_err(io::Error::other)?;
    let mut hash = DefaultHasher::new();
    // Token refresh within the same account does not retire a lane. Never
    // expose a credential or the comparison value.
    if let Some(account) = account(&value) {
        account.hash(&mut hash);
    } else {
        text.hash(&mut hash);
    }
    Ok(Some(hash.finish()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::Login;
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use serde_json::json;

    use crate::codex_lane_runtime::account;

    #[test]
    fn a_lane_leaves_for_another_account_and_stays_for_a_refreshed_token() {
        let dir = std::env::temp_dir().join(format!("lane-login-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("auth.json");
        let write = |workspace: &str, user: &str, expiry: u64| {
            let payload = URL_SAFE_NO_PAD.encode(json!({"sub":user,"exp":expiry}).to_string());
            let token = format!("header.{payload}.signature");
            let text = json!({"tokens": {"account_id": workspace, "id_token": token}});
            std::fs::write(&file, text.to_string()).unwrap();
        };
        write("shared", "first", 1);
        let mut options = json!({"_clarpLoginFile": file, "_clarpLoginLock": dir.join("login.lock"), "model": "m"});
        let mut login = Login::read(&mut options, account).unwrap();
        // The lane's own keys are taken out; the tool's are left.
        assert_eq!(options, json!({"model": "m"}));
        assert!(login.acquire().unwrap());
        login.release();
        write("shared", "first", 2);
        assert!(login.acquire().unwrap());
        login.release();
        write("other", "first", 2);
        assert!(!login.acquire().unwrap());
        write("shared", "second", 2);
        assert!(!login.acquire().unwrap());
        let write_access = |token: &str| {
            let auth = json!({"tokens":{"account_id":"shared","access_token":token}});
            std::fs::write(&file, auth.to_string()).unwrap();
        };
        let access = |user: &str, sub: &str| {
            let claims = json!({"https://api.openai.com/auth":{"chatgpt_user_id":user},"sub":sub});
            format!(
                "header.{}.signature",
                URL_SAFE_NO_PAD.encode(claims.to_string())
            )
        };
        let read_login = || Login::read(&mut json!({"_clarpLoginFile":file}), account).unwrap();
        write_access(&access("first", "old-sub"));
        let mut access_login = read_login();
        write_access(&access("first", "new-sub"));
        assert!(access_login.acquire().unwrap());
        access_login.release();
        write_access(&access("second", "old-sub"));
        assert!(!access_login.acquire().unwrap());

        write_access("opaque-one");
        let mut opaque_login = read_login();
        assert!(opaque_login.acquire().unwrap());
        opaque_login.release();
        write_access("opaque-two");
        assert!(!opaque_login.acquire().unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_login_beside_it_that_cannot_be_read_leaves_the_lock_free() {
        let dir = std::env::temp_dir().join(format!("lane-login-beside-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (file, beside, lock) = (
            dir.join("auth.json"),
            dir.join("credentials.json"),
            dir.join("login.lock"),
        );
        let login = |id: &str| json!({"tokens": {"account_id": id}}).to_string();
        std::fs::write(&file, login("a")).unwrap();
        std::fs::write(&beside, login("b")).unwrap();
        let read = |mut options| Login::read(&mut options, account).unwrap();
        let mut first = read(json!({"_clarpLoginFile": file, "_clarpLoginLock": lock}));
        let mut second = read(json!({"_clarpLoginFile": beside}));
        // Whether a new login could be written now.
        let free_now = || {
            let lock = std::fs::File::options().write(true).open(&lock).unwrap();
            lock.try_lock().is_ok()
        };
        // A process that another test of this binary starts has every open file until it runs its
        // program, this lock among them: one that was let go is free a moment later at most.
        let free = || {
            let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !free_now() {
                if std::time::Instant::now() >= until {
                    return false;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            true
        };

        // Half written: neither the same login nor another one.
        std::fs::write(&beside, "{").unwrap();
        assert!(first.acquire_with(&mut second).is_err());
        assert!(free());
        std::fs::write(&beside, login("b")).unwrap();
        assert!(first.acquire_with(&mut second).unwrap());
        assert!(!free_now());
        first.release();
        std::fs::write(&beside, login("c")).unwrap();
        second.release();
        assert!(!first.acquire_with(&mut second).unwrap());
        assert!(free());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

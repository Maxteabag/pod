//! Cache the result of a CLI login probe, including a macOS Keychain
//! sign-in with no credential file. No account details are cached here.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Default)]
pub(super) struct Cache {
    epoch: AtomicU64,
    entries: tokio::sync::Mutex<BTreeMap<String, Seen>>,
}

struct Seen {
    at: i64,
    epoch: u64,
    program: PathBuf,
    stamp: Option<[u8; 32]>,
    signed: bool,
}

impl Cache {
    pub(super) fn invalidate(&self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
    }

    pub(super) async fn check(
        &self,
        tool: &str,
        program: PathBuf,
        home: PathBuf,
        stamp: Option<[u8; 32]>,
        now: i64,
    ) -> Result<bool, &'static str> {
        let mut entries = self.entries.lock().await;
        let epoch = self.epoch.load(Ordering::Acquire);
        if let Some(seen) = entries.get(tool)
            && (0..60_000).contains(&(now - seen.at))
            && seen.epoch == epoch
            && seen.program == program
            && seen.stamp == stamp
        {
            return Ok(seen.signed);
        }
        let id = tool.to_owned();
        let cli = program.clone();
        let signed = tokio::task::spawn_blocking(move || {
            crate::admin_ops::readiness::local_login(&id, &cli, &home)
        })
        .await
        .ok()
        .flatten()
        .ok_or("sign-in could not be checked")?;
        if epoch != self.epoch.load(Ordering::Acquire) {
            return Err("sign-in changed while it was checked");
        }
        entries.insert(
            tool.to_owned(),
            Seen {
                at: now,
                epoch,
                program,
                stamp,
                signed,
            },
        );
        Ok(signed)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn keychain_probe_is_reused_until_expiry_or_sign_in_change() {
        use std::os::unix::fs::PermissionsExt;
        let home =
            std::env::temp_dir().join(format!("clarp-credential-probe-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let cli = home.join("auth");
        let reply = |json: &str| {
            std::fs::write(&cli, format!("#!/bin/sh\necho '{json}'\n")).unwrap();
            std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
        };
        let cache = Cache::default();
        let probe = |now| cache.check("claude", cli.clone(), home.clone(), None, now);
        reply(r#"{"loggedIn":true}"#);
        assert_eq!(probe(0).await, Ok(true));
        reply(r#"{"loggedIn":false}"#);
        assert_eq!(probe(59_999).await, Ok(true));
        assert_eq!(probe(60_000).await, Ok(false));
        cache.invalidate();
        reply("unavailable");
        assert!(probe(60_001).await.is_err());
        reply(r#"{"loggedIn":true}"#);
        assert_eq!(probe(60_002).await, Ok(true));
        std::fs::remove_dir_all(home).unwrap();
    }
}

//! Only a complete, durable key may acquire the organization's permanent name.
//! Never replace a malformed published key. It may be needed to recover sealed data.
use super::{ApiError, Ed25519KeyPair, OrgSigningKey, SystemRandom};
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::Path;

fn private_file() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

/// The Org startup transaction excludes active server writers. Only discard
/// this publisher's abandoned, randomly named staging files.
pub(crate) fn clear_staging(dir: &Path) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let nonce = name
            .to_str()
            .and_then(|s| s.strip_prefix("org.key."))
            .and_then(|s| s.strip_suffix(".pending"));
        if nonce.is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            && entry.file_type()?.is_file()
        {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

fn staging(path: &Path) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{}.pending", uuid::Uuid::new_v4().simple()));
    name.into()
}

pub(super) fn load_or_generate(path: &Path) -> Result<OrgSigningKey, ApiError> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            fs::create_dir_all(dir)?;
            let generated = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
                .map_err(|_| ApiError::internal("failed to generate Ed25519 keypair"))?;
            publish(path, &staging(path), |file| {
                file.write_all(generated.as_ref())
            })?;
            // Another creator may have won. Always load the public name.
            fs::read(path)?
        }
        Err(e) => return Err(e.into()),
    };
    let key = OrgSigningKey::from_pkcs8(&bytes)?;
    // A racing or recovering reader may be the first to sync the new name.
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    Ok(key)
}

fn publish(
    path: &Path,
    pending: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let mut file = private_file().create_new(true).open(pending)?;
    let written = write(&mut file).and_then(|()| file.sync_all());
    drop(file);
    // Link instead of replacing an existing identity. Only a completed,
    // synced file can win even when two callers both saw a missing key.
    let result = written.and_then(|()| match fs::hard_link(pending, path) {
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(()),
        other => other,
    });
    let cleanup = fs::remove_file(pending);
    result.and(cleanup)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    fn directory() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("org-keys-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn partial_write_does_not_publish_and_a_crashed_first_start_can_retry() {
        let dir = directory();
        let path = dir.join("org.key");
        let pending = staging(&path);
        let err = publish(&path, &pending, |file| {
            file.write_all(b"partial")?;
            assert!(!path.exists());
            Err(ErrorKind::StorageFull.into())
        })
        .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::StorageFull);
        assert!(!path.exists() && !pending.exists());
        fs::write(&pending, b"crashed").unwrap();
        let other = dir.join("org.key.other.pending");
        fs::write(&other, b"unrelated").unwrap();
        clear_staging(&dir).unwrap();
        assert_eq!(fs::read(other).unwrap(), b"unrelated");
        let key = load_or_generate(&path).unwrap();
        assert!(!pending.exists());
        let sealed = key.seal_secret("synthetic").unwrap();
        let reopened = load_or_generate(&path).unwrap();
        assert_eq!(reopened.open_secret(&sealed).unwrap(), "synthetic");
        fs::write(&path, b"damaged").unwrap();
        assert!(load_or_generate(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"damaged");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn simultaneous_first_starts_keep_the_same_identity() {
        let dir = directory();
        let path = dir.join("org.key");
        let barrier = Barrier::new(8);
        std::thread::scope(|scope| {
            let jobs: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        load_or_generate(&path).unwrap().public_key_b64()
                    })
                })
                .collect();
            let keys: Vec<_> = jobs.into_iter().map(|job| job.join().unwrap()).collect();
            let published = load_or_generate(&path).unwrap().public_key_b64();
            assert!(keys.iter().all(|key| key == &published));
        });
        fs::remove_dir_all(dir).unwrap();
    }
}

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use clarp_e2e::hosting::{StoreError as E, VaultObject, VaultStore};
use ring::digest::{SHA256, digest};
use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};

pub struct FileVaultStore(PathBuf);

// The revision, presence marker and ciphertext move together, including tombstones.
struct Record {
    revision: u64,
    value: Option<VaultObject>,
}
pub(crate) fn atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let temp = path.with_extension("pending");
    let mut file = File::create(&temp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(temp, path)?;
    File::open(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?.sync_all()
}

impl FileVaultStore {
    pub fn open(root: impl AsRef<Path>) -> io::Result<Self> {
        fs::create_dir_all(&root)?;
        Ok(Self(root.as_ref().to_owned()))
    }
    fn locked<T>(
        &self,
        alias: &str,
        op: impl FnOnce(&Path, Record) -> Result<T, E>,
    ) -> Result<T, E> {
        if alias.is_empty() || alias.len() > 512 {
            return Err(E::InvalidAlias);
        }
        let id = B64.encode(digest(&SHA256, alias.as_bytes()));
        let path = self.0.join(&id);
        let lock = File::options()
            .create(true)
            .append(true)
            .open(path.with_extension("lock"))
            .map_err(|_| E::Unavailable)?;
        lock.lock().map_err(|_| E::Unavailable)?;
        let record = match fs::read(&path) {
            Ok(raw) => {
                let (head, body) = raw.split_first_chunk::<9>().ok_or(E::Unavailable)?;
                let revision =
                    u64::from_be_bytes(head[..8].try_into().map_err(|_| E::Unavailable)?);
                let value = match head[8] {
                    0 if body.is_empty() => None,
                    1 => Some(VaultObject {
                        etag: format!("{id}.{revision}"),
                        bytes: body.to_vec(),
                    }),
                    _ => return Err(E::Unavailable),
                };
                Record { revision, value }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => Record {
                revision: 0,
                value: None,
            },
            Err(_) => return Err(E::Unavailable),
        };
        op(&path, record)
    }
}
impl VaultStore for FileVaultStore {
    fn get(&self, alias: &str) -> Result<Option<VaultObject>, E> {
        self.locked(alias, |_, r| Ok(r.value))
    }
    fn put_if_match(&self, alias: &str, expected: Option<&str>, bytes: &[u8]) -> Result<String, E> {
        self.locked(alias, |path, r| {
            if r.value.as_ref().map(|v| v.etag.as_str()) != expected {
                return Err(E::Conflict);
            }
            let next = r.revision.checked_add(1).ok_or(E::Unavailable)?;
            atomic(path, &[&next.to_be_bytes()[..], &[1], bytes].concat())
                .map_err(|_| E::Unavailable)?;
            Ok(format!(
                "{}.{next}",
                path.file_name().ok_or(E::Unavailable)?.to_string_lossy()
            ))
        })
    }
    fn delete(&self, alias: &str) -> Result<(), E> {
        self.locked(alias, |path, r| {
            if r.value.is_some() {
                atomic(path, &[&r.revision.to_be_bytes()[..], &[0]].concat())
                    .map_err(|_| E::Unavailable)?;
            }
            Ok(())
        })
    }
}

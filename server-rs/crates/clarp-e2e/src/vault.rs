//! Portable authenticated records. Only ciphertext and wrapped keys go to backing storage.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{Error, Result, Secret, decrypt, derive, encrypt};

const MAGIC: &[u8] = b"PODVAULT\x01";
const MAX_ENVELOPE: usize = 4096;
pub const MAX_RECORD: usize = 128 * 1024 * 1024;
const MAX_FILE: usize = MAX_RECORD + MAX_ENVELOPE + 128;

/// Opaque key material read or generated inside the trusted boundary.
pub struct Kek(Secret);

impl Kek {
    pub fn from_bytes(bytes: Zeroizing<[u8; 32]>) -> Self {
        Self(bytes)
    }

    pub fn generate() -> Result<Self> {
        crate::random_secret().map(Self)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    id: [u8; 16],
    skr: Option<SkrSlot>,
    recovery: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    checkpoint: Option<Checkpoint>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    generation: u64,
    alias: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SkrSlot {
    kid: String,
    wrapped: Vec<u8>,
}

/// Explicit slot selection prevents a failed managed release from falling back to recovery.
#[derive(Clone, Copy)]
pub enum Unlock<'a> {
    Skr { kid: &'a str, kek: &'a Kek },
    Recovery(&'a Kek),
}

pub struct Vault {
    envelope: Envelope,
    dek: Secret,
}

impl Vault {
    /// Use a fresh random DEK with one or both independently controlled KEKs.
    pub fn create(skr: Option<(&str, &Kek)>, recovery: Option<&Kek>) -> Result<Self> {
        if skr.is_none() && recovery.is_none() {
            return Err(Error::Policy);
        }
        let id = crate::random()?;
        let dek = crate::random_secret()?;
        let skr = skr
            .map(|(kid, kek)| -> Result<SkrSlot> {
                if kid.is_empty() || kid.len() > 512 {
                    return Err(Error::Format);
                }
                Ok(SkrSlot {
                    kid: kid.to_owned(),
                    wrapped: protect(&kek.0, &slot_aad(&id, Some(kid)), dek.as_ref())?,
                })
            })
            .transpose()?;
        let recovery = recovery
            .map(|kek| protect(&kek.0, &slot_aad(&id, None), dek.as_ref()))
            .transpose()?;
        Ok(Self {
            envelope: Envelope {
                id,
                skr,
                recovery,
                checkpoint: None,
            },
            dek,
        })
    }

    /// Create a vault with checkpoint metadata authenticated by the record tag.
    pub fn create_checkpoint(
        skr: Option<(&str, &Kek)>,
        recovery: Option<&Kek>,
        generation: u64,
        alias: Option<&str>,
    ) -> Result<Self> {
        if alias.is_some_and(|alias| alias.is_empty() || alias.len() > 512) {
            return Err(Error::Format);
        }
        let mut vault = Self::create(skr, recovery)?;
        vault.envelope.checkpoint = Some(Checkpoint {
            generation,
            alias: alias.map(str::to_owned),
        });
        Ok(vault)
    }

    /// Writes and syncs ciphertext before atomically replacing the target file.
    pub fn write(&self, destination: &Path, record: &str, plaintext: &[u8]) -> Result<()> {
        if plaintext.len() > MAX_RECORD {
            return Err(Error::Limit);
        }
        let envelope = serde_json::to_vec(&self.envelope).map_err(|_| Error::Format)?;
        if envelope.len() > MAX_ENVELOPE {
            return Err(Error::Limit);
        }
        let mut header = MAGIC.to_vec();
        header.extend_from_slice(&(envelope.len() as u32).to_be_bytes());
        header.extend_from_slice(&envelope);
        let protected = protect(&self.dek, &record_aad(&header, record)?, plaintext)?;
        atomic_write(destination, &[&header, &protected])
    }

    /// A cold read authenticates both the wrapped DEK and the entire record before returning bytes.
    pub fn read(
        source: &Path,
        record: &str,
        unlock: Unlock<'_>,
    ) -> Result<(Self, Zeroizing<Vec<u8>>)> {
        Self::read_checkpoint(source, record, unlock, None, None)
    }

    /// Check the exact alias and minimum generation only after authenticating the record.
    /// Legacy records and checkpoints without an alias require an absent expected alias.
    pub fn read_checkpoint(
        source: &Path,
        record: &str,
        unlock: Unlock<'_>,
        min_generation: Option<u64>,
        alias: Option<&str>,
    ) -> Result<(Self, Zeroizing<Vec<u8>>)> {
        let bytes = read_bounded(source, MAX_FILE)?;
        let (header, envelope, body) = split(&bytes)?;
        let (kek, slot, kid) = match unlock {
            Unlock::Skr { kid, kek } => {
                let slot = envelope
                    .skr
                    .as_ref()
                    .filter(|slot| slot.kid == kid)
                    .ok_or(Error::Authentication)?;
                (kek, &slot.wrapped, Some(kid))
            }
            Unlock::Recovery(kek) => (
                kek,
                envelope.recovery.as_ref().ok_or(Error::Authentication)?,
                None,
            ),
        };
        let unwrapped = unprotect(&kek.0, &slot_aad(&envelope.id, kid), slot)?;
        let mut dek = Zeroizing::new([0; 32]);
        if unwrapped.len() != dek.len() {
            return Err(Error::Authentication);
        }
        dek.copy_from_slice(&unwrapped);
        let plaintext = unprotect(&dek, &record_aad(header, record)?, body)?;
        if plaintext.len() > MAX_RECORD {
            return Err(Error::Limit);
        }
        let checkpoint = envelope.checkpoint.as_ref();
        if checkpoint.and_then(|metadata| metadata.alias.as_deref()) != alias
            || min_generation
                .is_some_and(|min| checkpoint.is_none_or(|metadata| metadata.generation < min))
        {
            return Err(Error::Policy);
        }
        Ok((Self { envelope, dek }, plaintext))
    }
}

fn split(bytes: &[u8]) -> Result<(&[u8], Envelope, &[u8])> {
    let after_magic = bytes.strip_prefix(MAGIC).ok_or(Error::Format)?;
    let (size, rest) = after_magic.split_first_chunk::<4>().ok_or(Error::Format)?;
    let size = u32::from_be_bytes(*size) as usize;
    if size > MAX_ENVELOPE {
        return Err(Error::Limit);
    }
    let (envelope, body) = rest.split_at_checked(size).ok_or(Error::Format)?;
    let envelope = serde_json::from_slice(envelope).map_err(|_| Error::Format)?;
    Ok((&bytes[..MAGIC.len() + 4 + size], envelope, body))
}

fn slot_aad(id: &[u8; 16], kid: Option<&str>) -> Vec<u8> {
    let mut aad = b"Pod vault v1 DEK slot".to_vec();
    aad.extend_from_slice(id);
    aad.push(u8::from(kid.is_some()));
    aad.extend_from_slice(kid.unwrap_or_default().as_bytes());
    aad
}

fn record_aad(header: &[u8], record: &str) -> Result<Vec<u8>> {
    if record.is_empty() || record.len() > 512 {
        return Err(Error::Format);
    }
    let mut aad = b"Pod vault v1 record".to_vec();
    aad.extend_from_slice(header);
    aad.extend_from_slice(record.as_bytes());
    Ok(aad)
}

pub(crate) fn protect(master: &Secret, aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>> {
    // Each encryption gets an independent key from a 256-bit random salt. The nonce is
    // always zero under that one-use key, including across restarts and concurrent writers.
    let salt = crate::random::<32>()?;
    let key = derive(&salt, master.as_ref(), &[aad])?;
    let mut record = salt.to_vec();
    record.extend_from_slice(&encrypt(&key, [0; 12], aad, plaintext)?);
    Ok(record)
}

pub(crate) fn unprotect(master: &Secret, aad: &[u8], record: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    let (salt, ciphertext) = record.split_first_chunk::<32>().ok_or(Error::Format)?;
    let key = derive(salt, master.as_ref(), &[aad])?;
    decrypt(&key, [0; 12], aad, ciphertext)
}

pub fn read_bounded(source: &Path, limit: usize) -> Result<Zeroizing<Vec<u8>>> {
    let mut file = File::open(source)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > limit as u64 {
        return Err(Error::Limit);
    }
    let mut bytes = Zeroizing::new(vec![0; metadata.len() as usize]);
    file.read_exact(&mut bytes)?;
    let mut extra = Zeroizing::new([0]);
    if file.read(extra.as_mut())? != 0 {
        return Err(Error::Limit);
    }
    Ok(bytes)
}

/// For checkpoint restore, call this only on a trusted private filesystem.
pub fn atomic_write(destination: &Path, parts: &[&[u8]]) -> Result<()> {
    let parent = destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let temporary = parent.join(format!(
        ".pod-privacy-{:032x}.tmp",
        u128::from_be_bytes(crate::random()?)
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    let result = (|| {
        for part in parts {
            file.write_all(part)?;
        }
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, destination)?;
        #[cfg(unix)]
        File::open(parent)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn slots_and_record_context_authenticate_independently() {
        let skr = Kek::generate().unwrap();
        let recovery = Kek::generate().unwrap();
        let kid = "protected-hsm-key";
        let vault = Vault::create(Some((kid, &skr)), Some(&recovery)).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "pod-vault-{:032x}",
            u128::from_be_bytes(crate::random().unwrap())
        ));
        fs::create_dir(&dir).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let cleanup = Cleanup(dir);
        let file = cleanup.0.join("sealed");
        let both = Unlock::Skr { kid, kek: &skr };
        let sovereign = Unlock::Recovery(&recovery);
        vault.write(&file, "sqlite", b"private state").unwrap();
        for slot in [both, sovereign] {
            assert_eq!(
                &*Vault::read(&file, "sqlite", slot).unwrap().1,
                b"private state"
            );
            assert!(Vault::read(&file, "upload", slot).is_err());
        }
        let wrong_kid = Unlock::Skr {
            kid: "another kid",
            kek: &skr,
        };
        assert!(Vault::read(&file, "sqlite", wrong_kid).is_err());
        assert!(Vault::read(&file, "sqlite", Unlock::Recovery(&skr)).is_err());
        let bytes = fs::read(&file).unwrap();
        for size in [0, 8, 32, bytes.len() - 1] {
            fs::write(&file, &bytes[..size]).unwrap();
            assert!(Vault::read(&file, "sqlite", both).is_err());
        }
        // Changing either slot invalidates the record even when opening with the other slot.
        let (_, mut envelope, _) = split(&bytes).unwrap();
        envelope.recovery.as_mut().unwrap()[0] ^= 1;
        let (_, _, body) = split(&bytes).unwrap();
        let envelope = serde_json::to_vec(&envelope).unwrap();
        atomic_write(
            &file,
            &[
                MAGIC,
                &(envelope.len() as u32).to_be_bytes(),
                &envelope,
                body,
            ],
        )
        .unwrap();
        assert!(Vault::read(&file, "sqlite", both).is_err());
    }

    #[test]
    fn checkpoint_policy_checks_authenticated_generation_and_alias() {
        let dir = std::env::temp_dir().join(format!(
            "pod-checkpoint-{:032x}",
            u128::from_be_bytes(crate::random().unwrap())
        ));
        fs::create_dir(&dir).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let cleanup = Cleanup(dir);
        let file = cleanup.0.join("checkpoint");
        let kek = Kek::generate().unwrap();
        let unlock = Unlock::Recovery(&kek);
        let write = |vault: Vault| vault.write(&file, "sqlite", b"private state").unwrap();
        let read = |min, alias| Vault::read_checkpoint(&file, "sqlite", unlock, min, alias);

        write(Vault::create(None, Some(&kek)).unwrap());
        assert_eq!(&*read(None, None).unwrap().1, b"private state");
        assert!(matches!(read(Some(0), None), Err(Error::Policy)));
        write(Vault::create_checkpoint(None, Some(&kek), 5, Some("alpha")).unwrap());
        assert_eq!(&*read(Some(5), Some("alpha")).unwrap().1, b"private state");
        assert!(matches!(read(Some(5), Some("beta")), Err(Error::Policy)));
        assert!(matches!(read(Some(5), None), Err(Error::Policy)));
        write(Vault::create_checkpoint(None, Some(&kek), 4, Some("alpha")).unwrap());
        assert_eq!(&*read(Some(4), Some("alpha")).unwrap().1, b"private state");
        assert!(matches!(read(Some(5), Some("alpha")), Err(Error::Policy)));

        let bytes = fs::read(&file).unwrap();
        let (_, mut envelope, body) = split(&bytes).unwrap();
        envelope.checkpoint.as_mut().unwrap().generation = 5;
        let encoded = serde_json::to_vec(&envelope).unwrap();
        atomic_write(
            &file,
            &[MAGIC, &(encoded.len() as u32).to_be_bytes(), &encoded, body],
        )
        .unwrap();
        assert!(matches!(
            read(Some(5), Some("alpha")),
            Err(Error::Authentication)
        ));
    }
}

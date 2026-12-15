//! Offline checkpoint commands. The operator keeps source and restore paths on trusted storage.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use clarp_e2e::skr;
use clarp_e2e::tunnel::HostIdentity;
use clarp_e2e::vault::{self, Kek, MAX_RECORD, Unlock, Vault};
use serde::Deserialize;
use zeroize::Zeroizing;

const USAGE: &str = "usage: clarp-host e2e keygen|public-key FILE\n\
    clarp-host e2e seal CONFIG RECORD SOURCE DESTINATION [--generation N] [--alias NAME]\n\
    clarp-host e2e open CONFIG RECORD SOURCE DESTINATION [--min-generation N] [--alias NAME]";

pub fn identity_from_environment(authenticated: bool) -> Result<Option<Arc<HostIdentity>>, String> {
    let Some(path) = std::env::var_os("POD_E2E_IDENTITY_FILE") else {
        return Ok(None);
    };
    if !authenticated {
        return Err("E2E transport requires a Host administrator token and paired devices".into());
    }
    read_key(Path::new(&path))
        .map(HostIdentity::from_seed)
        .map(Arc::new)
        .map(Some)
}

fn read_key(path: &Path) -> Result<Zeroizing<[u8; 32]>, String> {
    let raw = vault::read_bounded(path, 32).map_err(|error| error.to_string())?;
    let mut key = Zeroizing::new([0; 32]);
    if raw.len() != key.len() {
        return Err("privacy key file must contain 32 raw bytes".into());
    }
    key.copy_from_slice(&raw);
    Ok(key)
}

fn keygen(path: &Path) -> Result<String, String> {
    let identity = HostIdentity::generate().map_err(|error| error.to_string())?;
    let mut file = OpenOptions::new();
    file.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        file.mode(0o600);
    }
    let mut file = file.open(path).map_err(|error| error.to_string())?;
    file.write_all(identity.seed())
        .and_then(|()| file.sync_all())
        .map_err(|error| error.to_string())?;
    public_key(&identity)
}

fn public_key(identity: &HostIdentity) -> Result<String, String> {
    identity
        .public_key()
        .map(|key| URL_SAFE_NO_PAD.encode(key))
        .map_err(|error| error.to_string())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    skr: Option<skr::Config>,
    recovery_key_file: Option<std::path::PathBuf>,
}

impl Checkpoint {
    fn seal(&self, args: &CheckpointArgs<'_>) -> Result<(), String> {
        let released = self
            .skr
            .as_ref()
            .map(skr::Config::release)
            .transpose()
            .map_err(|error| error.to_string())?;
        let kid = self.skr.as_ref().map(skr::Config::key_id);
        let recovery = self.recovery()?;
        let contents =
            vault::read_bounded(args.source, MAX_RECORD).map_err(|error| error.to_string())?;
        Vault::create_checkpoint(
            kid.as_deref().zip(released.as_ref()),
            recovery.as_ref(),
            args.generation.unwrap_or(1),
            args.alias,
        )
        .and_then(|vault| vault.write(args.destination, args.record, &contents))
        .map_err(|error| error.to_string())
    }

    fn open(&self, args: &CheckpointArgs<'_>) -> Result<(), String> {
        let read = |unlock: Unlock<'_>| {
            Vault::read_checkpoint(
                args.source,
                args.record,
                unlock,
                args.generation,
                args.alias,
            )
            .map_err(|error| match error {
                clarp_e2e::Error::Policy => "checkpoint generation or alias rejected".into(),
                error => error.to_string(),
            })
        };
        let (_, contents) = if let Some(config) = &self.skr {
            let kek = config.release().map_err(|error| error.to_string())?;
            read(Unlock::Skr {
                kid: &config.key_id(),
                kek: &kek,
            })
        } else {
            let kek = self
                .recovery()?
                .ok_or("checkpoint has no configured key slot")?;
            read(Unlock::Recovery(&kek))
        }?;
        vault::atomic_write(args.destination, &[&contents]).map_err(|error| error.to_string())
    }

    fn recovery(&self) -> Result<Option<Kek>, String> {
        self.recovery_key_file
            .as_deref()
            .map(|path| read_key(path).map(Kek::from_bytes))
            .transpose()
    }
}

struct CheckpointArgs<'a> {
    config: &'a Path,
    record: &'a str,
    source: &'a Path,
    destination: &'a Path,
    generation: Option<u64>,
    alias: Option<&'a str>,
}

impl<'a> CheckpointArgs<'a> {
    fn parse(verb: &str, args: &'a [String]) -> Result<Self, String> {
        let generation_flag = if verb == "seal" {
            "--generation"
        } else {
            "--min-generation"
        };
        let mut positional = Vec::new();
        let mut generation = None;
        let mut alias = None;
        let mut args = args.iter().map(String::as_str);
        while let Some(arg) = args.next() {
            if arg == "--" {
                positional.extend(args);
                break;
            }
            match arg {
                "--alias" if alias.is_none() => {
                    alias = Some(
                        args.next()
                            .filter(|value| !value.is_empty() && !value.starts_with("--"))
                            .ok_or("--alias requires a name")?,
                    );
                }
                flag if flag == generation_flag && generation.is_none() => {
                    generation = Some(
                        args.next()
                            .and_then(|value| value.parse().ok())
                            .ok_or_else(|| format!("{generation_flag} requires a u64"))?,
                    );
                }
                _ if arg.starts_with("--") => return Err(USAGE.into()),
                _ => positional.push(arg),
            }
        }
        let &[config, record, source, destination] = positional.as_slice() else {
            return Err(USAGE.into());
        };
        Ok(Self {
            config: Path::new(config),
            record,
            source: Path::new(source),
            destination: Path::new(destination),
            generation,
            alias,
        })
    }
}

pub fn command(args: &[String]) -> Result<Option<String>, String> {
    match args {
        [verb, file] if verb == "keygen" => keygen(Path::new(file)).map(Some),
        [verb, file] if verb == "public-key" => {
            public_key(&HostIdentity::from_seed(read_key(Path::new(file))?)).map(Some)
        }
        [verb, args @ ..] if matches!(verb.as_str(), "seal" | "open") => {
            let args = CheckpointArgs::parse(verb, args)?;
            let raw = vault::read_bounded(args.config, 32768).map_err(|error| error.to_string())?;
            let config: Checkpoint =
                serde_json::from_slice(&raw).map_err(|_| "invalid E2E checkpoint configuration")?;
            if verb == "seal" {
                config.seal(&args)?;
            } else {
                config.open(&args)?;
            }
            Ok(None)
        }
        _ => Err(USAGE.into()),
    }
}

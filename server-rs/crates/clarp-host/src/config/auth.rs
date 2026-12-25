use std::fmt;
use std::fs::File;
use std::io::Read;

/// The administrator's other tokens, never written out.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct AdministratorAliases(pub(super) Vec<String>);

impl fmt::Debug for AdministratorAliases {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

pub const USAGE: &str = "usage: clarp-host [--data DIR] [--run DIR] [--listen ADDR:PORT] \
[--engine sqlite|memory] [--codec zstd|none] [--blobs files|memory] \
[--launcher direct|systemd] [--shim PATH] \
[--name NAME] [--cwd DIR] [--keep-spools] [--jobs-checked-every-ms N] [--push-relay URL] \
[--schedules-checked-every-ms N] [--heartbeats-checked-every-ms N] \
[--janitors-checked-every-ms N] [--goals-kept-every-ms N] \
[--accounts none|follow|select] [--seats-tool PROGRAM] \
[--skills DIR] [--skills-other-releases DIR] [--skills-chosen-before FILE] [--ask-usage] [--contact-pictures] [--logins-checked-every-ms N] [--network-down-file FILE] [--lane-limits-default auto|fixed] [--no-lane-pressure] \
[--helpers-checked-every-ms N] [--helper-idle-after-ms N] [--helper-archive-grace-ms N] \
[--second-voice-hold-ms N] [--phone-idle-ms N] [--explain-within-ms N] \
[--whisper-python PATH] [--whisper-worker PATH] [--whisper-model NAME] [--whisper-source NAME|DIR] \
[--whisper-compute KIND] [--speech-language CODE] [--speech-keys FILE] [--transcription-engine NAME]
[--push-keys FILE] [--peers FILE] [--config DIR] [--intentions-auto-capture] [--modules-preset standard|minimal|full] [--org URL]
[--static DIR] [--relay-config FILE] [--relay-also FILE ...]
Set CLARP_HOST_TOKEN or CLARP_HOST_TOKEN_FILE to provide the administrator's token. Additional administrator tokens can
be listed in CLARP_HOST_TOKEN_ALIASES, separated by commas. The tools use the primary token
to derive their own credential. This Host's push relay credential is read from CLARP_PUSH_CREDENTIAL. The key of an engine that listens
over the network is looked up in the file --speech-keys names, then in ELEVEN_API_KEY. A ring is
pushed to a phone as an incoming call only where --push-keys names the file that has the owner's
key at the push service ([apns] key_path, key_id, team_id). The Hosts this one is paired with
are read from and written to the file --peers names; a Host started without it has no peers.
The owner's settings are read from config.toml in the folder --config names; a Host started
without it takes every such setting's default and runs no account reset command.
CLARP_HEARTBEATS_DISABLED=1 turns the heartbeat of every agent off.
CLAUDE_PWA_HEARTBEAT_ACTIVE_HOURS=HH:MM-HH:MM gives heartbeats only in those hours of the day, on this machine's clock.
CLARP_INTENTIONS_AUTO_CAPTURE=1 (or [intentions] auto_capture = true in config.toml) enables the out-of-band intentions observer.
CLARP_MODULES_PRESET=standard|minimal|full (or [modules] preset/enable/disable/search in config.toml) configures enabled Host modules.";

pub(super) fn load_auth_token() -> Result<String, String> {
    const MAX_TOKEN_FILE_BYTES: u64 = 4096;

    let token = std::env::var_os("CLARP_HOST_TOKEN").filter(|value| !value.is_empty());
    let path = std::env::var_os("CLARP_HOST_TOKEN_FILE");
    if let Some(token) = token {
        if path.is_some_and(|value| !value.is_empty()) {
            return Err("set only one of CLARP_HOST_TOKEN and CLARP_HOST_TOKEN_FILE".into());
        }
        return Ok(token.into_string().unwrap_or_default());
    }
    let Some(path) = path else {
        return Ok(String::new());
    };
    if path.is_empty() {
        return Err("CLARP_HOST_TOKEN_FILE must name a file".into());
    }

    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(MAX_TOKEN_FILE_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|error| format!("cannot read CLARP_HOST_TOKEN_FILE: {error}"))?;
    if bytes.len() as u64 > MAX_TOKEN_FILE_BYTES {
        return Err(format!(
            "CLARP_HOST_TOKEN_FILE exceeds {MAX_TOKEN_FILE_BYTES} bytes"
        ));
    }
    let token = String::from_utf8(bytes).map_err(|_| "CLARP_HOST_TOKEN_FILE must contain UTF-8")?;
    let token = token.trim_end_matches(['\r', '\n']);
    if token.is_empty() {
        return Err("CLARP_HOST_TOKEN_FILE is empty".into());
    }
    Ok(token.to_owned())
}

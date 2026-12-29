//! Files that no model is shown on the Host's own hand, whoever asks: what signs somebody in
//! somewhere, and what other agents and their users said to each other.
//!
//! An agent may work in its user's home, where both lie. The Host reads files for a model that
//! has no tools of its own, so this is the only gate there is. It looks at names alone: a
//! password in a file called `notes.txt` is not known here.

use std::path::Path;

/// Why a file is kept out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeptOut {
    /// It holds keys, tokens, passwords or a signed-in session.
    Credentials,
    /// It holds the conversations a tool keeps. Read whole they are also large enough to stall
    /// the disk for everybody.
    Conversations,
    /// It is the running system's, where a process's environment can be read.
    System,
}

impl KeptOut {
    /// In words, for the model that asked.
    pub const fn words(self) -> &'static str {
        match self {
            Self::Credentials => "what may hold keys, tokens or passwords is never read",
            Self::Conversations => {
                "the stores of conversations are never read; `recall` has this agent's own"
            }
            Self::System => "the system's own files are never read",
        }
    }
}

/// Folders and files by the end of their way down: every name in a row, wherever the row begins.
const CREDENTIALS: &[&[&str]] = &[
    &[".ssh"],
    &[".gnupg"],
    &[".aws"],
    &[".azure"],
    &[".kube"],
    &[".password-store"],
    &[".mozilla"],
    &[".thunderbird"],
    &[".config", "gh"],
    &[".config", "hub"],
    &[".config", "glab-cli"],
    &[".config", "rbw"],
    &[".config", "himalaya"],
    &[".config", "gcloud"],
    &[".config", "op"],
    &[".config", "1password"],
    &[".config", "bitwarden"],
    &[".config", "bitwarden cli"],
    &[".config", "sops"],
    &[".config", "age"],
    &[".config", "rclone"],
    &[".config", "google-chrome"],
    &[".config", "chromium"],
    &[".config", "bravesoftware"],
    &[".config", "microsoft-edge"],
    &[".config", "clarp"],
    &[".config", "clarp-host"],
    &[".config", "pod"],
    &[".config", "git", "credentials"],
    &[".local", "share", "keyrings"],
    &[".local", "share", "kwalletd"],
    &[".local", "share", "rbw"],
    &[".cache", "rbw"],
    &["library", "keychains"],
    &["library", "cookies"],
    &["library", "application support", "google", "chrome"],
    &["library", "application support", "firefox"],
    &[".docker", "config.json"],
    &[".cargo", "credentials"],
    &[".gem", "credentials"],
    &[".gradle", "gradle.properties"],
    &[".m2", "settings.xml"],
    &[".claude", "settings.local.json"],
    // A remote's address may carry a token.
    &[".git", "config"],
    &[".git", "credentials"],
];

const CONVERSATIONS: &[&[&str]] = &[
    &[".claude", "projects"],
    &[".claude", "history.jsonl"],
    &[".codex", "sessions"],
    &[".codex", "archived_sessions"],
    &[".codex", "history.jsonl"],
    &[".gemini", "history"],
    &[".gemini", "tmp"],
    &[".gemini", "antigravity-cli", "conversations"],
    &[".gemini", "antigravity-cli", "brain"],
    &[".grok", "sessions"],
    &[".local", "share", "opencode"],
];

const SYSTEM: &[&str] = &["proc", "sys", "dev", "run"];

/// The names of single files.
const FILES: &[&str] = &[
    ".netrc",
    "_netrc",
    ".npmrc",
    ".yarnrc.yml",
    ".pypirc",
    ".envrc",
    ".pgpass",
    ".my.cnf",
    ".s3cfg",
    ".boto",
    ".git-credentials",
    ".vault-token",
    ".htpasswd",
    ".dockercfg",
    ".claude.json",
    ".mcp.json",
    ".bash_history",
    ".zsh_history",
    ".python_history",
    ".psql_history",
    "auth.json",
    "token.json",
    "tokens.json",
    "cookies.sqlite",
    "login data",
    "logins.json",
    "key3.db",
    "key4.db",
];

/// The ends of the names of files that are keys, or stores of them.
const KEYS: &[&str] = &[
    ".pem",
    ".key",
    ".p8",
    ".p12",
    ".pfx",
    ".jks",
    ".keystore",
    ".kdb",
    ".kdbx",
    ".ppk",
    ".env",
];
const PRIVATE_KEYS: &[&str] = &["id_rsa", "id_ed25519", "id_ecdsa", "id_dsa"];

/// What a file of data that holds a login is called, and the ends such a file has. A program's
/// own source may have the same words in its name.
const LOGINS: &[&str] = &[
    "credential",
    "secret",
    "oauth",
    "service-account",
    "service_account",
];
const DATA: &[&str] = &[
    ".json", ".toml", ".yaml", ".yml", ".ini", ".xml", ".plist", ".db", ".sqlite", ".txt",
];

/// Where the tools that agents run on keep themselves, their logins under many names, no deeper
/// than [`NEAR`]: a checkout may lie in there too.
const TOOLS: &[&str] = &[
    ".claude",
    ".codex",
    ".gemini",
    ".grok",
    ".muse",
    ".opencode",
];
const NEAR: usize = 2;
const SIGNED_IN: &[&str] = &["auth", "token", "credential", "google_accounts"];

/// Whether, and why, what lies at this path is kept out. The path is the whole one, with every
/// link in it followed. Letters count the same in both cases, as they do on some disks.
pub fn kept_out(path: &Path) -> Option<KeptOut> {
    let whole = path.to_string_lossy().to_lowercase();
    let names: Vec<&str> = whole.split('/').filter(|name| !name.is_empty()).collect();
    if path.is_absolute() && names.first().is_some_and(|first| SYSTEM.contains(first)) {
        return Some(KeptOut::System);
    }
    let runs = |rows: &[&[&str]]| {
        rows.iter()
            .any(|row| names.windows(row.len()).any(|here| here == *row))
    };
    if runs(CREDENTIALS) {
        return Some(KeptOut::Credentials);
    }
    let a_tools_login = names.iter().rev().skip(1).take(NEAR).any(|name| {
        let last = names.last().copied().unwrap_or_default();
        TOOLS.contains(name) && SIGNED_IN.iter().any(|word| last.contains(word))
    });
    let signs_in = names.iter().any(|name| {
        let has = |words: &[&str]| words.iter().any(|word| name.contains(word));
        let ends = |ends: &[&str]| ends.iter().any(|end| name.ends_with(end));
        FILES.contains(name)
            || *name == ".env"
            || name.starts_with(".env.")
            || name.starts_with(".credentials")
            || ends(KEYS)
            || has(PRIVATE_KEYS)
            || (has(LOGINS) && ends(DATA))
    });
    if signs_in || a_tools_login {
        return Some(KeptOut::Credentials);
    }
    runs(CONVERSATIONS).then_some(KeptOut::Conversations)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn why(path: &str) -> Option<KeptOut> {
        kept_out(Path::new(path))
    }

    #[test]
    fn what_signs_somebody_in_is_kept_out_wherever_it_lies() {
        for path in [
            "/home/ada/.ssh",
            "/home/ada/.ssh/config",
            "/home/ada/.gnupg/pubring.kbx",
            "/home/ada/.aws/credentials",
            "/home/ada/.azure/msal_token_cache.json",
            "/home/ada/.kube/config",
            "/home/ada/.config/gh/hosts.yml",
            "/home/ada/.config/rbw/config.json",
            "/home/ada/.config/himalaya/config.toml",
            "/home/ada/.config/gcloud/access_tokens.db",
            "/home/ada/.config/clarp/config.toml",
            "/home/ada/.local/share/keyrings/login.keyring",
            "/home/ada/.netrc",
            "/home/ada/.npmrc",
            "/home/ada/.pypirc",
            "/home/ada/.claude/.credentials.json",
            "/home/ada/.claude/.credentials.json.old",
            "/home/ada/.codex/auth.json",
            "/home/ada/.codex/auth-second.json",
            "/home/ada/.gemini/oauth_creds.json",
            "/home/ada/.gemini/antigravity-cli/antigravity-oauth-token",
            "/home/ada/.gemini/google_accounts.json",
            "/home/ada/.cargo/credentials.toml",
            "/work/app/.env",
            "/work/app/.env.production",
            "/work/app/deploy/prod.env",
            "/work/app/.ENV",
            "/work/app/server.pem",
            "/work/app/tls/server.KEY",
            "/work/app/old_id_rsa.bak",
            "/work/app/id_ed25519",
            "/work/app/credentials.json",
            "/work/app/client_secret_12.json",
            "/work/app/.git/config",
        ] {
            assert_eq!(why(path), Some(KeptOut::Credentials), "{path}");
        }
    }

    #[test]
    fn the_conversations_of_the_tools_and_the_running_system_are_kept_out() {
        for path in [
            "/home/ada/.claude/projects",
            "/home/ada/.claude/projects/-work/one.jsonl",
            "/home/ada/.codex/sessions/2026/12/29/one.jsonl",
        ] {
            assert_eq!(why(path), Some(KeptOut::Conversations), "{path}");
        }
        for path in ["/proc/self/environ", "/dev/zero", "/run/user/1000/bus"] {
            assert_eq!(why(path), Some(KeptOut::System), "{path}");
        }
        assert!(KeptOut::Conversations.words().contains("recall"));
    }

    #[test]
    fn what_only_sounds_like_it_is_read() {
        for path in [
            "/work/app/src/credentials.rs",
            "/work/app/src/oauth/token.rs",
            "/work/app/docs/secrets.md",
            "/work/app/src/environment.ts",
            "/work/app/keys.csv",
            "/work/app/proc/run.txt",
            "/work/sessions/monday.md",
            "/home/ada/.claude/CLAUDE.md",
            "/home/ada/.config/hypr/hyprland.conf",
            "/work/app/.git/HEAD",
            "/work/app/.claude/worktrees/auth/src/auth.rs",
        ] {
            assert_eq!(why(path), None, "{path}");
        }
    }
}

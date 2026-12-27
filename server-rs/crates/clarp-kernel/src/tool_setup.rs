//! What a person runs to install and sign in to each agent CLI the Host can run, said in one
//! place for the turn that cannot start (`failures::TOOL_MISSING`), `pod-admin doctor` and
//! the apps' error card.

use crate::turn_error::Said;

/// The OpenCode the Host runs: the 1.x line. OpenCode 2.x serves another API (its server
/// answers the Host's calls with HTTP 405) and cannot read the 1.x sessions.
pub const OPENCODE_PIN: &str = "1.18.33";

/// The words every sentence of a missing or unsupported CLI ends with, by which the sentence is
/// known again wherever it is read (a row that says the turn was never run).
pub const FOUND_LIVE: &str = "Pod finds it without a restart.";
/// The same, in Norwegian.
const FOUND_LIVE_NB: &str = "Pod finner det uten omstart.";

/// How a person installs one agent CLI and signs in to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Setup {
    /// The tool's name as the user knows it.
    pub name: &'static str,
    /// The command that installs it as the user, or where to read how.
    pub install: &'static str,
    /// The command that signs it in, where it has one a person runs.
    pub sign_in: Option<&'static str>,
}

impl Setup {
    /// The sign-in command as it runs right after `install`, in a terminal that does not look in
    /// the folder the program was put in yet.
    pub fn first_sign_in(&self) -> Option<String> {
        let command = self.sign_in?;
        let folder = match self.name {
            "Claude Code" => "~/.local/bin/",
            "Codex" => "~/.npm-global/bin/",
            _ => "",
        };
        Some(format!("{folder}{command}"))
    }
}

/// How the CLI of this backend is installed and signed in to. `None` for what is no CLI a
/// person installs (the gateway, the scripted backend).
pub fn setup(backend: &str) -> Option<Setup> {
    let found = match backend {
        "claude" => Setup {
            name: "Claude Code",
            install: "curl -fsSL https://claude.ai/install.sh | bash",
            sign_in: Some("claude auth login"),
        },
        "codex" => Setup {
            name: "Codex",
            install: "npm install -g --prefix ~/.npm-global @openai/codex",
            sign_in: Some("codex login --device-auth"),
        },
        "opencode" => Setup {
            name: "OpenCode",
            install: "curl -fsSL https://opencode.ai/install | bash -s -- --version 1.18.33",
            sign_in: None,
        },
        "deepseek" => Setup {
            name: "OpenCode",
            install: "curl -fsSL https://opencode.ai/install | bash -s -- --version 1.18.33",
            sign_in: Some("opencode auth login"),
        },
        "agy" | "agy-acp" | "antigravity" => Setup {
            name: "Antigravity (agy)",
            install: "https://antigravity.google/docs/getting-started/",
            sign_in: Some("agy"),
        },
        "grok" => Setup {
            name: "Grok",
            install: "https://docs.grok.com/build/overview",
            sign_in: Some("grok login --device-auth"),
        },
        "muse" => Setup {
            name: "Muse Code",
            install: "the Muse Code installer",
            sign_in: Some("muse"),
        },
        _ => return None,
    };
    Some(found)
}

/// How the install step is said: a command in backticks, or a page to read.
fn install_step(setup: &Setup) -> (String, String) {
    if setup.install.starts_with("https://") {
        (
            format!("Install it as described at {}", setup.install),
            format!("Installer det slik det står på {}", setup.install),
        )
    } else if setup.install.contains(' ') {
        (
            format!("Install it with `{}`", setup.install),
            format!("Installer det med `{}`", setup.install),
        )
    } else {
        (
            format!("Install it with {}", setup.install),
            format!("Installer det med {}", setup.install),
        )
    }
}

/// What the user is told when this backend's CLI is not on the computer: what to install and
/// how to sign in, in one sentence. `unsupported`: the version found, where the CLI is there
/// but is one the Host cannot run (OpenCode 2.x).
pub fn missing_said(backend: &str, unsupported: Option<&str>) -> Said {
    let Some(setup) = setup(backend) else {
        return Said::new(
            format!("The {backend} CLI isn't installed on this computer. {FOUND_LIVE}"),
            format!("{backend}-verktøyet er ikke installert på denne maskinen. {FOUND_LIVE_NB}"),
        );
    };
    let name = setup.name;
    if let Some(version) = unsupported {
        return Said::new(
            format!(
                "Pod runs OpenCode 1.x, and this computer has OpenCode {version}. Install 1.x \
                 with `{}`, then send the message again. {FOUND_LIVE}",
                setup.install
            ),
            format!(
                "Pod kjører OpenCode 1.x, og denne maskinen har OpenCode {version}. Installer \
                 1.x med `{}`, og send meldingen igjen. {FOUND_LIVE_NB}",
                setup.install
            ),
        );
    }
    let (install_en, install_nb) = install_step(&setup);
    let (sign_en, sign_nb) = match setup.first_sign_in() {
        Some(command) => (
            format!(", sign in with `{command}`"),
            format!(", logg inn med `{command}`"),
        ),
        None => (String::new(), String::new()),
    };
    Said::new(
        format!(
            "{name} isn't installed on this computer. {install_en}{sign_en}, then send the \
             message again. {FOUND_LIVE}"
        ),
        format!(
            "{name} er ikke installert på denne maskinen. {install_nb}{sign_nb}, og send \
             meldingen igjen. {FOUND_LIVE_NB}"
        ),
    )
}

/// What the user is told when this backend's CLI is there but was never signed in.
pub fn not_signed_in_said(backend: &str) -> Said {
    let named = crate::turn_error::backend_name(backend);
    let at = if named.is_empty() {
        "the provider".to_string()
    } else {
        named
    };
    match setup(backend).and_then(|setup| setup.sign_in) {
        Some(command) => Said::new(
            format!(
                "You're not signed in to {at} on this computer yet. Tap Sign in, or run \
                 `{command}` on the computer, then try again."
            ),
            format!(
                "Du er ikke logget inn hos {at} på denne maskinen ennå. Trykk Logg inn, eller \
                 kjør `{command}` på maskinen, og prøv igjen."
            ),
        ),
        None => Said::new(
            format!("You're not signed in to {at} on this computer yet. Sign in, then try again."),
            format!(
                "Du er ikke logget inn hos {at} på denne maskinen ennå. Logg inn, og prøv igjen."
            ),
        ),
    }
}

/// The major version in what a CLI says of its version ("1.18.33", "opencode 2.6.7",
/// "v2.0.0"): the first number in it.
pub fn major_version(said: &str) -> Option<u64> {
    said.split(|sign: char| !sign.is_ascii_alphanumeric() && sign != '.')
        .map(|word| word.trim_start_matches('v'))
        .find(|word| word.starts_with(|sign: char| sign.is_ascii_digit()) && word.contains('.'))
        .and_then(|word| word.split('.').next())
        .and_then(|major| major.parse().ok())
}

/// The version in what a CLI says of its version: the first word that reads as one.
pub fn version_word(said: &str) -> Option<&str> {
    said.split(|sign: char| sign.is_whitespace() || sign == ',')
        .map(|word| word.trim_start_matches('v'))
        .find(|word| word.starts_with(|sign: char| sign.is_ascii_digit()) && word.contains('.'))
}

/// Whether an OpenCode that says this of its version is one the Host can run.
pub fn opencode_supported(said: &str) -> bool {
    major_version(said).is_none_or(|major| major < 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_cli_names_its_install_and_sign_in_commands() {
        let said = missing_said("codex", None);
        assert_eq!(
            said.en,
            "Codex isn't installed on this computer. Install it with `npm install -g \
             --prefix ~/.npm-global @openai/codex`, sign in with `~/.npm-global/bin/codex login \
             --device-auth`, then send the message again. Pod finds it without a restart."
        );
        assert!(said.nb.contains("codex login --device-auth"));
    }

    #[test]
    fn opencode_two_is_refused_with_the_pinned_install() {
        assert!(!opencode_supported("2.6.7"));
        assert!(!opencode_supported("opencode v2.0.0"));
        assert!(opencode_supported("1.18.33"));
        assert!(opencode_supported("garbled"));
        assert_eq!(version_word("opencode 2.6.7\n"), Some("2.6.7"));
        let said = missing_said("opencode", Some("2.6.7"));
        assert!(
            said.en
                .starts_with("Pod runs OpenCode 1.x, and this computer has OpenCode 2.6.7.")
        );
        assert!(said.en.contains(OPENCODE_PIN));
        assert!(said.en.ends_with(FOUND_LIVE));
    }

    #[test]
    fn never_signed_in_is_not_called_expired() {
        let said = not_signed_in_said("claude");
        assert!(
            said.en
                .starts_with("You're not signed in to Claude on this computer yet.")
        );
        assert!(said.en.contains("claude auth login"));
        assert!(!said.en.contains("expired"));
    }
}

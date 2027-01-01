use super::{App, Arc, Clock, Desk, json};
use Unavailable::{NotReady, SignedOut, Unknown};

#[derive(Debug, Clone, Copy)]
pub(crate) enum Unavailable {
    SignedOut,
    NotReady(&'static str),
    Unknown(&'static str),
}

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SignedOut => f.write_str("needs sign-in"),
            NotReady(reason) | Unknown(reason) => f.write_str(reason),
        }
    }
}

/// Check the local sign-in for the tool this job needs. No provider usage
/// request is made. Keep CLI work off the async scheduler.
pub(crate) async fn ready(app: &App, tool: &str, pinned: bool) -> Result<(), Unavailable> {
    ready_with(&app.sign_ins, app.clock.as_ref(), &app.limits, tool, pinned).await
}

pub(crate) async fn ready_with(
    desk: &Desk,
    clock: &(dyn Clock + Send + Sync),
    limits: &Arc<crate::quota::Desk>,
    tool: &str,
    pinned: bool,
) -> Result<(), Unavailable> {
    let tool = clarp_backend::canonical_id(tool);
    if pinned {
        // A custom provider can work even when its CLI's first-party login
        // command says signed out. Never redirect a chosen model.
        return if clarp_backend::program(tool).is_some_and(|p| !crate::logins::installed(&p)) {
            Err(NotReady("is not installed"))
        } else {
            Ok(())
        };
    }
    let program = clarp_backend::program(tool).ok_or(NotReady("is unavailable"))?;
    let path = clarp_child::which(&program).ok_or(NotReady("is not installed"))?;
    let home = crate::config::home();
    let signed = match tool {
        "claude" | "codex" => {
            let now = clock.now_ms();
            let files = crate::logins::files(&home);
            let file = files.get(tool);
            let stamp = file.and_then(|file| crate::logins::digest(file));
            if let Some(known) = stamp.and_then(|s| limits.login_result(tool, s, now)) {
                // A failed usage refresh can reflect an expired access token.
                // Allow the shared local check to recognize a renewable login.
                if known {
                    return Ok(());
                }
                if tool != "claude"
                    || !file.is_some_and(|path| crate::logins::renewable_claude(path, now))
                {
                    return Err(SignedOut);
                }
            }
            desk.local
                .check(tool, path, home, stamp, now)
                .await
                .map_err(Unknown)?
        }
        "agy-acp" => desk
            .agy_status
            .lock()
            .await
            .signed_in(clock, &home)
            .await
            .ok_or(Unknown("sign-in could not be checked"))?,
        "grok" => {
            let mut row = json!({});
            desk.grok_status.tell(clock, &mut row).await;
            match row["state"].as_str() {
                Some("valid") => true,
                Some("signed_out") => false,
                _ => return Err(Unknown("sign-in could not be checked")),
            }
        }
        "opencode" | "deepseek" => {
            let deepseek = tool == "deepseek";
            tokio::task::spawn_blocking(move || {
                if let Some(version) = crate::tool_check::version(&path)
                    && !clarp_kernel::tool_setup::opencode_supported(&version)
                {
                    return Err(NotReady("needs OpenCode 1.x"));
                }
                if deepseek {
                    return Ok(crate::logins::opencode::deepseek_ready(&home));
                }
                let other = clarp_backend::PROGRAMS.iter().any(|(id, _, _)| {
                    !matches!(*id, "opencode" | "deepseek")
                        && clarp_backend::program(id)
                            .is_some_and(|program| crate::logins::installed(&program))
                });
                // An unsigned OpenCode is suitable for a single-tool installation,
                // never an implicit destination for another provider's private input.
                Ok(!other || !crate::logins::opencode::signed_provider_ids(&home).is_empty())
            })
            .await
            .map_err(|_| Unknown("sign-in could not be checked"))??
        }
        _ => {
            return Err(NotReady(
                "has no verifiable sign-in for automatic selection",
            ));
        }
    };
    signed.then_some(()).ok_or(SignedOut)
}

//! A named app operation in its caller's own turn. Keep the scope of the
//! target even on a route that does not return a session in its reply.
use super::{
    App, Ask, Method, ToolAnswer, ToolCall, json, misread, own_ask, parse, queried,
    refused_by_host, shown,
};
use crate::bound_privacy::{self, Reader};

mod vocabulary;
pub(super) use vocabulary::VOCAB;

pub(super) const COMMANDS: [&str; 15] = [
    "janitor defaults",
    "janitor models",
    "trigger preview",
    "skills list",
    "skills set",
    "settings send",
    "settings heartbeat",
    "agent heartbeat",
    "agent profile",
    "agent personality",
    "agent voice",
    "voice list",
    "voice providers",
    "voice set",
    "voice preview",
];

struct Operation {
    ask: Ask,
    session: Option<String>,
}

fn settings(command: &str, rest: &[String]) -> Result<Operation, String> {
    let mut session = None;
    let ask = match command {
        "janitor defaults" => {
            let p = parse(rest, &["--json"], &[], &[])?;
            if let Some(raw) = p.option("--json") {
                let body = serde_json::from_str::<serde_json::Value>(raw)
                    .ok()
                    .filter(serde_json::Value::is_object)
                    .ok_or("Expected a JSON object for Fast or Deep")?;
                Ask::with(Method::PATCH, "/janitors/defaults", body)
            } else {
                Ask::get("/janitors/defaults")
            }
        }
        "janitor models" => {
            let name = &parse(rest, &[], &[], &["session"])?.positional[0];
            if matches!(name.trim(), "" | "." | "..") {
                return Err("Expected a janitor session".into());
            }
            Ask::get(format!(
                "/janitors/{}/effective-model-chain",
                super::path_segment(name)
            ))
        }
        "trigger preview" => {
            let p = parse(rest, &["--count"], &[], &["cron", "timezone"])?;
            Ask::get(queried(
                "/janitor-triggers/preview",
                &[
                    ("cron", Some(&p.positional[0])),
                    ("timezone", Some(&p.positional[1])),
                    ("count", p.option("--count")),
                ],
            ))
        }
        "skills list" => {
            parse(rest, &[], &[], &[])?;
            Ask::get("/managed-skills")
        }
        "skills set" => {
            let p = parse(rest, &[], &[], &["skill", "{on,off}"])?;
            let enabled = super::on_or_off("{on,off}", &p.positional[1])?;
            Ask::post(
                "/managed-skills",
                json!({"skill_id":p.positional[0],"enabled":enabled}),
            )
        }
        "settings send" => {
            let p = parse(rest, &[], &[], &["[rule]"])?;
            match p.positional.first() {
                None => Ask::get("/send-settings"),
                Some(rule) => Ask::post("/send-settings", json!({"while_busy":rule})),
            }
        }
        "agent heartbeat" => {
            let p = parse(rest, &[], &[], &["session", "[state]"])?;
            session = Some(p.positional[0].clone());
            match p.positional.get(1) {
                None => Ask::get(queried(
                    "/agent-heartbeat/status",
                    &[("session", session.as_deref())],
                )),
                Some(state) => {
                    let enabled = super::on_or_off("{on,off}", state)?;
                    Ask::post(
                        "/agent-heartbeat",
                        json!({"session":session,"heartbeat_enabled":enabled}),
                    )
                }
            }
        }
        "settings heartbeat" => {
            let p = parse(
                rest,
                &["--interval", "--backoff", "--cap", "--dormant"],
                &[],
                &[],
            )?;
            let mut patch = json!({});
            for (option, key) in [
                ("--interval", "heartbeat_interval_sec"),
                ("--cap", "heartbeat_backoff_cap_sec"),
                ("--dormant", "heartbeat_dormant_after_noops"),
            ] {
                if let Some(n) = p.whole(option)? {
                    patch[key] = json!(n);
                }
            }
            if let Some(name) = p.option("--backoff") {
                patch["heartbeat_backoff_strategy"] = json!(name);
            }
            if rest.is_empty() {
                Ask::get("/heartbeat/settings")
            } else {
                Ask::post("/heartbeat/settings", patch)
            }
        }
        _ => return Err("Unknown setting".into()),
    };
    Ok(Operation { ask, session })
}

fn profile(command: &str, rest: &[String]) -> Result<Operation, String> {
    let fields: &[&str] = match command {
        "agent profile" => &["session"],
        "agent personality" => &["session", "text"],
        "agent voice" => &["session", "provider", "voice_id"],
        "voice preview" => &["provider", "voice_id"],
        "voice set" => &["provider", "fallback"],
        "voice list" => &["[session]"],
        "voice providers" => &[],
        _ => return Err("Unknown voice command".into()),
    };
    let args = parse(rest, &[], &[], fields)?.positional;
    let session = match command {
        "voice list" | "agent profile" | "agent voice" | "agent personality" => {
            args.first().cloned()
        }
        _ => None,
    };
    let ask = match command {
        "agent profile" => Ask::get(queried(
            "/agent-profile",
            &[("session", session.as_deref())],
        )),
        "agent personality" => Ask::post(
            "/agent-profile",
            json!({"session":args[0],"personality":args[1]}),
        ),
        "agent voice" => Ask::post(
            "/agent-voice",
            json!({"session":args[0],"provider":args[1],"voice_id":args[2]}),
        ),
        "voice list" => Ask::get(queried("/voice-catalog", &[("for", session.as_deref())])),
        "voice providers" => Ask::get("/tts/providers"),
        "voice set" => Ask::post(
            "/tts/providers",
            json!({"provider":args[0],"fallback":args[1]}),
        ),
        "voice preview" => Ask::get(queried(
            "/voice-preview",
            &[("provider", Some(&args[0])), ("id", Some(&args[1]))],
        )),
        _ => unreachable!(),
    };
    Ok(Operation { ask, session })
}

pub(super) async fn run(
    app: &App,
    call: &ToolCall,
    owner_token: bool,
    command: &'static str,
    rest: &[String],
) -> ToolAnswer {
    let by = match bound_privacy::reader_of_call(app, call, owner_token).await {
        Ok(reader @ (Reader::Owner | Reader::Agent { org_id: None, .. })) => reader,
        _ => return ToolAnswer::said(4, "A verified personal turn or owner is required"),
    };
    let parsed = if matches!(
        command.split_once(' '),
        Some(("settings" | "janitor" | "skills" | "trigger", _))
    ) || command == "agent heartbeat"
    {
        settings(command, rest)
    } else if VOCAB.contains(&command) {
        vocabulary::operation(command, rest)
    } else {
        profile(command, rest)
    };
    let Operation { mut ask, session } = match parsed {
        Ok(op) => op,
        Err(why) => return misread(command, &why),
    };
    let target = if let Some(name) = session {
        let directory = app.fleet.directory();
        let Some(member) = directory.by_session(name.trim()).filter(|m| {
            by == Reader::Owner
                || (m.record.org_id.is_none() && bound_privacy::may_read(&by, &m.record))
        }) else {
            return ToolAnswer::said(4, "Agent not found");
        };
        if matches!(command, "vocab assign" | "vocab unassign")
            && let Some(body) = &mut ask.body
        {
            body["agent_id"] = json!(member.record.agent_id);
        }
        Some(member.record.agent_id.clone())
    } else {
        None
    };
    let mutation = ask.method != Method::GET;
    let (status, answer) = own_ask(app, call, owner_token, ask.method, &ask.path, ask.body).await;
    if !(200..300).contains(&status) {
        return refused_by_host(status, &answer);
    }
    if mutation {
        crate::admin_tool::activity::note(app, &by, command, target.as_deref()).await;
    }
    shown(&answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_managed_skill_switch_uses_the_installers_id_and_a_boolean() -> Result<(), String> {
        let op = settings("skills set", &["optional".into(), "off".into()])?;
        assert_eq!(
            op.ask,
            Ask::post(
                "/managed-skills",
                json!({"skill_id":"optional","enabled":false})
            )
        );
        assert!(settings("skills set", &["optional".into(), "oops".into()]).is_err());
        Ok(())
    }
}

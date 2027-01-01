//! Agent-to-agent prompts, delayed timers, user notes, session listing, model tuning, and turn control.

use clarp_kernel::python;
use clarp_protocol::requests::SendRequest;
use serde_json::{Value, json};

use super::{python_indented, refused_by_host, shown, usage};
use crate::artifact_tool::{Parsed, parse};
use crate::edge::{self, App};
use crate::ids;
use crate::peers::{self, Failed};
use crate::tools::{ToolAnswer, ToolCall};

const PROMPT_TIMER: &str = "--scheduled-prompt";

/// `pod-admin prompt`: a message to an agent of this Host, from an agent (`--from`) or
/// from something that runs by itself (`--origin`).
pub(crate) async fn prompt(
    app: &App,
    call: &ToolCall,
    args: &[String],
    owner_token: bool,
) -> ToolAnswer {
    match args {
        [list] if list == "--list" => {
            return super::delayed::manage::control(app, call, owner_token, None).await;
        }
        [flag, id] if flag == "--cancel" => {
            return super::delayed::manage::control(app, call, owner_token, Some(id)).await;
        }
        _ => {}
    }
    let valued = [
        "--to", "--from", "--text", "--delay", "--origin", "--server",
    ];
    let parsed = match parse(args, &valued, &[PROMPT_TIMER], &[]) {
        Ok(parsed) => parsed,
        Err(why) => return usage(&why),
    };
    let missing: Vec<&str> = ["--to", "--text"]
        .into_iter()
        .filter(|name| parsed.option(name).is_none())
        .collect();
    if !missing.is_empty() {
        return usage(&format!(
            "the following arguments are required: {}",
            missing.join(", ")
        ));
    }
    let origin = match parsed.option("--origin") {
        None => None,
        Some(origin @ ("automation" | "watcher")) => Some(origin),
        Some(other) => {
            return usage(&format!(
                "argument --origin: invalid choice: '{other}' (choose from 'automation', 'watcher')"
            ));
        }
    };
    let from = parsed.option("--from").filter(|from| !from.is_empty());
    if from.is_some() && origin.is_some() {
        return ToolAnswer::said(1, "--origin cannot be combined with --from");
    }
    if parsed
        .option("--delay")
        .is_some_and(|delay| !delay.is_empty())
    {
        let token = call
            .env
            .get(crate::turn_identity::TURN_ENV)
            .map(String::as_str);
        if let Some(sender) = from.and_then(|from| app.anyone(from)) {
            match crate::turn_identity::presented(app, token).await {
                Ok(Some(own)) if own.record.agent_id != sender.record.agent_id => {
                    let own = &own.record.session;
                    return ToolAnswer::said(
                        4,
                        format!(
                            "pod-admin prompt: this turn belongs to {own}, not the sender {}; use --from {own}; nothing was sent",
                            sender.record.session
                        ),
                    );
                }
                Err(why) => {
                    return ToolAnswer::said(
                        4,
                        format!("pod-admin prompt: {}; nothing was sent", why.message()),
                    );
                }
                _ => {}
            }
        }
        // The timer runs outside any turn. What an agent bound to a provider of its own
        // schedules for another agent is its words: it goes out under its name, whatever
        // `--from` says, so an agent that may not read it is given that it came and not what
        // it says, and another Host is refused it (`bound_privacy`). Its own timed wakeups
        // (`--to` itself) stay as they were asked.
        let own = match crate::turn_identity::presented(app, token).await {
            Ok(own) => own,
            Err(why) => {
                return ToolAnswer::said(
                    4,
                    format!("pod-admin prompt: {}; nothing was sent", why.message()),
                );
            }
        };
        let named = |named: Option<&str>| named.and_then(|named| app.anyone(python::strip(named)));
        let (to, sender) = (named(parsed.option("--to")), named(from));
        let server = parsed
            .option("--server")
            .is_some_and(|server| !server.is_empty());
        if server && let Some(refused) = own.as_ref().and_then(|own| kept_here(&own.record)) {
            return refused;
        }
        if own.is_none() && !server && to.as_ref().is_some_and(|m| m.record.org_id.is_some()) {
            return ToolAnswer::said(
                4,
                "pod-admin prompt: a delayed prompt to an agent that works for an \
                 organization is set by an agent, from a turn of its own; nothing was \
                 scheduled. pod-admin schedule add wakes it from a terminal.",
            );
        }
        let bound_sender = delayed_sender(
            own.as_ref().map(|own| &own.record),
            to.as_ref().map(|to| &to.record),
            sender.as_ref().map(|sender| &sender.record),
            server,
        );
        let mut parsed = parsed;
        if let Some(session) = bound_sender {
            parsed.options.remove("--origin");
            parsed.options.insert("--from".into(), session);
        }
        let key = message_id(call, &parsed);
        return super::delayed::schedule(app, &parsed, token, owner_token, key).await;
    }
    let id = message_id(call, &parsed);
    deliver(app, call, &parsed, owner_token, id, None).await
}

/// The id of the message this call sends, now or later. The recipient's log knows every id it
/// has for as long as the agent is there, so a message asked for again is not another one.
fn message_id(call: &ToolCall, parsed: &Parsed) -> String {
    let named = |option| parsed.option(option).filter(|said| !said.is_empty());
    let sender = named("--from").or(named("--origin")).unwrap_or_default();
    format!(
        "clarp-admin-{}",
        call.name_of("message", python::strip(sender), 16)
    )
}

/// Both immediate and delayed messages go through the same admission path. The
/// timer carries the original message ID and the local identity it was meant for.
pub(super) async fn deliver(
    app: &App,
    call: &ToolCall,
    parsed: &Parsed,
    owner_token: bool,
    message_id: String,
    target: Option<String>,
) -> ToolAnswer {
    let to = parsed.option("--to").unwrap_or_default();
    let from = parsed.option("--from").filter(|from| !from.is_empty());
    let origin = parsed.option("--origin");
    // A legacy timer may have no turn token. Unattributed wakeups and
    // self-prompts are background work, including when the command names its own sender.
    let waits_for_resume = from.is_none_or(|from| {
        let (from, to) = (python::strip(from), python::strip(to));
        from == to
            || app
                .anyone(from)
                .zip(app.anyone(to))
                .is_some_and(|(sender, target)| sender.record.agent_id == target.record.agent_id)
    });
    let request = SendRequest {
        session: to.to_string(),
        text: parsed.option("--text").unwrap_or_default().to_string(),
        queue_if_busy: waits_for_resume.then_some(true),
        // One id for the message, however often the tool has to ask.
        client_msg_id: Some(message_id),
        if_agent_id: target,
        synthesize_audio: Some(false),
        hands_free: Some(false),
        origin: Some(if from.is_some() {
            "agent".to_string()
        } else {
            origin.unwrap_or("automation").to_string()
        }),
        sender: from.map(|from| json!(from)),
        ..SendRequest::default()
    };
    // For an agent of another Host the owner named: that Host's own send.
    if let Some(server) = parsed
        .option("--server")
        .filter(|server| !server.is_empty())
    {
        // Anti-bypass gate: whitelisted agents cannot relay to remote peers during Lockdown.
        let token = call
            .env
            .get(crate::turn_identity::TURN_ENV)
            .map(String::as_str);
        if let Ok(Some(own)) = crate::turn_identity::presented(app, token).await
            && app
                .lockdown
                .blocked_cross_agent_bypass(app.clock.now_ms(), &own.record.session, None)
                .is_some()
        {
            return ToolAnswer::said(
                4,
                "pod-admin prompt: the Host refused it (HTTP 423): lockdown_bypass_blocked: \
                 Whitelisted agents cannot message remote peers while Lockdown Mode is active",
            );
        }
        // One whose words another Host does not read is refused, whether it sends there or is
        // named as the sender (`bound_privacy`).
        let caller = match crate::bound_privacy::caller_of(app, call, owner_token).await {
            Ok(reader) => reader.agent_id().map(str::to_string),
            Err(refused) => return refused,
        };
        let named = from.and_then(|from| app.anyone(python::strip(from)));
        let directory = app.fleet.directory();
        let refused = directory
            .members
            .iter()
            .find(|member| Some(&member.record.agent_id) == caller.as_ref())
            .cloned()
            .into_iter()
            .chain(named)
            .find_map(|member| kept_here(&member.record));
        if let Some(refused) = refused {
            return refused;
        }
        let mut payload = json!(request);
        payload["force_session"] = json!(true);
        return match peers::send(app, server, payload).await {
            Ok(answer) => {
                ToolAnswer::printed(0, serde_json::to_string_pretty(&answer).unwrap_or_default())
            }
            Err(Failed::Unknown(name)) => ToolAnswer::said(
                1,
                format!("pod-admin prompt: unknown or disabled peer: {name}"),
            ),
            Err(Failed::Refused { status, detail }) => ToolAnswer::said(
                4,
                format!("pod-admin prompt: the Host refused it (HTTP {status}): {detail}"),
            ),
            Err(Failed::Down(why)) => ToolAnswer::said(
                5,
                format!(
                    "pod-admin prompt: {why}. It may have arrived: do not send it again \
                     without looking"
                ),
            ),
        };
    }
    // Made from the agent's own turn, by the token the turn gave its tools: the Host knows
    // whose message it is (`coordination::principal`).
    let token = call
        .env
        .get(crate::turn_identity::TURN_ENV)
        .map(String::as_str);
    let sent = match crate::coordination::made(app, token, false, false, owner_token).await {
        Ok(mut made) => {
            made.tools = !owner_token;
            made.housekeeping = if from.is_some() {
                waits_for_resume
            } else {
                parsed.flags.contains(PROMPT_TIMER)
            };
            edge::send_from(app, request, &made).await
        }
        Err(failed) => Err(failed),
    };
    match sent {
        Ok(sent) => match serde_json::to_string_pretty(&sent) {
            Ok(shown) => ToolAnswer::printed(0, shown),
            Err(error) => ToolAnswer::said(1, format!("pod-admin prompt: {error}")),
        },
        Err(refused) if refused.status().is_client_error() => ToolAnswer::said(
            4,
            format!(
                "pod-admin prompt: the Host refused it (HTTP {}): {}",
                refused.status().as_u16(),
                refused.message()
            ),
        ),
        Err(failed) => ToolAnswer::said(
            1,
            format!(
                "pod-admin prompt: the Host could not do it: {}",
                failed.message()
            ),
        ),
    }
}

/// The refusal of a message to another Host from an agent whose words stay on this one: that of
/// a provider of its own, or of an organization.
fn kept_here(record: &crate::fleet::AgentRecord) -> Option<ToolAnswer> {
    use crate::bound_privacy::{OTHER_ORG, REFUSED, other_org_words, refusal_words};
    let (code, why) = if record.org_id.is_some() {
        (OTHER_ORG, other_org_words(&record.persona))
    } else if record.bound() {
        (REFUSED, refusal_words(&record.persona))
    } else {
        return None;
    };
    Some(ToolAnswer::said(
        4,
        format!(
            "pod-admin prompt: the Host refused it (HTTP 409): {code}: {why} Another Host reads \
             none of its words."
        ),
    ))
}

/// Whom a delayed prompt scheduled from a turn of `own` goes out as, where it is not as it was
/// asked: an agent bound to a provider of its own sends its words under its own name, whatever
/// `--from` says (`bound_privacy`). Its own timed wakeups (`--to` itself) stay as asked, so
/// they stay automation, but only on this Host: with `--server`, `--to` names an agent of
/// another Host, which may bear its name. `None`: as asked.
pub(super) fn delayed_sender(
    own: Option<&crate::fleet::AgentRecord>,
    to: Option<&crate::fleet::AgentRecord>,
    from: Option<&crate::fleet::AgentRecord>,
    server: bool,
) -> Option<String> {
    let own = own.filter(|own| own.bound())?;
    let is_own = |named: Option<&crate::fleet::AgentRecord>| {
        named.is_some_and(|named| named.agent_id == own.agent_id)
    };
    let to_itself = !server && is_own(to);
    (!to_itself && !is_own(from)).then(|| own.session.clone())
}

pub(super) fn parse_delay(value: &str) -> Result<i64, String> {
    let (count, scale) = value
        .strip_suffix('s')
        .map(|count| (count, 1))
        .or_else(|| value.strip_suffix('m').map(|count| (count, 60)))
        .or_else(|| value.strip_suffix('h').map(|count| (count, 3_600)))
        .filter(|(count, _)| !count.is_empty())
        .ok_or("delay must look like 30s, 5m, or 2h")?;
    let seconds = python::int(count)
        .ok_or_else(|| {
            format!(
                "invalid literal for int() with base 10: {}",
                python::text(count)
            )
        })?
        .checked_mul(scale)
        .and_then(|seconds| i64::try_from(seconds).ok())
        .ok_or("delay is out of range")?;
    Ok(seconds)
}

/// `pod-admin tell-user --from SESSION --text TEXT`: a note for the user in the agent's own
/// chat, shown and notified whatever turn it is in. Only from the agent's own running turn:
/// the Host knows it by the token the turn gave its tools.
pub(super) async fn tell_user(app: &App, call: &ToolCall, args: &[String]) -> ToolAnswer {
    let usage = |why: &str| {
        ToolAnswer::said(
            2,
            format!(
                "usage: pod-admin tell-user [-h] --from FROM_SESSION --text TEXT\n\
                 pod-admin tell-user: error: {why}"
            ),
        )
    };
    let parsed = match parse(args, &["--from", "--text"], &[], &[]) {
        Ok(parsed) => parsed,
        Err(why) => return usage(&why),
    };
    let missing: Vec<&str> = ["--from", "--text"]
        .into_iter()
        .filter(|name| parsed.option(name).is_none())
        .collect();
    if !missing.is_empty() {
        return usage(&format!(
            "the following arguments are required: {}",
            missing.join(", ")
        ));
    }
    let body = json!({
        "session": parsed.option("--from").unwrap_or_default(),
        "text": parsed.option("--text").unwrap_or_default(),
        "note_id": call.note_id.clone().unwrap_or_else(|| format!("tell-{}", ids::hex(8))),
    });
    let token = call
        .env
        .get(crate::turn_identity::TURN_ENV)
        .map(String::as_str);
    match crate::coordination::leave_note(app, &body, token).await {
        Ok(answer) => shown(&answer),
        Err(refused) if refused.status().is_client_error() => ToolAnswer::said(
            4,
            format!(
                "pod-admin tell-user: the Host refused it (HTTP {}): {}",
                refused.status().as_u16(),
                refused.message()
            ),
        ),
        Err(failed) => ToolAnswer::said(
            1,
            format!(
                "pod-admin tell-user: the Host could not do it: {}",
                failed.message()
            ),
        ),
    }
}

const RESUME_USAGE: &str = "usage: pod-admin resume [-h] --session SESSION [--from FROM_SESSION]";
const STOP_RESUME: &str =
    "Use pod-admin resume --session SESSION [--from FROM_SESSION] to resume the queue.";

pub(crate) fn stop_resume_help(args: &[String]) -> Option<ToolAnswer> {
    let (command, args) = args.split_first()?;
    if !matches!(command.as_str(), "stop" | "resume") {
        return None;
    }
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--" => break,
            "--session" | "--from" | "--reason" => {
                args.next();
            }
            "-h" | "--help" if command == "resume" => {
                return Some(ToolAnswer::printed(0, RESUME_USAGE));
            }
            "-h" | "--help" => {
                return Some(ToolAnswer::printed(
                    0,
                    format!(
                        "usage: pod-admin stop [-h] --session SESSION --reason REASON [--from FROM_SESSION]\n{STOP_RESUME}"
                    ),
                ));
            }
            _ => {}
        }
    }
    None
}

pub(super) async fn resume(app: &App, call: &ToolCall, args: &[String]) -> ToolAnswer {
    let usage =
        |why| ToolAnswer::said(2, format!("{RESUME_USAGE}\npod-admin resume: error: {why}"));
    let parsed = match parse(args, &["--session", "--from"], &[], &[]) {
        Ok(parsed) => parsed,
        Err(why) => return usage(why),
    };
    let Some(session) = parsed.option("--session") else {
        return usage("the following arguments are required: --session".to_string());
    };
    let claimed = parsed
        .option("--from")
        .filter(|from| !from.is_empty())
        .map_or(Value::Null, |from| json!(format!("agent:{from}")));
    let token = call
        .env
        .get(crate::turn_identity::TURN_ENV)
        .map(String::as_str);
    let by = match crate::controls::control_of(
        app,
        crate::controls::Caller::Claimed,
        token,
        Some(&claimed),
        None,
    )
    .await
    {
        Ok(by) => by,
        Err(why) => return ToolAnswer::said(1, why.message()),
    };
    let asked = json!({"id": session, "kind": "clarp", "action": "unpause"});
    let (status, answer) = crate::seats::resume_as(app, &asked, &by.actor).await;
    if status == 200 {
        ToolAnswer::printed(0, python_indented(&answer))
    } else {
        refused_by_host(status, &answer)
    }
}

/// `pod-admin stop` and `pod-admin repair` (`--session --reason [--from]`): an agent stops
/// another's turn, or gives back a turn of another that nothing runs, saying who acts (`--from`,
/// recorded as `agent:<it>`; the user where it is not given) and why. Asked with the token of the
/// turn the command runs in, as the Python tool asks it (`X-Clarp-Turn`), so that an agent is
/// known by its turn and not by its word. What is printed is the Python tool's: the answer, as
/// `json.dumps(answer, indent=2)` writes it, or the refusal it does not catch.
pub(super) async fn control(
    app: &App,
    call: &ToolCall,
    command: &str,
    args: &[String],
) -> ToolAnswer {
    let usage = |why: &str| {
        ToolAnswer::said(
            2,
            format!(
                "usage: pod-admin {command} [-h] --session SESSION --reason REASON \
                 [--from FROM_SESSION]\npod-admin {command}: error: {why}"
            ),
        )
    };
    let parsed = match parse(args, &["--session", "--reason", "--from"], &[], &[]) {
        Ok(parsed) => parsed,
        Err(why) => return usage(&why),
    };
    let missing: Vec<&str> = ["--session", "--reason"]
        .into_iter()
        .filter(|name| parsed.option(name).is_none())
        .collect();
    if !missing.is_empty() {
        let why = format!(
            "the following arguments are required: {}",
            missing.join(", ")
        );
        return usage(&why);
    }
    let session = parsed.option("--session").unwrap_or_default();
    let actor = match parsed.option("--from") {
        Some(from) if !from.is_empty() => format!("agent:{from}"),
        _ => "user".to_string(),
    };
    let body = json!({ "session": session, "actor": actor, "reason": parsed.option("--reason") });
    let token = call.env.get(crate::turn_identity::TURN_ENV);
    let token = token.map(String::as_str).filter(|token| !token.is_empty());
    let answered = if command == "stop" {
        let by = crate::controls::control_of(
            app,
            crate::controls::Caller::Claimed,
            token,
            body.get("actor"),
            body.get("reason"),
        );
        match by.await {
            Ok(by) => crate::controls::stop(app, session, by, true)
                .await
                .map(|stopped| {
                    json!({
                        "ok": stopped.ok, "terminated": stopped.terminated,
                        "stop_actor": stopped.stop_actor,
                        "stop_actor_verified": stopped.stop_actor_verified,
                        "stop_reason": stopped.stop_reason, "goals_paused": stopped.goals_paused,
                        "queue_paused": stopped.queue_paused, "text": stopped.text,
                    })
                }),
            Err(refused) => Err(refused),
        }
    } else {
        let data = body.as_object().cloned().unwrap_or_default();
        crate::controls::repair(app, &data, crate::controls::Caller::Claimed, token).await
    };
    match answered {
        Ok(answer) => ToolAnswer::printed(0, python_indented(&answer)),
        // The Python tool does not catch a refusal: it ends on its words.
        Err(refused) => {
            let status = refused.status();
            let words = status.canonical_reason().unwrap_or("Error");
            let said = format!(
                "urllib.error.HTTPError: HTTP Error {}: {words}",
                status.as_u16()
            );
            ToolAnswer::said(1, said)
        }
    }
}

pub(super) use super::sessions::{model, sessions};

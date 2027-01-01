use super::*;
use crate::{StagePerson, StageBridge, control::bindings::*, model_sync::sync_model_rc};
thread_local! {
    static EPOCH: Cell<u64>=const{Cell::new(0)};
    static GROUP:RefCell<Option<(u64,String)>>=const{RefCell::new(None)};
    static LAST_POLL:Cell<Option<Instant>>=const{Cell::new(None)};
    static POLLING:Cell<bool>=const{Cell::new(false)};
    static GENERATION:Cell<Option<u64>>=const{Cell::new(None)};
}
pub(super) fn invalidate() {
    EPOCH.set(epoch() + 1);
    if let Some(w) = crate::window() {
        w.global::<StageBridge>().set_busy(false);
    }
}
pub(super) fn epoch() -> u64 {
    EPOCH.get()
}
pub(in crate::control) fn wire(w: &AppWindow) {
    w.global::<StageBridge>()
        .bind_stage_action(|action, session| {
            let (Some(app), Some(w)) = (crate::app(), crate::window()) else {
                return;
            };
            let b = w.global::<StageBridge>();
            let action = action.to_string();
            let session = session.to_string();
            if crate::call_view::act(&app, &w, &action, &session) {
                return;
            }
            b.set_problem("".into());
            match action.as_str() {
                "open" => {
                    let _ = crate::commands::run(&app, &w, &b.get_mode());
                    return;
                }
                "mute" | "speaker" => {
                    let _ = audio(action == "speaker", !b.get_muted());
                    sync(&app, &w);
                    return;
                }
                "end" => EPOCH.set(epoch() + 1),
                _ if b.get_busy() => return,
                _ => {}
            }
            let Some(generation) = app.engine.borrow().voice_generation() else {
                b.set_problem(connect_first().into());
                return;
            };
            let Some((base, token)) = app.engine.borrow().endpoint() else {
                return;
            };
            let Ok(net) = Channel::new(base, &token) else {
                return;
            };
            EPOCH.set(epoch() + 1);
            let ticket = epoch();
            b.set_busy(true);
            slint::spawn_local(async move {
                let result = act(&app, &net, generation, &action, &session).await;
                if (ticket == epoch()
                    || matches!(action.as_str(), "end" | "drop") && ticket + 1 == epoch())
                    && app.engine.borrow().voice_generation() == Some(generation)
                {
                    let b = w.global::<StageBridge>();
                    b.set_busy(false);
                    if let Err(e) = result {
                        b.set_problem(e.into())
                    }
                    sync(&app, &w);
                }
            })
            .unwrap();
        });
}

// i18n: Calls page, error: there is no call with several agents to join
fn no_group() -> String {
    clarp_core::tr!("There is no group call to join.")
}

async fn group(app: &App, net: &Channel, action: &str, params: Value) -> Result<Value, String> {
    let net = net.clone();
    let action = action.to_owned();
    let rt = app.engine.borrow().runtime();
    rt.spawn(async move { net.group(&action, &params).await })
        .await
        .map_err(|_| lost())?
}

async fn act(app: &App, net: &Channel, g: u64, action: &str, s: &str) -> Result<(), String> {
    let ticket = epoch();
    let valid = || ticket == epoch() && app.engine.borrow().voice_generation() == Some(g);
    let key = GROUP.with_borrow(|v| {
        v.as_ref()
            .filter(|(generation, _)| *generation == g)
            .map(|(_, id)| id.clone())
    });
    let cmd = |name: &str, session: &str| json!({"action":name,"command_id":uuid::Uuid::new_v4().to_string(),"params":{"session":session}});
    let enabled = |mode: &str| app.features.borrow().is_command_allowed(mode);
    match action {
        "end" => {
            GROUP.set(None);
            let name = if active() == Some("oracle") {
                "oracle.stop"
            } else {
                "call.end"
            };
            let ended = execute(app, net, &cmd(name, ""), g).await;
            if let Some(id) = key {
                group(app, net, "end", json!({"call_id":id})).await?;
            }
            ended
        }
        "oracle" if enabled("oracle") => execute(app, net, &cmd("oracle.start", ""), g).await,
        "return" if active() == Some("oracle") => {
            let rt = app.engine.borrow().runtime();
            let net = net.clone();
            rt.spawn(async move { net.return_to_oracle().await })
                .await
                .map_err(|_| lost())?
        }
        "join" if enabled("calls") && active().is_none() => {
            let data = group(app, net, "get", Value::Null).await?;
            let record = &data["call"];
            let id = field(record, "call_id").map_err(|_| no_group())?;
            if record["state"] != "live" {
                return Err(no_group());
            }
            for member in record["participants"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|a| a["state"] != "left")
            {
                if !valid() {
                    return Err(cancelled());
                }
                let session = field(member, "session")?;
                let name = if active().is_none() {
                    "call.start"
                } else {
                    "call.add_agent"
                };
                let mut c = cmd(name, session);
                c["params"]["held"] = json!(member["state"] == "on_hold");
                execute(app, net, &c, g).await?;
                GROUP.set(Some((g, id.to_owned())));
            }
            Ok(())
        }
        "dial" if enabled("calls") => {
            if app.engine.borrow().roster().find(s).is_none()
                || clarp_core::all_hosts::is_peer_session(s)
            {
                // i18n: Calls page, error: the agent runs on another computer, so it cannot be called
                return Err(clarp_core::tr!("Choose an agent on this computer."));
            }
            let add = active().is_some();
            let c = cmd(if add { "call.add_agent" } else { "call.start" }, s);
            execute(app, net, &c, g).await?;
            let result = if let Some(id) = key {
                group(app, net, "add", json!({"call_id":id,"agent":s})).await
            } else {
                let sessions = LIVE.with_borrow(|calls| {
                    calls.iter().map(|c| c.session.clone()).collect::<Vec<_>>()
                });
                group(
                    app,
                    net,
                    "start",
                    json!({"agents":sessions,"request_id":c["command_id"]}),
                )
                .await
            };
            match result {
                Ok(data) => {
                    let id = field(&data["call"], "call_id")?.to_owned();
                    if valid() && active() == Some("call") {
                        GROUP.set(Some((g, id)));
                    } else {
                        group(app, net, "end", json!({"call_id":id})).await?;
                    }
                    Ok(())
                }
                Err(e) => {
                    if add && valid() {
                        execute(app, net, &cmd("call.remove_agent", s), g).await?;
                    }
                    // i18n: Calls page, error: a call with several agents could not start; {} is why
                    Err(clarp_core::tr!("The group call could not start. {}", e))
                }
            }
        }
        "hold" | "solo" | "drop" => {
            let held = LIVE
                .with_borrow(|v| v.iter().find(|c| c.session == s).map(|c| c.controls.held()))
                .ok_or_else(gone)?;
            let op = match action {
                "solo" => "switch",
                "drop" => "remove",
                _ if held => "resume",
                _ => "hold",
            };
            if let Some(id) = key {
                if action == "solo" {
                    let others = LIVE.with_borrow(|calls| {
                        calls
                            .iter()
                            .filter(|c| c.session != s && !c.controls.held())
                            .map(|c| c.session.clone())
                            .collect::<Vec<_>>()
                    });
                    if held {
                        group(app, net, "resume", json!({"agent":s,"call_id":id})).await?;
                    }
                    for other in others {
                        if !valid() {
                            return Err(cancelled());
                        }
                        group(app, net, "hold", json!({"agent":other,"call_id":id})).await?;
                        if valid() {
                            select(&other, true, false)?;
                        }
                    }
                }
                group(app, net, op, json!({"agent":s,"call_id":id})).await?;
            }
            if !valid() {
                return Err(cancelled());
            }
            if action == "drop" {
                execute(app, net, &cmd("call.remove_agent", s), g).await
            } else {
                select(s, !held, action == "solo")
            }
        }
        // i18n: Calls page, error: the button has nothing to do now, or calls are turned off
        _ => Err(clarp_core::tr!("That is not possible right now.")),
    }
}

// A group can change from the Host tools while Chats is open. A reply
// started before a local mutation cannot undo that mutation or resurrect a call.
fn refresh_group() {
    if POLLING.get()
        || LAST_POLL
            .get()
            .is_some_and(|at| at.elapsed() < Duration::from_secs(2))
    {
        return;
    }
    let Some((generation, id)) = GROUP.with_borrow(Clone::clone) else {
        return;
    };
    let Some(app) = crate::app() else { return };
    let Some((base, token)) = app.engine.borrow().endpoint() else {
        return;
    };
    let Ok(net) = Channel::new(base, &token) else {
        return;
    };
    LAST_POLL.set(Some(Instant::now()));
    POLLING.set(true);
    let ticket = epoch();
    slint::spawn_local(async move{
        let result=group(&app,&net,"get",Value::Null).await;
        POLLING.set(false);
        if ticket!=epoch() || app.engine.borrow().voice_generation()!=Some(generation) || !GROUP.with_borrow(|group|group.as_ref().is_some_and(|(_,current)|*current==id)){return}
        let Ok(data)=result else{return};
        let record=&data["call"];
        if record["call_id"]!=id || record["state"]!="live" {
            GROUP.set(None);
            LIVE.with_borrow_mut(|calls|calls.retain(|c|{if !c.oracle{c.controls.hold(true)} c.oracle}));
            return
        }
        let Some(members)=record["participants"].as_array() else{return};
        LIVE.with_borrow_mut(|calls|calls.retain(|c|{
            if c.oracle{return true}
            let state=members.iter().find(|m|m["session"]==c.session).and_then(|m|m["state"].as_str());
            c.controls.hold(!matches!(state,Some("active"|"invited")));
            !matches!(state,None|Some("left"))
        }));
        if active()!=Some("call"){return}
        for member in members {
            let Some(session)=member["session"].as_str() else{continue};
            if !matches!(member["state"].as_str(),Some("active"|"invited")) || LIVE.with_borrow(|calls|calls.iter().any(|c|c.session==session)){continue}
            if ticket!=epoch() || app.engine.borrow().voice_generation()!=Some(generation){break}
            let c=json!({"action":"call.add_agent","command_id":uuid::Uuid::new_v4().to_string(),"params":{"session":session}});
            if let Err(e)=execute(&app,&net,&c,generation).await{
                if ticket==epoch() && let Some(w)=crate::window(){w.global::<StageBridge>().set_problem(e.into());}
                break
            }
        }
    }).unwrap();
}

pub(in crate::control) fn sync(app: &App, w: &AppWindow) {
    #[cfg(feature = "e2e")]
    if std::env::var_os("CLARP_CHECK_VOICE_STAGES").is_some() {
        return;
    }
    // The stage is a teammate's.
    if crate::call_view::is_shown(app) {
        return;
    }
    let b = w.global::<StageBridge>();
    let engine = app.engine.borrow();
    let generation = Some(engine.call_generation());
    if GENERATION.replace(generation) != generation {
        GROUP.set(None);
        EPOCH.set(epoch() + 1);
        b.set_problem("".into());
        b.set_busy(false);
        b.set_query("".into());
    }
    let mode = match active() {
        Some("call") => "calls",
        Some(_) => "oracle",
        None => "",
    };
    if mode.is_empty() && !b.get_busy() {
        GROUP.set(None);
    }
    if mode == "calls" && !b.get_busy() {
        refresh_group();
    }
    b.set_mode(mode.into());
    if mode.is_empty() && !matches!(w.get_surface().as_str(), "calls" | "oracle") {
        return;
    }
    let agent = |s: &str| {
        let name = engine.chat_name(s);
        StagePerson {
            session: s.into(),
            initial: name
                .chars()
                .take(1)
                .collect::<String>()
                .to_uppercase()
                .into(),
            name: name.into(),
            ..Default::default()
        }
    };
    let mut people = Vec::new();
    let mut caption = String::new();
    let mut speaking = false;
    let mut level = 0_f32;
    let mut handoff = String::new();
    LIVE.with_borrow(|calls| {
        if let Some(c) = calls.first() {
            b.set_muted(c.controls.muted());
            b.set_speaker(c.controls.speaker());
            let t = c.started.elapsed().as_secs();
            b.set_elapsed(format!("{:02}:{:02}", t / 60, t % 60).into());
        }
        for c in calls {
            let m = c.controls.meter();
            level = level.max(m.level);
            speaking |= m.speaking;
            if !m.caption.is_empty() && (caption.is_empty() || m.speaking) {
                caption = m.caption;
            }
            if c.oracle {
                handoff = m.handoff;
                continue;
            }
            let held = c.controls.held();
            let status = if held {
                // i18n: Calls, what an agent on the line does (a state)
                clarp_core::tr!("On hold")
            } else if m.speaking {
                // i18n: Calls, what an agent on the line does (a state)
                clarp_core::tr!("Speaking")
            } else if c.controls.muted() {
                // i18n: Calls, an agent on the line cannot hear you (a state)
                clarp_core::tr!("Muted")
            } else {
                // i18n: Calls, what an agent on the line does (a state)
                clarp_core::tr!("Listening")
            };
            people.push(StagePerson {
                status: status.into(),
                held,
                speaking: m.speaking,
                ..agent(&c.session)
            });
        }
    });
    let status = if speaking {
        clarp_core::tr!("Speaking")
    } else if b.get_muted() {
        // i18n: Calls, your own microphone is off (a state)
        clarp_core::tr!("Microphone muted")
    } else if !people.is_empty() && people.iter().all(|p| p.held) {
        clarp_core::tr!("On hold")
    } else {
        clarp_core::tr!("Listening")
    };
    b.set_level(level);
    b.set_caption(caption.into());
    b.set_status(status.into());
    b.set_handoff(handoff.into());
    let query = b.get_query().to_lowercase();
    let choices: Option<Vec<StagePerson>> = (w.get_surface() == "calls").then(|| {
        engine
            .roster()
            .agents()
            .iter()
            .filter(|a| {
                !clarp_core::all_hosts::is_peer_session(&a.session)
                    && !people.iter().any(|p| p.session == a.session.as_str())
            })
            .map(|a| agent(&a.session))
            .filter(|a| {
                a.name.to_lowercase().contains(&query) || a.session.to_lowercase().contains(&query)
            })
            .collect()
    });
    // Asking for a portrait changes the engine, so its reader goes first.
    drop(engine);
    let faces = |mut agents: Vec<StagePerson>| {
        for agent in &mut agents {
            agent.portrait = crate::avatar_view::portrait(app, &agent.session, 34.0);
        }
        agents
    };
    if let Some(choices) = choices {
        sync_model_rc(&b.get_choices(), faces(choices), |v| b.set_choices(v));
    }
    let people = faces(people);
    sync_model_rc(&b.get_people(), people, |v| b.set_people(v));
}

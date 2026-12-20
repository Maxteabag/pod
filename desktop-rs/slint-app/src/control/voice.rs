use super::*;
use tokio::sync::oneshot;

struct Call {
    session: String,
    generation: u64,
    oracle: bool,
    controls: clarp_net::control_voice::AudioControl,
    stop: oneshot::Sender<()>,
    task: tokio::task::JoinHandle<Result<(), String>>,
}

// A participant owns its own Host grant and duplex stream. Holding a
// participant suspends both directions without losing the call-wide mute.
thread_local! {static LIVE: RefCell<Vec<Call>>=const{RefCell::new(Vec::new())};}

pub fn retire(generation: Option<u64>) {
    LIVE.with_borrow_mut(|calls| {
        calls.retain(|c| Some(c.generation) == generation && !c.task.is_finished())
    });
}

pub(super) fn select(session: &str, hold: bool, exclusive: bool) -> Result<(), String> {
    LIVE.with_borrow(|calls| {
        let target = calls
            .iter()
            .find(|c| !c.oracle && c.session == session)
            .ok_or("agent not in call")?;
        if exclusive {
            for c in calls {
                c.controls.hold(c.session != session);
            }
        } else {
            target.controls.hold(hold)
        }
        Ok(())
    })
}

pub(super) async fn execute(
    app: &App,
    net: &Channel,
    c: &Value,
    generation: u64,
) -> Result<(), String> {
    let oracle = c["action"]
        .as_str()
        .is_some_and(|a| a.starts_with("oracle."));
    let action = field(c, "action")?;
    let session = if oracle || action == "call.end" {
        String::new()
    } else {
        field(&c["params"], "session")?.to_owned()
    };
    if matches!(action, "oracle.stop" | "call.end" | "call.remove_agent") {
        let removed = LIVE.with_borrow_mut(|calls| {
            let (removed, keep): (Vec<_>, Vec<_>) = std::mem::take(calls)
                .into_iter()
                .partition(|c| c.oracle == oracle && (session.is_empty() || session == c.session));
            *calls = keep;
            removed
        });
        if action == "call.remove_agent" && removed.is_empty() {
            return Err("agent not in call".into());
        }
        let mut tasks = Vec::new();
        for c in removed {
            let _ = c.stop.send(());
            tasks.push(c.task);
        }
        for task in tasks {
            task.await.map_err(|_| "voice worker stopped")??
        }
        return Ok(());
    }
    let controls = clarp_net::control_voice::AudioControl::default();
    LIVE.with_borrow(|calls| -> Result<(), String> {
        if let Some(first) = calls.first() {
            if action != "call.add_agent"
                || first.oracle
                || calls.iter().any(|c| c.session == session)
            {
                return Err("call already active".into());
            }
            controls.mute(first.controls.muted());
            if !first.controls.speaker() {
                controls.toggle_speaker()
            }
        } else if action == "call.add_agent" {
            return Err("no active call".into());
        }
        Ok(())
    })?;
    let rt = app.engine.borrow().runtime();
    let (base, token) = app.engine.borrow().endpoint().ok_or("no voice endpoint")?;
    let (net, c) = (net.clone(), c.clone());
    let (stop, rx) = oneshot::channel();
    let worker = controls.clone();
    let task = rt
        .spawn(async move {
            tokio::time::timeout(Duration::from_secs(35), async move {
                let audio = crate::platform::call_audio::open().await?;
                let voice = clarp_net::control_voice::Voice::connect(&net, base, token, &c).await?;
                Ok::<_, String>(tokio::spawn(voice.with_controls(worker).run(
                    audio.input,
                    audio.output,
                    rx,
                )))
            })
            .await
            .map_err(|_| "voice timeout")?
        })
        .await
        .map_err(|_| "voice worker stopped")??;
    if !current(app, generation) {
        return Err("Host changed".into());
    }
    LIVE.with_borrow_mut(|s| {
        s.push(Call {
            session,
            generation,
            oracle,
            controls,
            stop,
            task,
        })
    });
    Ok(())
}

pub(super) fn active() -> Option<&'static str> {
    LIVE.with_borrow(|calls| {
        calls
            .iter()
            .find(|c| !c.task.is_finished())
            .map(|call| if call.oracle { "oracle" } else { "call" })
    })
}

pub(super) fn audio(speaker: bool, muted: bool) -> Result<(), String> {
    if active() != Some("call") {
        return Err("no active call".into());
    }
    LIVE.with_borrow(|calls| {
        for call in calls {
            if speaker {
                call.controls.toggle_speaker()
            } else {
                call.controls.mute(muted)
            }
        }
    });
    Ok(())
}

pub(super) fn state() -> Value {
    LIVE.with_borrow(|calls| {
        let Some(first)=calls.first() else{return Value::Null};
        let agents=calls.iter().map(|c|json!({"session":c.session,"held":c.controls.held()})).collect::<Vec<_>>();
        json!({"muted":first.controls.muted(),"speaker":first.controls.speaker(),"oracle":first.oracle,"agents":agents})
    })
}

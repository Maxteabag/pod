use super::*;
pub(super) mod stage;
use tokio::sync::oneshot;

struct Call {
    lease: Rc<clarp_core::audio::RecordingLease>,
    started: Instant,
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

thread_local! {static CONNECTING:Cell<bool>=const{Cell::new(false)};}
struct Connecting;
impl Drop for Connecting {
    fn drop(&mut self) {
        CONNECTING.set(false);
    }
}

pub fn retire(generation: Option<u64>) {
    LIVE.with_borrow_mut(|calls| {
        calls.retain(|c| {
            if Some(c.generation) != generation {
                c.controls.hold(true);
                return false;
            }
            if c.task.is_finished() {
                if let Some(w) = crate::window() {
                    w.global::<crate::StageBridge>()
                        .set_problem("Voice connection ended".into());
                }
                return false;
            }
            true
        })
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
        stage::invalidate();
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
            c.controls.hold(true);
            let _ = c.stop.send(());
            tasks.push(c.task);
        }
        for task in tasks {
            task.await.map_err(|_| "voice worker stopped")??
        }
        return Ok(());
    }
    if CONNECTING.replace(true) {
        return Err("Already connecting".into());
    }
    let _guard = Connecting;
    let controls = clarp_net::control_voice::AudioControl::default();
    controls.hold(c["params"]["held"] == true);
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
    let lease =
        if let Some(lease) = LIVE.with_borrow(|calls| calls.first().map(|c| c.lease.clone())) {
            lease
        } else {
            let mut lease = clarp_core::audio::RecordingLease::new(None);
            if !lease.acquire("calls") {
                // i18n: Recordings and calls, error when something else in the app holds the microphone
                return Err(clarp_core::tr!("Microphone in use"));
            }
            Rc::new(lease)
        };
    let rt = app.engine.borrow().runtime();
    let (base, token) = app.engine.borrow().endpoint().ok_or("no voice endpoint")?;
    let (net, c) = (net.clone(), c.clone());
    let (stop, rx) = oneshot::channel();
    let worker = controls.clone();
    let epoch = stage::epoch();
    let mut command = c;
    if !oracle
        && let Some(agent) = app.engine.borrow().roster().find(&session)
        && !agent.agent_id.is_empty()
    {
        command["params"]["session"] = json!(agent.agent_id);
    }
    let c = command;
    let task = rt
        .spawn(async move {
            tokio::time::timeout(Duration::from_secs(35), async move {
                let audio = crate::platform::call_audio::open(worker.clone()).await?;
                let voice = clarp_net::control_voice::Voice::connect(&net, base, token, &c).await?;
                Ok::<_, String>((voice.with_controls(worker), audio))
            })
            .await
            .map_err(|_| "voice timeout")?
        })
        .await
        .map_err(|_| "voice worker stopped")??;
    if app.engine.borrow().voice_generation() != Some(generation) || epoch != stage::epoch() {
        return Err("Host changed".into());
    }
    let started = LIVE.with_borrow(|calls| match calls.first() {
        Some(first) if action == "call.add_agent" => {
            controls.mute(first.controls.muted());
            if controls.speaker() != first.controls.speaker() {
                controls.toggle_speaker();
            }
            Ok(first.started)
        }
        None if action != "call.add_agent" => Ok(Instant::now()),
        _ => Err("Call changed"),
    })?;
    let (voice, mut audio) = task;
    while audio.input.try_recv().is_ok() {}
    let task = rt.spawn(voice.run(audio.input, audio.output, rx));
    LIVE.with_borrow_mut(|s| {
        s.push(Call {
            started,
            lease,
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
    if active().is_none() {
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

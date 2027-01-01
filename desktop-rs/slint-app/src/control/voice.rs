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

/// How long a hang-up waits for the call to say goodbye.
const HANG_UP: Duration = Duration::from_secs(4);

// i18n: Calls page, error: the connection of a call broke
fn lost() -> String {
    clarp_core::tr!("The call was disconnected.")
}

// i18n: Calls page, error: the agent you chose is not in the call any more
fn gone() -> String {
    clarp_core::tr!("The agent is no longer in the call.")
}

// i18n: Calls page, error: you asked for a call while another one is starting
fn connecting() -> String {
    clarp_core::tr!("A call is already connecting.")
}

// i18n: Calls page, error: you asked for a call while you are in one
fn busy() -> String {
    clarp_core::tr!("You are already in a call.")
}

// i18n: Calls page, error: there is no call to change
fn no_call() -> String {
    clarp_core::tr!("There is no call right now.")
}

// i18n: Calls page, error: calls go through a computer, and none is connected
fn connect_first() -> String {
    clarp_core::tr!("Connect to a computer first.")
}

// i18n: Calls page, error: the call did not start in time
fn too_slow() -> String {
    clarp_core::tr!("The call took too long to connect. Try again.")
}

// i18n: Calls page, error: the call was stopped while it was being set up
fn cancelled() -> String {
    clarp_core::tr!("The call was cancelled.")
}

impl Drop for Connecting {
    fn drop(&mut self) {
        CONNECTING.set(false);
    }
}

/// Ends the calls of a Host or sign-in that was left, and says so; also of
/// one whose own connection ended.
pub fn retire(generation: u64) {
    LIVE.with_borrow_mut(|calls| {
        calls.retain(|c| {
            let left = c.generation != generation;
            if left {
                c.controls.hold(true);
            }
            if left || c.task.is_finished() {
                if let Some(w) = crate::window() {
                    w.global::<crate::StageBridge>()
                        .set_problem(lost().into());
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
            .ok_or_else(gone)?;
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
            return Err(gone());
        }
        let mut tasks = Vec::new();
        for c in removed {
            c.controls.hold(true);
            let _ = c.stop.send(());
            tasks.push(c.task);
        }
        for task in tasks {
            // Without a network the goodbye may never leave. The task holds
            // the microphone, so it ends here at the latest.
            let abort = task.abort_handle();
            let runtime = app.engine.borrow().runtime();
            let ended = runtime.spawn(async move { tokio::time::timeout(HANG_UP, task).await }).await.map_err(|_| lost())?;
            match ended {
                Ok(done) => done.map_err(|_| lost())??,
                Err(_) => abort.abort(),
            }
        }
        return Ok(());
    }
    if crate::call_view::is_talking() {
        return Err(busy());
    }
    if CONNECTING.replace(true) {
        return Err(connecting());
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
                return Err(busy());
            }
            controls.mute(first.controls.muted());
            if !first.controls.speaker() {
                controls.toggle_speaker()
            }
        } else if action == "call.add_agent" {
            return Err(no_call());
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
    let (base, token) = app.engine.borrow().endpoint().ok_or_else(connect_first)?;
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
            .map_err(|_| too_slow())?
        })
        .await
        .map_err(|_| lost())??;
    if app.engine.borrow().voice_generation() != Some(generation) || epoch != stage::epoch() {
        return Err(cancelled());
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
        _ => Err(cancelled()),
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

/// A teammate's call was taken: the agents' ends. Each says goodbye by
/// itself.
pub(super) fn leave() {
    stage::invalidate();
    for call in LIVE.take() {
        call.controls.hold(true);
        let _ = call.stop.send(());
    }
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
        return Err(no_call());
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

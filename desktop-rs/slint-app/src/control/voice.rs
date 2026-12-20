use super::*;
use tokio::sync::oneshot;

struct Call {
    generation: u64,
    oracle: bool,
    stop: oneshot::Sender<()>,
    task: tokio::task::JoinHandle<Result<(), String>>,
}

thread_local! {static LIVE:RefCell<Option<Call>>=const{RefCell::new(None)};}

pub fn retire(generation: Option<u64>) {
    LIVE.with_borrow_mut(|slot| {
        if slot
            .as_ref()
            .is_some_and(|c| Some(c.generation) != generation || c.task.is_finished())
        {
            slot.take();
        }
    });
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
    if matches!(c["action"].as_str(), Some("oracle.stop" | "call.end")) {
        let call = LIVE.with_borrow_mut(|s| s.take_if(|call| call.oracle == oracle));
        if let Some(call) = call {
            let _ = call.stop.send(());
            call.task.await.map_err(|_| "voice worker stopped")??;
        }
        return Ok(());
    }
    if !oracle {
        field(&c["params"], "session")?;
    }
    if LIVE.with_borrow(Option::is_some) {
        return Err("call already active".into());
    }
    let rt = app.engine.borrow().runtime();
    let (base, token) = app.engine.borrow().endpoint().ok_or("no voice endpoint")?;
    let (net, c) = (net.clone(), c.clone());
    let (stop, rx) = oneshot::channel();
    let task = rt
        .spawn(async move {
            tokio::time::timeout(Duration::from_secs(35), async move {
                let audio = crate::platform::call_audio::open().await?;
                let voice = clarp_net::control_voice::Voice::connect(&net, base, token, &c).await?;
                Ok::<_, String>(tokio::spawn(voice.run(audio.input, audio.output, rx)))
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
        *s = Some(Call {
            generation,
            oracle,
            stop,
            task,
        })
    });
    Ok(())
}

pub(super) fn active() -> Option<&'static str> {
    LIVE.with_borrow(|slot| {
        slot.as_ref()
            .filter(|call| !call.task.is_finished())
            .map(|call| if call.oracle { "oracle" } else { "call" })
    })
}

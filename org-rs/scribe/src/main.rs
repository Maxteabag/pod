//! `pod-org-scribe`: transcribes calls for an organization. `pod-org-scribe doctor` looks whether
//! everything that it needs is there, and says so as JSON.
use pod_org_scribe::capture::capture;
use pod_org_scribe::doctor;
use pod_org_scribe::goodbye::{end_after, library_hangs};
use pod_org_scribe::server::{Failure, Job, Phase, Server};
use pod_org_scribe::transcribe::{transcribe, Turns};
use std::num::NonZeroU8;
use std::path::{Path, PathBuf};
use std::process;
use std::sync::Arc;
use std::time::Duration;
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::sleep;

const USAGE: &str = "\
usage: pod-org-scribe [doctor]

  POD_ORG_SCRIBE_SERVER     where the organization server is, as http://pod-org-host:8789
  POD_ORG_SCRIBE_KEY_FILE   the file that its scribe_key_file names (0600)
  POD_ORG_CALLS_AUDIO       where recordings are kept until they are text; the server has the same
  POD_ORG_SCRIBE_MEDIA_URL  where this machine reaches the media server, if not where apps do
  POD_ORG_STT_KEY_FILE      what the engine wants to know this by, if it does (0600)
  POD_ORG_STT_AT_ONCE       how many pieces of speech the engine gets at a time, 1 if not set";

/// How long it waits when the server does not answer.
const LATER: Duration = Duration::from_secs(5);
/// How long it has to write everything down when it is told to stop.
const GOODBYE: Duration = Duration::from_secs(8);

pub struct Settings {
    server: Server,
    audio: PathBuf,
    media_url: Option<String>,
    engine_key: Option<String>,
    turns: Turns,
}

fn setting(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// What stands in a file that nobody else reads.
fn secret(path: &Path) -> Result<String, String> {
    use std::os::unix::fs::PermissionsExt;
    let said = |err: std::io::Error| format!("{}: {err}", path.display());
    let mode = std::fs::metadata(path).map_err(said)?.permissions().mode();
    if mode & 0o077 != 0 {
        return Err(format!(
            "others can read {}: it has to be 0600",
            path.display()
        ));
    }
    let secret = std::fs::read_to_string(path).map_err(said)?;
    Ok(secret.trim().to_string())
}

impl Settings {
    fn load() -> Result<Self, String> {
        let needed = |name: &str| setting(name).ok_or_else(|| format!("{name} is missing"));
        let key = secret(Path::new(&needed("POD_ORG_SCRIBE_KEY_FILE")?))?;
        let engine_key = setting("POD_ORG_STT_KEY_FILE");
        let engine_key = engine_key
            .map(|path| secret(Path::new(&path)))
            .transpose()?;
        let at_once = setting("POD_ORG_STT_AT_ONCE").map_or(Ok(NonZeroU8::MIN), |said| {
            let wrong = |_| format!("POD_ORG_STT_AT_ONCE is {said}, and has to be from 1 to 255");
            said.parse().map_err(wrong)
        })?;
        Ok(Self {
            server: Server::new(&needed("POD_ORG_SCRIBE_SERVER")?, &key)?,
            audio: PathBuf::from(needed("POD_ORG_CALLS_AUDIO")?),
            media_url: setting("POD_ORG_SCRIBE_MEDIA_URL"),
            engine_key,
            turns: Turns::new(at_once.get().into()),
        })
    }
}

async fn work(settings: &Settings, job: &Job, closing: watch::Receiver<bool>) {
    let Settings {
        server,
        audio,
        media_url,
        engine_key,
        turns,
    } = settings;
    let done = match job.phase {
        Phase::Capture => capture(server, job, audio, media_url.as_deref(), closing)
            .await
            .map(|whole| {
                if whole {
                    "left the call"
                } else {
                    "was cut off"
                }
            }),
        Phase::Transcribe => transcribe(server, job, audio, engine_key.as_deref(), turns)
            .await
            .map(|()| "done")
            .map_err(|err| err.to_string()),
    };
    let done = done.unwrap_or_else(|why| {
        eprintln!("{}: {why}", job.call_id);
        "gave it up for now"
    });
    eprintln!("{}: {done}", job.call_id);
}

async fn serve(settings: Settings) -> Result<(), String> {
    let settings = Arc::new(settings);
    let (close, closing) = watch::channel(false);
    let mut stop = signal(SignalKind::terminate()).map_err(|err| err.to_string())?;
    let mut jobs = JoinSet::new();
    let mut trouble: Option<Failure> = None;
    eprintln!("waiting for calls");
    let done = loop {
        let next = tokio::select! {
            next = settings.server.next() => next,
            _ = stop.recv() => break Ok(()),
            _ = tokio::signal::ctrl_c() => break Ok(()),
            // It might never get into a call again. A new one does.
            () = library_hangs() => {
                break Err("the library hangs, so this has to be started again".to_string());
            }
        };
        match next {
            Ok(job) => {
                if trouble.take().is_some() {
                    eprintln!("the server answers again");
                }
                if let Some(job) = job {
                    let (settings, closing) = (Arc::clone(&settings), closing.clone());
                    jobs.spawn(async move { work(&settings, &job, closing).await });
                }
            }
            Err(err) => {
                // It is said once, and not every few seconds.
                if trouble.as_ref() != Some(&err) {
                    eprintln!("{err}");
                    trouble = Some(err);
                }
                tokio::select! {
                    () = sleep(LATER) => {}
                    _ = stop.recv() => break Ok(()),
                }
            }
        }
        while jobs.try_join_next().is_some() {}
    };
    eprintln!("stopping");
    // What is being made into text the next run goes on with.
    end_after(GOODBYE, i32::from(done.is_err()));
    close.send_replace(true);
    while jobs.join_next().await.is_some() {}
    done
}

/// Whoever returned from here would wait for a thread of the library that hangs.
#[tokio::main]
async fn main() {
    process::exit(run().await)
}

async fn run() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let settings = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] | ["doctor"] => Settings::load(),
        _ => {
            eprintln!("{USAGE}");
            return 2;
        }
    };
    let settings = match settings {
        Ok(settings) => settings,
        Err(why) => {
            eprintln!("{why}\n\n{USAGE}");
            return 2;
        }
    };
    if !args.is_empty() {
        let Settings {
            server,
            audio,
            media_url,
            engine_key,
            ..
        } = &settings;
        let found = doctor::examine(server, audio, media_url.as_deref(), engine_key.as_deref());
        let found = found.await;
        println!("{found:#}");
        return i32::from(found["ok"] != true);
    }
    let served = serve(settings).await;
    if let Err(why) = &served {
        eprintln!("{why}");
    }
    i32::from(served.is_err())
}

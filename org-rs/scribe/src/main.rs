//! `pod-org-scribe`: records calls for an organization. `pod-org-scribe doctor` looks whether
//! everything that it needs is there, and says so as JSON.
use pod_org_scribe::assemble::assemble;
use pod_org_scribe::capture::{capture, GivenUp};
use pod_org_scribe::doctor;
use pod_org_scribe::goodbye::{end_after, library_hangs};
use pod_org_scribe::recording::{try_out, Fault};
use pod_org_scribe::server::{Failure, Job, Phase, Server};
use std::path::{Path, PathBuf};
use std::process;
use std::sync::Arc;
use std::time::Duration;
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::sleep;

const USAGE: &str = "\
usage: pod-org-scribe [doctor]

  POD_ORG_SCRIBE_SERVER     where the organization server is, as http://pod-org-host:8789
  POD_ORG_SCRIBE_KEY_FILE   the file that its scribe_key_file names (0600)
  POD_ORG_CALLS_AUDIO       where recordings are kept; the server has the same directory
  POD_ORG_SCRIBE_MEDIA_URL  where this machine reaches the media server, if not where apps do";

/// How long it waits when the server does not answer.
const LATER: Duration = Duration::from_secs(5);
/// How long it has to write everything down when it is told to stop.
const GOODBYE: Duration = Duration::from_secs(8);

pub struct Settings {
    server: Server,
    audio: PathBuf,
    media_url: Option<String>,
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
        Ok(Self {
            server: Server::new(&needed("POD_ORG_SCRIBE_SERVER")?, &key)?,
            audio: PathBuf::from(needed("POD_ORG_CALLS_AUDIO")?),
            media_url: setting("POD_ORG_SCRIBE_MEDIA_URL"),
        })
    }
}

/// Whether anything can be written down. It is said once, and not every time that it is so.
#[derive(Default)]
struct Shelf(Option<Fault>);

impl Shelf {
    fn note(&mut self, fault: Option<Fault>) {
        match (self.0, fault) {
            (None, Some(_)) => eprintln!("calls go on without a recording"),
            (Some(_), None) => eprintln!("calls can be recorded again"),
            _ => {}
        }
        self.0 = fault;
    }

    fn look(&mut self, audio: &Path) {
        let tried = try_out(audio);
        if let (None, Err(err)) = (self.0, &tried) {
            eprintln!("{}: {err}", audio.display());
        }
        self.note(tried.err().map(|err| Fault::of(&err)));
    }
}

/// `faults` hears why something could not be written down.
async fn work(
    settings: &Settings,
    job: &Job,
    faults: &UnboundedSender<Fault>,
    closing: watch::Receiver<bool>,
) {
    let Settings {
        server,
        audio,
        media_url,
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
            })
            .map_err(|err| {
                if let GivenUp::Disk(err) = &err {
                    let _ = faults.send(Fault::of(err));
                }
                err.to_string()
            }),
        Phase::Assemble => assemble(server, job, audio)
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
    let (faults, mut said) = unbounded_channel();
    let mut shelf = Shelf::default();
    shelf.look(&settings.audio);
    eprintln!("waiting for calls");
    let done = loop {
        let next = tokio::select! {
            next = settings.server.next(shelf.0) => next,
            // The server is to know it now, and not when it has answered this question.
            Some(fault) = said.recv() => {
                shelf.note(Some(fault));
                continue;
            }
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
                    let (settings, faults) = (Arc::clone(&settings), faults.clone());
                    let closing = closing.clone();
                    jobs.spawn(async move { work(&settings, &job, &faults, closing).await });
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
        // The question was open for a while, and by now there may be room again.
        if shelf.0.is_some() {
            shelf.look(&settings.audio);
        }
    };
    eprintln!("stopping");
    // What is being put together the next run begins again.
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
        } = &settings;
        let found = doctor::examine(server, audio, media_url.as_deref()).await;
        println!("{found:#}");
        return i32::from(found["ok"] != true);
    }
    let served = serve(settings).await;
    if let Err(why) = &served {
        eprintln!("{why}");
    }
    i32::from(served.is_err())
}

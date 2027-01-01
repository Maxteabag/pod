//! One version answer for each installed provider executable and modification time.

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use tokio::sync::watch;

/// How long a launch waits for the answer. One that comes later is there for the next launch.
const LAUNCH_WAIT: Duration = Duration::from_secs(2);
/// How long a program that says nothing is left to run before it is asked anew.
const ASK_LIMIT: Duration = Duration::from_secs(60);

#[derive(Clone)]
enum Said {
    /// The program is still asked.
    Waiting,
    Version(Arc<str>),
    /// It gave no version: the next launch asks again.
    Nothing,
}

struct Probe {
    modified: SystemTime,
    said: watch::Receiver<Said>,
}

#[derive(Default)]
pub(crate) struct Cache {
    by_program: Mutex<HashMap<PathBuf, Probe>>,
}

fn executable(program: &Path) -> Option<(PathBuf, SystemTime)> {
    let locate = |path: &Path| {
        let path = std::path::absolute(path).ok()?;
        let metadata = path.metadata().ok()?;
        if !metadata.is_file() || metadata.permissions().mode() & 0o111 == 0 {
            return None;
        }
        Some((path, metadata.modified().ok()?))
    };
    if program.as_os_str().as_encoded_bytes().contains(&b'/') {
        return locate(program);
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .find_map(|directory| locate(&directory.join(program)))
}

/// Asks the program its version, for as long as it takes within [`ASK_LIMIT`], and says in the
/// Host's log when a launch had to go without it: its turn is then run as for a version that is
/// not known, in a process of its own (issue 1044).
fn ask(path: PathBuf, launch_wait: Duration) -> watch::Receiver<Said> {
    let (tell, said) = watch::channel(Said::Waiting);
    tokio::spawn(async move {
        let name = path.display();
        let began = Instant::now();
        let args = ["--version".to_owned()];
        let mut asked = std::pin::pin!(crate::models::asked(&path, &args, ASK_LIMIT));
        let mut late = false;
        let answer = match tokio::time::timeout(launch_wait, &mut asked).await {
            Ok(answer) => answer,
            Err(_) => {
                late = true;
                eprintln!(
                    "clarp-host: {name} has not said its version within {} ms; turns start without it until it has",
                    launch_wait.as_millis()
                );
                asked.await
            }
        };
        let took = began.elapsed().as_millis();
        let _ = tell.send(match answer {
            Some((0, version)) => {
                if late {
                    eprintln!("clarp-host: {name} said its version after {took} ms");
                }
                Said::Version(Arc::from(version))
            }
            answer => {
                let how = answer.map_or_else(
                    || "no answer".to_owned(),
                    |(code, _)| format!("exit code {code}"),
                );
                eprintln!(
                    "clarp-host: {name} did not say its version ({how} after {took} ms); the next turn asks again"
                );
                Said::Nothing
            }
        });
    });
    said
}

impl Cache {
    /// What the program says of its version. `None`: it has not said one yet.
    pub(crate) async fn answer(&self, program: PathBuf) -> Option<Arc<str>> {
        self.answer_within(program, LAUNCH_WAIT).await
    }

    async fn answer_within(&self, program: PathBuf, wait: Duration) -> Option<Arc<str>> {
        let (path, modified) = tokio::task::spawn_blocking(move || executable(&program))
            .await
            .ok()??;
        let mut said = {
            let mut programs = self
                .by_program
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let known = programs.get(&path).filter(|probe| {
                probe.modified == modified && !matches!(*probe.said.borrow(), Said::Nothing)
            });
            if let Some(probe) = known {
                probe.said.clone()
            } else {
                let said = ask(path.clone(), wait);
                let probe = Probe {
                    modified,
                    said: said.clone(),
                };
                programs.insert(path, probe);
                said
            }
        };
        let answered = said.wait_for(|said| !matches!(said, Said::Waiting));
        match tokio::time::timeout(wait, answered).await {
            Ok(Ok(said)) => match &*said {
                Said::Version(version) => Some(version.clone()),
                Said::Waiting | Said::Nothing => None,
            },
            _ => None,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{Cache, PermissionsExt};
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    /// A program that notes each time it is asked, and answers as `body` says.
    fn program(name: &str, body: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cli-version-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tool");
        let text = format!("#!/bin/sh\ncd '{}'\necho >> asked\n{body}\n", dir.display());
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    fn asked(path: &Path) -> usize {
        std::fs::read_to_string(path.with_file_name("asked"))
            .unwrap_or_default()
            .lines()
            .count()
    }

    const LONG: Duration = Duration::from_secs(30);

    #[tokio::test]
    async fn a_late_version_is_used_once_it_is_there_and_asked_for_once() {
        let path = program("late", "until [ -e go ]; do sleep 0.02; done; echo 2.1.400");
        let cache = Cache::default();
        let soon = Duration::from_millis(50);
        assert_eq!(cache.answer_within(path.clone(), soon).await, None);
        assert_eq!(cache.answer_within(path.clone(), soon).await, None);
        std::fs::write(path.with_file_name("go"), "").unwrap();
        for _ in 0..2 {
            let said = cache.answer_within(path.clone(), LONG).await;
            assert_eq!(said.as_deref(), Some("2.1.400\n"));
        }
        assert_eq!(asked(&path), 1);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn a_program_that_failed_to_say_its_version_is_asked_again() {
        let path = program("fails", "[ -e go ] && echo 2.1.400");
        let cache = Cache::default();
        assert_eq!(cache.answer_within(path.clone(), LONG).await, None);
        std::fs::write(path.with_file_name("go"), "").unwrap();
        let said = cache.answer_within(path.clone(), LONG).await;
        assert_eq!(said.as_deref(), Some("2.1.400\n"));
        assert_eq!(asked(&path), 2);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}

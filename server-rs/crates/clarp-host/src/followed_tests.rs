//! The commands followed, on processes of this computer.
#![allow(clippy::unwrap_used)]

use super::*;
use std::process::{Child, Stdio};

struct Started {
    /// A conversation of its own: each look is among all the processes there are, and the
    /// tests run beside each other.
    native: String,
    child: Child,
    root: PathBuf,
}

impl Started {
    /// A command as Claude Code starts one: it leads a session of its own, and writes to
    /// the file of its task, `task`.
    fn new(name: &str, script: &str) -> Self {
        let root = std::env::temp_dir().join(format!("followed-{name}-{}", std::process::id()));
        let native = format!("made-up-{name}-{}", std::process::id());
        let tasks = root.join(&native).join("tasks");
        std::fs::create_dir_all(&tasks).unwrap();
        let output = std::fs::File::create(tasks.join("task.output")).unwrap();
        let child = crate::child::command("setsid")
            .args(["bash", "-c", script])
            .current_dir(&root)
            .env("CLAUDE_CODE_SESSION_ID", &native)
            .stdin(Stdio::null())
            .stderr(output.try_clone().unwrap())
            .stdout(output)
            .spawn()
            .unwrap();
        Self {
            native,
            child,
            root,
        }
    }

    fn place(&self) -> Place {
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            let found = Processes::read(Path::new("/proc"), &self.native)
                .unwrap()
                .find("task", &[]);
            if let Some(place) = found.filter(|place| {
                place.session.to_string() == self.child.id().to_string()
                    && place.output.starts_with(self.root.to_str().unwrap())
            }) {
                return place;
            }
            assert!(Instant::now() < until, "the command was not found");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn looked(&self, place: &Place) -> Look {
        let session = clarp_kernel::provider_tasks::Session::default();
        let mut visit = session.visit(self.native.clone());
        visit.tasks.insert("task".into(), Some(place.clone()));
        look(&mut visit, &[]);
        visit.looks.remove("task").unwrap()
    }

    fn say(&self, word: &str) {
        std::fs::write(self.root.join(word), "").unwrap();
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        let _ = crate::child::command("pkill")
            .args(["-KILL", "-s", &self.child.id().to_string()])
            .output();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn a_command_runs_until_nothing_of_it_is_left() {
    let wait = |word: &str| format!("until [ -e {word} ]; do sleep 0.05; done");
    let script = format!(
        "setsid sleep 30 & ({}; echo password=made-up; echo the last) & {}; echo the first",
        wait("child"),
        wait("shell")
    );
    let mut command = Started::new("left", &script);
    let place = command.place();
    assert_eq!(command.looked(&place), Look::Runs(place.clone()));

    // Its shell ends, and what the shell started runs on.
    command.say("shell");
    command.child.wait().unwrap();
    assert_eq!(command.looked(&place), Look::Runs(place.clone()));
    let again = Processes::read(Path::new("/proc"), &command.native)
        .unwrap()
        .still("task", &place);
    assert_eq!(again, Some(Look::Runs(place.clone())));

    // What it detached is not waited for.
    command.say("child");
    let until = Instant::now() + Duration::from_secs(10);
    let last = loop {
        match command.looked(&place) {
            Look::Ended(last) => break last,
            Look::Runs(_) if Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(20));
            }
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(last, "the first\npassword=[redacted]\nthe last");

    // Another boot, or a number that another process has: nothing of it is known.
    let other = Place {
        boot: "another".into(),
        ..place.clone()
    };
    assert_eq!(command.looked(&other), Look::Lost);
    let mine = Process::read(Path::new("/proc"), std::process::id().try_into().unwrap());
    let taken = Place {
        session: mine.unwrap().session,
        start: None,
        ..place
    };
    assert_eq!(command.looked(&taken), Look::Lost);
    assert!(
        !end(&command.native, "task", &taken),
        "nothing of it is ours to end"
    );
}

#[test]
fn a_command_is_the_agents_own_where_a_process_of_the_host_started_it() {
    let command = Started::new("own", "MADE_UP_MARK=one exec sleep 30");
    let place = command.place();
    assert!(!place.ours);
    let marks = |said: &str| vec!["ELSE=1".to_owned(), format!("MADE_UP_MARK={said}")];
    let ours = |said: &str| find(&command.native, "task", &marks(said)).unwrap().ours;
    let until = Instant::now() + Duration::from_secs(10);
    while !ours("one") && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(ours("one") && !ours("on") && !ours("other"));
}

#[test]
fn what_was_being_ended_when_the_host_went_is_ended_by_the_next_one() {
    let script = "trap '' TERM; touch ready; while true; do sleep 0.1; done";
    let command = Started::new("noted", script);
    let place = command.place();
    let until = Instant::now() + Duration::from_secs(10);
    while !command.root.join("ready").exists() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    let ending = Ending {
        native: command.native.clone(),
        task: "task".into(),
        place: place.clone(),
    };
    let noted = ending.note(&command.root).unwrap();
    std::fs::write(command.root.join(format!("{NOTED}broken.json")), "{").unwrap();
    end_noted(&command.root);
    let until = Instant::now() + ASKED_TO_END + Duration::from_secs(10);
    while noted.exists() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!noted.exists());
    assert!(matches!(command.looked(&place), Look::Ended(_)));
}

#[test]
fn a_command_is_ended_where_the_processes_cannot_be_read_each_time() {
    let command = Started::new("unread", "sleep 30");
    let place = command.place();
    let mut reads = 0;
    let read = || {
        reads += 1;
        (reads % 2 == 0).then(|| Processes::read(Path::new("/proc"), &command.native))?
    };
    assert!(end_seen(read, "task", &place));
    assert!(matches!(command.looked(&place), Look::Ended(_)));
}

#[test]
fn what_is_ended_is_gone_with_its_children_and_what_it_detached_is_not() {
    let script = "setsid sleep 31 & echo $! > detached; \
         (trap '' TERM; while true; do sleep 0.1; done) & touch ready; sleep 30";
    let command = Started::new("end", script);
    let place = command.place();
    let until = Instant::now() + Duration::from_secs(10);
    while !command.root.join("ready").exists() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        detached(&command.native, &place),
        "seen while it hangs on the command"
    );
    assert!(end(&command.native, "task", &place));
    assert!(matches!(command.looked(&place), Look::Ended(_)));
    let detached = std::fs::read_to_string(command.root.join("detached")).unwrap();
    let pid = detached.trim().parse().unwrap();
    let left = Process::read(Path::new("/proc"), pid);
    assert!(left.is_some_and(|left| left.alive), "the detached one");
    let _ = kill(Pid::from_raw(pid), Signal::SIGKILL);
}

/// Where a process cannot be read just before its signal, as by a Host that has no more files to
/// open, it is asked to end at the next look, and not only killed after its time.
#[test]
fn a_process_that_could_not_be_read_once_is_still_asked_to_end() {
    let script = "trap 'touch asked; exit' TERM; touch ready; while true; do sleep 0.05; done";
    let command = Started::new("told", script);
    let place = command.place();
    let until = Instant::now() + Duration::from_secs(10);
    while !command.root.join("ready").exists() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut reads = 0;
    let read = || {
        reads += 1;
        let mut all = Processes::read(Path::new("/proc"), &command.native)?;
        if reads == 1 {
            all.proc = "/nowhere".into();
        }
        Some(all)
    };
    assert!(end_seen(read, "task", &place));
    assert!(command.root.join("asked").exists(), "killed unasked");
}

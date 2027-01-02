//! Looks for the background commands of a Claude conversation among the processes of this
//! computer, so that one whose Claude process has gone is said to run for as long as it does,
//! and to have ended only once nothing of it is left.
//!
//! Claude Code starts each command in a session of its own and has it write to a file named
//! after its task. The file finds the session, and the session holds all of the command but
//! what it detached on purpose.
//!
//! This is read from `/proc`. Where there is none, no command is found, and each is said to be
//! lost sight of.

use std::collections::BTreeSet;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use clarp_kernel::provider_tasks::{Event, Look, Place, Visit, safe_text};
use clarp_shim::process_stat::Process;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;

/// How long a command that was asked to end has for it, and one that was killed.
const ASKED_TO_END: Duration = Duration::from_secs(5);
const KILLED_WITHIN: Duration = Duration::from_secs(2);
const AGAIN: Duration = Duration::from_millis(50);

/// How long a process may be between two states: without an environment, as it is for a moment
/// while it goes from one program to the next, or ending and not yet dead.
const SETTLED_WITHIN: Duration = Duration::from_secs(1);

/// How much of the end of an output file is read, and how much of that is told.
const READ_BYTES: u64 = 64 * 1024;
const TOLD_LINES: usize = 12;
const TOLD_CHARS: usize = 1_200;

/// Looks at the commands the visit names, and at those whose receipt it read. Where the
/// processes cannot be read, nothing is said of any. A process whose environment has one of
/// `marks` was started for the agent by the Host.
pub(crate) fn look(visit: &mut Visit, marks: &[String]) {
    for seen in &visit.actions {
        if let Event::Receipt { task, .. } = &seen.event {
            visit.tasks.entry(task.clone()).or_insert(None);
        }
        if let Some(task) = seen.event.stopped_task()
            && let Some(place) = visit.held.remove(task)
        {
            visit.tasks.insert(task.to_owned(), Some(place));
        }
    }
    if visit.tasks.is_empty() {
        return;
    }
    if !cfg!(target_os = "linux") {
        let lost = visit.tasks.keys().map(|task| (task.clone(), Look::Lost));
        visit.looks = lost.collect();
        return;
    }
    let Some(processes) = Processes::read(Path::new("/proc"), &visit.native) else {
        return;
    };
    let mut unseen = Vec::new();
    for (task, place) in &visit.tasks {
        let look = match place {
            Some(place) => processes.still(task, place),
            None => processes.find(task, marks).map(Look::Runs),
        };
        match look {
            Some(look) => {
                visit.looks.insert(task.clone(), look);
            }
            None if place.is_none() => unseen.push(task.clone()),
            None => {}
        }
    }
    if unseen.is_empty() {
        return;
    }
    // Lost is the last word on a command, and one look is not enough for it.
    std::thread::sleep(AGAIN);
    let Some(processes) = Processes::read(Path::new("/proc"), &visit.native) else {
        return;
    };
    for task in unseen {
        let look = processes.find(&task, marks).map_or(Look::Lost, Look::Runs);
        visit.looks.insert(task, look);
    }
}

/// Where the command of `task` runs now, where it was not looked at before.
pub(crate) fn find(native: &str, task: &str, marks: &[String]) -> Option<Place> {
    Processes::read(Path::new("/proc"), native)?.find(task, marks)
}

/// Whether the command runs.
pub(crate) fn runs(native: &str, task: &str, place: &Place) -> bool {
    Processes::read(Path::new("/proc"), native)
        .and_then(|all| all.still(task, place))
        .is_some_and(|look| matches!(look, Look::Runs(_)))
}

/// Whether something the command detached still hangs on it, as the child of one of its
/// processes. Claude Code ends a task with everything under it, and this is not to be ended.
pub(crate) fn detached(native: &str, place: &Place) -> bool {
    Processes::read(Path::new("/proc"), native).is_none_or(|all| all.detached(place))
}

/// Whether nothing of the command is left, as soon as that is so within `most`.
pub(crate) fn gone_within(native: &str, task: &str, place: &Place, most: Duration) -> bool {
    let until = Instant::now() + most;
    loop {
        let looked = Processes::read(Path::new("/proc"), native);
        if looked.is_some_and(|all| all.left(task, place, &all.all).is_nothing()) {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(AGAIN);
    }
}

/// Ends the command: every process of its session is asked to end, and killed where it does not
/// within its time. What the command detached is in a session of its own and is left alone.
/// False: something of it still runs, or nothing says for certain what is its.
pub(crate) fn end(native: &str, task: &str, place: &Place) -> bool {
    let mut of_it = BTreeSet::new();
    for (signal, most) in [
        (Signal::SIGTERM, ASKED_TO_END),
        (Signal::SIGKILL, KILLED_WITHIN),
    ] {
        let until = Instant::now() + most;
        let mut told = BTreeSet::new();
        loop {
            // Read anew before each signal: the boot, and the start of each process.
            let Some(processes) = Processes::read(Path::new("/proc"), native) else {
                return false;
            };
            if processes.boot != place.boot {
                return false;
            }
            if processes.left(task, place, &processes.all).is_nothing() {
                return true;
            }
            for one in processes.certain(task, place, &of_it) {
                of_it.insert((one.pid, one.start));
                if told.insert((one.pid, one.start)) && one.is_still(&processes.proc) {
                    let _ = kill(Pid::from_raw(one.pid), signal);
                }
            }
            if Instant::now() >= until {
                break;
            }
            std::thread::sleep(AGAIN);
        }
    }
    false
}

/// A command that is being ended. It is noted in the Host's run directory until that is done, so
/// that one deaf to SIGTERM is ended even if the Host goes before it is killed: its agent may be
/// put away or deleted, and nobody would look at it again.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Ending {
    pub native: String,
    pub task: String,
    pub place: Place,
}

const NOTED: &str = "command-ending-";

impl Ending {
    /// The file it is noted in. `None`: it could not be written, and the command is ended all
    /// the same.
    pub(crate) fn note(&self, run: &Path) -> Option<PathBuf> {
        let file = run.join(format!("{NOTED}{}.json", self.place.session));
        let write = || -> std::io::Result<()> {
            let out = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&file)?;
            serde_json::to_writer(out, self).map_err(std::io::Error::other)
        };
        match write() {
            Ok(()) => Some(file),
            Err(error) => {
                eprintln!("claudeCommandEndNoteFail: {error}");
                None
            }
        }
    }
}

/// Goes on ending what the Host before this one had noted. What a note says is checked against
/// the processes before each signal, as at any ending.
pub(crate) fn end_noted(run: &Path) {
    for entry in std::fs::read_dir(run).into_iter().flatten().flatten() {
        if !entry.file_name().to_string_lossy().starts_with(NOTED) {
            continue;
        }
        let file = entry.path();
        let read = std::fs::read(&file).ok();
        let noted = read.and_then(|bytes| serde_json::from_slice::<Ending>(&bytes).ok());
        let ending = move || {
            if let Some(one) = noted
                && !end(&one.native, &one.task, &one.place)
            {
                eprintln!("claudeCommandEndFail: task {} still runs", one.task);
            }
            let _ = std::fs::remove_file(file);
        };
        let thread = std::thread::Builder::new().name("claude-command-end".into());
        if let Err(error) = thread.spawn(ending) {
            eprintln!("claudeCommandEndFail: {error}");
        }
    }
}

/// The processes there are, for the commands of one conversation.
struct Processes {
    proc: PathBuf,
    native: String,
    boot: String,
    all: Vec<Process>,
}

impl Processes {
    fn read(proc: &Path, native: &str) -> Option<Self> {
        let boot = std::fs::read_to_string(proc.join("sys/kernel/random/boot_id")).ok()?;
        Some(Self {
            proc: proc.to_owned(),
            native: native.to_owned(),
            boot: boot.trim().to_owned(),
            all: Self::listed(proc)?,
        })
    }

    /// There is never no process at all: an empty list could not be read.
    fn listed(proc: &Path) -> Option<Vec<Process>> {
        Process::scan(proc).filter(|all| !all.is_empty())
    }

    /// Where the command of `task` runs: the session of the first process that writes to its
    /// file. A session led by a process that is none of the command's, as that of Claude Code
    /// itself is, is not the command's own.
    fn find(&self, task: &str, marks: &[String]) -> Option<Place> {
        let (first, output) = self
            .all
            .iter()
            .filter(|process| process.alive)
            .filter_map(|process| Some((process, self.output(process, task)?)))
            .min_by_key(|(process, _)| process.start)?;
        let leader = self
            .all
            .iter()
            .find(|process| process.pid == first.session && process.alive);
        if first.session < 2 {
            return None;
        }
        let until = Instant::now() + SETTLED_WITHIN;
        let leader = match leader {
            Some(leader) if self.output(leader, task).is_none() => {
                match self.says(leader, &[self.conversation()], until) {
                    Some(true) => Some(leader),
                    Some(false) => return None,
                    // It ends just now, and what it started runs on.
                    None => None,
                }
            }
            leader => leader,
        };
        Some(Place {
            session: first.session,
            start: leader.map(|leader| leader.start),
            boot: self.boot.clone(),
            output,
            ours: self
                .all
                .iter()
                .filter(|one| one.alive && one.session == first.session)
                .any(|one| self.says(one, marks, until) == Some(true)),
        })
    }

    /// How the command found at `place` does. `None`: that cannot be told yet.
    fn still(&self, task: &str, place: &Place) -> Option<Look> {
        if place.boot != self.boot {
            return Some(Look::Lost);
        }
        let mut first = Some(self.all.clone());
        let left = agreed(|| {
            let all = first.take().or_else(|| Self::listed(&self.proc))?;
            Some(self.left(task, place, &all))
        });
        left.map(|left| left.look(place))
    }

    fn left(&self, task: &str, place: &Place, all: &[Process]) -> Left {
        let of_session = |process: &&Process| process.alive && process.session == place.session;
        let members: Vec<&Process> = all.iter().filter(of_session).collect();
        // The system gives a number away again only when no session has it any more.
        let leader = members.iter().find(|member| member.pid == place.session);
        if members.is_empty()
            || leader.is_some_and(|leader| place.start.is_some_and(|start| leader.start != start))
        {
            return Left::Nothing;
        }
        let named = [self.conversation()];
        let now = Instant::now();
        // Each is asked once before one without an environment is waited for.
        if leader.is_some_and(|leader| place.start == Some(leader.start))
            || members.iter().any(|one| {
                self.output(one, task).is_some() || self.says(one, &named, now) == Some(true)
            })
        {
            return Left::Runs;
        }
        let until = now + SETTLED_WITHIN;
        let mut left = Left::Ending;
        for said in members
            .iter()
            .filter_map(|one| self.says(one, &named, until))
        {
            if said {
                return Left::Runs;
            }
            left = Left::Unknown;
        }
        left
    }

    fn detached(&self, place: &Place) -> bool {
        let of_it = self.all.iter().filter(|one| one.session == place.session);
        let mut under: BTreeSet<i32> = of_it.map(|one| one.pid).collect();
        loop {
            let more: Vec<&Process> = self
                .all
                .iter()
                .filter(|one| one.alive && under.contains(&one.parent) && !under.contains(&one.pid))
                .collect();
            if more.is_empty() {
                return false;
            }
            if more.iter().any(|one| one.session != place.session) {
                return true;
            }
            under.extend(more.iter().map(|one| one.pid));
        }
    }

    /// The processes of the session that are the command's for certain: all of them while the
    /// leader that was seen leads it, else each that says so itself or was seen with it.
    fn certain(&self, task: &str, place: &Place, seen: &BTreeSet<(i32, u64)>) -> Vec<Process> {
        let members = || {
            let of_session = |one: &&Process| one.alive && one.session == place.session;
            self.all.iter().filter(of_session)
        };
        let led = members().any(|one| one.pid == place.session && place.start == Some(one.start));
        members()
            .filter(|one| {
                led || seen.contains(&(one.pid, one.start))
                    || self.output(one, task).is_some()
                    || self.says(one, &[self.conversation()], Instant::now()) == Some(true)
            })
            .copied()
            .collect()
    }

    /// The file of `task`, where the process writes to it.
    fn output(&self, process: &Process, task: &str) -> Option<String> {
        let name = format!("/{}/tasks/{task}.output", self.native);
        ["1", "2"].iter().find_map(|fd| {
            let of = self.proc.join(process.pid.to_string()).join("fd").join(fd);
            let file = std::fs::read_link(of).ok()?;
            let file = file.to_str()?;
            let file = file.strip_suffix(" (deleted)").unwrap_or(file);
            file.ends_with(&name).then(|| file.to_owned())
        })
    }

    /// What the environment of each process has that a command of this conversation started.
    fn conversation(&self) -> String {
        format!("CLAUDE_CODE_SESSION_ID={}", self.native)
    }

    /// Whether the environment of the process has one of these. `None`: the process has ended
    /// since it was seen, or is about to.
    ///
    /// An environment is read piece by piece, and the rest is missing where the process ends or
    /// goes to another program meanwhile. So it has none of these only if it reads the same twice,
    /// and is not empty; or does not until then.
    fn says(&self, process: &Process, any: &[String], until: Instant) -> Option<bool> {
        let of = self.proc.join(process.pid.to_string()).join("environ");
        let mut before = Vec::new();
        loop {
            let said = std::fs::read(&of).unwrap_or_default();
            if said
                .split(|byte| *byte == 0)
                .any(|one| any.iter().any(|named| one == named.as_bytes()))
            {
                return Some(true);
            }
            // Read after the environment, which a process gives up only once it is ending.
            let now = Process::read(&self.proc, process.pid)?;
            if now.start != process.start || !now.alive || now.ending {
                return None;
            }
            if (!said.is_empty() && said == before) || Instant::now() >= until {
                return Some(false);
            }
            if said.is_empty() {
                std::thread::sleep(AGAIN);
            }
            before = said;
        }
    }
}

/// What is left of a command, as these looks say one after the other. That it runs is said at the
/// first that sees it. Anything else is the last word on the command, and a process that starts
/// another and ends while the list is read can be missed with it: so two looks have to agree, a
/// moment apart. `None`: they do not within the time, or one could not be taken.
///
/// This makes a wrong last word rare, and does not rule it out: a command of which nothing stays,
/// only processes that each start the next and end about as fast as the list is read, can be
/// missed by both looks.
fn agreed(mut look: impl FnMut() -> Option<Left>) -> Option<Left> {
    let until = Instant::now() + SETTLED_WITHIN;
    let mut before = look()?;
    while before != Left::Runs {
        std::thread::sleep(AGAIN);
        let left = look()?;
        if left == before && left != Left::Ending {
            return Some(left);
        }
        if left != Left::Runs && Instant::now() >= until {
            return None;
        }
        before = left;
    }
    Some(before)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Left {
    Runs,
    Nothing,
    /// What was seen of it has ended since, or is about to, and may have started another.
    Ending,
    /// The session's number is in use, and nothing says by whom.
    Unknown,
}

impl Left {
    fn is_nothing(&self) -> bool {
        matches!(self, Self::Nothing)
    }

    fn look(&self, place: &Place) -> Look {
        match self {
            Self::Runs => Look::Runs(place.clone()),
            Self::Nothing | Self::Ending => Look::Ended(last_lines(Path::new(&place.output))),
            Self::Unknown => Look::Lost,
        }
    }
}

/// The last a command wrote, without what looks like a secret. Empty where the file is gone.
fn last_lines(output: &Path) -> String {
    let read = || -> std::io::Result<Vec<u8>> {
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags((nix::fcntl::OFlag::O_NOFOLLOW | nix::fcntl::OFlag::O_NONBLOCK).bits())
            .open(output)?;
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(std::io::Error::other("not a regular file"));
        }
        file.seek(SeekFrom::Start(meta.len().saturating_sub(READ_BYTES)))?;
        let mut bytes = Vec::new();
        file.take(READ_BYTES).read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    let text = safe_text(&String::from_utf8_lossy(&read().unwrap_or_default()));
    let lines: Vec<&str> = text.trim_end().lines().collect();
    let last = lines[lines.len().saturating_sub(TOLD_LINES)..].join("\n");
    let skipped = last.chars().count().saturating_sub(TOLD_CHARS);
    last.chars().skip(skipped).collect()
}

#[cfg(test)]
#[cfg(target_os = "linux")]
#[path = "followed_between_tests.rs"]
mod between_tests;

#[cfg(test)]
#[cfg(target_os = "linux")]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::process::{Child, Command, Stdio};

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
            let child = Command::new("setsid")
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
            let _ = Command::new("pkill")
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
}

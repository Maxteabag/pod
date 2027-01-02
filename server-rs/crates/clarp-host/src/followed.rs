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

use std::cell::Cell;
use std::collections::BTreeSet;
use std::io::{Error, ErrorKind, Read as _, Seek as _, SeekFrom};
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
/// How often what is new is read at most, for a list of processes to be whole.
const LISTED_AGAIN: usize = 8;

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
        if let Some(look) = processes.first_look(&task, marks) {
            visit.looks.insert(task, look);
        }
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
    Processes::read(Path::new("/proc"), native)
        .is_none_or(|all| !all.seen.whole() || all.detached(place))
}

/// Whether nothing of the command is left, as soon as that is so within `most`.
pub(crate) fn gone_within(native: &str, task: &str, place: &Place, most: Duration) -> bool {
    let until = Instant::now() + most;
    loop {
        let looked = Processes::read(Path::new("/proc"), native);
        if looked.is_some_and(|all| all.left(task, place, &all.seen).is_nothing()) {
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
    end_seen(|| Processes::read(Path::new("/proc"), native), task, place)
}

/// The same, with what reads the processes.
fn end_seen(mut read: impl FnMut() -> Option<Processes>, task: &str, place: &Place) -> bool {
    let mut of_it = BTreeSet::new();
    for (signal, most) in [
        (Signal::SIGTERM, ASKED_TO_END),
        (Signal::SIGKILL, KILLED_WITHIN),
    ] {
        let until = Instant::now() + most;
        let mut told = BTreeSet::new();
        loop {
            // Read anew before each signal: the boot, and the start of each process. Where they
            // cannot be read now, that is no reason to leave the command half ended.
            if let Some(processes) = read() {
                if processes.boot != place.boot {
                    return false;
                }
                if processes.left(task, place, &processes.seen).is_nothing() {
                    return true;
                }
                for one in processes.certain(task, place, &of_it) {
                    let id = (one.pid, one.start);
                    of_it.insert(id);
                    if !told.contains(&id) && one.is_still(&processes.proc) {
                        told.insert(id);
                        let _ = kill(Pid::from_raw(one.pid), signal);
                    }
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
    seen: Listed,
    /// One of them that is there could not be asked whose it is.
    unasked: Cell<bool>,
}

/// The processes that were read. What is in the list is there. That something is not says nothing,
/// unless the list is whole.
#[derive(Clone, Default)]
struct Listed {
    all: Vec<Process>,
    /// One that is there could not be read, as where this Host has no more files to open.
    gaps: bool,
    /// New ones came for as long as it was read. Only the newest can be missing.
    grows: bool,
}

impl Listed {
    /// Reading all takes some milliseconds, in which one may start another and end: so what is new
    /// is read after that, until nothing is. `None`: there is never no process at all.
    fn read(proc: &Path) -> Option<Self> {
        let (mut seen, mut asked) = (Self::default(), BTreeSet::new());
        for _ in 0..LISTED_AGAIN {
            seen.grows = false;
            let Ok(entries) = std::fs::read_dir(proc) else {
                seen.gaps = true;
                break;
            };
            for entry in entries {
                let Ok(entry) = entry else {
                    seen.gaps = true;
                    continue;
                };
                let name = entry.file_name();
                let pid = name.to_str().and_then(|name| name.parse().ok());
                let Some(pid) = pid.filter(|pid| asked.insert(*pid)) else {
                    continue;
                };
                seen.grows = true;
                match Process::read(proc, pid) {
                    Some(one) => seen.all.push(one),
                    None => seen.gaps |= is_there_unread(&entry.path()),
                }
            }
            if !seen.grows {
                break;
            }
        }
        Some(seen).filter(|seen| !seen.all.is_empty())
    }

    fn whole(&self) -> bool {
        !self.gaps && !self.grows
    }
}

/// Whether a process that was not read is there all the same.
fn is_there_unread(process: &Path) -> bool {
    std::fs::read(process.join("stat"))
        .err()
        .is_none_or(|why| !is_gone_or_closed(&why))
}

/// Whether nothing could be read because the process has ended, or is one that this Host may not
/// read. For any other reason, as that it has no more files to open, it can be read later.
fn is_gone_or_closed(why: &Error) -> bool {
    matches!(
        why.kind(),
        ErrorKind::NotFound | ErrorKind::PermissionDenied
    ) || why.raw_os_error() == Some(nix::errno::Errno::ESRCH as i32)
}

impl Processes {
    fn read(proc: &Path, native: &str) -> Option<Self> {
        let boot = std::fs::read_to_string(proc.join("sys/kernel/random/boot_id")).ok()?;
        Some(Self {
            proc: proc.to_owned(),
            native: native.to_owned(),
            boot: boot.trim().to_owned(),
            seen: Listed::read(proc)?,
            unasked: Cell::new(false),
        })
    }

    /// How the command of `task` does, where it was not found before. `None`: it is not in the
    /// list, and may be missing there.
    fn first_look(&self, task: &str, marks: &[String]) -> Option<Look> {
        let found = self.find(task, marks).map(Look::Runs);
        found.or_else(|| self.tells_all(&self.seen).then_some(Look::Lost))
    }

    /// Whether nothing of the command can have been missed in this list.
    fn tells_all(&self, seen: &Listed) -> bool {
        seen.whole() && !self.unasked.get()
    }

    /// Where the command of `task` runs: the session of the first process that writes to its
    /// file. A session led by a process that is none of the command's, as that of Claude Code
    /// itself is, is not the command's own.
    fn find(&self, task: &str, marks: &[String]) -> Option<Place> {
        // Another may have been first, or lead the session.
        if self.seen.gaps {
            return None;
        }
        let (first, output) = self
            .seen
            .all
            .iter()
            .filter(|process| process.alive)
            .filter_map(|process| Some((process, self.output(process, task)?)))
            .min_by_key(|(process, _)| process.start)?;
        let leader = self
            .seen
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
        let of_session = |one: &&Process| one.alive && one.session == first.session;
        let mut members = self.seen.all.iter().filter(of_session);
        let ours = members.any(|one| self.says(one, marks, until) == Some(true));
        // What is kept of it is kept for good.
        (!self.unasked.get()).then(|| Place {
            session: first.session,
            start: leader.map(|leader| leader.start),
            boot: self.boot.clone(),
            output,
            ours,
        })
    }

    /// How the command found at `place` does. `None`: that cannot be told yet.
    fn still(&self, task: &str, place: &Place) -> Option<Look> {
        if place.boot != self.boot {
            return Some(Look::Lost);
        }
        let mut first = Some(self.seen.clone());
        let left = agreed(|| {
            let seen = first.take().or_else(|| Listed::read(&self.proc))?;
            Some(self.left(task, place, &seen))
        });
        left?.look(place)
    }

    fn left(&self, task: &str, place: &Place, seen: &Listed) -> Left {
        let of_session = |process: &&Process| process.alive && process.session == place.session;
        let members: Vec<&Process> = seen.all.iter().filter(of_session).collect();
        // The system gives a number away again only when no session has it any more.
        let leader = members.iter().find(|member| member.pid == place.session);
        if leader.is_some_and(|leader| place.start.is_some_and(|start| leader.start != start)) {
            return Left::Nothing;
        }
        if members.is_empty() {
            return if self.tells_all(seen) {
                Left::Nothing
            } else {
                Left::Untold
            };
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
        let mut left = Left::Untold;
        for said in members
            .iter()
            .filter_map(|one| self.says(one, &named, until))
        {
            if said {
                return Left::Runs;
            }
            left = Left::Unknown;
        }
        if self.tells_all(seen) {
            left
        } else {
            Left::Untold
        }
    }

    fn detached(&self, place: &Place) -> bool {
        let of_it = self
            .seen
            .all
            .iter()
            .filter(|one| one.session == place.session);
        let mut under: BTreeSet<i32> = of_it.map(|one| one.pid).collect();
        loop {
            let more: Vec<&Process> = self
                .seen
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
            self.seen.all.iter().filter(of_session)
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
    /// since it was seen, or is about to; or it could not be asked, which is noted.
    ///
    /// An environment is read piece by piece, and the rest is missing where the process ends or
    /// goes to another program meanwhile. So it has none of these only if it reads the same twice,
    /// and is not empty; or does not until then.
    fn says(&self, process: &Process, any: &[String], until: Instant) -> Option<bool> {
        let of = self.proc.join(process.pid.to_string()).join("environ");
        let mut before = Vec::new();
        loop {
            let said = match std::fs::read(&of) {
                Ok(said) => said,
                Err(why) if is_gone_or_closed(&why) => Vec::new(),
                Err(_) => {
                    self.unasked.set(true);
                    return None;
                }
            };
            if said
                .split(|byte| *byte == 0)
                .any(|one| any.iter().any(|named| one == named.as_bytes()))
            {
                return Some(true);
            }
            // Read after the environment, which a process gives up only once it is ending.
            let Some(now) = Process::read(&self.proc, process.pid) else {
                let of = self.proc.join(process.pid.to_string());
                self.unasked.set(self.unasked.get() || is_there_unread(&of));
                return None;
            };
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
/// only processes that each start the next and end within about a millisecond, can be missed by
/// both looks.
fn agreed(mut look: impl FnMut() -> Option<Left>) -> Option<Left> {
    let until = Instant::now() + SETTLED_WITHIN;
    let mut before = look()?;
    while before != Left::Runs {
        std::thread::sleep(AGAIN);
        let left = look()?;
        if left == before && left != Left::Untold {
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
    /// What was seen does not tell. It has ended since, or is about to, and may have started
    /// another; or the list is not whole.
    Untold,
    /// The session's number is in use, and nothing says by whom.
    Unknown,
}

impl Left {
    fn is_nothing(&self) -> bool {
        matches!(self, Self::Nothing)
    }

    fn look(&self, place: &Place) -> Option<Look> {
        match self {
            Self::Runs => Some(Look::Runs(place.clone())),
            Self::Nothing => Some(Look::Ended(last_lines(Path::new(&place.output)))),
            Self::Unknown => Some(Look::Lost),
            Self::Untold => None,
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
#[path = "followed_tests.rs"]
mod tests;

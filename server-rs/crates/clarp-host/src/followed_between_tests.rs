//! A look that meets a process between two states: ending and not yet dead, or going from one
//! program to the next. The processes are made up in a folder.
#![allow(clippy::unwrap_used)]

use super::*;

/// Processes made up in a folder, in the session 70, whose leader has gone. Beside them is one
/// of another session, as there always is.
struct MadeUp(PathBuf);

impl MadeUp {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("followed-{name}-{}", std::process::id()));
        std::fs::create_dir_all(root.join("sys/kernel/random")).unwrap();
        std::fs::write(root.join("sys/kernel/random/boot_id"), "boot\n").unwrap();
        let made = Self(root);
        made.process_of(1, 1, 0, "");
        made
    }

    fn process(&self, pid: i32, flags: u32, environment: &str) {
        self.process_of(70, pid, flags, environment);
    }

    fn process_of(&self, session: i32, pid: i32, flags: u32, environment: &str) {
        let of = self.0.join(pid.to_string());
        std::fs::create_dir_all(&of).unwrap();
        let stat = format!(
            "{pid} (a b) R 1 {session} {session} 0 -1 {flags} 0 0 0 0 0 0 0 0 20 0 1 0 5 0"
        );
        std::fs::write(of.join("stat"), stat).unwrap();
        std::fs::write(of.join("environ"), environment).unwrap();
    }

    fn read(&self) -> Processes {
        Processes::read(&self.0, "made-up").unwrap()
    }

    fn place(&self) -> Place {
        Place {
            session: 70,
            start: Some(1),
            boot: "boot".into(),
            output: self.0.join("none").to_str().unwrap().into(),
            ours: true,
        }
    }
}

impl Drop for MadeUp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const NAMED: &str = "A=1\0CLAUDE_CODE_SESSION_ID=made-up\0";

/// A process gives up its environment and its files before it is dead. The command it was
/// the last of has ended once it is gone, and is not lost.
#[test]
fn a_command_whose_last_process_is_just_ending_is_not_lost() {
    let made = MadeUp::new("ending");
    made.process(71, 0x4, "");
    assert_eq!(made.read().still("task", &made.place()), None);

    // It ends after the processes were listed.
    made.process(71, 0, "");
    let listed = made.read();
    std::fs::remove_dir_all(made.0.join("71")).unwrap();
    let ended = Some(Look::Ended(String::new()));
    assert_eq!(listed.still("task", &made.place()), ended);

    // It had started another, which is not in the list.
    made.process(72, 0, NAMED);
    let runs = Some(Look::Runs(made.place()));
    assert_eq!(listed.still("task", &made.place()), runs);
}

/// A process that goes from one program to the next has no environment for a moment.
#[test]
fn a_command_between_two_programs_runs() {
    let made = MadeUp::new("between");
    made.process(71, 0, "");
    let listed = made.read();
    let environment = made.0.join("71/environ");
    let next = std::thread::spawn(move || {
        std::thread::sleep(AGAIN * 3);
        std::fs::write(environment, NAMED).unwrap();
    });
    let look = listed.still("task", &made.place());
    next.join().unwrap();
    assert_eq!(look, Some(Look::Runs(made.place())));

    // One that names another conversation, or says nothing for good, is not known.
    for other in ["CLAUDE_CODE_SESSION_ID=another\0", ""] {
        made.process(71, 0, other);
        let look = made.read().still("task", &made.place());
        assert_eq!(look, Some(Look::Lost), "{other:?}");
    }
}

/// Only that it runs is believed at once.
#[test]
fn the_last_word_on_a_command_needs_two_looks_that_agree() {
    use Left::{Ending, Nothing, Runs, Unknown};
    let said = |looks: &[Left]| {
        let mut looks = looks.iter().copied();
        let said = agreed(|| looks.next());
        assert_eq!(looks.next(), None, "it looks no more often than it has to");
        said
    };
    assert_eq!(said(&[Runs]), Some(Runs));
    for unsure in [Unknown, Nothing, Ending] {
        assert_eq!(said(&[unsure, Runs]), Some(Runs));
        assert_eq!(said(&[unsure]), None, "a look that cannot be taken");
    }
    assert_eq!(said(&[Nothing, Unknown, Unknown]), Some(Unknown));
    assert_eq!(said(&[Nothing, Ending, Nothing, Nothing]), Some(Nothing));
}

/// A command that takes its time to end does not keep the computer busy with looks.
#[test]
fn there_is_a_pause_between_two_looks_at_a_command_that_is_ending() {
    let mut looks = 0;
    let said = agreed(|| {
        looks += 1;
        Some(Left::Ending)
    });
    assert_eq!(said, None);
    let most = SETTLED_WITHIN.as_millis() / AGAIN.as_millis() + 2;
    assert!(looks <= most, "{looks} looks");
}

/// A process without an environment is waited for only where no other says whose it is.
#[test]
fn a_process_that_says_nothing_holds_up_no_other() {
    let made = MadeUp::new("holds-up");
    made.process(71, 0, "");
    made.process(72, 0, NAMED);
    let processes = made.read();
    let all: Vec<Process> = [71, 72]
        .iter()
        .map(|pid| Process::read(&made.0, *pid).unwrap())
        .collect();
    let asked = Instant::now();
    assert_eq!(processes.left("task", &made.place(), &all), Left::Runs);
    assert!(asked.elapsed() < SETTLED_WITHIN, "{:?}", asked.elapsed());
}

/// No process at all means that they could not be read, and not that the command has ended.
#[test]
fn an_empty_list_says_nothing_of_a_command() {
    let made = MadeUp::new("empty");
    let listed = made.read();
    assert_eq!(
        listed.still("task", &made.place()),
        Some(Look::Ended(String::new()))
    );
    std::fs::remove_dir_all(made.0.join("1")).unwrap();
    assert_eq!(listed.still("task", &made.place()), None);
}

/// The shell that leads the command ends as it is looked for, and what it started runs on.
#[test]
fn a_command_is_found_while_its_shell_is_just_ending() {
    let made = MadeUp::new("shell");
    made.process(70, 0x4, "");
    made.process(71, 0, NAMED);
    let output = made.0.join("made-up/tasks/task.output");
    std::fs::create_dir_all(made.0.join("71/fd")).unwrap();
    std::os::unix::fs::symlink(&output, made.0.join("71/fd/1")).unwrap();
    let place = made.read().find("task", &["A=1".to_owned()]).unwrap();
    assert_eq!((place.session, place.start, place.ours), (70, None, true));
}

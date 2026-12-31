//! A private copy of an agent's own conversation, to ask it something.
//!
//! Antigravity has no way to fork a conversation: asked in the conversation itself, a question
//! becomes part of it, and two programs in one conversation at once would spoil it. Its store is
//! one SQLite file a conversation, and that file alone is enough to go on from (seen on agy
//! 1.6.6). So the file is copied into a profile of its own, with the agent's login, and the
//! question is asked there. The conversation stays as it is, whatever becomes of the question.

use std::path::{Path, PathBuf};
use std::time::Duration;

use clarp_acp::agy::{self as shared, Order};
use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, OpenFlags};

use super::{AgyAcp, MANAGED};
use crate::{Apart, Launch, Question, agy};

/// Where the profile lies in the copy's directory. Its parent is the tool's `HOME`, so that
/// nothing the tool or its driver keeps, a mark on a lost conversation included, is kept
/// with the agent's own.
const HOME: &str = "home";
const PROFILE: &str = ".gemini";
/// How long a writer in the middle of a step is waited for, a hundred times at most.
const BUSY_WAIT: Duration = Duration::from_millis(50);
const BUSY_TRIES: u32 = 100;

/// A conversation that can be copied, and asked in the copy.
pub struct ConversationCopy {
    tool: AgyAcp,
    session: String,
    /// The profile the agent's turns run in.
    profile: PathBuf,
}

fn file_of(profile: &Path, session: &str) -> PathBuf {
    shared::own_dir(Path::new(""), Some(profile))
        .join("conversations")
        .join(format!("{session}.db"))
}

impl ConversationCopy {
    /// The conversation `session` of this tool's, where its file is there.
    pub(super) fn of(tool: &AgyAcp, session: &str) -> Option<Self> {
        let profile = match &tool.own {
            Some(own) => own.home.clone(),
            None => shared::profile().or_else(|| {
                let home = std::env::var_os("HOME").filter(|home| !home.is_empty())?;
                Some(Path::new(&home).join(PROFILE))
            })?,
        };
        let profile = std::path::absolute(profile).ok()?;
        let store = shared::own_dir(Path::new(""), Some(&profile));
        // Refuses a name that is no conversation's, and a file outside the store.
        if !crate::past::agy_kept(&store, session) || !file_of(&profile, session).is_file() {
            return None;
        }
        Some(Self {
            tool: tool.clone(),
            session: session.to_owned(),
            profile,
        })
    }

    /// Makes the copy in `place`, a private directory of the caller's, who takes it away.
    /// The file is read as SQLite reads it: what still stands in its write-ahead log, which is
    /// the newest of the conversation, is in the copy too.
    pub fn make(&self, place: &Path) -> Result<(), String> {
        let ours = place.join(HOME).join(PROFILE);
        let copy = file_of(&ours, &self.session);
        let failed = |error: std::io::Error| format!("the conversation was not copied: {error}");
        std::fs::create_dir_all(copy.parent().unwrap_or(&ours)).map_err(failed)?;
        let given = agy::OWN_HOME;
        let linked = given.linked.iter().map(|relative| (*relative, true));
        let copied = given.copied.iter().map(|relative| (*relative, false));
        for (relative, link) in linked.chain(copied) {
            let relative = Path::new(relative);
            let relative = relative.strip_prefix(PROFILE).unwrap_or(relative);
            let (theirs, ours) = (self.profile.join(relative), ours.join(relative));
            if !theirs.exists() {
                continue;
            }
            if let Some(parent) = ours.parent() {
                std::fs::create_dir_all(parent).map_err(failed)?;
            }
            if link {
                std::os::unix::fs::symlink(&theirs, &ours).map_err(failed)?;
            } else {
                std::fs::copy(&theirs, &ours).map_err(failed)?;
            }
        }
        backed_up(&file_of(&self.profile, &self.session), &copy)
            .map_err(|error| format!("the conversation was not copied: {error}"))
    }

    /// How `question` is asked in the copy that was made in `place`, for an agent that works in
    /// `cwd`. Whatever the tool asks leave for is declined.
    pub fn asks(&self, question: &Question, cwd: &Path, place: &Path) -> Apart {
        let home = place.join(HOME);
        let ours = home.join(PROFILE);
        let mut order = Order {
            session: self.session.clone(),
            cwd: cwd.display().to_string(),
            prompt: question.prompt.clone(),
            uuid: "copied-conversation".to_owned(),
            ..self
                .tool
                .ordered(question.model.as_deref(), question.effort.as_deref())
        };
        if let Some(bound) = &mut order.bound_profile {
            bound.home = ours.display().to_string();
        }
        let Launch {
            before_stop,
            program,
            args,
            stdin,
            prompt_as_file,
            ..
        } = self.tool.launched(&order, true);
        // An agent whose login lies in a named profile has it in a file there. Any other has it
        // where its user's home says.
        let named = self.tool.own.is_none() && shared::profile().is_some();
        let profile = if named {
            ours.display().to_string()
        } else {
            String::new()
        };
        Apart {
            launch: Launch {
                before_stop,
                program,
                args,
                stdin,
                prompt_as_file,
                env: vec![
                    ("HOME".to_owned(), home.display().to_string()),
                    (shared::PROFILE_ENV.to_owned(), profile),
                    (MANAGED.to_owned(), "1".to_owned()),
                ],
            },
            files: Vec::new(),
            links: Vec::new(),
            keeps: agy::KEPT_APART.to_vec(),
        }
    }
}

/// The database `from` as it stands at one moment, in a new file `to`.
fn backed_up(from: &Path, to: &Path) -> Result<(), String> {
    let words = |error: rusqlite::Error| error.to_string();
    let source = Connection::open_with_flags(
        from,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(words)?;
    let mut target = Connection::open(to).map_err(words)?;
    // It is thrown away after one question.
    target
        .pragma_update(None, "synchronous", "off")
        .map_err(words)?;
    let backup = Backup::new(&source, &mut target).map_err(words)?;
    for _ in 0..BUSY_TRIES {
        // All in one step: one moment of the source, whatever is written to it meanwhile.
        match backup.step(-1).map_err(words)? {
            StepResult::Done => return Ok(()),
            _ => std::thread::sleep(BUSY_WAIT),
        }
    }
    Err("it is being written to".to_owned())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const SESSION: &str = "conv-long";

    /// A profile whose conversation has its newest row only in the write-ahead log, which the
    /// connection that is answered holds open.
    fn profile(root: &Path) -> Connection {
        let file = file_of(root, SESSION);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(root.join("antigravity-cli/antigravity-oauth-token"), "t").unwrap();
        let db = Connection::open(file).unwrap();
        db.pragma_update(None, "journal_mode", "wal").unwrap();
        db.execute_batch(
            "CREATE TABLE steps (said TEXT); INSERT INTO steps VALUES ('oldest');
             PRAGMA wal_checkpoint(TRUNCATE); INSERT INTO steps VALUES ('newest');",
        )
        .unwrap();
        db
    }

    fn said(file: &Path) -> Vec<String> {
        let db = Connection::open(file).unwrap();
        let mut rows = db.prepare("SELECT said FROM steps ORDER BY rowid").unwrap();
        let said = rows.query_map([], |row| row.get(0)).unwrap();
        said.map(Result::unwrap).collect()
    }

    fn bound(home: &Path) -> AgyAcp {
        std::fs::write(
            home.join("provider.toml"),
            "provider = \"synthetic\"\nauth_mode = \"profile_login\"\n",
        )
        .unwrap();
        let own = crate::own_provider::AgyOwnProvider::new(home.to_str().unwrap(), "synthetic");
        AgyAcp::bound("agy", own.unwrap())
    }

    #[test]
    fn a_copy_has_the_newest_and_is_asked_apart_from_the_conversation() {
        let root = std::env::temp_dir().join(format!("agy-copied-{}", std::process::id()));
        let (theirs, place) = (root.join("theirs"), root.join("place"));
        let _open = profile(&theirs);
        let tool = bound(&theirs);
        assert!(ConversationCopy::of(&tool, "conv-unknown").is_none());
        assert!(ConversationCopy::of(&tool, "../conv-long").is_none());
        let copy = ConversationCopy::of(&tool, SESSION).unwrap();
        copy.make(&place).unwrap();

        let ours = place.join("home/.gemini");
        let file = file_of(&ours, SESSION);
        assert_eq!(said(&file), ["oldest", "newest"]);
        let login = ours.join("antigravity-cli/antigravity-oauth-token");
        assert!(login.is_symlink() && login.exists());
        Connection::open(&file)
            .unwrap()
            .execute("INSERT INTO steps VALUES ('a question')", [])
            .unwrap();
        assert_eq!(said(&file_of(&theirs, SESSION)), ["oldest", "newest"]);

        let question = Question {
            prompt: "What do you know?".into(),
            ..Question::default()
        };
        let asked = copy.asks(&question, Path::new("/work"), &place);
        assert_eq!(asked.launch.args.last().unwrap(), shared::READ_ONLY);
        let order = Order::from_json(&serde_json::from_slice(&asked.launch.stdin).unwrap());
        assert_eq!(
            (order.session.as_str(), order.cwd.as_str()),
            (SESSION, "/work")
        );
        assert_eq!(order.prompt, question.prompt);
        // The same provider, in the copy's profile and not the agent's.
        assert_eq!(order.bound_profile.unwrap().home, ours.to_str().unwrap());
        let home = place.join("home").display().to_string();
        assert!(asked.launch.env.contains(&("HOME".to_owned(), home)));
        assert!(!asked.keeps.contains(&"XDG_STATE_HOME"));
        std::fs::remove_dir_all(root).unwrap();
    }
}

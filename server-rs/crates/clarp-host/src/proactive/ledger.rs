//! What proactive thinking keeps between runs, in files of the Host's data folder: the taps
//! delivered today and what they said (the fleet-wide cap), where Lingering stopped reading each
//! chat, when it last thought, and its notebook.

use std::collections::{BTreeMap, HashMap};
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

use serde::{Deserialize, Serialize};

use crate::edge::App;

/// The ledger's file in the Host's data folder.
pub(crate) const LEDGER_FILE: &str = "proactive-state.json";
/// Lingering's notebook in the Host's data folder, and the version before its last change.
pub(crate) const NOTEBOOK_FILE: &str = "lingering-notebook.md";
pub(crate) const NOTEBOOK_BACKUP: &str = "lingering-notebook.md.bak";

/// One tap that was delivered: when, into which chat, and its words.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Said {
    pub at_ms: i64,
    pub session: String,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Ledger {
    /// The local day `taps` counts.
    #[serde(default)]
    pub day: String,
    #[serde(default)]
    pub taps: u32,
    /// What those taps said, oldest first: a check is told what the user heard today already.
    #[serde(default)]
    pub said: Vec<Said>,
    /// Per agent id: the revision of its conversation Lingering has read up to.
    #[serde(default)]
    pub cursors: BTreeMap<String, u64>,
    /// When Lingering last asked its model, epoch milliseconds.
    #[serde(default)]
    pub last_sweep_ms: i64,
    /// The corrected turns that deep research was begun for, the newest last.
    #[serde(default)]
    pub researched: Vec<String>,
}

/// How many of the turns that had their deep research are remembered.
const MOST_RESEARCHED: usize = 500;

impl Ledger {
    /// The taps delivered on `day`.
    pub(crate) fn taps_on(&self, day: &str) -> u32 {
        if self.day == day { self.taps } else { 0 }
    }

    /// Takes one tap of `day` if fewer than `budget` were delivered on it; a new day starts at
    /// none.
    pub(crate) fn take(&mut self, day: &str, budget: u32) -> bool {
        if self.day != day {
            self.day = day.to_owned();
            self.taps = 0;
            self.said.clear();
        }
        if self.taps >= budget {
            return false;
        }
        self.taps += 1;
        true
    }

    /// Gives back a tap taken on `day` that reached nobody.
    pub(crate) fn give_back(&mut self, day: &str) {
        if self.day == day {
            self.taps = self.taps.saturating_sub(1);
        }
    }

    /// Whether deep research was begun for this turn now, and not before.
    pub(crate) fn first_research(&mut self, turn: &str) -> bool {
        if self.researched.iter().any(|known| known == turn) {
            return false;
        }
        self.researched.push(turn.to_owned());
        let old = self.researched.len().saturating_sub(MOST_RESEARCHED);
        self.researched.drain(..old);
        true
    }

    /// What was said on `day`, oldest first.
    pub(crate) fn said_on(&self, day: &str) -> &[Said] {
        if self.day == day { &self.said } else { &[] }
    }
}

fn ledgers() -> &'static Mutex<HashMap<PathBuf, Ledger>> {
    static LEDGERS: OnceLock<Mutex<HashMap<PathBuf, Ledger>>> = OnceLock::new();
    LEDGERS.get_or_init(Mutex::default)
}

fn read_file(path: &Path) -> Ledger {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Reads or changes this Host's ledger under one lock, and writes it back when `change` says it
/// changed it.
pub(crate) fn with<T>(app: &App, change: impl FnOnce(&mut Ledger) -> (T, bool)) -> T {
    let path = app.config.data_dir.join(LEDGER_FILE);
    let mut all = ledgers().lock().unwrap_or_else(PoisonError::into_inner);
    let ledger = all.entry(path.clone()).or_insert_with(|| read_file(&path));
    let (answer, changed) = change(ledger);
    if changed
        && let Err(why) = write_with_mode(
            &path,
            &serde_json::to_vec(ledger).unwrap_or_default(),
            0o600,
        )
    {
        eprintln!("clarp-host: the proactive ledger was not written: {why}");
    }
    answer
}

/// The taps the fleet was delivered on `day`.
pub(crate) fn taps_today(app: &App, day: &str) -> u32 {
    with(app, |ledger| (ledger.taps_on(day), false))
}

/// Takes one of today's taps, if the budget has one left.
pub(crate) fn take(app: &App, day: &str, budget: u32) -> bool {
    with(app, |ledger| {
        let taken = ledger.take(day, budget);
        (taken, true)
    })
}

/// Marks a corrected turn as having its deep research; false where it had it already.
pub(crate) fn first_research(app: &App, turn: &str) -> bool {
    with(app, |ledger| {
        let first = ledger.first_research(turn);
        (first, first)
    })
}

/// Gives back a tap of `day` that reached nobody.
pub(crate) fn give_back(app: &App, day: &str) {
    with(app, |ledger| (ledger.give_back(day), true));
}

/// Writes down what a delivered tap of `day` said.
pub(crate) fn said(app: &App, day: &str, said: Said) {
    with(app, |ledger| {
        if ledger.day == day {
            ledger.said.push(said);
        }
        ((), true)
    });
}

/// Writes `bytes` to `path` so that a reader finds either the old file or the new one whole.
pub(crate) fn write_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_with_mode(path, bytes, 0o666)
}

/// [`write_atomically`], the file made with these permissions (less the umask).
pub(crate) fn write_with_mode(path: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temporary = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(mode)
            .open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    std::fs::rename(&temporary, path)
}

/// Lingering's notebook as it stands; empty where it has none yet.
pub(crate) fn notebook(dir: &Path) -> String {
    std::fs::read_to_string(dir.join(NOTEBOOK_FILE)).unwrap_or_default()
}

/// Keeps a new version of the notebook: the version it replaces is kept beside it first
/// ([`NOTEBOOK_BACKUP`]), so no change can wipe what it held, and the new one is written whole.
/// The same words again write nothing.
pub(crate) fn keep_notebook(dir: &Path, text: &str) -> std::io::Result<bool> {
    let path = dir.join(NOTEBOOK_FILE);
    let before = std::fs::read_to_string(&path).ok();
    if before.as_deref() == Some(text) {
        return Ok(false);
    }
    if let Some(before) = before.filter(|before| !before.trim().is_empty()) {
        write_atomically(&dir.join(NOTEBOOK_BACKUP), before.as_bytes())?;
    }
    write_atomically(&path, text.as_bytes())?;
    Ok(true)
}

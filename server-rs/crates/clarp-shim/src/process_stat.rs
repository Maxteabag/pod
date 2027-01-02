use std::path::Path;

/// A process as seen in `/proc`; its PID and start time identify it across reads.
#[derive(Clone, Copy)]
pub struct Process {
    pub pid: i32,
    pub parent: i32,
    pub group: i32,
    pub session: i32,
    pub start: u64,
    pub alive: bool,
    /// It is on its way out: it runs nothing any more, and gives up its environment and its
    /// files before it is dead.
    pub ending: bool,
}

/// The flag of a process on its way out (`PF_EXITING`).
const ENDING: u64 = 0x4;

impl Process {
    pub fn read(proc: &Path, pid: i32) -> Option<Self> {
        let stat = std::fs::read(proc.join(pid.to_string()).join("stat")).ok()?;
        // The name can be cut in the middle of a letter.
        let stat = String::from_utf8_lossy(&stat);
        // The name can contain spaces and brackets. The flags are field 9, the start time is
        // field 22.
        let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
        let alive = !matches!(fields.next()?, "Z" | "X");
        let parent = fields.next()?.parse().ok()?;
        let group = fields.next()?.parse().ok()?;
        let session = fields.next()?.parse().ok()?;
        let flags: u64 = fields.nth(2)?.parse().ok()?;
        let start = fields.nth(12)?.parse().ok()?;
        Some(Self {
            pid,
            parent,
            group,
            session,
            start,
            alive,
            ending: flags & ENDING != 0,
        })
    }

    pub fn scan(proc: &Path) -> Option<Vec<Self>> {
        Some(
            std::fs::read_dir(proc)
                .ok()?
                .flatten()
                .filter_map(|entry| {
                    let pid = entry.file_name().to_str()?.parse().ok()?;
                    Self::read(proc, pid)
                })
                .collect(),
        )
    }

    pub fn is_still(self, proc: &Path) -> bool {
        Self::read(proc, self.pid).is_some_and(|current| current.start == self.start)
    }
}

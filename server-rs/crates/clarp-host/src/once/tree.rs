//! What a tool has started that still runs.

use std::collections::{BTreeSet, HashMap};

/// A process and every living descendant of it.
pub(super) fn collect_tree_pids(root_pid: u32) -> BTreeSet<u32> {
    let mut pids = BTreeSet::new();
    pids.insert(root_pid);
    #[cfg(target_os = "linux")]
    {
        let mut children_by_parent: HashMap<u32, Vec<u32>> = HashMap::new();
        if let Ok(entries) = std::fs::read_dir("/proc") {
            for entry in entries.flatten() {
                let Some(raw) = entry
                    .file_name()
                    .to_str()
                    .and_then(|name| name.parse::<u32>().ok())
                else {
                    continue;
                };
                if let Some((state, ppid)) = linux_proc_stat(raw)
                    && state != "Z"
                    && state != "X"
                {
                    children_by_parent.entry(ppid).or_default().push(raw);
                }
            }
        }
        let mut stack = vec![root_pid];
        while let Some(parent) = stack.pop() {
            if let Some(kids) = children_by_parent.get(&parent) {
                for &kid in kids {
                    if pids.insert(kid) {
                        stack.push(kid);
                    }
                }
            }
        }
    }
    pids
}

#[cfg(target_os = "linux")]
fn linux_proc_stat(pid: u32) -> Option<(String, u32)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, rest) = stat.rsplit_once(')')?;
    let mut fields = rest.split_whitespace();
    let state = fields.next()?.to_owned();
    let ppid = fields.next()?.parse::<u32>().ok()?;
    Some((state, ppid))
}

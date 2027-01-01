//! How much memory this process takes, as Linux counts it.

/// The most that it had since this was asked last, in bytes.
pub fn most() -> usize {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let most = status.lines().find_map(|line| line.strip_prefix("VmHWM:"));
    let most = most.unwrap().trim().trim_end_matches(" kB");
    std::fs::write("/proc/self/clear_refs", "5").unwrap();
    most.parse::<usize>().unwrap() * 1024
}

use super::*;

/// The name of the zone the clocks of this machine show: what it was told (`TZ`), else what
/// its own time is linked to. Nothing where neither names one: the world's own time.
pub(crate) fn zone_of_this_machine() -> String {
    let told = std::env::var("TZ").unwrap_or_default();
    let told = told.trim_start_matches(':');
    if !told.is_empty() {
        return told.to_string();
    }
    let linked = std::fs::read_link("/etc/localtime").unwrap_or_default();
    let linked = linked.to_string_lossy();
    let name = linked.split_once("zoneinfo/").map_or("", |(_, name)| name);
    name.to_string()
}

/// Writes where a request came from, for the agent that is handed the request: a file of
/// its own in a folder only the owner reads. Says where it is.
pub(super) fn written(folder: &std::path::Path, provenance: &Value) -> Option<String> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let mut made = std::fs::DirBuilder::new();
    made.recursive(true).mode(0o700).create(folder).ok()?;
    let file = folder.join(format!("handoff-{}.json", ids::hex(8)));
    let mut options = std::fs::OpenOptions::new();
    let mut open = options
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&file)
        .ok()?;
    open.write_all(python::dumps(provenance).as_bytes()).ok()?;
    Some(file.to_string_lossy().into_owned())
}

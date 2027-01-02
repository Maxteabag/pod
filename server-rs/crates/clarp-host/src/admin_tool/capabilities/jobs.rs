//! Discover jobs without guessing a worker's session or reading its files.
//! All output comes from the same scoped, bounded job views used by the apps.
use super::{Ask, Value, json, parse, path_segment, queried};
use crate::bound_privacy::{Reader, may_read};
use crate::edge::App;

pub(super) const COMMANDS: [&str; 4] = ["jobs list", "jobs show", "jobs timeline", "jobs log"];

pub(super) fn asked(command: &str, rest: &[String]) -> Result<Ask, String> {
    if command == "jobs list" {
        let input = parse(rest, &["--ended-before"], &[], &[])?;
        return Ok(Ask::get(queried(
            "/background-jobs",
            &[("ended_before", input.option("--ended-before"))],
        )));
    }
    let input = parse(rest, &[], &[], &["id"])?;
    let name = &input.positional[0];
    if name.trim().is_empty() || matches!(name.as_str(), "." | "..") {
        return Err("Expected a job ID".into());
    }
    Ok(Ask::get(format!("/background-jobs/{}", path_segment(name))))
}

fn scrub(value: &mut Value) {
    match value {
        Value::String(s) => *s = clarp_kernel::provider_tasks::safe_text(s),
        Value::Array(rows) => rows.iter_mut().for_each(scrub),
        Value::Object(fields) => {
            // Raw launch metadata may include environment or command parameters.
            fields.remove("metadata");
            fields.remove("log_path");
            fields.remove("worker_cwd");
            fields.remove("worker_start_token");
            fields.values_mut().for_each(scrub);
        }
        _ => {}
    }
}

pub(super) fn report(
    app: &App,
    reader: &Reader,
    command: &str,
    mut data: Value,
) -> Result<Value, &'static str> {
    let directory = app.fleet.directory();
    let visible = |row: &Value| {
        if *reader == Reader::Owner {
            return true;
        }
        let id = row["agent_id"].as_str().unwrap_or_default();
        if id.is_empty() {
            return row["session"].as_str() == Some("");
        }
        directory
            .by_id(id)
            .is_some_and(|m| m.record.org_id.is_none() && may_read(reader, &m.record))
    };
    if command == "jobs list" {
        let rows = data["jobs"]
            .as_array_mut()
            .ok_or("The Host could not read the job list")?;
        rows.retain(visible);
    } else if !visible(&data["job"]) {
        return Err("Job not found");
    }
    data = match command {
        "jobs timeline" => json!({"handle":data["handle"],"timeline":data["timeline"]}),
        "jobs log" => json!({"handle":data["handle"],"log":data["log"]}),
        _ => data,
    };
    scrub(&mut data);
    Ok(data)
}

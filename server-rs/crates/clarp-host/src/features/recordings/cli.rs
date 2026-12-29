use super::*;

const USAGE: &str =
    "pod-recordings list [--search QUERY] [--tag TAG] [--limit N] [--calls] [--json]
pod-recordings get ID [--json] | latest [--path|--json]
pod-recordings path ID | delete ID
pod-recordings rename ID TITLE | notes ID TEXT | tag ID TAGS";

pub(super) fn tags(s: &str) -> Vec<String> {
    s.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}
pub(super) async fn run(app: &App, argv: &[String], out: LeftOut) -> ToolAnswer {
    if !super::super::package_control::module_allowed(app, "recordings") {
        return ToolAnswer::said(1, "recordings unavailable");
    }
    match execute(app, argv, out).await {
        Ok(s) => ToolAnswer::printed(0, s),
        Err(Error(StatusCode::FORBIDDEN, why)) => ToolAnswer::said(
            crate::bound_privacy::TOOL_REFUSED,
            format!(
                "{TOOL}: {}: {}",
                why["error"].as_str().unwrap_or_default(),
                why["message"].as_str().unwrap_or_default()
            ),
        ),
        Err(e) => ToolAnswer::said(1, e.message()),
    }
}
fn summary(r: &Recording) -> String {
    format!("{}\t{}\t{}", r.id, r.title, r.tags.join(","))
}
async fn execute(app: &App, args: &[String], out: LeftOut) -> Answer<String> {
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let (r, output) = match args.as_slice() {
        [] | ["help" | "--help" | "-h"] => return Ok(USAGE.into()),
        ["list", rest @ ..] => {
            let mut flags = rest.iter();
            let mut filter = Filter::default();
            let mut json = false;
            while let Some(flag) = flags.next() {
                match *flag {
                    "--search" => {
                        filter.q = Some(flags.next().ok_or_else(|| bad(USAGE))?.to_string())
                    }
                    "--tag" => {
                        filter.tag = Some(flags.next().ok_or_else(|| bad(USAGE))?.to_string())
                    }
                    "--limit" => {
                        filter.limit = Some(
                            flags
                                .next()
                                .ok_or_else(|| bad(USAGE))?
                                .parse()
                                .map_err(|_| bad("invalid limit"))?,
                        )
                    }
                    "--calls" => filter.kind = calls::Which::Call,
                    "--json" => json = true,
                    _ => return Err(bad(USAGE)),
                }
            }
            let page = store::list(app, filter, out).await?;
            return if json {
                serde_json::to_string(&page).map_err(disk)
            } else {
                Ok(page
                    .recordings
                    .iter()
                    .map(summary)
                    .collect::<Vec<_>>()
                    .join("\n"))
            };
        }
        ["latest"] | ["latest", "--path" | "--json"] => {
            let page = store::list(
                app,
                Filter {
                    limit: Some(1),
                    ..Filter::default()
                },
                out,
            )
            .await?;
            (
                page.recordings.into_iter().next().ok_or_else(missing)?,
                args.get(1).copied().unwrap_or("get"),
            )
        }
        [op @ ("path" | "get"), id] => (store::one(app, id.to_string(), out).await?, *op),
        ["get", id, "--json"] => (store::one(app, id.to_string(), out).await?, "--json"),
        ["delete", id] => return Ok(store::remove(app, id.to_string(), out).await?.to_string()),
        [op, id, text] => {
            let mut edit = Edit::default();
            match *op {
                "rename" => edit.title = Some(text.to_string()),
                "notes" => edit.notes = Some(text.to_string()),
                "tag" => edit.tags = Some(tags(text)),
                _ => return Err(bad(USAGE)),
            }
            (
                store::edit(app, id.to_string(), edit, out).await?,
                "summary",
            )
        }
        _ => return Err(bad(USAGE)),
    };
    match output {
        "path" | "--path" => Ok(r.file_path.to_string_lossy().into_owned()),
        "--json" => serde_json::to_string(&r).map_err(disk),
        "get" => serde_json::to_string_pretty(&r).map_err(disk),
        _ => Ok(summary(&r)),
    }
}

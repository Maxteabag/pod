// i18n-screen: artifacts

use clarp_core::tr;
use serde_json::Value;

use super::helpers::*;
use super::{ArtifactCardVm, ArtifactOptionVm};

/// Projects all pure inline card fields for one artifact (flat-v1 shape).
pub fn project_artifact_card(
    artifact: &Value,
    opens_in_browser: impl Fn(&Value) -> bool,
) -> ArtifactCardVm {
    project_card(artifact, opens_in_browser, true)
}

/// The detail viewer uses the card's labels and statistics but already has
/// its own body, so it never needs a Markdown preview of the same document.
pub(super) fn project_card(
    artifact: &Value,
    opens_in_browser: impl Fn(&Value) -> bool,
    include_preview: bool,
) -> ArtifactCardVm {
    let kind = if text(artifact, "type").is_empty() {
        "item".to_owned()
    } else {
        text(artifact, "type")
    };
    let status = text(artifact, "status");
    let outcome = [text(artifact, "conclusion"), status.clone()]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into());
    let failed = matches!(
        outcome.as_str(),
        "failed" | "failure" | "timed_out" | "action_required"
    );
    // The inline bar, its caption and the detail viewer share one count.
    // A summary can carry authoritative totals without the step list.
    let plan = artifact.get("plan").filter(|_| kind == "plan");
    let items = plan.map(plan_items).unwrap_or_default();
    let (total, completed) = if let Some(plan) = plan {
        plan_counts(plan, &items).unwrap_or_default()
    } else if kind == "workflow_run" {
        (
            number(artifact, "total_steps"),
            number(artifact, "completed_steps"),
        )
    } else {
        (0, 0)
    };
    let progress = if !matches!(kind.as_str(), "plan" | "workflow_run") {
        String::new()
    } else if total > 0 {
        // i18n: plan or workflow card: steps finished of all; {0} finished, {1} in all
        tr!("{0} / {1} completed", completed.max(0), total)
    } else if outcome == "active" {
        // i18n: plan or workflow card: work under way
        tr!("In progress")
    } else {
        String::new()
    };
    let named = if kind == "file" {
        text(artifact, "file_name")
    } else {
        String::new()
    };
    let title = [named, text(artifact, "title"), text(artifact, "file_name")]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or_else(|| {
            // i18n: artifact card title when it has none (noun: something an agent published)
            tr!("Artifact")
        });
    let mut item = ArtifactCardVm {
        id: text(artifact, "artifact_id"),
        label: card_label(&kind),
        kind: kind.clone(),
        outcome,
        failed,
        badge: badge(&status),
        badge_failed: status == "failed",
        title,
        summary: text(artifact, "summary"),
        progress,
        form: kind == "html_form",
        ..ArtifactCardVm::default()
    };
    match kind.as_str() {
        "countdown" => {
            fill_countdown_fields(&mut item, artifact, &status);
            item.note = text(artifact, "content").trim().to_owned();
        }
        "browser_handoff" => {
            // The Host gives the reason as the summary too.
            item.context = text(artifact, "reason");
            item.summary = String::new();
            match status.as_str() {
                "active" => {
                    item.handoff_active = true;
                    item.handoff_until = (number(artifact, "expires_at_ms") / 1000 - epoch())
                        .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
                    // i18n: live browser card, button: see and use the browser the agent has open (imperative)
                    item.action = tr!("Open live browser");
                }
                // i18n: live browser card, status badge: the user finished in the browser
                "completed" => item.badge = tr!("badge" => "Done"),
                _ => {}
            }
        }
        "decision" | "question" => fill_decision_fields(&mut item, artifact),
        "plan" => fill_plan_fields(&mut item, artifact, &items, total, completed),
        "directory" => {
            let relative = text(artifact, "relative_path");
            item.repo = relative.clone();
            if relative_ok(&relative)
                && matches!(text(artifact, "root").as_str(), "workspace" | "home")
            {
                // i18n: folder card, button: open the folder in the file manager (imperative)
                item.action = tr!("Open folder");
            } else if clarp_core::chat_key::names_shared(&text(artifact, "session")) {
                // i18n: folder card, note: the folder is on the computer of whoever shared it
                item.file_info = tr!("On another computer");
            } else {
                // i18n: folder card, note: the folder is not on this computer
                item.file_info = tr!("Folder unavailable");
            }
        }
        "workflow_run" => {
            let (total, done) = (
                number(artifact, "total_steps"),
                number(artifact, "completed_steps"),
            );
            item.label = card_label("workflow_run");
            item.current = text(artifact, "current_step");
            item.repo = [
                text(artifact, "workflow_name"),
                if text(artifact, "run_id").is_empty() {
                    String::new()
                } else {
                    // i18n: workflow run card: which run of the workflow; {} is its number
                    tr!("run {}", text(artifact, "run_id"))
                },
            ]
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join(clarp_core::text::list_comma());
            if total > 0 {
                item.progress_value = done.clamp(0, total) as f32 / total as f32;
                item.progress_count = format!("{done}/{total}");
            } else if status == "active" {
                item.progress_value = -2.0;
            } else {
                item.progress_value = -1.0;
            }
            if text(artifact, "run_url").starts_with("https://github.com/") {
                // i18n: workflow run card, button (imperative; GitHub stays)
                item.action = tr!("Open in GitHub");
            }
        }
        "release" => {
            item.revision = [text(artifact, "version"), text(artifact, "commit")]
                .into_iter()
                .find(|r| !r.trim().is_empty())
                .unwrap_or_default();
            item.release_state = match status.as_str() {
                "ready" | "completed" => "ready",
                "failed" => "failed",
                "active" => "active",
                _ => "other",
            }
            .to_owned();
            // i18n: release card, button (imperative)
            item.action = tr!("Open release");
        }
        "file" => {
            let name = text(artifact, "file_name");
            let mime = text(artifact, "mime_type");
            let ext = std::path::Path::new(&name)
                .extension()
                .map(|e| e.to_string_lossy().to_uppercase())
                .unwrap_or_default();
            let sub = mime.rsplit('/').next().unwrap_or_default().to_uppercase();
            // i18n: file card, the file's kind when neither its name nor its type says one (noun)
            let kind = if !ext.is_empty() && ext.len() <= 5 {
                ext
            } else if !sub.is_empty() {
                sub
            } else {
                // i18n: Artifact cards, fallback label for an attached file
                tr!("File")
            };
            let size = number(artifact, "size_bytes");
            let tag = clarp_core::i18n::current();
            let size = if size >= 1 << 20 {
                // i18n: file card, the file's size in megabytes; {} is the number ("1.5")
                tr!(
                    "{} MB",
                    clarp_core::i18n::format::decimal(tag, size as f64 / f64::from(1 << 20), 1)
                )
            } else if size > 0 {
                // i18n: file card, the file's size in kilobytes; {} is the number ("12.5")
                tr!(
                    "{} KB",
                    clarp_core::i18n::format::decimal(tag, size as f64 / 1024.0, 1)
                )
            } else {
                String::new()
            };
            let info = [kind, size]
                .into_iter()
                .filter(|p| !p.is_empty())
                .collect::<Vec<_>>()
                .join(clarp_core::text::list_comma());
            if crate::artifact_panel::artifact_file_url(artifact).and_then(host_path).is_some() {
                item.file_info = info;
                // i18n: file card, button (imperative)
                item.action = tr!("Open file");
            } else {
                // i18n: file card, note: the file is not on this computer; {} is its kind and size ("PDF, 1.5 MB")
                item.file_info = tr!("File unavailable: {}", info);
            }
        }
        "video" => {
            let length = number(artifact, "duration_ms") / 1000;
            if length > 0 {
                item.media_length = format!("{}:{:02}", length / 60, length % 60);
            }
            if host_path(&text(artifact, "url")).is_some() {
                // i18n: video card, button (imperative)
                item.action = tr!("Play video");
            } else {
                // i18n: video card, note: the video is not on this computer
                item.media_text = tr!("Video unavailable");
            }
        }
        "audio" => {
            item.media_state = "idle".to_owned();
            item.media_started = -1;
            let length = number(artifact, "duration_ms") / 1000;
            if length > 0 {
                item.media_length = format!("{}:{:02}", length / 60, length % 60);
                item.media_seconds = length as i32;
            }
            if clarp_engine::publications::playable_card(artifact) {
                // i18n: audio card, button (imperative verb)
                item.action = tr!("verb" => "Play");
            } else {
                // i18n: audio card, note: the audio is not on this computer
                item.media_text = tr!("Audio unavailable");
            }
        }
        "native_ui" => fill_native_preview(&mut item, artifact),
        "data" => fill_data_fields(&mut item, artifact),
        "code_change" => {
            let repository = text(artifact, "repository");
            let branch = text(artifact, "branch");
            // i18n: code change card, in place of a repository it does not name (noun)
            let repo = if repository.is_empty() {
                // i18n: Artifact cards, fallback label for a source repository
                tr!("Repository")
            } else {
                repository
            };
            item.repo = if branch.is_empty() {
                repo
            } else {
                format!("{repo}, {branch}")
            };
            if artifact.get("files_changed").is_some() {
                let files = number(artifact, "files_changed");
                // i18n: code change card: how many files changed; {n} is the count
                item.files = tr!("{n} file" | "{n} files" % files);
            }
            if artifact.get("additions").is_some() {
                item.additions = format!("+{}", number(artifact, "additions"));
            }
            if artifact.get("deletions").is_some() {
                item.deletions = format!("−{}", number(artifact, "deletions"));
            }
            if !body_text(artifact, "diff").is_empty()
                || text(artifact, "source_url").starts_with("https://")
            {
                // i18n: code change card, button: open the change (imperative)
                item.action = tr!("Open change");
            }
        }
        "document" | "research" if include_preview => {
            let content = body_text(artifact, "content");
            // A list can leave the text out, and says so.
            let has_text = !content.trim().is_empty() || artifact.get("content_omitted").is_some();
            if has_text {
                let html = clarp_core::text::looks_like_html_report(&content);
                let markdown = if html {
                    std::borrow::Cow::Owned(crate::updates::html_markdown(&content))
                } else {
                    content
                };
                item.preview = preview_prefix(&markdown, 600);
                item.action = if kind == "document" {
                    // i18n: document card, button (imperative)
                    tr!("Open document")
                } else {
                    // i18n: research card, button: open the research brief (imperative)
                    tr!("Open research")
                };
                item.browser = html;
            }
            let sources = https_sources(artifact).len();
            if sources > 0 {
                // i18n: research card: how many sources it cites; {n} is the count
                item.sources = tr!("{n} source" | "{n} sources" % sources);
            }
        }
        "render_spec" => {
            item.label = card_label("render_spec");
            if is_drawn_render_spec(artifact) {
                item.spec_state = "loading".to_owned();
            }
        }
        "html_form" | "html_report" => {
            let report = kind == "html_report" || is_report(artifact);
            item.label = card_label(if report { "report" } else { "html_form" });
            item.action = if report {
                // i18n: report card, button (imperative)
                tr!("Open report")
            } else {
                // i18n: form card, button (imperative)
                tr!("Open form")
            };
            item.form = false;
            item.browser = report && !opens_in_browser(artifact);
        }
        _ => {}
    }
    // Canvas can show the publication even without an inline body or a
    // playable source. Keep decision controls and invalid paths separate.
    if item.action.is_empty() && !item.id.is_empty()
        && !matches!(kind.as_str(), "decision" | "question" | "directory" | "countdown" | "browser_handoff")
    {
        // i18n: Open an artifact in the Canvas panel.
        item.action = tr!("Open canvas");
    }
    item
}

fn fill_decision_fields(item: &mut ArtifactCardVm, artifact: &Value) {
    let Some(decision) = artifact.get("decision").filter(|d| d.is_object()) else {
        return;
    };
    let status = text(decision, "status");
    item.question = text(decision, "question");
    item.context = text(decision, "context");
    // The card has one heading: the question, or the title without one.
    let heading = if item.question.trim().is_empty() {
        item.question.clear();
        &item.title
    } else {
        &item.question
    };
    if same_words(&item.context, heading) {
        item.context.clear();
    }
    // The Host also publishes the question as the artifact summary. The
    // card already wraps it in full, as it does the context.
    let repeated = |line: &str| {
        [heading, &item.context]
            .iter()
            .any(|body| same_words(body, line))
    };
    if repeated(&item.summary) {
        item.summary.clear();
    }
    let response = text(decision, "response_type");
    item.approval = response.is_empty() || response == "approval";
    let options: Vec<ArtifactOptionVm> = if item.approval {
        let label = |key: &str, fallback: &str| {
            Some(text(decision, key))
                .filter(|l| !l.is_empty())
                .unwrap_or_else(|| fallback.to_owned())
        };
        vec![
            ArtifactOptionVm {
                id: "yes".into(),
                // i18n: decision card, answer button that approves, when the agent names none
                label: label("yes_label", &tr!("answer" => "Yes")),
                ..ArtifactOptionVm::default()
            },
            ArtifactOptionVm {
                id: "no".into(),
                // i18n: decision card, answer button that declines, when the agent names none
                label: label("no_label", &tr!("answer" => "No")),
                ..ArtifactOptionVm::default()
            },
        ]
    } else {
        let recommended = text(decision, "recommended_option_id");
        decision
            .get("options")
            .and_then(Value::as_array)
            .map(|options| {
                options
                    .iter()
                    .map(|o| {
                        let (id, label) = (text(o, "id"), text(o, "label"));
                        let recommended = !recommended.is_empty()
                            && id == recommended
                            && !label.to_lowercase().contains("recommended");
                        ArtifactOptionVm {
                            id,
                            label,
                            detail: text(o, "description"),
                            recommended,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    item.pending = status == "pending";
    item.chosen = -1;
    // A request for a typed value has no choices, so its card takes the text.
    // Beside choices, the user's own words go in the chat the card is in.
    item.allow_custom = response == "text_input";
    if response == "single_choice" {
        item.options = options.clone();
    }
    if item.pending {
        let mut meta = Vec::new();
        let reason = text(decision, "priority_reason");
        // The reason may repeat just the opening of a longer context.
        let repeats_opening = item.context.trim_start().strip_prefix(reason.trim())
            .is_some_and(|rest| rest.starts_with(char::is_whitespace));
        if !reason.trim().is_empty() && !repeated(&reason) && !repeats_opening {
            meta.push(reason);
        }
        match text(decision, "response_effort").as_str() {
            "quick" | "" => {}
            // i18n: decision card, how long answering takes
            "short" => meta.push(tr!("About a minute")),
            // i18n: decision card, how long answering takes: more than a quick look
            _ => meta.push(tr!("Needs a closer look")),
        }
        let deadline = chrono::DateTime::parse_from_rfc3339(&text(decision, "deadline_at"));
        if let Ok(deadline) = deadline {
            let local = deadline.with_timezone(&chrono::Local);
            let tag = clarp_core::i18n::current();
            let (day, at) = (
                clarp_core::i18n::format::day_month(tag, local.date_naive()),
                clarp_core::i18n::format::time(
                    tag,
                    local.time(),
                    clarp_core::i18n::format::Clock::H24,
                ),
            );
            // i18n: decision card, when the answer is due ("Due Nov 26 at 14:05"); {0} is the day, {1} the time
            meta.insert(0, tr!("Due {0} at {1}", day, at));
        } else if text(decision, "urgency") == "time_sensitive" {
            // i18n: decision card: the answer is urgent
            meta.push(tr!("Time sensitive"));
        }
        if !item.approval && !item.allow_custom && response != "single_choice" {
            // i18n: decision card: this app is too old for the kind of question asked
            meta.push(tr!("Update Pod to answer this kind of question"));
        }
        item.meta = meta.join(clarp_core::text::list_comma());
        if item.approval {
            item.options = options;
        }
        return;
    }
    let (resolved, ok) = match status.as_str() {
        "answered" => (settle_answer(item, &decision["answer"]), true),
        // i18n: chat, chip on a resolved decision card: the user approved it (past participle)
        "accepted" => (tr!("preview.decision.approved" => "Approved"), true),
        // i18n: chat, chip on a resolved decision card: the user declined it (past participle)
        "rejected" => (tr!("preview.decision.declined" => "Declined"), false),
        "cancelled" => match text(decision, "resolved_choice").as_str() {
            // i18n: decision card: the agent took the question back
            "withdrawn" => (tr!("Withdrawn by agent"), false),
            // i18n: decision card: the user's chat message answered it instead
            "superseded" => (tr!("Closed by your reply"), false),
            // i18n: chat, chip on a decision card the user discarded (past participle)
            _ => (tr!("preview.decision.discarded" => "Discarded"), false),
        },
        // i18n: chat, chip on a decision card that ran out of time (past participle)
        "expired" => (tr!("preview.decision.expired" => "Expired"), false),
        _ => (String::new(), false),
    };
    item.resolved = resolved;
    item.resolved_ok = ok;
    if decision.get("delivery_pending").and_then(Value::as_bool) == Some(true) {
        // i18n: decision card: the answer is kept and will reach the agent when it runs
        item.delivery = tr!("Saved. Waiting to deliver to the agent.");
    }
}

/// Marks the option that was picked, which says it all. Words no option on
/// the card stands for are written out. Returns the state only when there is
/// neither to show.
fn settle_answer(item: &mut ArtifactCardVm, answer: &Value) -> String {
    let id = text(answer, "option_id");
    let words = [text(answer, "text"), text(answer, "label")]
        .into_iter()
        .find(|t| !t.trim().is_empty())
        .unwrap_or_default();
    if let Some(index) = item.options.iter().position(|o| {
        if id.is_empty() {
            o.label.trim() == words.trim()
        } else {
            o.id == id
        }
    }) {
        item.chosen = index as i32;
    } else if words.is_empty() {
        // i18n: chat, chip on an answered question card when the answer has no words of its own (past participle)
        return tr!("Answered");
    } else {
        item.answer = words;
    }
    String::new()
}

/// A read-only sample of the first visible content. Hidden tabs, folded
/// groups and action payloads stay out of the transcript.
fn fill_native_preview(item: &mut ArtifactCardVm, row: &Value) {
    use clarp_core::dashboards::{NativeDashboardBlock as Block, native_artifact};
    use crate::dashboards::{DashMetricTileVm, format_number};

    fn sample(item: &mut ArtifactCardVm, blocks: &[Block]) -> bool {
        for block in blocks {
            match block {
                Block::Group { kind, group, expanded, items, .. } => {
                    if kind == "collapsible" && !expanded { continue; }
                    if sample(item, &group.blocks) { return true; }
                    for child in items {
                        if sample(item, &child.blocks) { return true; }
                        if kind == "tabs" { break; }
                    }
                    continue;
                }
                Block::Grid { blocks, .. } => {
                    if sample(item, blocks) { return true; }
                    continue;
                }
                Block::Disclosure { expanded, blocks, .. } => {
                    if *expanded && sample(item, blocks) { return true; }
                    continue;
                }
                Block::Hero { title, subtitle, .. } => {
                    item.preview = if subtitle.is_empty() {
                        title.chars().take(240).collect()
                    } else {
                        format!("{title}: {subtitle}").chars().take(240).collect()
                    };
                }
                Block::Code { code, .. } => {
                    item.preview = code.chars().take(240).collect();
                }
                Block::Kv { items, .. } => {
                    item.preview = items.iter().take(3).map(|r|
                        format!("{}  {}", r.title, r.value)).collect::<Vec<_>>().join("\n");
                }
                Block::Metrics { items, .. } => {
                    item.native_metrics = items.iter().take(3).map(|m| DashMetricTileVm {
                        label: m.label.clone(), value: m.value.clone(), delta: m.delta.clone(),
                        tone: m.tone.as_str().to_owned(),
                    }).collect();
                }
                Block::Table { headers, rows, .. } => {
                    item.head = clipped_cells(headers, |more| format!("+{more}"));
                    if let Some(first) = rows.first() {
                        item.first_row = clipped_cells(first, |_| "…".into());
                    }
                    // i18n: Native artifact view. Summary of table size. {n} counts data rows.
                    item.rows_count = tr!("{n} row" | "{n} rows" % rows.len());
                }
                Block::List { items } | Block::Timeline { items } => {
                    item.preview = items.iter().take(3).map(|r|
                        format!("{}  {}", r.title, r.value)).collect::<Vec<_>>().join("
");
                }
                Block::Text { body, .. } | Block::Card { body, .. } => {
                    item.preview = body.chars().take(240).collect();
                }
                Block::Progress { items } => {
                    item.preview = items.iter().take(2).map(|p|
                        format!("{}  {:.0}%", p.label, p.ratio()*100.)).collect::<Vec<_>>().join(clarp_core::text::list_comma());
                }
                Block::Chart { title, items, .. } => {
                    if let Some(last) = items.last() {
                        item.preview = format!("{title}  {}  {}", last.label, format_number(last.value));
                    }
                }
                Block::Pills { items } => {
                    item.preview = items.iter().take(4).map(|p| p.label.as_str()).collect::<Vec<_>>().join(clarp_core::text::list_comma());
                }
                _ => continue,
            }
            return true;
        }
        false
    }

    // i18n: Native artifact view. Button to view the full layout.
    item.action = tr!("Open canvas");
    let Some(artifact) = native_artifact(row) else { return };
    if let Some(h) = &artifact.spec.header {
        item.badge = h.badge.clone();
        if !h.title.is_empty() && h.title != item.title { item.summary = h.title.clone(); }
    }
    for section in &artifact.spec.sections {
        if sample(item, &section.blocks) { break; }
    }
}

fn fill_data_fields(item: &mut ArtifactCardVm, artifact: &Value) {
    let Some((columns, rows)) = table_prefix(artifact, 1) else {
        // i18n: table card, note: the table could not be read
        item.data_note = tr!("Structured data unavailable");
        return;
    };
    item.head = clipped_cells(&columns, |more| format!("+{more}"));
    if let Some(first) = rows.first() {
        item.first_row = clipped_cells(first, |_| "…".into());
    }
    let total = artifact.get("rows").and_then(Value::as_array).map_or(0, Vec::len);
    // i18n: table card: how many rows the table has; {n} is the count
    item.rows_count = tr!("{n} row" | "{n} rows" % total);
    // i18n: table card, button (imperative)
    item.action = tr!("Open table");
}

fn plan_counts(plan: &Value, items: &[(usize, Value)]) -> Option<(i64, i64)> {
    let listed = items.len() as i64;
    let (total, done) = match (plan.get("total_count"), plan.get("completed_count")) {
        (Some(total), Some(done)) => (total.as_i64()?, done.as_i64()?),
        (total, None) => {
            // Count nested steps only if the list can account for the whole plan.
            if let Some(total) = total && total.as_i64()? != listed {
                return None;
            }
            let done = items.iter().filter(|(_, row)| row["status"] == "completed").count();
            (listed, done as i64)
        }
        (None, Some(_)) => return None,
    };
    (total > 0 && (0..=total).contains(&done)).then_some((total, done))
}

fn fill_plan_fields(
    item: &mut ArtifactCardVm,
    artifact: &Value,
    items: &[(usize, Value)],
    total: i64,
    done: i64,
) {
    if !artifact.get("plan").is_some_and(Value::is_object) {
        item.progress_value = -1.0;
        if clarp_core::artifact_summary::plan_marker(artifact).is_some() {
            // i18n: plan card, button (imperative)
            item.action = tr!("Open plan");
        } else {
            // i18n: plan card, note: the plan's steps could not be read
            item.current = tr!("Plan details unavailable");
        }
        return;
    }
    if total > 0 {
        item.progress_value = done as f32 / total as f32;
        item.progress_count = format!("{done}/{total}");
    } else {
        item.progress_value = -1.0;
    }
    item.current = items
        .iter()
        .find(|(_, i)| text(i, "status") == "in_progress")
        .map(|(_, i)| text(i, "title"))
        .unwrap_or_default();
    if item.current.is_empty()
        && let Some((_, blocked)) = items
            .iter()
            .find(|(_, i)| matches!(text(i, "status").as_str(), "blocked" | "failed"))
    {
        item.current = text(blocked, "title");
        item.current_blocked = true;
    }
    if item.current.is_empty() && item.outcome == "active" && done < total && items.len() < total as usize {
        // i18n: Plan card, current activity when a partial list omits the active step
        item.current = tr!("In progress");
    }
    // i18n: plan card, button (imperative)
    item.action = tr!("Open plan");
}

fn fill_countdown_fields(item: &mut ArtifactCardVm, artifact: &Value, status: &str) {
    if status == "cancelled" {
        // i18n: countdown card, note: the countdown was cancelled (past participle)
        item.countdown_note = tr!("countdown" => "Cancelled");
        item.countdown_cancelled = true;
        return;
    }
    let Ok(target) = chrono::DateTime::parse_from_rfc3339(&text(artifact, "target_at")) else {
        // i18n: countdown card, note: its target time cannot be read
        item.countdown_note = tr!("Countdown unavailable");
        return;
    };
    let zone = text(artifact, "time_zone");
    item.countdown_set = true;
    item.countdown_at =
        (target.timestamp() - epoch()).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    let tag = clarp_core::i18n::current();
    let (day, at) = (
        clarp_core::i18n::format::date(tag, target.date_naive()),
        clarp_core::i18n::format::time(tag, target.time(), clarp_core::i18n::format::Clock::H24),
    );
    // i18n: countdown card, the target as a date and time ("Nov 26, 2026 at 14:05"); {0} is the date, {1} the time
    let when = tr!("{0} at {1}", day, at);
    item.countdown_line = format!("{}, {}", when, if zone.is_empty() { "UTC" } else { &zone });
}


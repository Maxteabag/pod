//! Inline citation storage, Sources drawer, and auxiliary tool/diff/terminal tabs.
//! Pure citation extraction and `file://` URL parsing live in
//! [`clarp_presenter::artifact_panel`].

use serde_json::Value;
use slint::{ComponentHandle, ModelRc};

use crate::{
    App, AppWindow, ArtifactPanelBridge, CitationChip, PanelFileDiffItem, PanelSourceItem,
    PanelTerminalEntry,
};

use super::*;

/// Stores freshly extracted citations for a pane's assistant messages and
/// returns `true` when the citation map changed (so `BlockBridge.sources-rev` bumps).
pub fn update_pane_citations(pane_id: &str, entries: Vec<(String, Vec<Citation>)>) -> bool {
    MESSAGE_CITATIONS.with(|map| {
        let mut map = map.borrow_mut();
        let mut changed = false;
        let next_ids: std::collections::HashSet<&str> = entries.iter().map(|(id, _)| id.as_str()).collect();
        let before_len = map.len();
        map.retain(|(p, id), _| p != pane_id || next_ids.contains(id.as_str()));
        if map.len() != before_len {
            changed = true;
        }
        for (msg_id, list) in entries {
            let key = (pane_id.to_owned(), msg_id);
            if map.get(&key) != Some(&list) {
                map.insert(key, list);
                changed = true;
            }
        }
        changed
    })
}

pub fn message_sources_count(pane_id: &str, message_id: &str) -> i32 {
    MESSAGE_CITATIONS.with(|map| {
        map.borrow()
            .get(&(pane_id.to_owned(), message_id.to_owned()))
            .map_or(0, |v| v.len() as i32)
    })
}

pub fn message_sources_chips(pane_id: &str, message_id: &str) -> Vec<CitationChip> {
    MESSAGE_CITATIONS.with(|map| {
        map.borrow()
            .get(&(pane_id.to_owned(), message_id.to_owned()))
            .map(|list| {
                list.iter()
                    .take(3)
                    .map(|c| CitationChip {
                        label: c.label.clone().into(),
                        kind: c.kind.clone().into(),
                        target: c.target.clone().into(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    })
}

/// Opens the right-hand Sources drawer focused on a specific assistant message's citations.
pub fn open_message_sources(app: &App, window: &AppWindow, pane_id: &str, message_id: &str) {
    let list = MESSAGE_CITATIONS.with(|map| {
        map.borrow()
            .get(&(pane_id.to_owned(), message_id.to_owned()))
            .cloned()
            .unwrap_or_default()
    });
    // i18n: Sources panel, heading with the number of references for the selected item
    let title = clarp_core::tr!("Sources ({})", list.len());
    PINNED_SOURCES.with(|p| *p.borrow_mut() = Some((title.clone(), list.clone())));
    let bridge = window.global::<ArtifactPanelBridge>();
    bridge.set_aux_tab("sources".into());
    apply_sources_model(&bridge, &title, &list);
    sync_chat_artifacts(app, window);
    sync_aux_tabs(app, window);
    mark_panel_open(app, window);
    sync_webview(app, window);
    window.invoke_focus_artifact_panel();
}

/// Opens a cited source target: local `file://` targets open directly in Living
/// Canvas with line numbers; web URLs open in the system browser.
pub fn open_source_target(app: &App, window: &AppWindow, kind: &str, target: &str) {
    let cited = if kind == "file" || target.starts_with("file://") { parse_file_url(target) } else { None };
    if let Some((path, _)) = &cited {
        // The path is one on the agent's computer: a file here of the same
        // name is another file.
        let session = app.active_session();
        let from_a_person = app.active_teammate().is_some() || super::document_org(window).is_some();
        let engine = app.engine.borrow();
        if from_a_person || clarp_core::all_hosts::is_peer_session(&session) || !engine.shared_filesystem() {
            drop(engine);
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            // i18n: dashboards menu, a pinned dashboard that is not on the connected computer; {} is its name
            show_save_toast(window, &clarp_core::tr!("{} (not on this computer)", name));
            return;
        }
    }
    if let Some((path, range)) = cited
        && let Some(file) = read_cited_file(&path)
    {
        let (shown_text, mut subtitle) = clarp_presenter::artifact_panel::cited_lines(&path, &file.text, range);
        if file.misses(range) {
            // i18n: Artifact panel, under the name of a cited file that is too big to show whole; {} is its path
            subtitle = clarp_core::tr!("{} (only the start of the file is shown)", subtitle);
        }
        let lang = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("text")
            .to_owned();
        let title = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_owned();
        let block = MessageBlock {
            kind: "code".into(),
            language: lang.into(),
            text: shown_text.into(),
            ..MessageBlock::default()
        };
        show_block(app, window, block, TableRow::default(), ModelRc::default());
        let bridge = window.global::<ArtifactPanelBridge>();
        bridge.set_title(title.into());
        bridge.set_subtitle(subtitle.into());
        return;
    }
    crate::open_link(target);
}

fn apply_sources_model(bridge: &ArtifactPanelBridge<'_>, title: &str, list: &[Citation]) {
    let items: Vec<PanelSourceItem> = list
        .iter()
        .enumerate()
        .map(|(i, c)| PanelSourceItem {
            index: (i + 1) as i32,
            kind: c.kind.clone().into(),
            label: c.label.clone().into(),
            title: c.title.clone().into(),
            snippet: c.snippet.clone().into(),
            target: c.target.clone().into(),
        })
        .collect();
    let count = items.len() as i32;
    crate::model_sync::sync_model_rc(&bridge.get_source_items(), items, |m| {
        bridge.set_source_items(m)
    });
    if bridge.get_sources_count() != count {
        bridge.set_sources_count(count);
    }
    if bridge.get_sources_title() != title {
        bridge.set_sources_title(title.into());
    }
}

// =============================================================================
// Unified Tabbed Auxiliary Pane Sync (Diffs, Jobs, Terminal, Sources)
// =============================================================================

fn is_shell_tool(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "bash" | "shell" | "run_command" | "exec_command" | "terminal" | "execute_command"
    ) || lower.contains("shell")
        || lower.contains("command")
}

fn is_file_edit_tool(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "edit" | "write" | "edit_file" | "write_file" | "apply_patch" | "str_replace_editor" | "notebookedit"
    ) || lower.contains("edit_file")
        || lower.contains("write_file")
        || lower.contains("patch")
}

fn tool_input_string(tool: &Value, keys: &[&str]) -> String {
    let input = tool.get("input").or_else(|| tool.get("arguments")).unwrap_or(tool);
    for key in keys {
        if let Some(s) = input.get(*key).and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
            return s.trim().to_owned();
        }
    }
    String::new()
}

fn tool_output_string(tool: &Value) -> String {
    for key in ["output", "result", "stdout", "detail", "content"] {
        if let Some(s) = tool.get(key).and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
            let trimmed = s.trim();
            if trimmed.chars().count() > 1600 {
                let mut out: String = trimmed.chars().take(1597).collect();
                out.push_str("...");
                return out;
            }
            return trimmed.to_owned();
        }
    }
    String::new()
}

/// Refreshes the auxiliary Diffs, Jobs, Terminal, and Sources tabs for the
/// active session (called only while the side panel is open so closed panels
/// incur zero work).
pub fn sync_aux_tabs(app: &App, window: &AppWindow) {
    let bridge = window.global::<ArtifactPanelBridge>();
    // Changed files, jobs and a shell are an agent's. Beside a teammate's chat
    // their tabs are not there, and one that was open goes back to the canvas.
    let with_a_person = app.active_teammate().is_some();
    if bridge.get_terminal_offered() == with_a_person {
        bridge.set_terminal_offered(!with_a_person);
    }
    if with_a_person && matches!(bridge.get_aux_tab().as_str(), "diffs" | "jobs" | "terminal") {
        bridge.set_aux_tab("canvas".into());
        bridge.invoke_aux_tab_changed("canvas".into());
        return;
    }
    let session = app.active_session();
    let engine = app.engine.borrow();

    // 1. Diffs tab: code_change artifacts + file-edit tool calls in the active conversation.
    // Hidden tabs need live badge counts, but their models are only attached
    // on selection. Keep the same traversal and cutoffs in both cases.
    let show_diffs = bridge.get_aux_tab() == "diffs";
    let mut diffs_count = 0;
    let mut diffs: Vec<PanelFileDiffItem> = Vec::new();
    if !session.is_empty() {
        for art in session_artifacts(engine.update_artifacts(), &session) {
            if art.get("type").and_then(Value::as_str) != Some("code_change") {
                continue;
            }
            diffs_count += 1;
            if !show_diffs {
                continue;
            }
            let id = art.get("artifact_id").and_then(Value::as_str).unwrap_or_default().to_owned();
            let title = art
                .get("title")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                // i18n: Artifact panel, sources: a code change with no title of its own
                .map_or_else(|| clarp_core::tr!("Code change"), str::to_owned);
            let repo = art.get("repository").and_then(Value::as_str).unwrap_or_default().to_owned();
            let branch = art.get("branch").and_then(Value::as_str).unwrap_or_default();
            let path = if !branch.is_empty() && !repo.is_empty() {
                format!("{repo}, {branch}")
            } else {
                repo
            };
            let add_n = art.get("additions").and_then(Value::as_i64).unwrap_or(0);
            let del_n = art.get("deletions").and_then(Value::as_i64).unwrap_or(0);
            let files_n = art.get("files_changed").and_then(Value::as_i64).unwrap_or(0);
            let preview = art
                .get("diff")
                .and_then(Value::as_str)
                .map(|d| d.lines().take(10).collect::<Vec<_>>().join("\n"))
                .unwrap_or_default();
            diffs.push(PanelFileDiffItem {
                id: id.clone().into(),
                title: title.into(),
                path: path.into(),
                stats: if files_n > 0 { format!("{files_n} files") } else { String::new() }.into(),
                additions: if add_n > 0 { format!("+{add_n}") } else { String::new() }.into(),
                deletions: if del_n > 0 { format!("−{del_n}") } else { String::new() }.into(),
                preview: preview.into(),
                artifact_id: id.into(),
            });
        }

        // Also surface file-edit tool calls from the conversation.
        if let Some(conv) = engine.conversation(&session) {
            for msg in conv.rows().iter().rev() {
                for (ti, tool) in msg.tools.iter().enumerate() {
                    let name = tool
                        .get("name")
                        .or_else(|| tool.get("tool"))
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if !is_file_edit_tool(name) {
                        continue;
                    }
                    diffs_count += 1;
                    if show_diffs {
                        let path = tool_input_string(tool, &["Path", "file_path", "path", "target_file"]);
                        let title = path
                            .rsplit('/')
                            .find(|s| !s.is_empty())
                            .unwrap_or(name)
                            .to_owned();
                        let summary = tool
                            .get("summary")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        let preview = tool_output_string(tool)
                            .lines()
                            .take(8)
                            .collect::<Vec<_>>()
                            .join("\n");
                        diffs.push(PanelFileDiffItem {
                            id: format!("tool:{}:{ti}", msg.id).into(),
                            title: title.into(),
                            path: path.into(),
                            stats: summary.into(),
                            additions: SharedString::new(),
                            deletions: SharedString::new(),
                            preview: preview.into(),
                            artifact_id: SharedString::new(),
                        });
                    }
                    if diffs_count >= 40 {
                        break;
                    }
                }
                if diffs_count >= 40 {
                    break;
                }
            }
        }
    }
    if bridge.get_diffs_count() != diffs_count {
        bridge.set_diffs_count(diffs_count);
    }
    if show_diffs {
        crate::model_sync::sync_model_rc(&bridge.get_file_diffs(), diffs, |m| {
            bridge.set_file_diffs(m)
        });
    }

    // 2. Jobs tab: background jobs & subagents for this session. Without one
    // it holds everything that this computer runs.
    let (jobs, helpers, jobs_total) =
        if with_a_person { Default::default() } else { crate::processes_view::snapshot_for_session(&engine, &session) };
    let jobs_count = jobs_total as i32;
    if bridge.get_jobs_count() != jobs_count {
        bridge.set_jobs_count(jobs_count);
    }
    if bridge.get_aux_tab() == "jobs" {
        crate::model_sync::sync_model_rc(&bridge.get_aux_jobs(), jobs, |m| bridge.set_aux_jobs(m));
        crate::model_sync::sync_model_rc(&bridge.get_aux_helpers(), helpers, |m| {
            bridge.set_aux_helpers(m)
        });
    }

    // 3. Terminal tab: recent shell command executions & outputs.
    let show_terminal = bridge.get_aux_tab() == "terminal";
    let mut term_count = 0;
    let mut term: Vec<PanelTerminalEntry> = Vec::new();
    if !session.is_empty()
        && let Some(conv) = engine.conversation(&session)
    {
        for msg in conv.rows().iter().rev() {
            for (ti, tool) in msg.tools.iter().enumerate().rev() {
                let name = tool
                    .get("name")
                    .or_else(|| tool.get("tool"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if !is_shell_tool(name) {
                    continue;
                }
                term_count += 1;
                if show_terminal {
                    let cmd = tool_input_string(tool, &["CommandLine", "command", "cmd", "script"]);
                    let fallback = tool
                        .get("summary")
                        .and_then(Value::as_str)
                        .unwrap_or(name)
                        .to_owned();
                    let command = if cmd.is_empty() { fallback } else { cmd };
                    let status = tool
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("completed")
                        .to_owned();
                    let output = tool_output_string(tool);
                    let stamp = chrono::DateTime::parse_from_rfc3339(&msg.timestamp)
                        .map(|t| t.with_timezone(&chrono::Local).format("%H:%M").to_string())
                        .unwrap_or_default();
                    term.push(PanelTerminalEntry {
                        id: format!("{}:{ti}", msg.id).into(),
                        command: command.into(),
                        status: status.into(),
                        output: output.into(),
                        stamp: stamp.into(),
                    });
                }
                if term_count >= 30 {
                    break;
                }
            }
            if term_count >= 30 {
                break;
            }
        }
    }
    if bridge.get_terminal_count() != term_count {
        bridge.set_terminal_count(term_count);
    }
    if show_terminal {
        crate::model_sync::sync_model_rc(&bridge.get_terminal_entries(), term, |m| {
            bridge.set_terminal_entries(m)
        });
    }

    // 4. Sources tab: pinned message sources, or aggregated citations from the active chat.
    let pinned = PINNED_SOURCES.with(|p| p.borrow().clone());
    if let Some((title, list)) = pinned {
        apply_sources_model(&bridge, &title, &list);
    } else {
        let mut agg = Vec::new();
        let mut seen = std::collections::HashSet::new();
        if !session.is_empty()
            && let Some(conv) = engine.conversation(&session)
        {
            for msg in conv.rows().iter().rev().take(40) {
                if msg.role != "assistant" {
                    continue;
                }
                for cit in extract_citations(&msg.text) {
                    if seen.insert(cit.target.clone()) {
                        agg.push(cit);
                    }
                }
            }
        }
        // i18n: Sources panel, heading with the total number of references in this conversation
        let title = clarp_core::tr!("Conversation sources ({})", agg.len());
        apply_sources_model(&bridge, &title, &agg);
    }
}


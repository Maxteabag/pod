//! Organization shared agents, graduation/DLP turns, and shared artifacts callbacks.

use crate::control::bindings::*;
use clarp_core::tr;
use clarp_core::org_client::{self, OrgPublishArtifact, OrgTranscriptEntry, OrgTransferAgent};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::{
    AppWindow, MessageBlock, OrgAgentTurnItem, OrgArtifactItem, OrgBridge, OrgSharedAgentItem,
    model_sync,
};

use super::{
    STATE, current_client, format_ts_ms, set_busy, set_error, set_status, short_hash, split_csv,
};

pub(super) fn sync_agents_model(window: &AppWindow) {
    let names = super::groups::directory(window);
    let (rows, selected) = STATE.with(|s| {
        let st = s.borrow();
        let sel = st
            .agents
            .iter()
            .find(|a| a.agent_id == st.selected_agent_id)
            .cloned();
        let rows: Vec<OrgSharedAgentItem> = st
            .agents
            .iter()
            .map(|a| OrgSharedAgentItem {
                agent_id: a.agent_id.clone().into(),
                name: a.name.clone().into(),
                group_slug: names.group(&a.group_slug).into(),
                mode: a.mode.clone().into(),
                summary: a.summary.clone().into(),
                skills_label: a.skills.join(", ").into(),
                redactions_label: if a.redactions_count == 0 {
                    SharedString::new()
                } else {
                    // i18n: Shared agents, count of items removed during handoff on a catalog row
                    tr!("Redactions: {}", a.redactions_count).into()
                },
                selected: a.agent_id == st.selected_agent_id,
            })
            .collect();
        (rows, sel)
    });
    let bridge = window.global::<OrgBridge>();
    super::picks::sync_skills(window);
    model_sync::sync_model_rc(&bridge.get_shared_agents(), rows, |m| {
        bridge.set_shared_agents(m)
    });
    if let Some(ag) = selected {
        bridge.set_selected_agent_id(ag.agent_id.clone().into());
        bridge.set_selected_agent_name(ag.name.clone().into());
        bridge.set_selected_agent_summary(ag.summary.clone().into());
        let group = if ag.group_slug.trim().is_empty() {
            // i18n: Shared agents, no team assigned to this agent
            tr!("No group")
        } else {
            // i18n: Shared agents, group that can access this agent
            tr!("Group: {}", names.group(&ag.group_slug))
        };
        let mode = match ag.mode.as_str() {
            // i18n: Shared agents, previously shared without message history
            "clean_handoff" => tr!("Without history"),
            // i18n: Shared agents, previously shared with message history
            "scrubbed_history" => tr!("With history"),
            other => other.to_owned(),
        };
        // i18n: Shared agents, count of redactions in the selected agent
        let redactions = tr!("Redactions: {}", ag.redactions_count);
        let details = [group, mode, redactions].into_iter()
            .filter(|s| !s.is_empty()).collect::<Vec<_>>().join(clarp_core::text::list_comma());
        bridge.set_selected_agent_meta(details.into());
    } else {
        bridge.set_selected_agent_id(SharedString::new());
        bridge.set_selected_agent_name(SharedString::new());
        bridge.set_selected_agent_summary(SharedString::new());
        bridge.set_selected_agent_meta(SharedString::new());
    }
}

pub(super) fn sync_agent_turns_model(window: &AppWindow) {
    let rows: Vec<OrgAgentTurnItem> = STATE.with(|s| {
        s.borrow()
            .agent_turns
            .iter()
            .map(|t| OrgAgentTurnItem {
                turn_id: t.turn_id.clone().into(),
                attributed_prompt: t.attributed_prompt.clone().into(),
                time_label: format_ts_ms(t.ts_ms).into(),
            })
            .collect()
    });
    let bridge = window.global::<OrgBridge>();
    model_sync::sync_model_rc(&bridge.get_agent_turns(), rows, |m| {
        bridge.set_agent_turns(m)
    });
}

fn artifact_scope_label(scope: &str) -> String {
    match scope {
        // i18n: Shared artifacts, visibility limited to the owner
        "private" => tr!("Private"),
        // i18n: Shared artifacts, organization-wide visibility
        "org" => tr!("Organization"),
        other => match other.strip_prefix("group:") {
            // i18n: Shared artifacts, audience of a group publication
            Some(group) if !group.is_empty() => tr!("Group: {}", group),
            _ => other.to_owned(),
        },
    }
}

pub(super) fn sync_artifacts_model(window: &AppWindow) {
    let selected_id = STATE.with(|s| {
        s.borrow()
            .selected_artifact
            .as_ref()
            .map(|d| d.summary.artifact_id.clone())
            .unwrap_or_default()
    });
    let rows: Vec<OrgArtifactItem> = STATE.with(|s| {
        s.borrow()
            .artifacts
            .iter()
            .map(|a| OrgArtifactItem {
                artifact_id: a.artifact_id.clone().into(),
                title: a.title.clone().into(),
                summary: a.summary.clone().into(),
                scope: artifact_scope_label(&a.scope).into(),
                content_type: a.content_type.clone().into(),
                sha_short: short_hash(&a.sha256).into(),
                selected: a.artifact_id == selected_id,
            })
            .collect()
    });
    let bridge = window.global::<OrgBridge>();
    model_sync::sync_model_rc(&bridge.get_artifacts(), rows, |m| bridge.set_artifacts(m));
}


pub(super) fn show_artifact_detail(window: &AppWindow, detail: org_client::OrgArtifactDetail) {
    let b = window.global::<OrgBridge>();
    b.set_selected_artifact_id(detail.summary.artifact_id.clone().into());
    b.set_selected_artifact_title(detail.summary.title.clone().into());
    let summary = &detail.summary;
    let mut parts = vec![artifact_scope_label(&summary.scope), summary.content_type.clone()];
    if !summary.sha256.trim().is_empty() {
        parts.push(format!("SHA-256: {}", short_hash(&summary.sha256)));
    }
    if summary.created_at > 0 {
        parts.push(format_ts_ms(summary.created_at));
    }
    parts.retain(|part| !part.trim().is_empty());
    b.set_selected_artifact_meta(parts.join(clarp_core::text::list_comma()).into());
    b.set_selected_artifact_content(detail.content.clone().into());
    STATE.with(|s| s.borrow_mut().selected_artifact = Some(detail));
    sync_artifacts_model(window);
}

pub(super) fn run_refresh_agents(window: &AppWindow) {
    let Some((runtime, client, cfg)) = current_client(window) else {
        return;
    };
    if !cfg.has_session() {
        // i18n: Shared agents, instruction before refreshing the catalog
        set_error(window, tr!("Sign in on the Overview tab first."));
        return;
    }
    super::groups::load(window);
    let filter = window.global::<OrgBridge>().get_agents_group_filter().to_string();
    set_busy(window, true);
    runtime.spawn(async move {
        let slug = filter.trim();
        let res = client.list_agents((!slug.is_empty()).then_some(slug)).await;
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = crate::window() else { return };
            match res {
                Ok(agents) => {
                    STATE.with(|s| {
                        let mut st = s.borrow_mut();
                        st.agents = agents;
                        if st.selected_agent_id.is_empty()
                            && let Some(first) = st.agents.first()
                        {
                            st.selected_agent_id = first.agent_id.clone();
                        }
                    });
                    sync_agents_model(&window);
                    set_busy(&window, false);
                }
                Err(err) => set_error(&window, err),
            }
        });
    });
}

pub(super) fn artifact_filter_scope(bridge: &OrgBridge<'_>) -> String {
    let group = bridge.get_artifacts_group_scope();
    if !group.trim().is_empty() {
        return group.trim().to_owned();
    }
    // A cleared group must not revive the previously submitted group filter.
    match bridge.get_artifacts_scope().trim() {
        "" => "all".to_owned(),
        stale if stale.starts_with("group:") => "all".to_owned(),
        scope => scope.to_owned(),
    }
}

pub(super) fn run_refresh_artifacts(window: &AppWindow) {
    let Some((runtime, client, cfg)) = current_client(window) else {
        return;
    };
    if !cfg.has_session() {
        // i18n: Shared artifacts, sign in before requesting the list
        set_error(window, tr!("Sign in on the Overview tab first."));
        return;
    }
    super::groups::load(window);
    let bridge = window.global::<OrgBridge>();
    let q = bridge.get_artifacts_query().to_string();
    let scope = artifact_filter_scope(&bridge);
    set_busy(window, true);
    runtime.spawn(async move {
        let res = client
            .list_artifacts(
                (scope != "all").then_some(scope.as_str()),
                (!q.trim().is_empty()).then_some(q.trim()),
            )
            .await;
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = crate::window() else { return };
            match res {
                Ok(list) => {
                    STATE.with(|s| s.borrow_mut().artifacts = list);
                    sync_artifacts_model(&window);
                    set_busy(&window, false);
                }
                Err(err) => set_error(&window, err),
            }
        });
    });
}


pub(super) fn show_redactions(bridge: &OrgBridge<'_>, count: usize, fields: &[String]) {
    bridge.set_dlp_redacted(count > 0);
    bridge.set_dlp_report(org_client::format_dlp_redaction_summary(count, fields).into());
}

pub(super) fn wire(bridge: &OrgBridge<'_>) {
    // ---- Shared Agents callbacks
    bridge.bind_refresh_agents(|| {
        if let Some(window) = crate::window() {
            run_refresh_agents(&window);
        }
    });

    bridge.bind_select_agent(|agent_id| {
        let Some(window) = crate::window() else { return };
        STATE.with(|s| {
            let mut st = s.borrow_mut();
            st.selected_agent_id = agent_id.to_string();
            st.agent_turns.clear();
        });
        sync_agents_model(&window);
        sync_agent_turns_model(&window);
    });

    bridge.bind_send_agent_turn(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = current_client(&window) else {
            return;
        };
        let b = window.global::<OrgBridge>();
        let agent_id = STATE.with(|s| s.borrow().selected_agent_id.clone());
        let body = b.get_agent_turn_body().to_string();
        if agent_id.is_empty() || body.trim().is_empty() {
            return;
        }
        b.set_agent_turn_body(SharedString::new());
        set_busy(&window, true);
        runtime.spawn(async move {
            let res = client.send_agent_turn(&agent_id, &body).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                match res {
                    Ok(turn) => {
                        STATE.with(|s| s.borrow_mut().agent_turns.push(turn));
                        sync_agent_turns_model(&window);
                        // i18n: Shared agents, successful message submission
                        set_status(&window, tr!("Message sent to the shared agent."));
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    bridge.bind_graduate_agent(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = current_client(&window) else {
            return;
        };
        let b = window.global::<OrgBridge>();
        let name = b.get_grad_name().to_string();
        let group = b.get_grad_group().to_string();
        let mode = b.get_grad_mode().to_string();
        let summary = b.get_grad_summary().to_string();
        let skills = split_csv(&b.get_grad_skills());
        let transcript_raw = if mode == "scrubbed_history" {
            b.get_grad_transcript().to_string()
        } else {
            String::new()
        };
        if name.trim().is_empty() || group.trim().is_empty() {
            // i18n: Shared agents, required fields before sharing
            set_error(&window, tr!("Enter a name and choose a group."));
            return;
        }
        let transcript: Vec<OrgTranscriptEntry> = transcript_raw
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(|line| {
                if let Some((role, rest)) = line.split_once(':')
                    && matches!(role.trim(), "user" | "assistant" | "system")
                {
                    OrgTranscriptEntry {
                        role: role.trim().to_owned(),
                        text: rest.trim().to_owned(),
                    }
                } else {
                    OrgTranscriptEntry {
                        role: "user".to_owned(),
                        text: line.to_owned(),
                    }
                }
            })
            .collect();
        let req = OrgTransferAgent {
            name,
            group_slug: group,
            mode,
            summary,
            skills,
            artifacts: Vec::new(),
            transcript,
        };
        set_busy(&window, true);
        runtime.spawn(async move {
            let res = client.transfer_agent(&req).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                match res {
                    Ok(tr) => {
                        let b = window.global::<OrgBridge>();
                        show_redactions(&b, tr.redactions_count, &tr.redacted_fields);
                        b.set_share_form(false);
                        b.set_grad_name(SharedString::new());
                        b.set_grad_skills(SharedString::new());
                        b.set_grad_summary(SharedString::new());
                        b.set_grad_transcript(SharedString::new());
                        set_status(
                            &window,
                            // i18n: Shared agents, successful transfer with agent name and identifier
                            tr!("Shared agent {0} ({1}).", tr.name, tr.agent_id),
                        );
                        run_refresh_agents(&window);
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    // ---- Artifacts callbacks
    bridge.bind_refresh_artifacts(|| {
        if let Some(window) = crate::window() {
            run_refresh_artifacts(&window);
        }
    });

    bridge.bind_select_artifact(|id| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = current_client(&window) else {
            return;
        };
        let art_id = id.to_string();
        set_busy(&window, true);
        runtime.spawn(async move {
            let res = client.get_artifact(&art_id).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                match res {
                    Ok(detail) => {
                        show_artifact_detail(&window, detail);
                        set_busy(&window, false);
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    bridge.bind_publish_artifact(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = current_client(&window) else {
            return;
        };
        let b = window.global::<OrgBridge>();
        let req = OrgPublishArtifact {
            title: b.get_pub_art_title().to_string(),
            summary: b.get_pub_art_summary().to_string(),
            content_type: b.get_pub_art_type().to_string(),
            content: b.get_pub_art_content().to_string(),
            scope: match b.get_pub_art_scope().as_str() {
                "group" => format!("group:{}", b.get_pub_art_group().trim()),
                scope => scope.to_owned(),
            },
            source_room_id: None,
            source_agent: None,
        };
        if req.title.trim().is_empty() || req.content.trim().is_empty() || req.scope == "group:" {
            // i18n: Shared artifacts, missing publication fields
            set_error(&window, tr!("Enter a title, content and who can see it."));
            return;
        }
        set_busy(&window, true);
        runtime.spawn(async move {
            let res = client.publish_artifact(&req).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                match res {
                    Ok(created) => {
                        let b = window.global::<OrgBridge>();
                        b.set_pub_art_title(SharedString::new());
                        b.set_pub_art_summary(SharedString::new());
                        b.set_pub_art_content(SharedString::new());
                        b.set_show_publish_artifact(false);
                        set_status(
                            &window,
                            // i18n: Shared artifacts, publication confirmation with identifier
                            tr!("Published artifact {}.", created.artifact_id),
                        );
                        run_refresh_artifacts(&window);
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    bridge.bind_open_artifact_in_panel(|| {
        let (Some(app), Some(window)) = (crate::app(), crate::window()) else {
            return;
        };
        let detail = STATE.with(|s| s.borrow().selected_artifact.clone());
        let Some(detail) = detail else { return };
        let is_html = detail
            .summary
            .content_type
            .to_ascii_lowercase()
            .contains("html");
        let blocks: Vec<MessageBlock> = clarp_engine::blocks::blocks(&detail.content)
            .iter()
            .map(|b| crate::view::message_block(b, false))
            .collect();
        // This is a standalone organization document. Its ID can also
        // name a chat artifact, which must never supply a page or grants.
        crate::artifact_panel::show_report(
            &app,
            &window,
            "",
            &detail.summary.title,
            &detail.summary.summary,
            &detail.summary.scope,
            is_html,
            false,
            0,
            ModelRc::new(VecModel::from(blocks)),
            &detail.content,
        );
        if *app.overlay.borrow() != "report" {
            crate::commands::open_overlay(&app, &window, "report");
        }
    });

}

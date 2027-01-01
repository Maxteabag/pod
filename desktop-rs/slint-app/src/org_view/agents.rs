//! Organization shared agents: the list, what is said to one, and sharing one.

use crate::control::bindings::*;
use clarp_core::tr;
use clarp_core::org_client::{self, OrgTranscriptEntry, OrgTransferAgent};
use slint::{ComponentHandle, SharedString};

use crate::{AppWindow, OrgAgentTurnItem, OrgBridge, OrgSharedAgentItem, model_sync};

use super::{
    workspace, STATE, ask_sign_in, current_client, day_and_time, set_busy, set_error, set_status, split_csv,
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
                summary: a.summary.clone().into(),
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
            names.group(&ag.group_slug)
        };
        let mode = match ag.mode.as_str() {
            // i18n: Shared agents, previously shared without message history
            "clean_handoff" => tr!("Without history"),
            // i18n: Shared agents, previously shared with message history
            "scrubbed_history" => tr!("With history"),
            other => other.to_owned(),
        };
        let removed = if ag.redactions_count == 0 {
            String::new()
        } else {
            // i18n: Shared agents, how many pieces of private text were taken out before sharing
            tr!("{} item" | "{} items" % ag.redactions_count)
        };
        bridge.set_selected_agent_group(group.into());
        bridge.set_selected_agent_history(mode.into());
        bridge.set_selected_agent_skills(super::picks::skill_names(window, &ag.skills).into());
        bridge.set_selected_agent_removed(removed.into());
        bridge.set_selected_agent_left_in(ag.left_in);
    } else {
        bridge.set_selected_agent_id(SharedString::new());
        bridge.set_selected_agent_name(SharedString::new());
        bridge.set_selected_agent_summary(SharedString::new());
        bridge.set_selected_agent_group(SharedString::new());
        bridge.set_selected_agent_history(SharedString::new());
        bridge.set_selected_agent_skills(SharedString::new());
        bridge.set_selected_agent_removed(SharedString::new());
        bridge.set_selected_agent_left_in(false);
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
                time_label: day_and_time(t.ts_ms).into(),
            })
            .collect()
    });
    let bridge = window.global::<OrgBridge>();
    model_sync::sync_model_rc(&bridge.get_agent_turns(), rows, |m| {
        bridge.set_agent_turns(m)
    });
}

pub(super) fn run_refresh_agents(window: &AppWindow) {
    let Some((runtime, client, cfg)) = current_client() else {
        return;
    };
    if !cfg.has_session() {
        // i18n: Organization > Agents, shown with a Sign in button
        ask_sign_in(window, tr!("Sign in to see shared agents."));
        return;
    }
    super::groups::load(window);
    let filter = window.global::<OrgBridge>().get_agents_group_filter().to_string();
    set_busy(window, true);
    let workspace = workspace::mark();
    runtime.spawn(async move {
        let slug = filter.trim();
        let res = client.list_agents((!slug.is_empty()).then_some(slug)).await;
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = crate::window() else { return };
            if workspace != workspace::mark() { return; }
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

pub(super) fn show_redactions(bridge: &OrgBridge<'_>, count: usize, fields: &[String], left_in: bool) {
    bridge.set_dlp_redacted(count > 0 || left_in);
    let report = if left_in {
        // i18n: Shared agents, status after sharing one: the member has chosen that nothing is taken out, and something was found
        tr!("Nothing was removed, though something in it looks private, such as a key.")
    } else {
        org_client::format_dlp_redaction_summary(count, fields)
    };
    bridge.set_dlp_report(report.into());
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
        let Some((runtime, client, _)) = current_client() else {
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
        let workspace = workspace::mark();
        runtime.spawn(async move {
            let res = client.send_agent_turn(&agent_id, &body).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                if workspace != workspace::mark() { return; }
                match res {
                    Ok(turn) => {
                        // Another agent's conversation is not the place for it.
                        STATE.with_borrow_mut(|st| {
                            if st.selected_agent_id == agent_id {
                                st.agent_turns.push(turn);
                            }
                        });
                        sync_agent_turns_model(&window);
                        // i18n: Shared agents, successful message submission
                        set_status(&window, tr!("Message sent to the shared agent."));
                    }
                    Err(err) => {
                        let b = window.global::<OrgBridge>();
                        let same = STATE.with_borrow(|st| st.selected_agent_id == agent_id);
                        if let Some(text) = workspace::put_back(&b.get_agent_turn_body(), same, &body) {
                            b.set_agent_turn_body(text.into());
                        }
                        set_error(&window, err);
                    }
                }
            });
        });
    });

    bridge.bind_graduate_agent(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = current_client() else {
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
        let workspace = workspace::mark();
        runtime.spawn(async move {
            let res = client.transfer_agent(&req).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                if workspace != workspace::mark() { return; }
                match res {
                    Ok(tr) => {
                        let b = window.global::<OrgBridge>();
                        show_redactions(&b, tr.redactions_count, &tr.redacted_fields, tr.left_in);
                        b.set_share_form(false);
                        b.set_grad_name(SharedString::new());
                        b.set_grad_skills(SharedString::new());
                        b.set_grad_summary(SharedString::new());
                        b.set_grad_transcript(SharedString::new());
                        set_status(
                            &window,
                            // i18n: Shared agents, after sharing; {} is the agent's name
                            tr!("Shared {}.", tr.name),
                        );
                        run_refresh_agents(&window);
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });
}

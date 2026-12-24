//! Headless organization checks. See slint-app/tests/org_console.py for the
//! isolated servers and independent assertions on actual request bodies.
pub(crate) use super::console::{gallery_members, gallery_report, gallery_report_unavailable, gallery_spending};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::{AppWindow, OrgBridge, OrgCompliance, OrgConsole, OrgGovBridge, headless};
use i_slint_core::accessibility::AccessibleStringProperty;
use i_slint_core::item_tree::ItemRc;
use i_slint_core::window::WindowInner;
use slint::{ComponentHandle, Model};

pub(crate) fn gallery_activity(w: &AppWindow, entries: Vec<clarp_core::org_client::OrgAuditEntry>) {
    let org = w.global::<OrgBridge>();
    super::enterprise_gov::sync_governance_roles(w, &org.get_user_role(), &[]);
    super::governance::sync_activity(w, entries);
    org.set_active_tab("audit".into());
}

pub(crate) fn gallery_activity_result(w: &AppWindow, ok: bool, checked: i64) {
    let org = w.global::<OrgBridge>();
    let label = super::governance::activity_result(ok, checked);
    org.set_status_message(if ok { label.as_str() } else { "" }.into());
    org.set_error_message(if ok { "" } else { label.as_str() }.into());
}

/// Members of the sample directory, as a page would have read them.
pub(crate) fn gallery_people(w: &AppWindow, users: Vec<clarp_core::org_client::OrgUserProfile>) {
    super::governance::sync_directory(w, users);
}

/// Sample groups the signed-in owner may set rules for: slug and name.
pub(crate) fn gallery_groups(w: &AppWindow, groups: &[(&str, &str)]) {
    super::enterprise_gov::sync_governance_roles(w, &w.global::<OrgBridge>().get_user_role(), &[]);
    super::groups::set_directory(
        w,
        &clarp_net::org_console::GroupDirectory {
            slugs: groups.iter().map(|(slug, _)| (*slug).to_owned()).collect(),
            names: groups
                .iter()
                .map(|(slug, name)| ((*slug).to_owned(), (*name).to_owned()))
                .collect(),
            etag: None,
        },
    );
}

pub(crate) fn gallery_bundle(w: &AppWindow, bundle: &clarp_core::org_client::OrgSignedBundle) {
    super::apply_bundle_to_bridge(w, bundle);
}

pub(crate) fn gallery_redactions(w: &AppWindow, count: usize, fields: &[String]) {
    super::agents::show_redactions(&w.global::<OrgBridge>(), count, fields);
}

pub(crate) fn gallery_agents(
    w: &AppWindow,
    agents: Vec<clarp_core::org_client::OrgSharedAgent>,
    selected: &str,
    turns: Vec<clarp_core::org_client::OrgAgentTurnResult>,
) {
    super::STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.agents = agents;
        state.selected_agent_id = selected.to_owned();
        state.agent_turns = turns;
    });
    super::agents::sync_agents_model(w);
    super::agents::sync_agent_turns_model(w);
    w.global::<OrgBridge>().set_active_tab("agents".into());
}

pub(crate) fn gallery_artifact_filter(w: &AppWindow) -> String {
    super::agents::artifact_filter_scope(&w.global::<OrgBridge>())
}

pub(crate) fn gallery_publications(
    w: &AppWindow,
    rows: Vec<clarp_core::org_client::OrgArtifactSummary>,
    selected: Option<clarp_core::org_client::OrgArtifactDetail>,
) {
    super::STATE.with(|state| state.borrow_mut().artifacts = rows);
    let b = w.global::<OrgBridge>();
    if let Some(detail) = selected {
        super::agents::show_artifact_detail(w, detail);
    } else {
        super::STATE.with(|state| state.borrow_mut().selected_artifact = None);
        b.set_selected_artifact_id("".into());
        b.set_selected_artifact_title("".into());
        b.set_selected_artifact_meta("".into());
        b.set_selected_artifact_content("".into());
        super::agents::sync_artifacts_model(w);
    }
    b.set_active_tab("artifacts".into());
}

pub(crate) fn gallery_rooms(
    w: &AppWindow,
    rooms: Vec<clarp_core::org_client::OrgRoomSummary>,
    selected: &str,
    messages: Vec<clarp_core::org_client::OrgRoomMessage>,
) {
    super::STATE.with(|state| {
        let mut state = state.borrow_mut();
        assert!(state.room_stream.is_none());
        state.rooms = rooms;
        state.selected_room_id = selected.to_owned();
        state.room_messages = messages;
    });
    super::rooms::sync_rooms_model(w);
    super::rooms::sync_room_messages_model(w);
    w.global::<OrgBridge>().set_active_tab("rooms".into());
}

pub(crate) fn gallery_hosts(w: &AppWindow, hosts: &[clarp_core::org_client::OrgManagedHost]) {
    let org = w.global::<OrgBridge>();
    super::enterprise_gov::sync_governance_roles(w, &org.get_user_role(), &[]);
    super::enterprise_gov::replace_hosts(w, hosts.to_vec());
    org.set_active_tab("managed-hosts".into());
}

pub(crate) fn gallery_routing(w: &AppWindow) {
    let org = w.global::<OrgBridge>();
    super::enterprise_gov::sync_governance_roles(w, &org.get_user_role(), &[]);
    org.set_active_tab("routing".into());
}

pub(crate) fn gallery_servers(w: &AppWindow, servers: Vec<clarp_core::org_client::OrgMcpServer>) {
    let org = w.global::<OrgBridge>();
    super::enterprise_gov::sync_governance_roles(w, &org.get_user_role(), &[]);
    super::enterprise_gov::replace_servers(w, servers);
    org.set_active_tab("mcp".into());
}

pub(crate) fn gallery_skills(w: &AppWindow, skills: Vec<clarp_core::org_client::OrgSkill>) {
    super::enterprise_gov::gallery_skills(w, skills);
}

pub(crate) fn item(w: &AppWindow, id: &str) -> Option<ItemRc> {
    fn find(item: ItemRc, id: &str) -> Option<ItemRc> {
        if item
            .accessible_string_property(AccessibleStringProperty::Id)
            .is_some_and(|s| s.as_str() == id)
        {
            return Some(item);
        }
        let mut child = item.first_child();
        while let Some(current) = child {
            child = current.next_sibling();
            if let Some(found) = find(current, id) {
                return Some(found);
            }
        }
        None
    }
    find(
        ItemRc::new_root(WindowInner::from_pub(w.window()).component()),
        id,
    )
}

pub(crate) fn center(w: &AppWindow, id: &str) -> (f32, f32) {
    let item = item(w, id).unwrap_or_else(|| panic!("missing control {id}"));
    let rect = item.geometry();
    let p = item.map_to_window(rect.origin);
    let (width, height, _) = headless::size_from_env();
    let (right, bottom) = (p.x + rect.size.width, p.y + rect.size.height);
    assert!(
        p.x >= 0.
            && right <= width as f32 + 1.
            && p.y >= 0.
            && bottom <= height as f32 + 1.
            && rect.size.width > 1.
            && rect.size.height > 1.,
        "{id} outside {width}x{height}: ({},{})-({right},{bottom})",
        p.x,
        p.y
    );
    ((p.x + right) / 2., (p.y + bottom) / 2.)
}

// A warning can push a previously visible control below the fold. Scroll
// the actual editor, then let the next frame settle before measuring again.
fn scroll_to(w: &AppWindow, id: &str) -> bool {
    let Some(control) = item(w, id) else {
        return false;
    };
    let rect = control.geometry();
    let bottom = control.map_to_window(rect.origin).y + rect.size.height;
    let (width, height, _) = headless::size_from_env();
    let delta = height as f32 - 20. - bottom;
    if delta < 0. {
        headless::wheel(width as f32 * 0.65, height as f32 * 0.75, delta - 30.);
        return false;
    }
    true
}

pub(crate) fn click(w: &AppWindow, id: &str) {
    let (x, y) = center(w, id);
    headless::click(x, y);
}

/// Opens an Organization page from its list, or without a pointer where a
/// menu takes the list's place or the entry is scrolled out of view.
fn open_page(w: &AppWindow, page: &str) {
    let (_, height, _) = headless::size_from_env();
    let drawn = item(w, &format!("org-{page}")).is_some_and(|entry| {
        let rect = entry.geometry();
        entry.map_to_window(rect.origin).y + rect.size.height <= height as f32
    });
    if drawn {
        click(w, &format!("org-{page}"));
    } else {
        w.global::<OrgBridge>().invoke_select_tab(page.into());
    }
}

fn join(b: &OrgBridge<'_>, key: &str) {
    let base = std::env::var("CLARP_TEST_ORG").unwrap();
    assert!(base.starts_with("http://127.0.0.1:"));
    let mut url = url::Url::parse("clarp://org-join").unwrap();
    url.query_pairs_mut()
        .append_pair("code", key)
        .append_pair("url", &base);
    b.set_join_input(url.to_string().into());
    b.invoke_submit_join();
}

fn verify_warning(c: &OrgConsole<'_>, action: &str) {
    assert_eq!(c.get_confirm_label().as_str(), action);
    let question = c.get_question();
    for expected in [
        action,
        "Sky",
        "sky@example.test",
        "signs them out",
        "revokes their invitations and access",
        "suspends their personal managed computer",
    ] {
        assert!(
            question.contains(expected),
            "missing {expected} in {question}"
        );
    }
}

fn verify_busy(c: &OrgConsole<'_>) {
    assert!(c.get_loading() && !c.get_editable());
    c.invoke_offboard("sky".into());
    c.invoke_toggle_active("sky".into());
    assert!(c.get_question().is_empty());
    c.invoke_confirm(true);
    assert!(c.get_loading());
}

fn cleared(w: &AppWindow) {
    state_cleared(w);
    assert!(item(w, "org-compliance").is_none());
    assert!(item(w, "org-members").is_none() && item(w, "org-budgets").is_none());
}

fn state_cleared(w: &AppWindow) {
    let b = w.global::<OrgBridge>();
    let c = w.global::<OrgConsole>();
    assert!(!c.get_allowed() && b.get_active_tab() == "connect");
    assert!(
        c.get_access_notice().is_empty() && c.get_notice().is_empty() && c.get_error().is_empty()
    );
    assert!(b.get_created_invite_code().is_empty() && b.get_created_invite_url().is_empty());
    assert!(b.get_invite_email().is_empty() && c.get_query().is_empty());
    assert_eq!(
        c.get_people().row_count()
            + c.get_caps().row_count()
            + c.get_usage().row_count()
            + c.get_targets().row_count(),
        0
    );
    assert!(c.get_amount().is_empty() && c.get_total().is_empty() && c.get_question().is_empty());
    b.invoke_select_tab("members".into());
    b.invoke_select_tab("budgets".into());
    b.invoke_select_tab("compliance".into());
    let ui = w.global::<OrgCompliance>();
    assert_eq!(ui.get_frameworks().row_count(), 0);
    assert_eq!(ui.get_settings().row_count(), 0);
    assert!(ui.get_custom_counts().is_empty());
    assert_eq!(ui.get_attestations().row_count(), 0);
    assert!(ui.get_owner().is_empty() && ui.get_editing().is_empty());
    assert_eq!(b.get_active_tab(), "connect");
}

pub(crate) mod compliance;

const STAGES: [&str; 50] = [
    "signed out, both tabs hidden",
    "owner tabs and role options",
    "503 error and retry",
    "member details, statuses and invite fields",
    "create and duplicate submission",
    "copy destination-aware link and refresh",
    "search invites and cancel revocation",
    "confirm revocation",
    "revoked code removed, review role change",
    "role updated, disable",
    "disabled, re-enable",
    "enabled, offboard available",
    "offboard warning, cancel and review again",
    "confirm offboarding only once",
    "reloaded disabled member and revoked invitation, open budgets",
    "four services and totals, edit user cap",
    "saved user cap, choose group",
    "review hard zero cap",
    "confirm group cap",
    "exceeded group cap, refresh",
    "zero persists",
    "service breakdown",
    "start delayed directory load",
    "sign out while response pending",
    "signed-out frame contains neither tab",
    "admin tabs without owner role",
    "admin cannot manage owner or grant ownership",
    "old response ignored",
    "role loss clears both tabs",
    "group admin cannot open console",
    "load model routing before visiting the dashboard",
    "open a fix from the routing warning",
    "cancel inline remediation and open policies",
    "check policy warning and open MCP server settings",
    "check server-specific warning and open organization settings",
    "toggle a framework and save",
    "inspect violations and cancel remediation",
    "confirm remediation exactly once",
    "validate and submit an attestation",
    "check refreshed attestation",
    "remediate transcription without changing the group draft",
    "require approval without losing MCP editor changes",
    "block colliding server registration and review deletion",
    "reopen the same organization and load policy",
    "preserve the stored speech requirement on save",
    "block a fix while an earlier editor write is pending",
    "save group routing and switch scopes",
    "read organization routing before the group save completes",
    "ignore the old group response and load managed hosts",
    "request a direct registry refresh after revocation",
];

struct Check {
    out: String,
    control: PathBuf,
    stage: u32,
    since: Instant,
    signed_out_frame: u64,
}

impl Check {
    fn mark(&self, name: &str) {
        std::fs::write(self.control.join(name), []).unwrap();
    }
    fn shot(&self, name: &str) {
        headless::save_frame(&format!("{}/{name}.png", self.out)).unwrap();
    }
    fn verify_revocation(&self, w: &AppWindow, normal: &str) {
        let expected = if self.control.join("pending").exists()
            || self.control.join("reload-failure").exists()
        {
            "Access revoked. The computer is still shutting down."
        } else {
            normal
        };
        let c = w.global::<OrgConsole>();
        assert_eq!(c.get_access_notice(), expected);
        assert!(c.get_notice().is_empty());
        center(w, "org-access-notice");
        let label = item(w, "org-access-notice")
            .unwrap()
            .accessible_string_property(AccessibleStringProperty::Label)
            .unwrap();
        assert_eq!(label, expected);
    }
    fn tick(&mut self) {
        let w = crate::window().unwrap();
        let b = w.global::<OrgBridge>();
        let c = w.global::<OrgConsole>();
        assert!(
            self.since.elapsed() < Duration::from_secs(25),
            "stage {} timed out: {} {}",
            self.stage,
            b.get_error_message(),
            c.get_error()
        );
        if self.stage == 17
            && self.control.join("conflict-reload").exists()
            && !self.control.join("reselected").exists()
        {
            assert!(c.get_loading());
            super::refresh_active(&w);
            b.invoke_select_tab("budgets".into());
            assert!(c.get_notice().contains("Budget not saved"));
            self.mark("reselected");
            return;
        }
        if self.stage == 14
            && self.control.join("reloading").exists()
            && !self.control.join("checked-reload").exists()
        {
            self.verify_revocation(&w, "Member offboarded");
            assert_eq!(c.get_people().row_count(), 0);
            verify_busy(&c);
            self.mark("checked-reload");
            return;
        }
        if self.stage == 31
            && self.control.join("waiting-routing").exists()
            && !self.control.join("second-routing").exists()
        {
            assert!(b.get_busy());
            self.mark("second-routing");
            b.invoke_select_tab("routing".into());
            return;
        }
        if self.stage == 45
            && !c.get_loading()
            && self.control.join("policy-saving").exists()
            && !self.control.join("release-policy").exists()
        {
            let ui = w.global::<OrgCompliance>();
            assert!(ui.get_editor_saving() && !ui.get_editable());
            ui.invoke_fix("budgets.user.sky.enforcement".into());
            assert!(c.get_question().is_empty());
            self.mark("release-policy");
            return;
        }
        if c.get_loading() && self.stage != 23 || b.get_busy() {
            return;
        }
        let legacy = self.control.join("legacy").exists();
        let degraded = self.control.join("competing-outage").exists();
        let competing = degraded || self.control.join("competing").exists();
        let group = if legacy {
            "Group: design"
        } else {
            "Group: upcoming"
        };
        let sky = || c.get_people().iter().find(|p| p.id == "sky").unwrap();
        match self.stage {
            0 => {
                assert!(crate::commands::run(
                    &crate::app().unwrap(),
                    &w,
                    "organization"
                ));
                cleared(&w);
                join(&b, "owner");
            }
            1 => {
                assert_eq!(b.get_user_role(), "org_owner");
                assert_eq!(c.get_invite_roles().row_count(), 4);
                assert_eq!(c.get_roles().row_count(), 5);
                center(&w, "org-budgets");
                open_page(&w, "members");
            }
            2 => {
                assert_eq!(b.get_active_tab(), "members");
                assert!(!c.get_error().is_empty());
                self.shot("retry");
                click(&w, "org-retry");
            }
            3 => {
                if item(&w, "org-warning:members.offboarding_sla_ms").is_none() {
                    return;
                }
                assert!(c.get_error().is_empty());
                assert_eq!(c.get_people().row_count(), 8);
                assert!(sky().detail.contains("Blue") && sky().detail.contains("design"));
                assert!(
                    !c.get_people()
                        .iter()
                        .find(|p| p.id == "guest")
                        .unwrap()
                        .active
                );
                assert!(
                    !c.get_people()
                        .iter()
                        .find(|p| p.id == "owner")
                        .unwrap()
                        .manageable
                );
                for status in ["Accepted", "Expired", "Revoked"] {
                    assert!(
                        c.get_people()
                            .iter()
                            .any(|p| p.invitation && p.status.as_str() == status && !p.revocable)
                    );
                }
                self.shot("members");
                c.set_invite_open(true);
                headless::full_frame();
                center(&w, "invite-role");
                click(&w, "invite-name");
                headless::type_text("New");
                click(&w, "invite-email");
                headless::type_text("new@example.test");
                assert_eq!(b.get_invite_name(), "New");
                assert_eq!(b.get_invite_email(), "new@example.test");
                b.set_invite_groups("design, research".into());
                c.set_invite_index(4);
                b.invoke_submit_create_invite();
                assert!(!c.get_loading());
                c.set_invite_index(1);
                super::refresh_active(&w);
            }
            4 => {
                if let Ok(email) = std::fs::read_to_string(self.control.join("device-email")) {
                    b.set_invite_email(email.into());
                }
                click(&w, "invite-create");
                assert!(c.get_loading());
                b.invoke_submit_create_invite();
            }
            5 => {
                assert_eq!(b.get_created_invite_code(), "once+&");
                let url = b.get_created_invite_url();
                assert!(url.starts_with("pod://org-join?org_id=team&code=once%2B%26&url="));
                assert_eq!(url.matches("url=").count(), 1);
                assert_eq!(
                    clarp_core::org_client::parse_org_join_link(&url).server_url,
                    std::env::var("CLARP_TEST_ORG").ok()
                );
                self.shot("receipt");
                click(&w, "invite-copy");
                assert_eq!(
                    crate::platform::clipboard::text().as_deref(),
                    Some(url.as_str())
                );
                if self.control.join("device-email").exists() {
                    // The invite was issued, but its automatic GET failed.
                    assert!(!c.get_error().is_empty() && sky().active);
                    assert!(c.get_people().iter().all(|row| row.id != "fresh"));
                    if self.control.join("stale-disable").exists() {
                        c.invoke_toggle_active("sky".into());
                        verify_warning(&c, "Disable");
                    } else {
                        c.invoke_offboard("sky".into());
                        verify_warning(&c, "Offboard");
                    }
                    c.invoke_confirm(true);
                    verify_busy(&c);
                } else {
                    super::refresh_active(&w);
                }
            }
            6 if self.control.join("device-email").exists() => {
                assert_eq!(c.get_error(), "Could not refresh members and invitations.");
                assert_eq!(
                    c.get_access_notice(),
                    "Access revoked. The computer is still shutting down."
                );
                assert_eq!(c.get_people().row_count(), 0);
                let keep = self.control.join("stale-other").exists();
                let url = crate::platform::clipboard::text().unwrap();
                assert!(url.starts_with("pod://org-join?"));
                let code = if keep { "once+&" } else { "" };
                let link = if keep { url.as_str() } else { "" };
                assert_eq!(b.get_created_invite_code(), code);
                assert_eq!(b.get_created_invite_url(), link);
                assert_eq!(item(&w, "invite-copy").is_some(), keep);
                crate::platform::clipboard::copy("unchanged").unwrap();
                c.invoke_copy_link(false);
                assert_eq!(
                    crate::platform::clipboard::text().as_deref(),
                    Some(if keep { code } else { "unchanged" })
                );
                c.invoke_copy_link(true);
                assert_eq!(
                    crate::platform::clipboard::text().as_deref(),
                    Some(if keep { link } else { "unchanged" })
                );
                println!("ok  only an unrelated receipt stays copyable after two failed reads");
                println!("E2E_PASS");
                slint::quit_event_loop().unwrap();
                return;
            }
            6 => {
                assert_eq!(b.get_created_invite_code(), "once+&");
                c.set_query("NEW@".into());
                c.invoke_search();
                assert_eq!(c.get_people().row_count(), 1);
                assert!(c.get_people().row_data(0).unwrap().revocable);
                c.invoke_revoke("fresh".into());
                assert!(!c.get_question().is_empty());
                c.invoke_confirm(false);
                assert!(!c.get_loading());
                c.invoke_revoke("fresh".into());
            }
            7 => click(&w, "org-confirm"),
            8 => {
                assert!(b.get_created_invite_code().is_empty());
                assert!(!c.get_people().row_data(0).unwrap().revocable);
                c.set_query("sky".into());
                c.invoke_search();
                c.invoke_offboard("owner".into());
                c.invoke_change_role("owner".into(), 0);
                c.invoke_toggle_active("owner".into());
                assert!(c.get_question().is_empty());
                c.invoke_change_role("sky".into(), 1);
                assert!(c.get_question().contains("Sky"));
                c.invoke_confirm(true);
            }
            9 => {
                assert_eq!(sky().role, "Group admin");
                assert_eq!(c.get_notice(), "Member updated");
                assert!(c.get_access_notice().is_empty());
                c.invoke_toggle_active("sky".into());
                verify_warning(&c, "Disable");
                c.invoke_confirm(true);
                verify_busy(&c);
            }
            10 => {
                assert!(!sky().active);
                self.verify_revocation(&w, "Member updated");
                self.shot("disabled");
                c.invoke_offboard("sky".into());
                assert!(c.get_question().is_empty());
                c.invoke_toggle_active("sky".into());
                c.invoke_confirm(true);
            }
            11 => {
                assert!(sky().active);
                assert_eq!(c.get_notice(), "Member updated");
                assert!(c.get_access_notice().is_empty());
                if !scroll_to(&w, "member-role:sky") {
                    return;
                }
                self.shot("filtered");
                c.invoke_offboard("sky".into());
            }
            12 => {
                verify_warning(&c, "Offboard");
                self.shot("offboard");
                c.invoke_confirm(false);
                assert!(sky().active && !c.get_loading());
                c.invoke_offboard("sky".into());
            }
            13 => {
                verify_warning(&c, "Offboard");
                click(&w, "org-confirm");
                verify_busy(&c);
            }
            14 => {
                if !self.control.join("retried").exists() {
                    self.verify_revocation(&w, "Member offboarded");
                    if self.control.join("reload-failure").exists() {
                        assert_eq!(c.get_error(), "Could not refresh members and invitations.");
                        assert_eq!(
                            c.get_people().row_count() + b.get_directory_users().row_count(),
                            0
                        );
                        c.invoke_offboard("sky".into());
                        c.invoke_toggle_active("sky".into());
                        assert!(c.get_question().is_empty());
                        self.shot("pending-reload");
                        self.mark("retried");
                        click(&w, "org-retry");
                        assert!(c.get_loading());
                        return;
                    }
                }
                assert!(c.get_error().is_empty());
                assert!(!sky().active && sky().detail.contains("No computer assigned"));
                assert!(
                    c.get_people()
                        .iter()
                        .any(|r| r.id == "withdrawn" && r.status == "Revoked")
                );
                self.shot("offboarded");
                open_page(&w, "budgets");
            }
            15 => {
                if item(&w, "org-warning:budgets.user.sky.enforcement").is_none() {
                    return;
                }
                assert!(item(&w, "org-warning:budgets.members_without_hard_reservation").is_some());
                assert_eq!(
                    item(&w, "org-warning:budgets.group.g1.enforcement").is_some(),
                    legacy
                );
                assert_eq!(b.get_active_tab(), "budgets");
                assert!(c.get_access_notice().is_empty());
                assert_eq!(c.get_usage().row_count(), 4);
                assert_eq!(c.get_total(), "1.00 USD, 10.00 NOK");
                for service in [
                    "Language models",
                    "Live voice",
                    "Text to speech",
                    "Speech to text",
                ] {
                    assert!(c.get_usage().iter().any(|r| r.service.as_str() == service
                        && r.user.contains("Sky")
                        && r.units.contains("cached 3")));
                }
                assert!(c.get_usage().iter().any(|r| r.group.contains("design")));
                let labels = c.get_targets();
                assert_eq!(
                    labels
                        .iter()
                        .filter(|s| s.as_str() == "Group: design")
                        .count(),
                    1
                );
                if self.control.join("reload-failure").exists()
                    && !self.control.join("retried-groups").exists()
                {
                    assert!(c.get_error().contains("Some groups may be missing"));
                    assert_eq!(c.get_caps().row_count(), 1);
                    assert!(!labels.iter().any(|s| s == "Group: upcoming"));
                    c.invoke_choose_target(c.get_caps().row_data(0).unwrap().index);
                    c.set_amount("12".into());
                    c.invoke_save_cap();
                    assert!(
                        !c.get_loading(),
                        "directory error allowed an unguarded save"
                    );
                    self.mark("retried-groups");
                    click(&w, "org-retry");
                    return;
                }
                assert!(c.get_error().is_empty());
                assert!(
                    labels.iter().any(|s| s.as_str() == group),
                    "missing budget target {group}"
                );
                c.set_budget_open(true);
                headless::full_frame();
                center(&w, "budget-target");
                center(&w, "budget-save");
                self.shot("budgets");
                let cap = c
                    .get_caps()
                    .iter()
                    .find(|cap| cap.setting_key == "budgets.user.sky.enforcement")
                    .unwrap();
                assert!(cap.target.contains("Sky") && cap.spend.contains("2.00"));
                c.invoke_choose_target(cap.index);
                assert_eq!(c.get_amount(), "10");
                c.set_amount("-1".into());
                c.invoke_save_cap();
                assert!(!c.get_error().is_empty() && !c.get_loading());
                c.set_amount("3,5".into());
                c.invoke_save_cap();
            }
            16 => {
                assert!(
                    c.get_caps()
                        .iter()
                        .any(|cap| cap.setting_key == "budgets.user.sky.enforcement"
                            && cap.spend.contains("3.50"))
                );
                let i = c
                    .get_targets()
                    .iter()
                    .position(|s| s.as_str() == group)
                    .unwrap();
                c.invoke_choose_target(i as i32);
                assert_eq!(c.get_amount(), if legacy { "8" } else { "" });
                if competing {
                    c.set_amount("12".into());
                    c.invoke_save_cap();
                } else {
                    c.set_amount("0".into());
                }
            }
            17 if competing => {
                if degraded {
                    assert!(c.get_error().contains("Some groups may be missing"));
                    assert!(
                        c.get_error().contains("Budget not saved"),
                        "hidden budget conflict"
                    );
                } else {
                    assert!(c.get_notice().contains("Budget not saved"));
                }
                assert_eq!(c.get_amount(), "0");
                assert!(c.get_hard());
                assert!(c.get_question().is_empty());
                self.shot("budget-conflict");
                println!("E2E_PASS");
                slint::quit_event_loop().unwrap();
                return;
            }
            17 => {
                click(&w, "budget-hard");
                click(&w, "budget-save");
                assert!(c.get_question().contains(group));
            }
            18 => click(&w, "org-confirm"),
            19 => {
                assert!(
                    c.get_caps()
                        .iter()
                        .any(|r| r.exceeded && r.hard && r.target.as_str() == group)
                );
                super::refresh_active(&w);
            }
            20 => {
                let labels = c.get_targets();
                assert_eq!(labels.iter().any(|s| s == "Group: alpha"), !legacy);
                assert_eq!(
                    labels.row_data(c.get_target_index() as usize).unwrap(),
                    group
                );
                if item(&w, "org-warning:budgets.user.sky.enforcement").is_none() {
                    return;
                }
                assert!(item(&w, "org-warning:budgets.group.g1.enforcement").is_none());
                assert_eq!(c.get_amount(), "0");
                assert!(c.get_hard());
                self.shot("limits");
                let (width, height, _) = headless::size_from_env();
                headless::wheel(width as f32 / 2., height as f32 * 0.75, -1600.);
            }
            21 => self.shot("services"),
            22 => {
                self.mark("hold");
                w.global::<OrgGovBridge>().invoke_provision_managed_host();
                open_page(&w, "members");
            }
            23 => {
                if !self.control.join("waiting").exists()
                    || !self.control.join("preparing").exists()
                {
                    return;
                }
                assert!(c.get_loading());
                b.set_invite_email("draft@example.test".into());
                assert!(w.global::<OrgGovBridge>().get_managed_host_busy());
                b.invoke_sign_out();
                assert!(!w.global::<OrgGovBridge>().get_managed_host_busy());
                state_cleared(&w);
                // The model clears synchronously. Slint removes the conditional
                // tab elements when it next lays out and paints the window.
                self.signed_out_frame = headless::frames_drawn();
                headless::full_frame();
            }
            24 => {
                if headless::frames_drawn() == self.signed_out_frame {
                    return;
                }
                cleared(&w);
                self.shot("signed-out");
                join(&b, "admin");
            }
            25 => {
                assert!(c.get_allowed());
                assert_eq!(c.get_roles().row_count(), 4);
                open_page(&w, "members");
            }
            26 => {
                assert!(
                    !c.get_people()
                        .iter()
                        .find(|p| p.id == "owner")
                        .unwrap()
                        .manageable
                );
                c.invoke_change_role("sky".into(), 4);
                c.invoke_offboard("owner".into());
                c.invoke_change_role("owner".into(), 0);
                c.invoke_toggle_active("owner".into());
                assert!(c.get_question().is_empty());
                self.mark("release");
            }
            27 => {
                if !self.control.join("released").exists() {
                    return;
                }
                assert!(c.get_people().iter().all(|p| p.id != "stale"));
                self.mark("demote");
                b.invoke_check_health();
            }
            28 => {
                assert_eq!(b.get_user_role(), "member");
                cleared(&w);
                self.shot("demoted");
                join(&b, "lead");
            }
            29 => {
                assert_eq!(b.get_user_role(), "group_admin");
                cleared(&w);
                join(&b, "owner");
            }
            30..=50 => {
                if !self.check_compliance() {
                    return;
                }
            }
            _ => unreachable!(),
        }
        println!("ok  org-console {}", STAGES[self.stage as usize]);
        self.stage += 1;
        self.since = Instant::now();
    }
}

pub fn start(out: String) {
    let check = Check {
        out,
        control: std::env::var_os("CLARP_ORG_CONTROL").unwrap().into(),
        stage: 0,
        since: Instant::now(),
        signed_out_frame: 0,
    };
    let timer = slint::Timer::default();
    let state = std::cell::RefCell::new(check);
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(140),
        move || state.borrow_mut().tick(),
    );
    thread_local! {static DRIVER:std::cell::RefCell<Option<slint::Timer>>=const {std::cell::RefCell::new(None)};}
    DRIVER.set(Some(timer));
}

#[cfg(test)]
mod connector_tests;

//! Privileged organization state is transient. A verified profile opens the
//! console. A new session invalidates the entire model and its in-flight work.
mod actions;
mod compliance;
mod inline;
mod rows;
#[cfg(feature = "e2e")]
pub(crate) use rows::gallery_members;

pub(super) fn directory_role(role: &str) -> String {
    rows::role(role)
}

use super::{STATE, set_error};
use crate::{AppWindow, OrgBridge, OrgConsole};
use clarp_core::{
    org_client::{
        Act, OrgConnection, OrgInviteCreated, OrgMcpServer,
        compliance::{Posture, Write},
        console::*,
    },
    tr,
};
use clarp_net::{
    org::OrgHttpClient,
    org_console::{ChangeResult, Failure, GroupDirectory, Revocation, RevocationReceipt},
};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::{Cell, RefCell};

#[derive(Default)]
struct Data {
    posture: Option<Posture>,
    inline_review: Option<String>,
    members: Vec<Member>,
    invites: Vec<Invitation>,
    budgets: Vec<Budget>,
    groups: Vec<String>,
    budget_etag: Option<String>,
    usage: Vec<Usage>,
    targets: Vec<Target>,
    pending: Option<Operation>,
    receipt: Option<InviteReceipt>,
    task: Option<tokio::task::JoinHandle<()>>,
}

// The invite may not be in the last successful directory read.
struct InviteReceipt {
    id: String,
    email: String,
}

impl Data {
    fn has_receipt(&self, id: &str) -> bool {
        self.receipt.as_ref().is_some_and(|r| r.id == id)
    }
}

thread_local! {
    static DATA: RefCell<Data> = RefCell::new(Data::default());
    static EPOCH: Cell<u64> = const {Cell::new(0)};
}

#[cfg(feature = "e2e")]
pub(crate) fn gallery_report(w: &AppWindow, posture: Posture, result: ChangeResult) {
    compliance::apply(w, posture, result);
}

#[cfg(feature = "e2e")]
pub(crate) fn gallery_report_unavailable(w: &AppWindow) {
    compliance::clear(w);
    let c = w.global::<OrgConsole>();
    c.set_notice("".into());
    // i18n: Organization settings, report unavailable on refresh
    c.set_error(tr!("Could not verify the latest settings. Reload before making another change.").into());
}

#[cfg(feature = "e2e")]
pub(crate) fn gallery_spending(
    w: &AppWindow,
    members: Vec<Member>,
    budgets: Vec<Budget>,
    usage: Vec<Usage>,
) {
    DATA.with_borrow_mut(|d| {
        d.members = members;
        d.budgets = budgets;
        d.usage = usage;
    });
    rows::spending(w);
}

pub(super) fn epoch() -> u64 {
    EPOCH.get()
}

/// The directory arrived after the members did: show its group names.
pub(super) fn name_groups(w: &AppWindow) {
    if w.global::<OrgBridge>().get_active_tab() == "members"
        && w.global::<OrgConsole>().get_question().is_empty()
    {
        rows::people(w);
    }
}

pub(super) fn is_tab(tab: &str) -> bool {
    matches!(tab, "members" | "budgets" | "compliance")
}

/// What went wrong on the page that is open. Empty on all the others.
pub(super) fn problem(w: &AppWindow) -> slint::SharedString {
    let here = is_tab(&w.global::<OrgBridge>().get_active_tab());
    if here { w.global::<OrgConsole>().get_error() } else { Default::default() }
}

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

fn clear_invite(b: &OrgBridge<'_>, c: &OrgConsole<'_>) {
    b.set_invite_email("".into());
    b.set_invite_name("".into());
    b.set_invite_groups("".into());
    b.set_invite_rooms("".into());
    c.set_invite_index(0);
}

fn hide_receipt(b: &OrgBridge<'_>) {
    b.set_created_invite_code("".into());
    b.set_created_invite_url("".into());
    DATA.with_borrow_mut(|d| d.receipt = None);
}

pub(super) fn reset(w: &AppWindow) {
    EPOCH.set(epoch().wrapping_add(1));
    super::managed_host::cancel_step(w);
    crate::connectors::reset_org(w);
    if let Some(task) = DATA.replace(Data::default()).task {
        task.abort();
    }
    let b = w.global::<OrgBridge>();
    let c = w.global::<OrgConsole>();
    super::enterprise_gov::clear(w);
    w.global::<crate::OrgCompliance>()
        .set_pending_fix("".into());
    compliance::clear(w);
    inline::clear(w);
    c.set_verified_url("".into());
    c.set_loading(false);
    c.set_question("".into());
    c.set_confirm_label("".into());
    c.set_notice("".into());
    c.set_access_notice("".into());
    c.set_error("".into());
    c.set_role_label("".into());
    c.set_query("".into());
    c.set_invite_open(false);
    c.set_budget_open(false);
    c.set_people(Default::default());
    c.set_caps(Default::default());
    c.set_budget_writable(false);
    c.set_total("".into());
    c.set_usage(Default::default());
    c.set_target_index(-1);
    c.set_targets(Default::default());
    c.set_amount("".into());
    c.set_hard(false);
    c.set_roles(Default::default());
    c.set_invite_roles(Default::default());
    clear_invite(&b, &c);
    hide_receipt(&b);
    let tab = b.get_active_tab();
    if is_tab(&tab) || super::enterprise_gov::restricted(&tab) || tab == "connectors" {
        b.set_active_tab("connect".into());
    }
}

pub(super) fn profile(w: &AppWindow, cfg: &OrgConnection, active: bool) {
    let b = w.global::<OrgBridge>();
    if active && cfg.has_session() && b.get_access_denied() {
        b.set_access_denied(false);
        b.set_error_message("".into());
    }
    let c = w.global::<OrgConsole>();
    c.set_role_label(rows::role(&cfg.role).into());
    if !active || !cfg.has_session() || !cfg.is_org_admin() || cfg.user_id.is_empty() {
        return;
    }
    let labels: Vec<slint::SharedString> = ROLES.iter().map(|r| rows::role(r).into()).collect();
    c.set_invite_roles(model(labels[..4].to_vec()));
    c.set_roles(if cfg.is_org_owner() {
        model(labels)
    } else {
        c.get_invite_roles()
    });
    c.set_verified_url(cfg.effective_base_url().into());
}

pub(super) fn denied(w: &AppWindow) {
    reset(w);
    let b = w.global::<OrgBridge>();
    // Keep the saved session available for renewal and sign-out. Reachability
    // alone cannot restore the positive badge after an access failure.
    b.set_access_denied(true);
    b.set_active_tab("connect".into());
    b.set_user_role("".into());
    b.set_directory_users(Default::default());
    b.set_status_message("".into());
    set_error(
        w,
        // i18n: Organization, permission error. Check Health on Overview rechecks the current session.
        tr!("Access changed. Check your connection or sign in again."),
    );
}

#[cfg(all(test, feature = "e2e"))]
#[test]
fn healthy_org_with_rejected_access_is_not_connected() {
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            i_slint_backend_testing::init_no_event_loop();
            let w = AppWindow::new().unwrap();
            let b = w.global::<OrgBridge>();
            b.set_signed_in(true);
            b.set_server_healthy(true);
            assert!(b.get_connected());
            denied(&w);
            assert!(b.get_server_healthy() && b.get_signed_in());
            assert!(!b.get_error_message().is_empty() && !b.get_connected());
            b.set_error_message("".into());
            assert!(!b.get_connected(), "dismissing the banner cannot verify access");
            let cfg = OrgConnection { access_token: "test".into(), ..Default::default() };
            profile(&w, &cfg, true);
            assert!(b.get_connected());
        })
        .unwrap()
        .join()
        .unwrap();
}

enum Operation {
    Compliance(Option<Write>),
    Members,
    Spending,
    Create(Invite),
    Revoke(String),
    Change(String, Change),
    RevokeAccess(String, Revocation),
    Save(Target, f64, Enforcement, Option<String>),
}

enum Reply {
    Compliance(Posture, ChangeResult, Option<Vec<OrgMcpServer>>),
    Members(Vec<Member>, Vec<Invitation>),
    Spending {
        members: Vec<Member>,
        budgets: Vec<Budget>,
        groups: Option<GroupDirectory>,
        usage: Vec<Usage>,
    },
    Created(OrgInviteCreated, String),
    Revoked(String),
    Changed(Member),
    AccessRevoked(String, Revocation, RevocationReceipt),
    Saved(Budget),
}

impl Operation {
    fn tab(&self) -> &'static str {
        match self {
            Self::Compliance(_) => "compliance",
            Self::Spending | Self::Save(..) => "budgets",
            _ => "members",
        }
    }

    /// Whether whoever acts now may do it. More rights for somebody wait for
    /// the member's own word, and so does another way in for one who is here
    /// already: who that is only the organization knows, and it says so then.
    fn may(&self) -> bool {
        let gives_rights = match self {
            Self::Compliance(None) | Self::Members | Self::Spending => return true,
            Self::Create(invite) => is_above(&invite.role, "member"),
            Self::Change(id, change) => {
                DATA.with_borrow(|d| d.members.iter().any(|m| m.person.id == *id && change.gives_rights(m)))
            }
            _ => false,
        };
        if gives_rights { super::client_at_their_word().is_some() } else { super::may(Act::Decide) }
    }

    async fn execute(
        self,
        client: OrgHttpClient,
        cfg: OrgConnection,
        refresh_tools: bool,
    ) -> Result<Reply, Failure> {
        match self {
            Self::Compliance(change) => {
                let (posture, result) = client.compliance(&cfg.org_id, change).await?;
                let servers = if refresh_tools {
                    Some(client.compliance_servers().await?)
                } else {
                    None
                };
                Ok(Reply::Compliance(posture, result, servers))
            }
            Self::Members | Self::Spending => {
                let members = client.members().await?;
                if !members
                    .iter()
                    .any(|m| m.person.id == cfg.user_id && m.active && m.person.role == cfg.role)
                {
                    return Err(Failure::Denied);
                }
                if matches!(self, Self::Members) {
                    Ok(Reply::Members(members, client.invitations().await?))
                } else {
                    // Capture the revision before reading caps. An intervening
                    // write can then only cause a conflict, never a stale overwrite.
                    let (groups, usage) = futures_util::future::join(
                        client.group_directory(&cfg.org_id),
                        client.usage(),
                    )
                    .await;
                    if matches!(groups, Err(Failure::Denied))
                        || matches!(usage, Err(Failure::Denied))
                    {
                        return Err(Failure::Denied);
                    }
                    Ok(Reply::Spending {
                        members,
                        budgets: client.budgets().await?,
                        groups: groups.ok(),
                        usage: usage?,
                    })
                }
            }
            Self::Create(invite) => {
                let created = client.invite(&invite, &cfg.org_id).await?;
                Ok(Reply::Created(created, invite.email))
            }
            Self::Change(id, change) => client.change_member(&id, change).await.map(Reply::Changed),
            Self::RevokeAccess(id, action) => {
                let receipt = client.revoke_member_access(&id, action).await?;
                Ok(Reply::AccessRevoked(id, action, receipt))
            }
            Self::Revoke(id) => {
                client.revoke_invitation(&id).await?;
                Ok(Reply::Revoked(id))
            }
            Self::Save(target, amount, mode, etag) => client
                .put_budget_if_current(&target, amount, mode, etag.as_deref())
                .await
                .map(Reply::Saved),
        }
    }
}

pub(super) fn clear_warnings(w: &AppWindow) {
    inline::clear(w);
}

pub(super) fn refresh_warnings(w: &AppWindow) {
    if !is_tab(&w.global::<OrgBridge>().get_active_tab()) {
        inline::refresh(w);
    }
}

pub(super) fn select(w: &AppWindow) {
    let c = w.global::<OrgConsole>();
    // Refresh can arrive during the read following a write. Keep its
    // receipt. A real tab change is handled by complete() after that read.
    if c.get_loading() {
        return;
    }
    c.set_question("".into());
    c.set_confirm_label("".into());
    c.set_notice("".into());
    c.set_access_notice("".into());
    DATA.with_borrow_mut(|d| {
        d.pending = None;
        d.inline_review = None;
    });
    let b = w.global::<OrgBridge>();
    match b.get_active_tab().as_str() {
        "compliance" => run(w, Operation::Compliance(None)),
        "members" => {
            super::groups::load(w);
            super::picks::load_rooms(w);
            run(w, Operation::Members);
        }
        "budgets" => run(w, Operation::Spending),
        _ => {}
    }
}

fn run(w: &AppWindow, op: Operation) {
    let c = w.global::<OrgConsole>();
    let b = w.global::<OrgBridge>();
    let tab = op.tab();
    if !c.get_editable() || b.get_active_tab() != tab || !op.may() {
        return;
    }
    let Some((runtime, client, cfg)) = super::current_client() else {
        return;
    };
    if !cfg.has_session()
        || !cfg.is_org_admin()
        || !c.get_allowed()
        || cfg.user_id != b.get_user_id().as_str()
        || cfg.role != b.get_user_role().as_str()
        || (tab == "compliance" && (cfg.org_id.is_empty() || cfg.org_id != b.get_org_id().as_str()))
    {
        return;
    }
    let generation = epoch();
    let ui = w.global::<crate::OrgCompliance>();
    if let Operation::Compliance(Some(change)) = &op
        && let Some(key) = change.remediation_key()
    {
        if ui.get_editor_saving() {
            return;
        }
        super::enterprise_gov::invalidate_read(w);
        ui.set_pending_fix(key.into());
    }
    let refresh_tools = tab == "compliance" && ui.get_protected_tab() == "mcp";
    c.set_loading(true);
    c.set_error("".into());
    // A failed reload must not reactivate an old editor with no revision.
    if matches!(op, Operation::Spending) {
        c.set_budget_writable(false);
    }
    // Keep the revocation receipt visible during the automatic directory read.
    if !matches!(op, Operation::Members) {
        c.set_access_notice("".into());
    }
    let creating = matches!(op, Operation::Create(_));
    let task = runtime.spawn(async move {
        let reply = op.execute(client, cfg, refresh_tools).await;
        let _ = slint::invoke_from_event_loop(move || complete(generation, tab, creating, reply));
    });
    DATA.with_borrow_mut(|d| d.task = Some(task));
}

fn complete(generation: u64, tab: &str, creating: bool, reply: Result<Reply, Failure>) {
    if epoch() != generation {
        return;
    }
    let Some(w) = crate::window() else { return };
    let c = w.global::<OrgConsole>();
    let b = w.global::<OrgBridge>();
    if !c.get_allowed() {
        reset(&w);
        return;
    }
    c.set_loading(false);
    DATA.with_borrow_mut(|d| d.task = None);
    let changed_tab = b.get_active_tab() != tab;
    let resume_editor = changed_tab
        && tab == "compliance"
        && reply.is_ok()
        && b.get_active_tab() == w.global::<crate::OrgCompliance>().get_protected_tab();
    let review = DATA.with_borrow_mut(|d| d.inline_review.take());
    let prior_notice = c.get_notice();
    let refresh = reply.is_ok() && tab != "compliance";
    let reload = match reply {
        Ok(reply) => apply(&w, reply),
        Err(Failure::Denied) => {
            denied(&w);
            return;
        }
        Err(Failure::Agents(why)) => {
            // Nothing was changed, and what the member may do is as before.
            w.global::<crate::OrgCompliance>().set_pending_fix("".into());
            c.set_notice("".into());
            c.set_error(why.into());
            None
        }
        Err(Failure::BudgetConflict) => {
            // i18n: Usage and budgets, another administrator changed settings before this save
            c.set_notice(tr!("Budget not saved. Review the latest limits and try again.").into());
            Some(Operation::Spending)
        }
        Err(_) => {
            c.set_notice("".into());
            let message = if tab == "compliance" {
                compliance::clear(&w);
                // i18n: Organization settings, never automatically repeat an unconfirmed change
                tr!("Could not verify the latest settings. Reload before making another change.")
            } else if creating {
                // i18n: Members, invite response lost. Read the list before attempting another creation.
                tr!("Invite unconfirmed. Reload the list before creating another.")
            } else if !c.get_access_notice().is_empty() {
                // i18n: Members, the access change succeeded but reloading the directory failed.
                tr!("Could not refresh members and invitations.")
            } else {
                // i18n: Organization, request failed. Reload only reads the latest server data.
                tr!("Request failed. Reload to check the latest data.")
            };
            c.set_error(message.into());
            None
        }
    };
    // The error row takes precedence over notices. Keep the outcome of
    // the preceding PUT visible even if the follow-up GET also fails.
    if tab == "budgets" && !prior_notice.is_empty() && !c.get_error().is_empty() {
        c.set_error(format!("{prior_notice}\n{}", c.get_error()).into());
    }
    if resume_editor && c.get_allowed() {
        // Its load was held while confirmation was pending. Fetch all
        // editor fields before permitting a subsequent configuration save.
        super::refresh_active(&w);
    } else if changed_tab {
        select(&w);
    } else if let Some(read) = reload {
        run(&w, read);
    } else if refresh {
        inline::refresh(&w);
    } else if let Some(key) = review
        && tab == "compliance"
        && c.get_error().is_empty()
    {
        // Only the newly read offer can populate a confirmation. The
        // editor warning by itself never authorizes a write.
        w.global::<crate::OrgCompliance>().invoke_fix(key.into());
    }
}

// Both actions also revoke invitations. Drop stale controls before reloading,
// including when the subsequent directory read fails.
fn invalidate_access(w: &AppWindow, id: &str) {
    let b = w.global::<OrgBridge>();
    let affected = DATA.with_borrow_mut(|d| {
        let receipt_affected = d.receipt.as_ref().is_some_and(|receipt| {
            d.members
                .iter()
                .any(|m| m.person.id == id && m.person.email.eq_ignore_ascii_case(&receipt.email))
        });
        d.members.clear();
        d.invites.clear();
        receipt_affected
    });
    if affected {
        hide_receipt(&b);
    }
    b.set_directory_users(Default::default());
    w.global::<OrgConsole>().set_people(Default::default());
}

fn apply(w: &AppWindow, reply: Reply) -> Option<Operation> {
    let c = w.global::<OrgConsole>();
    let b = w.global::<OrgBridge>();
    match reply {
        Reply::Compliance(posture, result, servers) => {
            if posture.org_id != b.get_org_id().as_str() {
                denied(w);
                return None;
            }
            compliance::sync_editor(w, &posture, servers);
            compliance::apply(w, posture, result);
        }
        Reply::Members(members, invites) => {
            let closed = DATA.with_borrow_mut(|d| {
                d.members = members;
                d.invites = invites;
                d.invites
                    .iter()
                    .any(|i| d.has_receipt(&i.person.id) && i.status != "pending")
            });
            if closed {
                hide_receipt(&b);
            }
            rows::people(w);
        }
        Reply::Spending {
            members,
            budgets,
            groups,
            usage,
        } => {
            c.set_budget_writable(groups.is_some());
            if groups.is_none() {
                // i18n: Usage and budgets, directory unavailable but usage and caps are still visible
                c.set_error(tr!("Some groups may be missing. Reload to edit budgets.").into());
            }
            DATA.with_borrow_mut(|d| {
                d.members = members;
                d.budgets = budgets;
                if let Some(directory) = groups {
                    super::groups::set_directory(w, &directory);
                    d.groups = directory.slugs;
                    d.budget_etag = directory.etag;
                } else {
                    d.groups.clear();
                    d.budget_etag = None;
                }
                d.usage = usage;
            });
            rows::spending(w);
        }
        Reply::Created(created, email) => {
            DATA.with_borrow_mut(|d| {
                d.receipt = Some(InviteReceipt {
                    id: created.invite_id,
                    email,
                });
            });
            clear_invite(&b, &c);
            c.set_invite_open(false);
            b.set_created_invite_code(created.code.into());
            b.set_created_invite_url(created.join_url.into());
            return Some(Operation::Members);
        }
        Reply::AccessRevoked(id, action, receipt) => {
            invalidate_access(w, &id);
            let notice = match (action, receipt.pending_stops) {
                // i18n: Members, access has ended but shutdown is unconfirmed.
                (_, Some(1..)) => tr!("Access revoked. The computer is still shutting down."),
                // i18n: Members, successful completion of offboarding
                (Revocation::Offboard, _) => tr!("Member offboarded"),
                // i18n: Members, confirmation that the account update succeeded
                (Revocation::Disable, _) => tr!("Member updated"),
            };
            c.set_notice("".into());
            c.set_access_notice(notice.into());
            return Some(Operation::Members);
        }
        Reply::Changed(member) => {
            // i18n: Members, confirmation that the account update succeeded
            c.set_notice(tr!("Member updated").into());
            if !member.active {
                invalidate_access(w, &member.person.id);
                return Some(Operation::Members);
            }
            DATA.with_borrow_mut(|d| {
                if let Some(old) = d
                    .members
                    .iter_mut()
                    .find(|m| m.person.id == member.person.id)
                {
                    *old = member;
                }
            });
            rows::people(w);
        }
        Reply::Revoked(id) => {
            if DATA.with_borrow(|d| d.has_receipt(&id)) {
                hide_receipt(&b);
            }
            DATA.with_borrow_mut(|d| {
                if let Some(i) = d.invites.iter_mut().find(|i| i.person.id == id) {
                    i.status = "revoked".into();
                }
            });
            rows::people(w);
            // i18n: Members, confirms the code can no longer be redeemed
            c.set_notice(tr!("Invitation revoked").into());
        }
        Reply::Saved(budget) => {
            DATA.with_borrow_mut(|d| {
                d.budgets.retain(|v| v.target != budget.target);
                d.budgets.push(budget);
            });
            c.set_budget_open(false);
            rows::spending(w);
            // i18n: Usage and budgets, confirms the monthly limit was saved
            c.set_notice(tr!("Budget saved").into());
            // A successful PUT advances the revision. Refresh it together with
            // the budget list, keeping the old guard if the read fails.
            if DATA.with_borrow(|d| d.budget_etag.is_some()) {
                return Some(Operation::Spending);
            }
        }
    }
    None
}

pub(super) fn wire(w: &AppWindow) {
    actions::wire(w);
    compliance::wire(w);
    inline::wire(w);
}

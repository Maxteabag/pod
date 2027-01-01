//! Who the agents are: their rows (typed and as values), one agent, and the snapshot.

use super::*;
use std::collections::BTreeMap;

/// The agents an agent made, as its row counts them.
#[derive(Default, PartialEq, Eq)]
pub(super) struct Family {
    pub(super) children: usize,
    /// The sessions of the helpers among them.
    pub(super) helper_sessions: Vec<String>,
    /// The helpers that are working, each as its maker's line describes it.
    pub(super) working: Vec<helpers::Working>,
}

/// What every agent's row says of the agents it made: counted once for a whole list, over
/// every agent of the fleet, whichever agents the list shows. A helper counts as working while
/// it works or a helper below it, at any depth, does (issue 936).
pub(crate) struct Families {
    families: HashMap<String, Arc<Family>>,
    pub(super) above: crate::fleet::AboveWork,
}

impl Families {
    pub(crate) fn of(directory: &Directory) -> Self {
        let above = crate::fleet::AboveWork::of(directory);
        Self::counted(directory, |_| true, above)
    }

    /// The family of one agent alone, counted as the whole list counts it: what its own row
    /// says of the agents it made, without looking at any other agent's family.
    pub(crate) fn of_parent(directory: &Directory, parent_id: &str) -> Self {
        let above = crate::fleet::AboveWork::of(directory);
        Self::of_parent_with(directory, parent_id, above)
    }

    /// [`Families::of_parent`] with the walk of who works below whom already made.
    pub(crate) fn of_parent_with(
        directory: &Directory,
        parent_id: &str,
        above: crate::fleet::AboveWork,
    ) -> Self {
        Self::counted(directory, |parent| parent == parent_id, above)
    }

    pub(super) fn counted(
        directory: &Directory,
        wanted: impl Fn(&str) -> bool,
        above: crate::fleet::AboveWork,
    ) -> Self {
        let mut families: HashMap<&str, Family> = HashMap::new();
        for member in &directory.members {
            let record = &member.record;
            let Some(parent) = record
                .parent_agent_id
                .as_ref()
                .filter(|parent| wanted(parent))
            else {
                continue;
            };
            let family = families.entry(parent).or_default();
            family.children += 1;
            if record.is_helper() {
                family.helper_sessions.push(record.session.clone());
            }
            if above.works(member) {
                let view = member.agent.view();
                // One that works only below itself is at work all the same, and says what it
                // said itself, if anything: what works below it is on its own row.
                let below = above.only_below(member);
                let state = if below {
                    "background".to_string()
                } else {
                    wire::state_name(&wire::state_kind(&view.status))
                };
                // What it says it is doing, or what its state says.
                let said = view.status.label.trim();
                let mut doing = wire::activity(record, &view.status);
                let recovering = doing["phase"] == "account_recovery";
                let mut text = if said.is_empty() && below {
                    String::new()
                } else if said.is_empty() {
                    if view.can_leave_note
                        && crate::hidden_coordination::hides(directory, &record.agent_id)
                        && let Some(headline) =
                            view.working.as_ref().and_then(wire::WorkingWith::headline)
                    {
                        clarp_kernel::hidden_coordination::veil_activity(&mut doing, &headline);
                    }
                    doing["summary"].as_str().unwrap_or("").trim().to_string()
                } else {
                    said.to_string()
                };
                // What a helper bound otherwise than its maker says is not put in its maker's
                // line, which the maker's readers read: its session alone is (issue 819).
                if record.kept_apart() {
                    let maker = directory
                        .members
                        .iter()
                        .chain(&directory.janitors)
                        .find(|member| member.record.agent_id == *parent);
                    if maker
                        .is_none_or(|maker| !crate::bound_privacy::read_with(record, &maker.record))
                    {
                        text.clear();
                    }
                }
                family.working.push(helpers::Working {
                    session: record.session.clone(),
                    text,
                    bucket: helpers::bucket(if recovering { "waiting" } else { &state }),
                });
            }
        }
        let families = families
            .into_iter()
            .map(|(maker, family)| (maker.to_owned(), Arc::new(family)))
            .collect();
        Self { families, above }
    }

    /// The agents this one made. `None`: it made none.
    pub(super) fn made_by(&self, agent_id: &str) -> Option<&Arc<Family>> {
        self.families.get(agent_id)
    }

    /// The helper state the agent is shown in ([`crate::fleet::AboveWork::helper_state`]).
    pub(crate) fn helper_state<'a>(&self, member: &'a Member) -> Option<&'a str> {
        self.above.helper_state(member)
    }

    /// The agents put away that an agent in the list names as the one that made it. A
    /// client that reads the list without them cannot tell such a maker from one that was
    /// removed: this tells them apart.
    pub(super) fn archived_parents(directory: &Directory) -> Vec<String> {
        let named: BTreeSet<&str> = listed_makers(directory)
            .filter(|maker| put_away(directory, maker).is_some())
            .collect();
        named.into_iter().map(str::to_owned).collect()
    }

    /// The agents put away above the agents in the list, each with the agent that made it. A
    /// client that reads the list without them follows these from a helper to the nearest
    /// agent it does have.
    pub(super) fn archived_ancestors(directory: &Directory) -> BTreeMap<String, Option<String>> {
        links_above(listed_makers(directory), |id| {
            put_away(directory, id).map(|record| record.parent_agent_id.as_deref())
        })
    }
}

/// The makers of the agents that are not put away.
fn listed_makers(directory: &Directory) -> impl Iterator<Item = &str> {
    let members = directory.members.iter().map(|member| &member.record);
    members
        .filter(|record| record.archived_at_ms.is_none())
        .filter_map(|record| record.parent_agent_id.as_deref())
}

/// The record of this agent, where it is one put away.
fn put_away<'a>(directory: &'a Directory, id: &str) -> Option<&'a AgentRecord> {
    let record = &directory.by_id(id)?.record;
    (record.archived_at_ms.is_some() && !record.is_janitor).then_some(record)
}

/// Every agent put away on the way up from these makers, with its own maker (`away` gives it for
/// an agent put away). Each way up ends at an agent that is not put away, at one that was
/// removed, or where a way went before.
fn links_above<'a>(
    makers: impl Iterator<Item = &'a str>,
    away: impl Fn(&str) -> Option<Option<&'a str>>,
) -> BTreeMap<String, Option<String>> {
    let mut links = BTreeMap::new();
    for maker in makers {
        let mut above = Some(maker);
        while let Some(id) = above
            && let Some(by) = away(id)
            && !links.contains_key(id)
        {
            links.insert(id.to_owned(), by.map(str::to_owned));
            above = by;
        }
    }
    links
}

#[cfg(test)]
mod links_above_tests {
    use super::links_above;

    fn links(agents: &[(&str, Option<&str>, bool)]) -> Vec<(String, Option<String>)> {
        let listed = agents.iter().filter(|(_, _, put_away)| !put_away);
        let away = |of: &str| {
            let mut away = agents.iter().filter(|(_, _, put_away)| *put_away);
            away.find(|(id, _, _)| *id == of).map(|&(_, by, _)| by)
        };
        links_above(listed.filter_map(|&(_, by, _)| by), away)
            .into_iter()
            .collect()
    }

    fn link(id: &str, by: Option<&str>) -> (String, Option<String>) {
        (id.to_owned(), by.map(str::to_owned))
    }

    #[test]
    fn only_the_agents_put_away_above_a_listed_one_are_told() {
        let told = links(&[
            ("root", None, false),
            ("upper-helper", Some("root"), true),
            ("mid-helper", Some("upper-helper"), true),
            ("leaf-helper", Some("mid-helper"), false),
            ("nothing-below", Some("root"), true),
            ("lost-helper", Some("removed"), false),
        ]);
        assert_eq!(
            told,
            [
                link("mid-helper", Some("upper-helper")),
                link("upper-helper", Some("root")),
            ]
        );
    }

    #[test]
    fn a_ring_of_agents_put_away_ends() {
        let told = links(&[
            ("one", Some("two"), true),
            ("two", Some("one"), true),
            ("leaf-helper", Some("one"), false),
        ]);
        assert_eq!(told, [link("one", Some("two")), link("two", Some("one"))]);
    }
}

/// How an agent's coordination is shown, as its row says it.
pub(super) struct OwnLine {
    /// Its coordination is hidden: its newest message is the newest that is not between agents.
    pub(super) hides: bool,
    pub(super) choice: Option<clarp_kernel::hidden_coordination::Visibility>,
    pub(super) visibility: clarp_kernel::hidden_coordination::Visibility,
}

/// The head of an agent's row: what [`wire::summary`] makes of it, with its newest message as
/// its readers may see it (hidden coordination) and its last activity by that message. The
/// snapshot's row ([`agent_row`]) and a chat's preview ([`preview_fields`]) both start here,
/// so the two cannot differ.
pub(super) fn own_line(
    directory: &Directory,
    member: &Member,
    view: &crate::agent::View,
) -> (Value, OwnLine) {
    let focused = directory.focus.as_deref() == Some(member.record.agent_id.as_str());
    let (global, choice) =
        crate::hidden_coordination::visibility(directory, &member.record.agent_id);
    let visibility = choice.unwrap_or(global);
    let hides =
        view.can_leave_note && visibility == clarp_kernel::hidden_coordination::Visibility::Hide;
    let newest = if hides {
        view.visible_previews.0.as_ref()
    } else {
        view.newest.as_ref()
    };
    let mut row = wire::summary(
        &member.record,
        &view.status,
        view.backend,
        newest,
        view.ended.as_ref(),
        focused,
    );
    // A turn can start or settle during Transit. Its state clock belongs to the
    // status fields. Rank the chat by the same visible entry that supplied its line.
    row["last_activity"] = json!(newest.map_or(member.record.created_at_ms, |row| {
        row.ts_ms.max(member.record.created_at_ms)
    }));
    (
        row,
        OwnLine {
            hides,
            choice,
            visibility,
        },
    )
}

/// The row a chat's preview is made of: its newest, or where the chat hides coordination the
/// newest it shows.
fn previewed<'a>(
    directory: &Directory,
    member: &Member,
    view: &'a crate::agent::View,
) -> Option<&'a clarp_actor::conversation::Versioned> {
    let (global, choice) =
        crate::hidden_coordination::visibility(directory, &member.record.agent_id);
    let hides = view.can_leave_note
        && choice.unwrap_or(global) == clarp_kernel::hidden_coordination::Visibility::Hide;
    if hides {
        view.visible_previews.0.as_ref()
    } else {
        view.newest.as_ref()
    }
}

/// `last_message` and `last_message_preview` of a chat's preview ([`preview_fields`]).
pub(crate) fn preview_message(directory: &Directory, member: &Member) -> (Value, Value) {
    let view = member.agent.view();
    let (message, parts) = wire::preview_and_parts(previewed(directory, member, &view));
    (message.into(), parts)
}

/// A chat's preview: the 10 snapshot-row fields a chat list shows (`conversation_id`,
/// `head_revision`, `last_message_id`, `last_message`, `last_message_preview`, `busy`,
/// `latest_state`, `latest_state_ts`, `status_text`, `last_activity`), computed directly without
/// constructing all ~60 fields of a full snapshot `Value` DOM.
/// `above` is the walk of who works below whom, made once for the previews made together.
pub(crate) fn preview_fields(
    directory: &Directory,
    member: &Member,
    above: crate::fleet::AboveWork,
) -> Value {
    let view = member.agent.view();
    let newest = previewed(directory, member, &view);
    let (last_message, last_message_preview) = wire::preview_and_parts(newest);
    let (mut latest_state, status_text) = wire::own_state(&view.status);
    let mut status_text = status_text.cloned();
    let families = Families::of_parent_with(directory, &member.record.agent_id, above);
    let family = families.made_by(&member.record.agent_id);
    let (_, _, processes, working) = busy_counts(family.map(Arc::as_ref), &view);
    if !processes.is_empty() || !working.is_empty() {
        let at_work = ["thinking", "tool", "compacting", "background"];
        if !at_work.contains(&latest_state.as_str()) {
            latest_state = "background".to_owned();
        }
        if status_text.is_none() {
            status_text = Some(helpers::work_summary(working, &processes));
        }
    }
    let last_activity = newest.map_or(member.record.created_at_ms, |row| {
        row.ts_ms.max(member.record.created_at_ms)
    });
    json!({
        "conversation_id": wire::conversation_id(&member.record, &view.status),
        "head_revision": view.status.head_revision,
        "last_message_id": newest.map(|row| row.entry.id()).unwrap_or_default(),
        "last_message": last_message,
        "last_message_preview": last_message_preview,
        "busy": view.status.live.is_some(),
        "latest_state": latest_state,
        "latest_state_ts": wire::state_stamp(&member.record, &view.status),
        "status_text": status_text,
        "last_activity": last_activity,
    })
}

/// The shared inputs used to build agent rows for one response.
pub(crate) struct AgentRowContext<'a> {
    pub governed: &'a crate::org::Governed,
    pub directory: &'a Directory,
    pub families: &'a Families,
    pub faces: &'a crate::faces::Lookup<'a>,
    pub owners: &'a toml::Table,
    pub quota: &'a crate::quota::Rows,
    pub forks: &'a crate::conversation_forks::Named,
    pub at: &'a crate::availability::At,
    pub mcp_strict: bool,
    /// The window Codex is configured with ([`wire::codex_configured_context_window`]).
    pub codex_window: Option<u64>,
    /// The agents' schedules, as their rows have them.
    pub schedules: &'a crate::schedules::Told,
}

/// An agent's row in the snapshot: who it is and what it is doing.
pub(crate) fn agent_row(member: &Member, context: &AgentRowContext<'_>) -> Value {
    let AgentRowContext {
        governed,
        directory,
        families,
        faces,
        owners,
        quota,
        forks,
        at,
        mcp_strict,
        codex_window: _,
        schedules,
    } = *context;
    let view = member.agent.view();
    let mcp_mode = crate::mcp::effective_mode(
        mcp_strict,
        member.record.claude_allow_user_mcp,
        governed.mcp_active(&member.record),
        member.record.is_janitor,
    );
    let (
        mut row,
        OwnLine {
            hides,
            choice,
            visibility,
        },
    ) = own_line(directory, member, &view);
    let model = row["model"].as_str().unwrap_or_default();
    if let Some(label) = governed.model_label(&member.record, view.backend, model) {
        row["model_label"] = json!(label);
    }
    wire::mark_stall(&mut row, view.stalled_since);
    wire::mark_stall(&mut row["activity"], view.stalled_since);
    if row["live_activity"].is_object() {
        wire::mark_stall(&mut row["live_activity"], view.stalled_since);
    }
    row["moved"] = json!(view.status.moved);
    row["schedules"] = json!(schedules.of(&member.record.agent_id));
    row["mcp_mode"] = json!(mcp_mode.as_str());
    if let Some(allow) = member.record.claude_allow_user_mcp {
        row["claude_allow_user_mcp"] = json!(allow);
    }
    row["goal"] = json!(
        view.native_goal
            .as_ref()
            .map(clarp_kernel::agent_goal::Goal::public)
    );
    row["coordination_visibility"] = json!(visibility);
    row["coordination_override"] = json!(choice);
    // Whether the agent may answer through a conversation fork (issue 718, contract 153).
    row["conversation_fork"] = json!(forks.allows(
        &member.record.backend,
        &member.record.agent_id,
        &member.record.session
    ));
    row["chat_view"] = json!(crate::chat_view::preference(
        directory,
        &member.record.agent_id
    ));
    // The agent's own proactive thinking choices, and whether it may have any (contract 304).
    if let Value::Object(fields) = crate::proactive::row_fields(directory, &member.record) {
        for (key, value) in fields {
            row[key] = value;
        }
    }
    let working = view.working.as_ref();
    let sender = working
        .and_then(wire::WorkingWith::sender)
        .and_then(|(id, _)| {
            directory
                .named(id)
                .map(|known| (id, known.record.persona.as_str()))
        });
    row["working_audience"] = json!(working.map(wire::WorkingWith::audience));
    row["working_with"] = json!(sender.map(|(id, name)| json!({"agent_id": id, "name": name})));
    if hides {
        row["last_completed_message"] = json!(
            view.visible_previews
                .1
                .as_ref()
                .map(wire::preview)
                .unwrap_or_default()
        );
        if working.is_some_and(|with| with.audience() == clarp_kernel::coordination::AGENTS) {
            let headline =
                clarp_kernel::hidden_coordination::working_headline(sender.map(|(_, name)| name));
            clarp_kernel::hidden_coordination::veil_activity(&mut row["activity"], &headline);
            clarp_kernel::hidden_coordination::veil_live(&mut row["live_activity"], &headline);
        }
    }
    // Whether its tool's account is used up, or near a limit with no other seat to take its
    // turn: advice for whoever is about to write to it.
    row["backend_quota"] = quota.of(view.backend, &member.record.model);
    if let Some(meter) = quota.account_quota(view.backend) {
        row["account_quota"] = meter;
    }
    // Whether it can answer now, and if not why and until when (feature `agent_availability`).
    row["availability"] = crate::availability::of_member(member, &view, at);
    if let Some(cursor) = directory.cursors.get(&member.record.agent_id) {
        row["chat_cursor"] = json!(cursor.cursor);
        if let Some(source) = cursor.source() {
            row["chat_cursor_message_id"] = json!(source);
            if let Some(revision) = cursor.source_revision() {
                row["chat_cursor_message_revision"] = json!(revision);
            }
        }
    }
    if let Some(until) = member.record.active_snoozed_until(at.now_ms) {
        row["snoozed_until"] = json!(until);
    }
    let pending_decision_ids = view.books.artifacts.pending_decision_ids(at.now_ms);
    let pending_decision_count = pending_decision_ids.len();
    if member.record.archived_at_ms.is_none() || pending_decision_count > 0 {
        row["pending_decision_ids"] = json!(pending_decision_ids);
        row["pending_decision_count"] = json!(pending_decision_count);
    }
    // A change of its backend that runs now (feature `agent_backend_transit`), else null.
    row["transit"] = crate::agent_transit::running_of(&member.record.agent_id);
    // The face it is shown with: the picture it has of its own; else, unless it has a
    // symbol, the picture this Host ships for its name, the robot it was given when it was
    // made, or the picture for its tool. And the
    // picture drawn for its name on its model, where there is one and the agent wears no
    // picture of its own: that one is the owner's choice and is never changed under him.
    let record = &member.record;
    let own = record.avatar.as_deref().map(|digest| {
        let version = clarp_kernel::personas::version(digest);
        clarp_kernel::portraits::address(crate::personas::OF_AGENTS, &record.agent_id, version)
    });
    row["avatar_symbol"] = json!(record.avatar_symbol);
    row["model_avatar_url"] = json!(match &own {
        Some(_) => String::new(),
        None => {
            let default = default_model_for_backend(owners, view.backend);
            faces.on_model(&record.persona, view.backend, &record.model, &default)
        }
    });
    row["avatar_url"] = json!(match own {
        Some(own) => own,
        None if record.avatar_symbol.is_empty() => {
            faces.of(&record.persona, record.robot.as_deref(), view.backend)
        }
        None => String::new(),
    });
    row["helper_state"] = json!(families.helper_state(member));
    busy_with(&mut row, families, member, &view);
    if member.record.archived_at_ms.is_some()
        && let Some(fields) = row.as_object_mut()
    {
        for key in [
            "activity",
            "live_activity",
            "availability",
            "interaction_capabilities",
            "background_jobs",
            "backend_quota",
            "account_quota",
            "schedules",
            "transit",
            "voice_profile",
        ] {
            fields.remove(key);
        }
    }
    row
}

pub(super) fn busy_counts<'a>(
    family: Option<&'a Family>,
    view: &crate::agent::View,
) -> (usize, usize, Vec<helpers::Process>, &'a [helpers::Working]) {
    static EMPTY_WORKING: [helpers::Working; 0] = [];
    let (children, helper_sessions, working) = match family {
        Some(family) => (
            family.children,
            family.helper_sessions.as_slice(),
            family.working.as_slice(),
        ),
        None => (0, &[][..], &EMPTY_WORKING[..]),
    };
    let helper_sessions: Vec<&str> = helper_sessions.iter().map(String::as_str).collect();
    let processes: Vec<helpers::Process> = view
        .jobs
        .iter()
        .filter(|job| job.status.is_active())
        .filter(|job| {
            !view.mirrored_provider(&job.id)
                && wire::mirrored_helper(job, &helper_sessions).is_none()
        })
        .map(|job| helpers::Process {
            title: job.title.clone(),
            progress: job.progress_text.clone(),
            active_at_ms: job.progress_at_ms.unwrap_or(job.started_at_ms),
        })
        .collect();
    (children, working.len(), processes, working)
}

pub(super) fn default_model_for_backend(owners: &toml::Table, backend: &str) -> String {
    let agents_table = owners.get("agents").and_then(toml::Value::as_table);
    match backend {
        "claude" => agents_table
            .and_then(|t| t.get("claude_model"))
            .and_then(toml::Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string(),
        "codex" => agents_table
            .and_then(|t| t.get("codex_model"))
            .and_then(toml::Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string(),
        "opencode" => agents_table
            .and_then(|t| t.get("opencode_model"))
            .and_then(toml::Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string(),
        "deepseek" => agents_table
            .and_then(|t| t.get("deepseek_model"))
            .and_then(toml::Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string(),
        "agy" => agents_table
            .and_then(|t| t.get("agy_model"))
            .and_then(toml::Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string(),
        "grok" => agents_table
            .and_then(|t| t.get("grok_model"))
            .and_then(toml::Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string(),
        "muse" => agents_table
            .and_then(|t| t.get("muse_model"))
            .and_then(toml::Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string(),
        other => {
            let field = format!("{other}_model");
            crate::owner::text_at(owners, &["agents", &field]).unwrap_or_default()
        }
    }
}

mod around;
mod handlers;
mod kept;
mod rows;

pub(super) use handlers::{one_agent, snapshot};
pub(super) use kept::KeptRows;
pub(crate) use rows::{agent_row_typed, busy_with, family_fields};

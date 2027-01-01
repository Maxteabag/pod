//! Goal keeper update execution: one goal, one run, one pass over the keepers that are on.

use super::asked::{
    REFS_OF_MESSAGES, TRIGGERS_SHOWN, asked, asked_again, jobs_not_shown, standing,
    steps_not_shown, utc,
};
use super::world::{Gathered, gather, light, open as still_open};
use super::*;
use crate::features::goals::module_janitor;
use crate::features::janitor_defaults::{self, Tier};
use crate::janitors::agent_runner;
use clarp_kernel::artifacts::decisions::Ask as CardAsk;
use clarp_protocol::module_policy::ModulePolicy;

/// The keeper's agent, and the Janitor Defaults it follows.
const IDENTITY: agent_runner::JanitorIdentity = agent_runner::JanitorIdentity {
    agent_id: "e24442f7-0e1e-57fb-9fce-ff579e87a2cf",
    session: "clarp-goal-keeper",
    persona: "Goal keeper",
    trigger_prefix: "goal-keeper",
    tier: Tier::Deep,
    session_tokens: agent_runner::KEEPS_WHAT_IT_FOUND,
};

/// The tool the keeper runs on whatever its tier says, or nothing where it follows it. Its agent
/// always has a tool, `tool`: that one is its own only where somebody chose it, or its model.
fn tool_of_its_own<'a>(app: &App, model: &str, tool: &'a str) -> &'a str {
    let chosen = janitor_defaults::own_choice_of(app, ROLE).backend;
    if model.is_empty() && chosen.is_empty() {
        ""
    } else {
        tool
    }
}

// ---- one goal ----------------------------------------------------------------------------------

/// The run goals are updated in, and whom its janitor asks.
struct Run {
    run_id: String,
    janitor: String,
    tool: String,
    model: String,
    effort: String,
    policy: ModulePolicy,
}

/// How one goal's update ended.
enum Ended {
    /// Written, or looked at with nothing to write: how many steps changed, and in how many
    /// hours the model wants to look again.
    Updated(usize, Option<f64>),
    Skipped(&'static str),
    /// The run is not its janitor's any more: the janitor was paused or set anew while it was
    /// out, or it was out for too long. `answered`: its model had answered by then.
    Cancelled {
        answered: bool,
    },
    /// The owner changed the plan since it was read.
    Conflict,
    /// By a short code, never by what a model or a tool said.
    Failed(Cow<'static, str>),
}

/// What the run is told of one goal.
struct Done {
    plan_id: String,
    outcome: &'static str,
    error: Cow<'static, str>,
    changed: usize,
    look_again: Option<f64>,
    tokens: Option<u64>,
}

async fn current(app: &App, run: &Run) -> bool {
    if !module_janitor::runtime_policy(app).is_some_and(|policy| policy == run.policy) {
        return false;
    }
    let run_id = &run.run_id;
    let asked = app.janitors.read(app, |book, world, now_ms| {
        book.is_current(run_id, world, now_ms)
    });
    asked.await.unwrap_or(false)
}

/// Hands the keeper's write to the goal's owner, and fills the receipt with what was
/// written. `held`: the steps it called done with nothing to show for it.
async fn write(
    owner: &Member,
    plan_id: &str,
    written: Written,
    (held, previous): (&[String], &str),
    receipt: &mut Value,
) -> Result<usize, Ended> {
    let progress = cut(python::strip(&written.progress), 2_000);
    let next_work = cut(python::strip(&written.next_work), 1_000);
    let ask = Ask::Keeper {
        plan_id: plan_id.to_string(),
        written: Box::new(written),
    };
    let Ok(said) = owner.agent.goal(ask).await else {
        return Err(Ended::Failed(Cow::Borrowed("owner_unavailable")));
    };
    match said.exit {
        0 => {}
        goaltool::OWNER_AHEAD => return Err(Ended::Conflict),
        goaltool::CLOSED => return Err(Ended::Failed(Cow::Borrowed("goal_closed"))),
        _ => return Err(Ended::Failed(Cow::Borrowed("invalid_update"))),
    }
    let result: Value = serde_json::from_str(said.stdout.trim()).unwrap_or_default();
    let changed = result["changed_steps"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut steps: Vec<Value> = changed
        .iter()
        .map(|step| {
            let note = cut(step["note"].as_str().unwrap_or_default(), 300);
            json!({ "item_id": step["item_id"], "from": step["from"], "to": step["status"], "note": note })
        })
        .collect();
    let moved = |item_id: &String| {
        changed
            .iter()
            .any(|step| step["item_id"] == item_id.as_str())
    };
    let held: Vec<&String> = held.iter().filter(|item_id| !moved(item_id)).collect();
    for item_id in &held {
        steps.push(json!({ "item_id": item_id, "from": null, "to": "held", "note": HELD }));
    }
    let outcome = if !changed.is_empty() {
        "updated"
    } else if !held.is_empty() {
        "held_by_evidence_rule"
    } else if progress != previous {
        "updated"
    } else {
        "unchanged"
    };
    receipt["steps"] = json!(steps);
    receipt["progress"] = json!(cut(&progress, 500));
    receipt["next_work"] = json!(cut(&next_work, 300));
    receipt["outcome"] = json!(outcome);
    Ok(changed.len())
}

/// What the janitor's model answered, taken in as far as it can be kept.
struct Answered {
    decided: rules::Decided,
    /// The card it wants shown, or why there is none to show though it wants one.
    card: Result<Option<CardAsk>, String>,
    model: String,
    tokens: Option<u64>,
}

/// Has the janitor's model judge a goal. An answer that cannot be kept as it is goes back to it
/// once, with what is wrong: nothing is put in its place.
async fn judged(
    app: &App,
    run: &Run,
    (plan, may_ask): (&Value, bool),
    prompt: String,
) -> Result<Answered, Ended> {
    let tool = tool_of_its_own(app, &run.model, &run.tool);
    let (model, effort) = (&run.model, &run.effort);
    let resolved = janitor_defaults::for_job(
        app,
        janitor_defaults::Job::Agent,
        IDENTITY.tier,
        tool,
        model,
        effort,
    )
    .await
    .map_err(|why| {
        eprintln!("clarp-host: Goal keeper: {why}");
        Ended::Failed(Cow::Borrowed("janitor_tool_unavailable"))
    })?;
    let mut tokens = Some(0_u64);
    let mut asking = prompt.clone();
    let mut asked_before = false;
    loop {
        if !current(app, run).await {
            let answered = asked_before;
            return Err(Ended::Cancelled { answered });
        }
        let said =
            agent_runner::run_trigger(app, IDENTITY, "goal", asking, tool, model, effort).await;
        if said.outcome != "completed" {
            return Err(Ended::Failed(Cow::Borrowed("agent_run_failed")));
        }
        tokens = tokens
            .zip(said.tokens)
            .and_then(|(all, more)| all.checked_add(more));
        let unread = || Ended::Failed(Cow::Borrowed("parse_error"));
        let reply = said.reply_text.ok_or_else(unread)?;
        let raw = clarp_kernel::router::extract_json(&reply).map_err(|_| unread())?;
        let decided = rules::decide(plan, &Value::Object(raw));
        let card = match question::drafted(&decided.ask_user) {
            Ok(Some(_)) if !may_ask => Err("the user is not asked about this goal: its \
                 `you_can_ask_the_user` is false"
                .to_owned()),
            drafted => drafted,
        };
        let plan_id = plan["plan_id"].as_str().unwrap_or_default();
        let mut wrong: Vec<String> = decided
            .unshown
            .iter()
            .map(|item_id| {
                let step = item_id.strip_prefix(plan_id).unwrap_or(item_id);
                let step = step.trim_start_matches(':');
                format!(
                    "step {step} is called completed with no evidence quoted: quote what shows \
                     it, or give the status the record shows"
                )
            })
            .collect();
        wrong.extend(card.as_ref().err().map(|why| format!("ask_user: {why}")));
        if wrong.is_empty() || asked_before {
            let model = resolved.model.clone();
            return Ok(Answered {
                decided,
                card,
                model,
                tokens,
            });
        }
        asked_before = true;
        asking = asked_again(&prompt, &reply, &wrong);
    }
}

/// Reads, asks and writes one goal, as the Python Host's `update` does. The receipt is
/// filled as it goes, so that an update that fails part-way still says what was known.
async fn keep(
    app: &App,
    run: &Run,
    plan_id: &str,
    (now, full): (i64, bool),
    receipt: &mut Value,
) -> Ended {
    let directory = app.fleet.directory();
    let owner_id = goaltool::owner_of(plan_id);
    let mut owners = directory.members.iter();
    let Some(owner) = owners.find(|member| member.record.agent_id == owner_id) else {
        return Ended::Skipped("owner unavailable");
    };
    // What a goal of an agent did whose words are kept apart is read by no model of the Host's.
    if owner.record.org_id.is_some() {
        return Ended::Skipped("works for an organization");
    }
    if owner.record.bound() {
        return Ended::Skipped("bound to a model provider of its own");
    }
    let Some(read) = gather(app, &directory, owner, plan_id, now, (full, true)).await else {
        return Ended::Skipped("closed");
    };
    receipt["title"] = json!(cut(&read.title, 200));
    let world = read.world();
    let (mut sheet, job_refs) = rules::fact_sheet(&world, now);
    let seen = read.activity();
    let until = now.max(seen.newest_ms);
    let (said, message_refs) = rules::delta(&world, read.since.0, until);
    let older_refs = message_refs.len().saturating_sub(REFS_OF_MESSAGES);
    let mut refs = message_refs[older_refs..].to_vec();
    refs.extend(job_refs);
    let newest_triggers = seen.triggers.len().saturating_sub(TRIGGERS_SHOWN);
    let triggers = seen.triggers[newest_triggers..].iter();
    let triggers = triggers.map(|(at, what)| json!({ "at": utc(*at), "what": what }));
    sheet["recent_activity"] = triggers.collect();
    // What does not fit in the sheet is said to be missing.
    for (what, count) in [
        ("recent_activity_not_shown", newest_triggers),
        ("helpers_not_shown", read.helpers_not_shown),
        ("jobs_not_shown", jobs_not_shown(&world)),
        ("steps_not_shown", steps_not_shown(&read.plan)),
    ] {
        if count > 0 {
            sheet[what] = json!(count);
        }
    }
    if seen.newest_event != 0 {
        refs.push(format!("goal_event:{}", seen.newest_event));
    }
    receipt["source_refs"] = json!(refs.iter().take(40).collect::<Vec<_>>());
    standing(&mut sheet, &read, (owner, &directory), plan_id, now);
    let prompt = asked(&read, &sheet, &said, &owner.record, plan_id);
    let may_ask = question::eligible(&owner.record);
    let answered = match judged(app, run, (&read.plan, may_ask), prompt).await {
        Ok(answered) => answered,
        Err(ended) => return ended,
    };
    let decided = answered.decided;
    // A paused or blocked goal takes no writes of the keeper: its owner's last word stands.
    let writes = read.status == "active";
    if writes && decided.progress.is_empty() {
        return Ended::Failed(Cow::Borrowed("parse_error"));
    }
    if let Some(tokens) = answered.tokens {
        receipt["input_tokens"] = json!(tokens);
        receipt["output_tokens"] = json!(0);
    }
    receipt["model"] = json!(answered.model);
    if !current(app, run).await {
        return Ended::Cancelled { answered: true };
    }
    let changed = if writes {
        let written = Written {
            seen_revision: read.revision,
            steps: decided.steps,
            progress: decided.progress,
            next_work: decided.next_work,
            model: answered.model,
            source_refs: refs,
            through_ms: until,
            through_event: seen.newest_event,
            janitor_agent_id: run.janitor.clone(),
        };
        let previous = read.goal["updater"]["progress"].as_str();
        let before = (&decided.unshown[..], previous.unwrap_or_default());
        match write(owner, plan_id, written, before, receipt).await {
            Ok(changed) => changed,
            Err(ended) => return ended,
        }
    } else {
        receipt["outcome"] = json!("unchanged");
        0
    };
    let asked_of_the_user = match answered.card {
        Ok(None) => String::new(),
        Err(why) => format!("its question was not shown: {why}"),
        // The janitor may have been switched off since the write.
        Ok(Some(_)) if !current(app, run).await => {
            "its question was not shown: the run was no longer current".to_owned()
        }
        Ok(Some(card)) => {
            let title = card.title.clone();
            let about = (plan_id, read.revision, read.status.as_str());
            match question::publish(app, owner, about, card).await {
                Ok(()) => format!("asked the user: {title}"),
                Err(why) => format!("its question was not shown: {why}"),
            }
        }
    };
    receipt["reason"] = json!(cut(&asked_of_the_user, 200));
    Ended::Updated(changed, decided.look_again_hours)
}

/// One goal of a run: updated, and its receipt kept whatever became of it.
async fn update(app: &App, run: &Run, plan_id: &str, at: (i64, bool)) -> Done {
    let started = Instant::now();
    let mut receipt = json!({
        "receipt_id": format!("{}:{plan_id}", run.run_id), "run_id": run.run_id,
        "plan_id": plan_id, "title": "", "outcome": "", "reason": "", "steps": [],
        "progress": "", "next_work": "", "source_refs": [], "model": run.model,
        "input_tokens": null, "output_tokens": null, "duration_ms": null, "error": "",
        "created_at": 0,
    });
    let ended = keep(app, run, plan_id, at, &mut receipt).await;
    let look_again = match &ended {
        Ended::Updated(_, hours) => *hours,
        _ => None,
    };
    let (outcome, error, changed) = match ended {
        Ended::Updated(changed, _) => ("updated", Cow::Borrowed(""), changed),
        Ended::Skipped(why) => {
            receipt["outcome"] = json!("skipped");
            receipt["reason"] = json!(why);
            ("skipped", Cow::Borrowed(""), 0)
        }
        Ended::Cancelled { answered } => {
            receipt["outcome"] = json!("cancelled");
            receipt["reason"] = json!("the run was no longer current: changed, paused or too late");
            if answered {
                eprintln!(
                    "clarp-host: the goal keeper's answer on goal {plan_id} came too late and is \
                     dropped: run {} is no longer current",
                    run.run_id
                );
            }
            ("cancelled", Cow::Borrowed(""), 0)
        }
        Ended::Conflict => {
            receipt["outcome"] = json!("refused_owner_changed");
            receipt["error"] = json!("owner_changed_plan");
            ("conflict", Cow::Borrowed("owner_changed_plan"), 0)
        }
        Ended::Failed(code) => {
            receipt["outcome"] = json!("failed");
            receipt["error"] = json!(code.as_ref());
            ("failed", code, 0)
        }
    };
    let took = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
    receipt["duration_ms"] = json!(took);
    receipt["created_at"] = json!(app.clock.now_ms());
    let tokens = if outcome == "skipped" {
        Some(0)
    } else {
        receipt["input_tokens"]
            .as_u64()
            .zip(receipt["output_tokens"].as_u64())
            .and_then(|(input, output)| input.checked_add(output))
    };
    app.keeper.keep_receipt(app, receipt).await;
    Done {
        plan_id: plan_id.to_string(),
        outcome,
        error,
        changed,
        look_again,
        tokens,
    }
}

// ---- the loop ----------------------------------------------------------------------------------

/// An open goal of an agent in a keeper's scope.
struct Open {
    owner: Arc<Member>,
    plan_id: String,
    needs_catch_up: bool,
    /// When a paused or blocked goal was last changed. Nobody works on it, so there is nothing to
    /// read of it until it is time to look at it. `None`: it is active.
    rests_since: Option<i64>,
}

/// The open goals of the agents a keeper with this scope keeps for: durable goals of agents that
/// are no janitors and were not put away. Takes back what was asked about a goal that changed.
async fn open_goals(
    app: &App,
    directory: &Directory,
    scope: &Map<String, Value>,
    now: i64,
) -> Vec<Open> {
    let mut open = Vec::new();
    for member in &directory.members {
        let record = &member.record;
        let target = Agent {
            agent_id: record.agent_id.clone(),
            is_janitor: record.is_janitor,
            archived: record.archived_at_ms.is_some(),
            bound: record.kept_apart(),
            ..Agent::default()
        };
        if record.deleted_at_ms.is_some() || !in_scope(scope, &target) {
            continue;
        }
        let view = member.agent.view();
        if view.status.moved.is_some() || view.books.goals.is_empty() {
            continue;
        }
        question::reconcile(app, member, now).await;
        for plan in view.books.goals.plans() {
            let Some(goal) = plan.goal.as_ref().filter(|_| still_open(&plan.status)) else {
                continue;
            };
            let (read, made) = (light(goal), plan.created_at);
            open.push(Open {
                owner: member.clone(),
                plan_id: plan.plan_id.clone(),
                needs_catch_up: rules::needs_catch_up(&read, &plan.status, made, now),
                rests_since: (plan.status != "active").then_some(plan.updated_at.max(made)),
            });
        }
    }
    open
}

/// One keeper's turn at its goals: which are due, and a run for those that are. Answers
/// `(ran, has_open_goals)`.
async fn keep_goals(
    app: &App,
    janitor: &str,
    config: &Value,
    scope: &Map<String, Value>,
    policy: &ModulePolicy,
) -> (bool, bool) {
    let mut watch = rules::watch(config);
    let (_, effective) =
        module_janitor::effective(config, module_janitor::base_seconds(app), policy);
    if policy.locked_fields.contains("debounce_seconds") {
        watch.fold_ms = effective.debounce_seconds as i64 * 1000;
    }
    if watch.progress_attachment.is_empty() {
        return (false, false);
    }
    let attachment = watch.progress_attachment.as_str();
    let now = app.clock.now_ms();
    // A keeper that was set anew begins its own state anew.
    let generation = config["generation"].clone();
    let fresh = || json!({ "generation": generation });
    let mut progress = app.keeper.progress(app, attachment).await;
    if progress["generation"] != generation {
        progress = fresh();
    }
    let directory = app.fleet.directory();
    let open = open_goals(app, &directory, scope, now).await;
    let has_open = open.iter().any(|goal| goal.rests_since.is_none());
    let ids: Vec<String> = open.iter().map(|goal| goal.plan_id.clone()).collect();
    app.keeper.forget_all_but(&ids);
    // Each goal's world is read before the rule looks: the rule does not wait. A goal that
    // waits to be tried again is not looked at.
    let mut worlds: HashMap<&str, Gathered> = HashMap::new();
    let mut listed = Vec::new();
    let mut quiet = Vec::new();
    for goal in &open {
        let plan_id = goal.plan_id.as_str();
        let state = &progress["goals"][plan_id];
        let waits = python::truthy(&state["retry_at"])
            && state["retry_at"].as_i64().is_some_and(|at| now < at);
        let full = goal.needs_catch_up && progress["caught_up"].get(plan_id).is_none();
        if !waits {
            let last = match goal.rests_since {
                Some(since) => since,
                None => {
                    let read = gather(app, &directory, &goal.owner, plan_id, now, (full, false));
                    let Some(read) = read.await else {
                        continue;
                    };
                    let last = rules::last_activity(&read.world());
                    worlds.insert(plan_id, read);
                    last
                }
            };
            if rules::quiet(&progress, plan_id, last, now) {
                quiet.push(plan_id);
            }
        }
        listed.push(rules::Open {
            plan_id,
            needs_catch_up: goal.needs_catch_up,
        });
    }
    let mut ready = {
        let mut look = |plan_id: &str, _: bool| match worlds.get(plan_id) {
            Some(read) => rules::watched(read.activity(), &watch),
            None => rules::Activity::default(),
        };
        let mut quiet = |plan_id: &str| quiet.contains(&plan_id);
        rules::due(&watch, &mut progress, now, &listed, &mut look, &mut quiet)
    };
    let from_their_start: Vec<String> = ready
        .iter()
        .filter(|plan_id| python::truthy(&progress["goals"][plan_id.as_str()]["catch_up"]))
        .cloned()
        .collect();
    app.keeper.keep_progress(app, attachment, progress).await;
    if ready.is_empty() {
        return (false, has_open);
    }
    let at_once = config["options"]["max_goals_per_run"].as_i64();
    let at_once = at_once.unwrap_or(GOALS_AT_ONCE).clamp(1, GOALS_AT_ONCE);
    ready.truncate(usize::try_from(at_once).unwrap_or(1));

    // One run of the janitor for all of them: the same goals at the same moment are the
    // same run.
    let request = rules::request_id(janitor, generation.as_i64().unwrap_or(0), &ready, now);
    let named = serde_json::to_string(&ready).unwrap_or_default();
    let digest: String = Sha256::digest(named.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let context = json!({ "input_hash": digest, "target_count": ready.len() });
    if !module_janitor::runtime_policy(app).is_some_and(|live| live == *policy) {
        return (false, has_open);
    }
    // Its agent is on what it is to run on before the run begins: a run ends when its janitor is
    // given another tool.
    let shown = |key: &str| config[key].as_str().unwrap_or_default();
    let tool = tool_of_its_own(app, &effective.model, shown("backend"));
    let (model, effort) = (&effective.model, shown("effort"));
    let readiness_error = agent_runner::ensure_agent(app, IDENTITY, tool, model, effort)
        .await
        .err();
    let begun = app.janitors.with(app, |book, world, now_ms| {
        // The goals were picked from this generation's scope.
        let configured = book.configs.get(janitor)?;
        if Some(configured.generation) != generation.as_u64() {
            return None;
        }
        let mut on = book.eligible(ROLE, world).into_iter();
        let keeper = Some(on.find(|agent_id| agent_id == janitor)?);
        let (request, said) = (json!(request), Some(&context));
        let run = book.begin_run_of(keeper, ROLE, &request, said, None, world, now_ms);
        let run = run.ok().flatten()?;
        let run_id = run["run_id"].as_str()?.to_string();
        if !book.claim_run(&run_id, world, now_ms) {
            return None;
        }
        if policy.locked_fields.contains("model")
            && let Some(row) = book.runs.get_mut(&run_id)
        {
            row.configuration.remove("effective_chain");
            row.configuration
                .insert("model".into(), json!(effective.model));
        }
        Some(run)
    });
    let Some(begun) = begun.await.ok().flatten() else {
        return (false, has_open);
    };
    let frozen = |key: &str| {
        let word = begun["configuration"][key].as_str();
        word.unwrap_or_default().to_string()
    };
    let run = Run {
        run_id: begun["run_id"].as_str().unwrap_or_default().to_string(),
        janitor: begun["agent_id"].as_str().unwrap_or(janitor).to_string(),
        tool: frozen("backend"),
        model: effective.model,
        effort: frozen("effort"),
        policy: policy.clone(),
    };
    if let Some(why) = readiness_error {
        let recorded = app
            .janitors
            .with(app, |book, world, now_ms| {
                let result = json!({"summary":why, "item_count":0, "target_count":ready.len()});
                book.complete_run(
                    &run.run_id,
                    "failed",
                    Some(&result),
                    &why,
                    Some(("failed", why.as_str())),
                    world,
                    now_ms,
                )
            })
            .await;
        if !matches!(recorded, Ok(Ok(_))) {
            eprintln!("clarp-host: could not record Goal keeper readiness failure");
        }
        return (false, has_open);
    }
    let updates = ready.iter().map(|plan_id| {
        let full = from_their_start.contains(plan_id);
        update(app, &run, plan_id, (now, full))
    });
    let done = futures_util::future::join_all(updates).await;

    // How each ended is written into the keeper's own state, as it is now.
    let mut progress = app.keeper.progress(app, attachment).await;
    if progress["generation"] != generation {
        progress = fresh();
    }
    let settled = app.clock.now_ms();
    for goal in &done {
        rules::settle(
            &mut progress,
            &goal.plan_id,
            goal.outcome,
            settled,
            &goal.error,
        );
        if matches!(goal.outcome, "updated" | "skipped") {
            rules::look_again(&mut progress, &goal.plan_id, goal.look_again, settled);
        }
    }
    app.keeper.keep_progress(app, attachment, progress).await;

    let count = |outcome: &str| done.iter().filter(|goal| goal.outcome == outcome).count();
    let (updated, failed) = (count("updated"), count("failed"));
    let changed: usize = done.iter().map(|goal| goal.changed).sum();
    let mut summary = format!(
        "Updated {updated} of {} goals; {changed} step changes",
        ready.len()
    );
    if failed > 0 {
        summary.push_str(&format!("; {failed} failed"));
    }
    let activity = match (failed == ready.len(), changed > 0 || updated > 0) {
        (true, _) => "failed",
        (false, true) => "worked",
        (false, false) => "idle",
    };
    let tokens = done
        .iter()
        .try_fold(0_u64, |total, goal| total.checked_add(goal.tokens?));
    let result = json!({
        "summary": summary, "item_count": updated, "target_count": ready.len(),
        "tokens_used": tokens.filter(|total| *total <= 1_000_000_000_000),
        "all_skipped": count("skipped") == done.len(),
    });
    let told = app.janitors.with(app, |book, world, now_ms| {
        let (outcome, error) = match activity {
            "failed" => ("failed", summary.as_str()),
            _ => ("completed", ""),
        };
        let said = Some((activity, summary.as_str()));
        book.complete_run(
            &run.run_id,
            outcome,
            Some(&result),
            error,
            said,
            world,
            now_ms,
        )
    });
    // A run whose end is not written stays open in the book until it expires.
    match told.await {
        Ok(Ok(_)) => {}
        Ok(Err(refused)) => eprintln!(
            "clarp-host: the end of goal keeper run {} was refused: {refused:?}",
            run.run_id
        ),
        Err(why) => eprintln!(
            "clarp-host: the end of goal keeper run {} was not written: {}",
            run.run_id, why.0
        ),
    }
    (true, true)
}

/// One pass over the keepers that are on. One run is made at most, as on the Python Host.
/// Returns `true` when at least one enabled keeper is watching active durable goals.
pub(super) async fn pass(
    app: &App,
    checks: &mut HashMap<String, (Instant, u64, u64, bool)>,
    every: Duration,
) -> (bool, Duration) {
    let Some(policy) = module_janitor::runtime_policy(app) else {
        return (false, every);
    };
    let Ok(_one) = app.keeper.passing.try_lock() else {
        return (true, every);
    };
    let keepers = app.janitors.read(app, |book, world, now_ms| {
        let on = book.eligible(ROLE, world).into_iter();
        let read = on.filter_map(|agent_id| {
            let shown = book.shown(&agent_id, world, now_ms).ok()?;
            let scope = book.configs.get(&agent_id)?.scope.clone();
            Some((agent_id, shown, scope))
        });
        read.collect::<Vec<_>>()
    });
    let keepers = keepers.await.unwrap_or_default();
    checks.retain(|id, _| keepers.iter().any(|(keeper, _, _)| keeper == id));
    let mut has_active_work = false;
    let mut wait = every;
    for (janitor, config, scope) in keepers {
        let (_, cfg) =
            module_janitor::effective(&config, module_janitor::base_seconds(app), &policy);
        if !cfg.enabled {
            continue;
        }
        let interval = module_janitor::interval_override(&config, &cfg, &policy);
        let generation = config["generation"].as_u64().unwrap_or_default();
        let checked = Instant::now();
        if let Some(seconds) = interval {
            let cadence = Duration::from_secs(seconds);
            if let Some(&(last, last_generation, last_interval, active)) = checks.get(&janitor)
                && last_generation == generation
                && last_interval == seconds
                && let Some(remaining) = cadence.checked_sub(last.elapsed())
                && !remaining.is_zero()
            {
                has_active_work |= active;
                wait = wait.min(remaining);
                continue;
            }
            wait = wait.min(cadence);
        }
        let (ran, has_open) = keep_goals(app, &janitor, &config, &scope, &policy).await;
        if let Some(seconds) = interval {
            checks.insert(janitor, (checked, generation, seconds, has_open));
        }
        if ran {
            return (true, wait);
        }
        has_active_work |= has_open;
    }
    (has_active_work, wait)
}

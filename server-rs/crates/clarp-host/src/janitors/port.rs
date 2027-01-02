//! Concrete `App` adapter for [`super::routes::JanitorsPort`] and Host built-in janitor installer.

use axum::Json;
use axum::response::{IntoResponse, Response};
use clarp_kernel::janitors::book::{Asked, Config, World};
use clarp_kernel::janitors::{self as rules, Refused};
use clarp_kernel::python;
use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};

use super::routes::{
    JanitorsPort, as_sent, bad, changed, fields, no_route, refusal, revision, tool_can_change,
    unavailable,
};
use super::{Around, OWN_TOOL, keep_or_undo};
use crate::agent::Unavailable;
use crate::agent_transit::Change;
use crate::edge::App;
use crate::features::janitor_defaults::{self, JanitorDefaults, Tier};
use crate::fleet::{Amend, JanitorSeed, Member, NotMade};

fn show(app: &App, mut job: Value) -> Value {
    if job["template_id"] == rules::SEATS_JOB
        && let Some(reason) = app.switcher_unavailable()
    {
        job["health"] = json!("needs_attention");
        job["last_error"] = json!(reason);
    }
    as_sent(job)
}

impl JanitorsPort for App {
    fn switcher_unavailable(&self) -> Option<&'static str> {
        crate::seats::bundled::reason(self)
    }

    fn now_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    fn list_janitors(&self) -> BoxFuture<'_, Result<Vec<Value>, Unavailable>> {
        Box::pin(async move {
            let mut rows = self
                .janitors
                .read(self, |book, world, now_ms| {
                    let shown = book.listed(world).into_iter();
                    let shown = shown.filter_map(|id| book.shown(&id, world, now_ms).ok());
                    shown.map(|job| show(self, job)).collect::<Vec<Value>>()
                })
                .await?;
            rows.extend(crate::features::plugins::contacts::listed(self).await?);
            Ok(rows)
        })
    }

    fn get_janitor(
        &self,
        key: String,
    ) -> BoxFuture<'_, Result<Result<Value, Refused>, Unavailable>> {
        Box::pin(async move {
            let shown = self
                .janitors
                .read(self, |book, world, now_ms| book.shown(&key, world, now_ms))
                .await?;
            match shown {
                Ok(janitor) => Ok(Ok(show(self, janitor))),
                Err(refused) => {
                    let row = crate::features::plugins::contacts::listed(self)
                        .await?
                        .into_iter()
                        .find(|r| r["session"] == key || r["agent_id"] == key);
                    Ok(row.ok_or(refused))
                }
            }
        })
    }

    fn effective_model_chain(
        &self,
        key: String,
    ) -> BoxFuture<'_, Result<Option<Value>, Unavailable>> {
        Box::pin(async move {
            self.janitors
                .read(self, |book, world, _| {
                    let agent = world.agent(&key)?;
                    let config = book.configs.get(&agent.agent_id)?;
                    Some(book.model_policy.effective(&key, &agent, config))
                })
                .await
        })
    }

    fn installed(
        &self,
        row: Value,
        who: Option<axum::Extension<crate::edge::Principal>>,
        headers: http::HeaderMap,
        action: crate::features::plugins::bridge::Action,
    ) -> BoxFuture<'_, Response> {
        Box::pin(crate::features::plugins::bridge::respond(
            self, row, who, headers, action,
        ))
    }
    fn list_runs(
        &self,
        key: String,
        limit: i64,
    ) -> BoxFuture<'_, Result<Result<Vec<Value>, Refused>, Unavailable>> {
        Box::pin(async move {
            let read = self
                .janitors
                .read(self, |book, world, _| book.runs_of(&key, limit, world))
                .await?;
            match read {
                Ok(mut runs) => {
                    for run in &mut runs {
                        if run["configuration"]["template_id"] == clarp_kernel::goals::keeper::ROLE
                            && let Some(result) = run["demand_result"].as_object_mut()
                        {
                            // The module reads usage metadata from the book. Keep the legacy
                            // run result in its existing shape for callers of this route.
                            result.remove("tokens_used");
                            result.remove("all_skipped");
                        }
                    }
                    crate::keeper::with_receipts(self, &mut runs).await;
                    Ok(Ok(runs))
                }
                Err(refused) => Ok(Err(refused)),
            }
        })
    }

    fn create_janitor(&self, asked: Asked) -> BoxFuture<'_, Response> {
        Box::pin(async move {
            let key = match asked.get("session") {
                Some(Value::String(session)) => python::strip(session).to_string(),
                Some(Value::Null | Value::Bool(false)) | None => String::new(),
                Some(other) => other.to_string(),
            };
            let mut request = None;
            let key = if key.is_empty() {
                let request_id = asked.get("request_id").cloned().unwrap_or(Value::Null);
                let said = Value::Object(asked.clone());
                let begun = match self.janitors.begin(self, &request_id, &said).await {
                    Ok(Ok(begun)) => begun,
                    Ok(Err(refused)) => return refusal(&refused),
                    Err(why) => return unavailable(&why),
                };
                if begun.completed {
                    let answered = begun.response.unwrap_or(Value::Null);
                    return Json(json!({ "janitor": as_sent(answered) })).into_response();
                }
                if begun.agent_id.is_none() {
                    let who = &begun.identity;
                    let seed = JanitorSeed {
                        agent_id: None,
                        session: begun.session.clone(),
                        persona: who.persona.clone(),
                        backend: who.backend.clone(),
                        cwd: who.cwd.clone(),
                        model: who.model.clone(),
                        effort: who.effort.clone(),
                    };
                    let made = match self.fleet.make_janitor(seed).await {
                        Ok(Ok(made)) => made,
                        Ok(Err(not_made)) => {
                            let why = match not_made {
                                NotMade::Refused(why) => why,
                                NotMade::Occupied { session, .. } => {
                                    format!("The session {session} belongs to another agent")
                                }
                                NotMade::Told(told) => told.message,
                            };
                            return refusal(&Refused::new(409, "creation_conflict", why));
                        }
                        Err(why) => return unavailable(&why),
                    };
                    if let Err(why) = self
                        .janitors
                        .update(self, |book, _, _| {
                            book.creation_made(&begun.request_id, &made.agent_id);
                        })
                        .await
                    {
                        return unavailable(&why);
                    }
                }
                request = Some(begun.request_id.clone());
                begun.session
            } else {
                key
            };
            let job = fields(&asked, clarp_janitors::CREATE_FIELDS);
            let janitor = match self
                .janitors
                .change(self, &key, |book, world, now_ms| {
                    book.create(&key, &job, world, now_ms)
                })
                .await
            {
                Ok(Ok(janitor)) => janitor,
                Ok(Err(refused)) => return refusal(&refused),
                Err(why) => return unavailable(&why),
            };
            let janitor = match request {
                None => janitor,
                Some(request_id) => match self
                    .janitors
                    .update(self, |book, world, now_ms| {
                        book.complete_creation(&request_id, &key, world, now_ms)
                    })
                    .await
                {
                    Ok((Ok(janitor), _)) => janitor,
                    Ok((Err(refused), _)) => return refusal(&refused),
                    Err(why) => return unavailable(&why),
                },
            };
            changed(self);
            Json(json!({ "janitor": as_sent(janitor) })).into_response()
        })
    }

    fn change_janitor(&self, key: String, action: String, asked: Asked) -> BoxFuture<'_, Response> {
        Box::pin(async move {
            let agent = match self
                .janitors
                .read(self, |book, world, now_ms| book.shown(&key, world, now_ms))
                .await
            {
                Ok(Ok(janitor)) => janitor,
                Ok(Err(refused)) => return refusal(&refused),
                Err(why) => return unavailable(&why),
            };
            if agent["template_id"] == clarp_kernel::goals::keeper::ROLE
                && let Err(refused) =
                    crate::features::goals::module_janitor::legacy_policy(self, &action, &asked)
            {
                return refusal(&refused);
            }
            let seen = match revision(asked.get("expected_revision")) {
                Ok(seen) => seen,
                Err(why) => return bad(why),
            };
            let done = match action.as_str() {
                "configure" => {
                    let job = fields(&asked, clarp_janitors::CONFIGURE_FIELDS);
                    let another =
                        clarp_janitors::is_backend_change_requested(&job, &agent["backend"]);
                    if another && !tool_can_change(self, &key) {
                        return refusal(&Refused::new(
                            400,
                            "invalid_janitor",
                            "Unsupported Janitor backend",
                        ));
                    }
                    self.janitors
                        .change(self, &key, |book, world, now_ms| {
                            book.configure(&key, &seen, &job, world, now_ms)
                        })
                        .await
                }
                "reset-defaults" => {
                    self.janitors
                        .change(self, &key, |book, world, now_ms| {
                            book.reset_defaults(&key, &seen, world, now_ms)
                        })
                        .await
                }
                "enabled" => {
                    let Some(Value::Bool(on)) = asked.get("enabled") else {
                        return bad("enabled must be true or false");
                    };
                    let on = *on;
                    let job = agent["template_id"].as_str().unwrap_or_default();
                    if on && let Err(told) = check_runtime(self, job) {
                        return refusal(&told);
                    }
                    if on && let Err(why) = settle(self, &key).await {
                        return unavailable(&why);
                    }
                    self.janitors
                        .change(self, &key, |book, world, now_ms| {
                            book.set_enabled(&key, &seen, on, world, now_ms)?;
                            Ok(Vec::new())
                        })
                        .await
                }
                "release" => {
                    let successor = (
                        asked.get("successor_session"),
                        asked.get("successor_revision"),
                    );
                    return match self
                        .janitors
                        .change(self, &key, |book, world, now_ms| {
                            book.release(&key, &seen, successor, world, now_ms)
                        })
                        .await
                    {
                        Ok(Ok(janitor)) => {
                            changed(self);
                            let told = json!({
                                "janitor": as_sent(janitor),
                                "cancellation_pending": false
                            });
                            Json(told).into_response()
                        }
                        Ok(Err(refused)) => refusal(&refused),
                        Err(why) => unavailable(&why),
                    };
                }
                "adopt-options" => {
                    let options = asked.get("options").cloned().unwrap_or(Value::Null);
                    return match self
                        .janitors
                        .change(self, &key, |book, world, now_ms| {
                            book.adopt_options(&key, &seen, &options, world, now_ms)?;
                            Ok(Vec::new())
                        })
                        .await
                    {
                        Ok(Ok(janitor)) => {
                            changed(self);
                            Json(json!({ "janitor": as_sent(janitor) })).into_response()
                        }
                        Ok(Err(refused)) => refusal(&refused),
                        Err(why) => unavailable(&why),
                    };
                }
                _ => return no_route("action"),
            };
            match done {
                Ok(Ok(janitor)) => {
                    changed(self);
                    let pending = janitor["cancellation_pending"] == true;
                    let told = json!({
                        "janitor": as_sent(janitor),
                        "cancellation_pending": pending
                    });
                    Json(told).into_response()
                }
                Ok(Err(refused)) => refusal(&refused),
                Err(why) => unavailable(&why),
            }
        })
    }

    fn remove_janitor(
        &self,
        key: String,
        seen: Value,
    ) -> BoxFuture<'_, Result<Result<Value, Refused>, Unavailable>> {
        Box::pin(async move {
            let removed = self
                .janitors
                .change(self, &key, |book, world, now_ms| {
                    book.remove(&key, &seen, world, now_ms)
                })
                .await?;
            if removed.is_ok() {
                changed(self);
            }
            Ok(removed)
        })
    }

    fn read_run_context(
        &self,
        run_id: String,
    ) -> BoxFuture<'_, Result<Result<Value, Refused>, Unavailable>> {
        Box::pin(async move {
            self.janitors
                .read(self, |book, world, _| book.context(&run_id, world))
                .await
        })
    }

    fn report_run_activity(
        &self,
        run_id: String,
        activity: String,
        summary: String,
    ) -> BoxFuture<'_, Result<Result<Value, Refused>, Unavailable>> {
        Box::pin(async move {
            let (result, _) = self
                .janitors
                .update(self, |book, world, _| {
                    book.report(&run_id, &activity, &summary, world)
                })
                .await?;
            if result.is_ok() {
                changed(self);
            }
            Ok(result)
        })
    }

    fn get_policy(&self) -> BoxFuture<'_, Result<Value, Unavailable>> {
        Box::pin(async move {
            self.janitors
                .read(self, |book, _, _| json!(book.model_policy))
                .await
        })
    }

    fn set_policy(
        &self,
        body: Asked,
    ) -> BoxFuture<'_, Result<Result<Value, Refused>, Unavailable>> {
        Box::pin(async move {
            let configuration = body.get("configuration").unwrap_or(&Value::Null);
            if clarp_janitors::policy_mentions_provider(
                configuration,
                clarp_backend::agy_acp::ID,
                clarp_backend::canonical_id,
            ) {
                self.models.found_once(self.clock.now_ms()).await;
            }
            self.janitors
                .with(self, |book, world, _| {
                    book.model_policy.configure(
                        configuration,
                        body.get("expected_revision").unwrap_or(&Value::Null),
                        world,
                        &book.configs,
                    )
                })
                .await
        })
    }

    fn get_defaults(&self) -> BoxFuture<'_, Result<Value, Unavailable>> {
        Box::pin(async move { Ok(janitor_defaults::with_readiness(self).await) })
    }

    fn set_defaults(
        &self,
        body: Asked,
    ) -> BoxFuture<'_, Result<Result<Value, Refused>, Unavailable>> {
        Box::pin(async move {
            match janitor_defaults::write(self, &body).await {
                Ok(deep_changed) => {
                    changed(self);
                    if deep_changed {
                        crate::proactive::runtime_changed(self);
                    }
                    Ok(Ok(janitor_defaults::with_readiness(self).await))
                }
                Err((status, msg)) => Ok(Err(Refused::new(
                    status.as_u16(),
                    "invalid_janitor_defaults",
                    msg,
                ))),
            }
        })
    }
}

pub(super) fn check_runtime(app: &App, job: &str) -> Result<(), Refused> {
    let reason = app.switcher_unavailable();
    let seats = reason.is_none();
    if rules::runs_here(job, seats) {
        Ok(())
    } else {
        Err(Refused::new(
            503,
            "janitor_runtime_unavailable",
            rules::cannot_run(seats),
        ))
    }
}

/// Which provider a job is run by on a tool, as the janitor's settings keep it.
fn run_by(role: &str, job: &Value, backend: &str) -> Result<Map<String, Value>, Refused> {
    let (wanted, plain) = clarp_janitors::builtin_execution_candidates(job, backend);
    rules::execution(role, Some(&wanted), backend)
        .or_else(|_| rules::execution(role, Some(&plain), backend))
}

/// Puts a janitor on the tool, the model and the effort it is to run on now. One that holds a
/// conversation with its old tool begins a new one: every trigger says all there is to know. One at
/// work, or with messages waiting, stays as it is, on the model of the tool it has, until it is
/// asked again. Its settings say which provider runs it and change with its tool: a later change
/// of its model alone is refused where the two differ, and it is given no run.
pub(crate) async fn put_on(
    app: &App,
    member: &Member,
    next: &JanitorDefaults,
) -> Result<(), Unavailable> {
    let agent_id = &member.record.agent_id;
    let another = member.record.backend != next.backend;
    let on = member.agent.view().backend;
    if another && on != next.backend && !tool_can_change(app, agent_id) {
        let change = Change::afresh(on, &next.backend, &next.model, &next.effort);
        if let Err(refused) = member.agent.change_tool(change).await? {
            eprintln!(
                "clarp-host: janitor {} stays on {on} for now: {refused:?}",
                member.record.session
            );
            return Ok(());
        }
    }
    let amend = Amend::ToolChanged {
        backend: next.backend.clone(),
        model: next.model.clone(),
        effort: next.effort.clone(),
    };
    let amended = app.fleet.amend_any(agent_id.clone(), amend).await?;
    if amended.is_err() {
        super::not_amended(app, amended);
        return Ok(());
    }
    if !another {
        return Ok(());
    }
    let mut held = app.janitors.held(app).await?;
    let Some(book) = held.as_mut() else {
        return Ok(());
    };
    let before = book.clone();
    if let Some(kept) = book.configs.get_mut(agent_id)
        && let Ok(job) = rules::template(&kept.template_id)
        && let Ok(execution) = run_by(&kept.template_id, job, &next.backend)
    {
        kept.execution = execution;
    }
    if *book != before {
        keep_or_undo(app, &before, book).await?;
    }
    Ok(())
}

/// Moves a janitor that follows its tier off a tool this computer has not got, as it is turned
/// on: the Host installs its janitors before the user has installed any agent CLI.
async fn settle(app: &App, key: &str) -> Result<(), Unavailable> {
    let directory = app.fleet.directory();
    let Some(member) = directory.janitor(key).cloned() else {
        return Ok(());
    };
    let Some((tier, next)) = janitor_defaults::instead(app, &member.record) else {
        return Ok(());
    };
    janitor_defaults::remember(app, &member.record, tier).await;
    put_on(app, &member, &next).await
}

/// The janitors a Host installs for itself, each once: an agent of its own for each job,
/// under the id and the session name it has on every Host, paused. Run when the Host
/// starts; what is installed already is left as its owner set it.
pub async fn install(app: &App, roles: &[String]) -> Result<(), Unavailable> {
    install_enabled(app, roles, false).await
}

/// The owning module chooses the initial state only on first installation.
pub(crate) async fn install_enabled(
    app: &App,
    roles: &[String],
    enabled: bool,
) -> Result<(), Unavailable> {
    let mut held = app.janitors.held(app).await?;
    let Some(book) = held.as_mut() else {
        return Ok(());
    };
    if roles
        .iter()
        .all(|role| book.builtins.values().any(|installed| installed == role))
    {
        return Ok(());
    }
    let before = book.clone();
    let now_ms = app.clock.now_ms();
    for role in roles {
        if book.builtins.values().any(|installed| installed == role) {
            continue;
        }
        let Ok(job) = rules::template(role) else {
            continue;
        };
        let Some(agent_id) = rules::own_id(role) else {
            continue;
        };
        let defaults = janitor_defaults::read(app, Tier::of_role(role));
        let recommended = if !defaults.backend.is_empty() {
            defaults.backend.as_str()
        } else {
            job["recommended_backend"].as_str().unwrap_or(OWN_TOOL)
        };
        let has = clarp_backend::by_id(recommended).is_some();
        let backend = clarp_janitors::resolve_builtin_backend(recommended, has);
        let word = |key: &str, fallback: &str| {
            job[key]
                .as_str()
                .filter(|s| has && !s.trim().is_empty())
                .unwrap_or(fallback)
                .to_string()
        };
        let Ok(execution) = run_by(role, job, backend) else {
            continue;
        };
        let directory = app.fleet.directory();
        let name_taken = directory.anyone(&format!("clarp-{role}")).is_some();
        let session = clarp_janitors::builtin_session_name(role, agent_id, name_taken);
        // One that reads its default at every run is given no copy of it to keep.
        let copied = !janitor_defaults::follows_at_run(role);
        let copy = |of_tier: &str| {
            if copied {
                of_tier.to_owned()
            } else {
                String::new()
            }
        };
        let seed = JanitorSeed {
            agent_id: Some(agent_id.to_string()),
            session,
            persona: job["name"].as_str().unwrap_or(role).to_string(),
            backend: backend.to_string(),
            cwd: String::new(),
            model: word("recommended_model", &copy(&defaults.model)),
            effort: word("recommended_effort", &copy(&defaults.effort)),
        };
        // The fleet write can survive a crash before the janitors' book commit.
        let existing = directory
            .janitor(agent_id)
            .filter(|m| m.record.agent_id == agent_id && m.record.is_janitor);
        let made = match if let Some(existing) = existing {
            Ok(Ok(existing.record.clone()))
        } else {
            app.fleet.make_janitor(seed).await
        } {
            Ok(made) => made,
            // Those before it are not in the book that is kept: the next start installs them.
            Err(why) => {
                *book = before;
                return Err(why);
            }
        };
        let made = match made {
            Ok(made) => made,
            Err(why) => {
                eprintln!("clarp-host: the janitor {role} was not installed: {why:?}");
                continue;
            }
        };
        let asked = clarp_janitors::builtin_attachment_seeds(role, job);
        let mut world = Around::new(app);
        let mut keeping = Installing { world: &mut world };
        let Ok(taken) = rules::attachment_values(&json!(asked), &made.agent_id, role, &mut keeping)
        else {
            continue;
        };
        let options = clarp_janitors::builtin_default_options(role, job);
        let config = Config {
            template_id: role.clone(),
            enabled,
            revision: 1,
            generation: 1,
            execution,
            options,
            created_at: now_ms,
            updated_at: now_ms,
            ..Config::default()
        };
        book.install(role, &made.agent_id, config, taken);
    }
    if *book != before {
        keep_or_undo(app, &before, book).await?;
    }
    Ok(())
}

struct Installing<'a, 'b> {
    world: &'a mut Around<'b>,
}

impl rules::Kept for Installing<'_, '_> {
    fn attachment_free(&self, _attachment_id: &str, _agent_id: &str) -> bool {
        true
    }

    fn zone(&self, name: &str) -> bool {
        self.world.zone(name)
    }

    fn draw(&mut self) -> String {
        self.world.draw()
    }
}

/// The job each janitor has, by the agent's id: for whoever shows a janitor's row.
pub async fn jobs(app: &App) -> std::collections::BTreeMap<String, String> {
    let jobs = app.janitors.read(app, |book, _, _| {
        let all = book.configs.iter();
        all.map(|(id, config)| (id.clone(), config.template_id.clone()))
            .collect()
    });
    jobs.await.unwrap_or_default()
}

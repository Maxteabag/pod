//! Active Host workspaces. Each visit owns its response queue and PTY lifetime.
mod explorer;
mod shell;

use crate::{App, AppWindow, HubBridge, HubLine, HubRow, control::bindings::*};
use clarp_core::tr;
use clarp_net::{ApiClient, ApiReply, ReplyScope};
use clarp_presenter::hubs::{self as vm, Line, Row, array, field};
use serde_json::Value;
use slint::{ComponentHandle, ModelRc, SharedString};
use std::{
    cell::RefCell,
    sync::mpsc,
    time::{Duration, Instant},
};

struct Visit {
    /// Which opening of the page this is: a late picture of an earlier one
    /// is not shown.
    visit: uuid::Uuid,
    scope: ReplyScope,
    api: ApiClient,
    rx: mpsc::Receiver<ApiReply>,
    page: String,
    rows: Vec<Row>,
    selected: String,
    filter: &'static str,
    session: String,
    path: String,
    root: String,
    pending: usize,
    refresh: Instant,
    failed: bool,
    shell: Option<shell::Shell>,
    _timer: slint::Timer,
}
thread_local! {static VISIT:RefCell<Option<Visit>>=const {RefCell::new(None)};}

fn lines(v: &[Line]) -> ModelRc<HubLine> {
    ModelRc::from(
        v.iter()
            .map(|(label, note, marker)| HubLine {
                label: label.as_str().into(),
                note: note.as_str().into(),
                marker: marker.as_str().into(),
            })
            .collect::<Vec<_>>()
            .as_slice(),
    )
}
fn view(r: &Row) -> HubRow {
    HubRow {
        key: r.key.as_str().into(),
        title: r.title.as_str().into(),
        subtitle: r.subtitle.as_str().into(),
        status: match r.notable() {
            "" => SharedString::new(),
            code => vm::state_label(code).into(),
        },
        meta: r.meta.as_str().into(),
        progress: r.progress,
        tone: r.tone.as_str().into(),
        kind: r.kind.into(),
        summary: r.summary.as_str().into(),
        session: r.session.as_str().into(),
        checkpoint: r.checkpoint.as_str().into(),
        wake: r.wake.as_str().into(),
        operation: vm::state_label(r.operation).into(),
        reason: r.reason.as_str().into(),
        resumes: r.operation == "Resume",
        copyable: !r.details.is_empty(),
    }
}
/// The page's filters or places, as codes.
fn choices(page: &str) -> &'static [&'static str] {
    match page {
        "goals" => &["All", "Active", "Blocked", "Paused", "Completed"],
        "janitors" => &["All", "Active", "Failed", "Paused"],
        "explorer" => &["Home", "GIT", "Shared"],
        _ => &[],
    }
}
/// The filter a page opens with. Explorer's choices are places to go, not a
/// filter: every row of a folder shows.
fn first_filter(page: &str) -> &'static str {
    match page {
        "explorer" => "",
        _ => choices(page).first().copied().unwrap_or_default(),
    }
}
/// The filter for what cannot go on without the user.
fn waiting(page: &str) -> &'static str {
    match page {
        "goals" => "Blocked",
        "janitors" => "Failed",
        _ => "",
    }
}
fn show_choices(b: &HubBridge, page: &str, current: &str) {
    let codes = choices(page);
    let model = |words: Vec<SharedString>| ModelRc::from(words.as_slice());
    b.set_choice_labels(model(
        codes.iter().map(|c| vm::state_label(c).into()).collect(),
    ));
    b.set_choice_ids(model(codes.iter().map(|c| (*c).into()).collect()));
    b.set_choice_index(codes.iter().position(|c| *c == current).unwrap_or(0) as i32);
}
/// What went wrong in words. What the computer said is about a request, not
/// about the page, so the page's own sentence stands in for it.
fn trouble(page: &str) -> String {
    match page {
        // i18n: Explorer, a folder could not be listed
        "explorer" => tr!("This folder can’t be opened."),
        // i18n: Computer terminal, the connection to it failed or ended; a "Try again" button follows
        "terminal" => tr!("The terminal couldn’t be opened."),
        // i18n: Processes, the list could not be loaded; a "Try again" button follows
        "processes" => tr!("Processes couldn’t be loaded."),
        // i18n: Goals and Janitors, the list could not be loaded; a "Try again" button follows
        _ => tr!("This list couldn’t be loaded."),
    }
}
impl Visit {
    fn render(&mut self, b: &HubBridge, auto: bool) {
        let query = b.get_query().trim().to_lowercase();
        let filter = self.filter;
        let waits = waiting(&self.page);
        let count = self.rows.iter().filter(|r| r.status == waits).count();
        b.set_waiting(if waits.is_empty() { 0 } else { count as i32 });
        b.set_only_waiting(!waits.is_empty() && filter == waits);
        let visible: Vec<_> = self
            .rows
            .iter()
            .filter(|r| r.matches(filter, &query))
            .collect();
        let item = visible.iter().find(|r| r.key == self.selected).or_else(|| {
            if auto && self.page != "explorer" {
                visible.first()
            } else {
                None
            }
        });
        if let Some(r) = item {
            self.selected.clone_from(&r.key);
            b.set_item(view(r));
            b.set_first(lines(&r.first));
            b.set_second(lines(&r.second));
        } else {
            b.set_item(Default::default());
        }
        crate::model_sync::sync_model_rc(
            &b.get_rows(),
            visible.into_iter().map(view).collect(),
            |m| b.set_rows(m),
        );
    }
    fn jobs(&mut self, app: &App, b: &HubBridge) {
        let e = app.engine.borrow();
        let now = chrono::Utc::now().timestamp_millis();
        self.rows = e
            .background_jobs()
            .iter()
            .filter_map(Value::as_object)
            .map(|job| {
                let j = clarp_presenter::processes::project_job_row(&*e, job, now, true);
                let status = job
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                Row {
                    key: j.id,
                    title: j.title,
                    subtitle: j.detail,
                    meta: j.elapsed,
                    summary: if j.outcome.is_empty() { j.silence } else { j.outcome },
                    status: status.into(),
                    tone: if clarp_presenter::processes::is_active_job(status) {
                        "live"
                    } else if matches!(status, "failed" | "killed") {
                        "bad"
                    } else {
                        "quiet"
                    }
                    .into(),
                    ..Default::default()
                }
            })
            .collect();
        let failed = !e.background_jobs_error().is_empty();
        drop(e);
        b.set_problem(if failed { trouble("processes").into() } else { SharedString::new() });
        self.render(b, true);
        if let Some(w) = crate::window() {
            crate::motion::sync(app, &w);
        }
    }
    fn load(&mut self, app: &App, b: &HubBridge) {
        self.refresh = Instant::now();
        self.failed = false;
        b.set_note("".into());
        // The jobs are the engine's own list, which says itself when a read
        // failed: clearing it here would blink on every refresh.
        if self.page != "processes" {
            b.set_problem("".into());
        }
        match self.page.as_str() {
            "terminal" => {
                self.shell = Some(shell::start(app, b));
                return;
            }
            "processes" => {
                app.engine.borrow_mut().load_background_jobs();
                self.jobs(app, b);
                return;
            }
            "goals" => {
                self.rows.clear();
                let e = app.engine.borrow();
                for session in e.workspace_sessions() {
                    self.pending += 1;
                    self.api.get(
                        &format!("plan:{session}"),
                        "/task-plans",
                        &[("session", session)],
                    );
                }
                if self.pending == 0 {
                    self.render(b, false);
                    // i18n: Goals, the computer has no agents
                    b.set_note(tr!("No agents on this computer").into());
                    return;
                }
            }
            "janitors" => {
                self.pending = 1;
                self.rows.clear();
                self.api.get("list", "/janitors", &[]);
                if app.engine.borrow().modules().offered == Some(true) {
                    self.pending += 1;
                    self.api.read_module("workers", "intentions");
                }
            }
            "explorer" => {
                if self.session.is_empty() {
                    // i18n: Explorer, the computer has no agents, so no folder can be opened
                    b.set_note(tr!("Files need an agent on this computer.").into());
                    return;
                }
                self.pending = 1;
                self.directory(b);
            }
            _ => return,
        }
        b.set_busy(true);
        b.set_note(tr!("Loading…").into());
    }
    fn receive(&mut self, app: &App, b: &HubBridge, reply: ApiReply) {
        let (tag, v) = match reply {
            ApiReply::Json { tag, object } => (tag, Value::Object((*object).clone())),
            ApiReply::Failed { tag, message, .. } => {
                eprintln!("Hub: {tag}: {message}");
                if let Some(path) = tag.strip_prefix("file:") {
                    if self.selected == path {
                        // i18n: Explorer, a file could not be read
                        b.set_content(tr!("This file can’t be shown.").into());
                    }
                    return;
                }
                self.failed = true;
                b.set_note("".into());
                b.set_problem(trouble(&self.page).into());
                (tag, Value::Null)
            }
            _ => return,
        };
        if tag.starts_with("file:") {
            if tag.strip_prefix("file:") == Some(&self.selected) && v["content"].is_string() {
                b.set_content(field(&v, "content").into());
                b.set_readable(true);
            }
            return;
        }
        self.pending = self.pending.saturating_sub(1);
        if let Some(session) = tag.strip_prefix("plan:") {
            let name = app.engine.borrow().chat_name(session);
            self.rows
                .extend(array(&v, "plans").filter_map(|p| vm::goal(session, &name, p)));
        } else if tag == "list" {
            self.rows.extend(array(&v, "janitors").map(vm::janitor));
            for r in &self.rows {
                if let Some(path) = vm::janitor_path(&r.session, "runs") {
                    self.pending += 1;
                    self.api
                        .get(&format!("runs:{}", r.session), &path, &[("limit", "30")]);
                }
            }
        } else if let Some(session) = tag.strip_prefix("runs:") {
            if let Some(r) = self.rows.iter_mut().find(|r| r.key == session) {
                let (lines, ids) = vm::runs(&v);
                r.second = lines;
                if !ids.is_empty() {
                    r.details = format!("{}\n{ids}", r.details);
                }
            }
        } else if tag == "workers" {
            self.rows.extend(vm::workers(&v));
        } else if tag == "sweep" && v["accepted"] == true {
            b.set_busy(false);
            // i18n: Janitors, the review was started by hand
            b.set_note(tr!("Review started.").into());
            self.refresh = Instant::now();
            return;
        } else if tag == "dir" {
            self.files(b, &v);
        } else if tag == "change" && !self.failed {
            self.load(app, b);
            return;
        }
        if self.pending == 0 {
            if self.page == "goals" {
                self.rows.sort_by_key(|r| std::cmp::Reverse(r.updated));
                if let Some(w) = crate::window() {
                    let count = self
                        .rows
                        .iter()
                        .filter(|r| matches!(r.status.as_str(), "Active" | "Blocked"))
                        .count();
                    crate::composition::set_goal_badge(&w, count);
                }
            }
            if self.page == "janitors" {
                self.rows.sort_by_cached_key(|r| r.title.to_lowercase());
            }
            self.render(b, true);
            b.set_busy(false);
            if !self.failed {
                b.set_note("".into());
            }
        }
    }
}
fn clear(b: &HubBridge) {
    b.set_page("".into());
    b.set_content("".into());
    b.set_command("".into());
    b.set_connected(false);
    b.set_preview(Default::default());
    b.set_readable(false);
    b.set_rows(Default::default());
    b.set_item(Default::default());
    b.set_first(Default::default());
    b.set_second(Default::default());
    b.set_crumbs(Default::default());
    b.set_query("".into());
    b.set_busy(false);
    b.set_note("".into());
    b.set_problem("".into());
    b.set_waiting(0);
}
pub fn processes_changed(app: &App, w: &AppWindow) {
    if w.get_surface() != "processes" {
        return;
    }
    VISIT.with_borrow_mut(|visit| {
        if let Some(s) = visit
            && s.page == "processes"
            && app.engine.borrow().workspace_scope() == s.scope
        {
            s.jobs(app, &w.global::<HubBridge>());
        }
    });
}

pub fn reconcile(app: &App, w: &AppWindow) {
    let b = w.global::<HubBridge>();
    VISIT.with_borrow_mut(|visit| {
        if visit.as_ref().is_some_and(|s| {
            w.get_surface() != s.page.as_str() || app.engine.borrow().workspace_scope() != s.scope
        }) {
            if visit
                .as_ref()
                .is_some_and(|s| w.get_surface() == s.page.as_str())
            {
                w.set_surface("chats".into());
            }
            *visit = None;
            clear(&b);
        }
    });
}
/// The picture `key` was decoded, or none could be: shown if it is still the
/// one picked.
fn show_picture(visit: uuid::Uuid, key: &str, image: Option<slint::Image>) {
    let Some(w) = crate::window() else { return };
    if !VISIT.with_borrow(|v| v.as_ref().is_some_and(|s| s.visit == visit && s.selected == key)) {
        return;
    }
    let b = w.global::<HubBridge>();
    match image {
        Some(image) => {
            b.set_preview(image);
            b.set_content("".into());
            b.set_readable(true);
        }
        // i18n: Explorer, a picture could not be read
        None => b.set_content(tr!("This image can’t be shown.").into()),
    }
}
fn tick() {
    let (Some(app), Some(w)) = (crate::app(), crate::window()) else {
        return;
    };
    reconcile(&app, &w);
    VISIT.with_borrow_mut(|visit| {
        let Some(s) = visit else { return };
        let b = w.global::<HubBridge>();
        while let Ok(reply) = s.rx.try_recv() {
            s.receive(&app, &b, reply);
        }
        if let Some(shell) = &mut s.shell {
            shell.poll(&b);
        }
        let period = match s.page.as_str() {
            "processes" => 3,
            "janitors" | "goals" => 30,
            _ => return,
        };
        if !s.failed && s.pending == 0 && s.refresh.elapsed() >= Duration::from_secs(period) {
            s.load(&app, &b);
        }
    });
}
pub fn open(app: &App, w: &AppWindow, page: &str) {
    w.set_surface(page.into());
    crate::updates_view::clear_if_hidden(w);
    crate::artifacts_library_view::clear_if_hidden(w);
    crate::intentions_view::clear_if_hidden(w);
    crate::dashboards_view::clear_if_hidden(w);
    crate::org_view::clear_if_hidden(w);
    crate::motion::sync(app, w);
    VISIT.set(None);
    let b = w.global::<HubBridge>();
    clear(&b);
    b.set_page(page.into());
    show_choices(&b, page, "");
    b.set_waiting_label(match waiting(page) {
        "" => SharedString::new(),
        code => vm::state_label(code).into(),
    });
    let e = app.engine.borrow();
    b.set_host(e.server_name().into());
    let (tx, rx) = mpsc::channel();
    let Some(api) = e.workspace_client(move |reply| {
        let _ = tx.send(reply);
    }) else {
        b.set_note(tr!("Connect to a computer first.").into());
        return;
    };
    let session = e
        .workspace_sessions()
        .find(|s| *s == e.selected_session())
        .or_else(|| e.workspace_sessions().next())
        .unwrap_or_default()
        .to_owned();
    let scope = e.workspace_scope();
    drop(e);
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(80), tick);
    let mut s = Visit {
        visit: uuid::Uuid::new_v4(),
        scope,
        api,
        rx,
        page: page.into(),
        session,
        selected: String::new(),
        filter: first_filter(page),
        rows: vec![],
        root: String::new(),
        path: String::new(),
        pending: 0,
        failed: false,
        refresh: Instant::now(),
        shell: None,
        _timer: timer,
    };
    s.load(app, &b);
    VISIT.set(Some(s));
}
pub fn select_plan(w: &AppWindow, key: &str) {
    VISIT.with_borrow_mut(|v| {
        if let Some(s) = v {
            s.selected = key.into();
            s.render(&w.global::<HubBridge>(), false);
        }
    });
}
pub fn wire(w: &AppWindow) {
    w.global::<HubBridge>().bind_hub_action(handle);
}
fn handle(verb: SharedString, arg: SharedString) {
    let (Some(app), Some(w)) = (crate::app(), crate::window()) else {
        return;
    };
    let b = w.global::<HubBridge>();
    if verb == "close" {
        crate::commands::run(&app, &w, "chats");
        return;
    }
    reconcile(&app, &w);
    let mut route = None;
    VISIT.with_borrow_mut(|visit| {
        let Some(s) = visit else { return };
        let item = s
            .rows
            .iter()
            .find(|r| r.key == s.selected && b.get_item().key == r.key.as_str());
        match verb.as_str() {
            "refresh" | "retry" if !b.get_busy() => s.load(&app, &b),
            "filter" | "waiting" => {
                let waits = waiting(&s.page);
                let wanted = match verb.as_str() {
                    "waiting" if s.filter != waits => waits,
                    "waiting" => "All",
                    _ => arg.as_str(),
                };
                let Some(code) = choices(&s.page).iter().find(|c| **c == wanted) else {
                    return;
                };
                s.filter = code;
                show_choices(&b, &s.page, code);
                s.render(&b, true);
            }
            "copy-details" => {
                let Some(r) = item else { return };
                b.set_note(
                    if crate::platform::clipboard::copy(&r.details).is_ok() {
                        // i18n: Goals and Janitors, the details were copied
                        tr!("Copied")
                    } else {
                        tr!("The clipboard isn’t available.")
                    }
                    .into(),
                );
            }
            "find" => {
                b.set_query(arg);
                s.render(&b, true);
            }
            "back" => {
                s.selected.clear();
                s.render(&b, false);
            }
            "pick" if s.page != "explorer" => {
                s.selected = arg.to_string();
                s.render(&b, false);
            }
            "sweep"
                if !b.get_busy()
                    && item.is_some_and(|r| {
                        r.key == "module/intentions/hygiene" && r.status == "Active"
                    }) =>
            {
                s.pending = 1;
                b.set_busy(true);
                // i18n: Janitors, the review is being started by hand
                b.set_note(tr!("Starting the review…").into());
                s.api.post_json(
                    "sweep",
                    "/modules/intentions/janitors/hygiene/run",
                    serde_json::json!({}),
                    None,
                );
            }
            "toggle" if !b.get_busy() => {
                let Some(row) = item else { return };
                if let Some((path, body)) = row.change() {
                    s.api.post_json("change", &path, body, None);
                } else if row.kind == "worker"
                    && !row.operation.is_empty()
                    && let Some(worker) = row.key.strip_prefix("module/intentions/")
                {
                    s.api.patch_module_janitor(
                        "change",
                        "intentions",
                        worker,
                        serde_json::json!({"enabled":row.operation=="Resume"}),
                    );
                } else {
                    return;
                }
                s.pending = 1;
                s.failed = false;
                b.set_busy(true);
                b.set_note(
                    {
                        // i18n: Goals and Janitors, a change is being sent
                        tr!("Updating…")
                    }
                    .into(),
                );
            }
            "chat" => {
                let Some(r) = item else { return };
                if app
                    .engine
                    .borrow()
                    .workspace_sessions()
                    .any(|x| x == r.session)
                {
                    route = Some(("chat", r.session.clone()));
                } else {
                    b.set_note(
                        {
                            // i18n: Goals and Janitors, its chat cannot be opened
                            tr!("This chat isn’t on this computer.")
                        }
                        .into(),
                    );
                }
            }
            "job" if s.page == "processes" => {
                if let Some(r) = item {
                    route = Some(("job", r.key.clone()));
                }
            }
            "reference" if s.page == "explorer" => {
                let Some(r) = item else { return };
                let session = app.active_session();
                if app
                    .engine
                    .borrow()
                    .workspace_sessions()
                    .any(|x| x == session)
                {
                    let mut draft = app.active_draft();
                    if !draft.is_empty() {
                        draft.push('\n');
                    }
                    draft.push_str(&format!("{}/{}", s.root, r.key));
                    app.set_draft_at(&app.active_id(), &draft, draft.len());
                    route = Some(("chat", session.to_string()));
                } else {
                    b.set_note(
                        {
                            // i18n: Explorer, adding a file to a message without a chat
                            tr!("Select a chat on this computer first.")
                        }
                        .into(),
                    );
                }
            }
            _ if s.page == "explorer" => s.explore(&app, &b, &verb, &arg),
            _ => {
                if let Some(shell) = &mut s.shell {
                    shell.action(&b, &verb);
                }
            }
        }
    });
    if let Some((kind, id)) = route {
        if kind == "job" {
            crate::processes_view::open_job(&app, &w, &id, false);
        } else {
            crate::updates_view::open_chat(&app, &w, &id);
        }
    }
}

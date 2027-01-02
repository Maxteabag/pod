//! A local dashboard is read from the owner's source tree during preview.
//! The executable bytes are the ones kept with the approved version. An upload
//! never selects this path. The app only receives validated native JSON.
use super::*;
use crate::bound_privacy::LeftOut;
use clarp_dashboards::{ActionRequest, Dashboard, Manifest, Source};
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;

/// Measurements of the review that produced this page, including all
/// successful parts. A missing provider receipt makes the total unknown.
#[derive(Clone, Serialize, Deserialize, Default)]
pub(super) struct Review {
    pub model: String,
    pub passes: usize,
    pub tokens: Option<u64>,
    pub characters: usize,
    pub input_chars: usize,
}
impl Review {
    pub fn empty(&self) -> bool {
        self.passes == 0
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Published {
    pub id: String,
    pub digest: String,
    pub visible: bool,
    pub at: i64,
    pub token: String,
    spec: Value,
    pub state: Value,
    #[serde(default)]
    hidden_at: BTreeMap<String, i64>,
    #[serde(default)]
    published_usage: Vec<(i64, Option<u64>)>,
    #[serde(default)]
    usage_since: Option<i64>,
    pub previous_timer: bool,
    pub switching: bool,
}

pub(super) fn initial(app: &App, s: &mut Installed, page: &package::Dashboard) {
    let choice = crate::pulse_lab::preference(&app.config.data_dir, &page.id).unwrap_or_default();
    s.interval = choice.interval_mins.map(|n| u64::from(n) * 60);
    let selected = choice
        .backend
        .as_deref()
        .filter(|v| !v.is_empty())
        .unwrap_or(&page.default_backend);
    s.backend = clarp_backend::canonical_id(selected).to_owned();
    if s.backend == page.default_backend {
        s.effort = page.default_effort.clone();
    }
    s.model = choice.model.filter(|m| !m.is_empty()).unwrap_or_else(|| {
        if s.backend == page.default_backend {
            page.default_model.clone()
        } else {
            String::new()
        }
    });
}

struct Workspace(PathBuf);
impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) async fn render(
    app: &App,
    s: &Installed,
    b: &Bundle,
    action: Option<&ActionRequest>,
) -> Result<Published> {
    let job = b.package.dashboards.first().ok_or_else(missing)?;
    if !app
        .config
        .modules
        .is_enabled(crate::modules::Module::Dashboards)
    {
        return Err(bad("Enable Dashboards before using this function"));
    }
    let token = crate::ids::hex(16);
    let at = action
        .and_then(|_| s.page.as_ref().map(|p| p.at))
        .unwrap_or_else(|| app.clock.now_ms());
    let local = |ms| {
        jiff::Timestamp::from_millisecond(ms)
            .map(|t| {
                t.to_zoned(jiff::tz::TimeZone::system())
                    .strftime("%Y-%m-%d %H:%M %Z")
                    .to_string()
            })
            .unwrap_or_default()
    };
    let previous = s.page.as_ref();
    let since = app
        .clock
        .now_ms()
        .saturating_sub(i64::from(job.history_hours) * 3_600_000);
    let mut times = s.memory.times.clone();
    if let Some(old) = previous {
        times.extend(
            old.hidden_at
                .iter()
                .filter(|(_, at)| **at >= since)
                .map(|(k, t)| (k.clone(), *t)),
        );
    }
    // Buttons redraw an existing publication. Only a completed review
    // contributes a receipt, together with its validated page.
    let mut published_usage = previous
        .map(|p| p.published_usage.clone())
        .unwrap_or_default();
    published_usage.retain(|(when, _)| *when >= since);
    if action.is_none() {
        published_usage.push((at, s.memory.review.tokens));
    }
    let usage_since = previous
        .and_then(|p| p.usage_since)
        .or_else(|| published_usage.first().map(|v| v.0));
    let input = json!({
        "usage_since":usage_since.filter(|t|*t>since).map(local),
        "usage_start_ms":usage_since,
        "published_usage":published_usage,
        "notebook":s.memory.notebook,
        "review":s.memory.review,
        "session_times":s.memory.times.iter().filter(|(key,_)|key.starts_with("origin-")).map(|(_,at)|*at).collect::<Vec<_>>(),
        "now_ms":app.clock.now_ms(),"times":times,"generated_at":local(at),"reached":s.memory.reached.map(local),"shortened":s.memory.shortened,
        "skipped_through":s.memory.skipped_through.map(local),
        "sources":s.memory.links(app),
        "state":previous.map(|p|p.state_since(since)).unwrap_or_else(||json!({})),
        "action":action.map(|a|&a.action),
        "payload":action.map(|a|&a.payload),
        "page":token,
    });
    let source = package::extract(&b.files, &job.generator)?;
    let cwd = app
        .config
        .data_dir
        .join("dashboard-work")
        .join(format!("work-{}", crate::ids::hex(16)));
    let work = tokio::task::spawn_blocking(move || -> std::io::Result<Workspace> {
        std::fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(
                cwd.parent()
                    .ok_or_else(|| std::io::Error::other("No parent"))?,
            )?;
        std::fs::DirBuilder::new().mode(0o700).create(&cwd)?;
        let temp = Workspace(cwd);
        std::fs::write(temp.0.join("input.json"), input.to_string())?;
        std::fs::write(temp.0.join("page.sh"), source)?;
        Ok(temp)
    })
    .await
    .map_err(store::disk)?
    .map_err(store::disk)?;
    let stdout = super::super::dashboards::routes::render_own(app, &job.id, &work.0).await?;
    let data: Value = serde_json::from_str(&stdout).map_err(|_| bad("Invalid dashboard output"))?;
    let spec = &data["spec"];
    if !spec.is_object()
        || !clarp_dashboards::check::mistakes(Some(spec)).is_empty()
        || !data["state"].is_object()
    {
        return Err(bad("The dashboard returned an invalid native page"));
    }
    Ok(Published {
        visible: true,
        published_usage,
        usage_since,
        id: job.id.clone(),
        digest: b.digest.clone(),
        token,
        at,
        spec: spec.clone(),
        hidden_at: data["state"]["hidden"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|k| {
                let key = k.as_str()?;
                Some((key.to_owned(), *times.get(key)?))
            })
            .collect(),
        state: data["state"].clone(),
        previous_timer: previous.is_some_and(|p| p.previous_timer),
        switching: false,
    })
}

impl Published {
    pub(super) fn state_since(&self, since: i64) -> Value {
        let mut state = self.state.clone();
        if let Some(keys) = state["hidden"].as_array_mut() {
            keys.retain(|k| {
                k.as_str()
                    .and_then(|id| self.hidden_at.get(id))
                    .is_none_or(|at| *at >= since)
            });
        }
        state
    }
    fn native(&self, b: &Bundle, refreshing: bool) -> Dashboard {
        let mut spec = self.spec.clone();
        if refreshing && spec["header"].is_object() {
            spec["header"]["badge"] = json!("Refreshing");
        }
        Dashboard {
            id: self.id.clone(),
            updated_at: self.at,
            source: Source::JsonFile(PathBuf::new()),
            manifest: Manifest {
                maker: Some("owner".into()),
                kind: Some("native".into()),
                title: Some(b.package.name.clone()),
                icon: Some(b.package.icon.clone()),
                spec: Some(spec),
                refresh_interval_sec: Some(60),
                ..Manifest::default()
            },
        }
    }
}

pub(crate) fn claimed(app: &App, id: &str) -> bool {
    markers(app).join(id).is_file()
}

fn markers(app: &App) -> PathBuf {
    app.config.data_dir.join("dashboard-owners")
}
pub(super) fn claim(app: &App, id: &str) -> Result<()> {
    let folder = markers(app);
    std::fs::create_dir_all(&folder).map_err(store::disk)?;
    std::fs::write(folder.join(id), b"").map_err(store::disk)
}
pub(super) fn release(app: &App, id: &str) {
    let _ = std::fs::remove_file(markers(app).join(id));
}
pub(super) async fn cleanup(app: &App) {
    let dir = app.config.data_dir.clone();
    let _ = tokio::task::spawn_blocking(move || {
        for (folder, prefix) in [(dir.join("dashboard-work"), "work-"), (dir, ".dashboard-")] {
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                let name = entry.file_name();
                if name
                    .to_str()
                    .and_then(|n| n.strip_prefix(prefix))
                    .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit()))
                    && entry.file_type().is_ok_and(|kind| kind.is_dir())
                {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
            }
        }
    })
    .await;
}
fn placeholder(id: &str, paused: bool) -> Dashboard {
    let text = if paused {
        "Dashboard paused"
    } else {
        "Dashboard being updated"
    };
    Dashboard {
        id: id.to_owned(),
        updated_at: 0,
        source: Source::JsonFile(PathBuf::new()),
        manifest: Manifest {
            maker: Some("owner".into()),
            kind: Some("native".into()),
            title: Some(id.into()),
            spec: Some(json!({"blocks":[{"type":"hero","title":text}]})),
            ..Manifest::default()
        },
    }
}
fn readable(app: &App, s: &Installed) -> bool {
    s.enabled && worker::allowed(app, s) && !app.lockdown.is_active(app.clock.now_ms())
}
pub(crate) async fn visible(app: &App) -> Result<Vec<Dashboard>> {
    // The small ownership index survives an unavailable database. Never
    // substitute old, unfiltered files under an already claimed identifier.
    let mut pages = BTreeMap::new();
    for entry in std::fs::read_dir(markers(app))
        .into_iter()
        .flatten()
        .flatten()
    {
        if let Ok(id) = entry.file_name().into_string()
            && clarp_dashboards::valid_id(&id)
        {
            pages.insert(id.clone(), placeholder(&id, false));
        }
    }
    if app.config.data_dir.join("plugins.db").is_file()
        && let Ok(rows) = access(app, |app, db| {
            let mut out = Vec::new();
            for (_, s) in store::all(db)? {
                if let Some(p) = &s.page
                    && !p.switching
                {
                    let page = if p.visible
                        && readable(app, &s)
                        && let Ok(b) = bundle(db, &p.digest)
                    {
                        p.native(&b, s.next_ms <= app.clock.now_ms())
                    } else {
                        let mut page = placeholder(&p.id, !s.enabled);
                        if let Ok(b) = bundle(db, &p.digest) {
                            page.manifest.title = Some(b.package.name);
                        }
                        page
                    };
                    out.push(page);
                }
            }
            Ok(out)
        })
        .await
    {
        for page in rows {
            pages.insert(page.id.clone(), page);
        }
    }
    Ok(pages.into_values().collect())
}

pub(crate) async fn action(
    app: &App,
    id: &str,
    out: &LeftOut,
    request: &ActionRequest,
) -> Result<Option<Value>> {
    if !markers(app).join(id).is_file() {
        return Ok(None);
    }
    let _draw = app.schedules.dashboard_draw.lock().await;
    let wanted = id.to_owned();
    let found = access(app, move |_, db| {
        for (key, s) in store::all(db)? {
            if s.enabled
                && s.page
                    .as_ref()
                    .is_some_and(|p| !p.switching && p.id == wanted)
            {
                let b = bundle(db, &s.digest)?;
                return Ok(Some((key, s, b)));
            }
        }
        Ok(None)
    })
    .await?;
    let Some((key, mut s, b)) = found else {
        return Err(conflict());
    };
    if !out.changes_made_by(Some("owner"))
        || !out.reads_made_by(Some("owner"))
        || !readable(app, &s)
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Dashboard is unavailable",
        ));
    }
    let page = s.page.as_ref().ok_or_else(missing)?;
    let refresh = request.action == "refresh_now";
    if refresh {
        // Coalesce refreshes with an already due or running review.
        if s.next_ms <= app.clock.now_ms() {
            return Ok(Some(json!({"ok":true,"status":"queued"})));
        }
        s.next_ms = app.clock.now_ms();
    } else {
        if !page.visible
            || page.digest != s.digest
            || (request.action != "window" && request.payload["page"] != page.token)
            || !b
                .package
                .dashboards
                .first()
                .is_some_and(|d| d.actions.contains(&request.action))
        {
            return Err(conflict());
        }
        s.page = Some(render(app, &s, &b, Some(request)).await?);
    }
    let _guard = app.schedules.plugin_gate.lock().await;
    access(app, move |app, db| {
        if load(db, &key)?.revision != s.revision || !readable(app, &s) {
            return Err(conflict());
        }
        if refresh {
            save(db, &key, &mut s)
        } else {
            // No configuration changed. Keep the worker alive at its current
            // revision so an in-flight briefing will pick up these controls.
            db.execute(
                "UPDATE installs SET state=? WHERE id=?",
                rusqlite::params![serde_json::to_string(&s).map_err(store::disk)?, key],
            )
            .map_err(store::disk)?;
            Ok(())
        }
    })
    .await?;
    notify(app);
    Ok(Some(
        json!({"ok":true,"action":request.action,"refresh":true,"status":if refresh{"queued"}else{"published"}}),
    ))
}

pub(crate) struct Managed {
    pub id: String,
    pub enabled: bool,
    pub interval: u64,
    pub backend: String,
    pub model: String,
    pub last: Option<i64>,
    pub error: Option<String>,
}

pub(crate) async fn managed(app: &App) -> Result<Vec<Managed>> {
    if !markers(app).is_dir() {
        return Ok(Vec::new());
    }
    access(app, |app, db| {
        let mut list = Vec::new();
        for (_, s) in store::all(db)? {
            if let Some(page) = &s.page
                && !page.switching
                && let Ok(b) = bundle(db, &s.digest)
            {
                use crate::features::janitor_defaults::{Tier, resolve};
                let model = resolve(app, Tier::Deep, &s.backend, &s.model, &s.effort);
                let run = s.runs.first();
                list.push(Managed {
                    id: page.id.clone(),
                    enabled: s.enabled,
                    interval: s.interval(&b),
                    backend: model.backend,
                    model: model.model,
                    last: run.and_then(|r| r["timestamp_ms"].as_i64()),
                    error: run
                        .and_then(|r| r["outcome"].as_str())
                        .filter(|v| !matches!(*v, "idle" | "reviewed"))
                        .map(str::to_string),
                });
            }
        }
        Ok(list)
    })
    .await
}

/// Called while the same gate as an ordinary plugin edit is held.
pub(crate) async fn configure(
    app: &App,
    id: &str,
    patch: Option<crate::pulse_lab::PatchTierRequest>,
) -> Result<()> {
    let wanted = id.to_owned();
    access(app, move |app, db| {
        for (key, mut s) in store::all(db)? {
            if !s
                .page
                .as_ref()
                .is_some_and(|p| p.id == wanted && !p.switching)
            {
                continue;
            }
            let b = bundle(db, &s.digest)?;
            let now = app.clock.now_ms();
            if let Some(change) = patch {
                let mut fields = json!({});
                if let Some(minutes) = change.interval_mins {
                    fields["interval_seconds"] = json!(u64::from(minutes) * 60);
                }
                if let Some(tool) = change.backend {
                    fields["backend"] = json!(clarp_backend::canonical_id(&tool));
                }
                if let Some(model) = change.model {
                    fields["model"] = json!(model);
                }
                options::patch(&mut s, &b, &fields)?;
                let enabling = change.enabled == Some(true) && !s.enabled;
                if let Some(enabled) = change.enabled {
                    s.enabled = enabled;
                }
                if s.enabled {
                    options::check_runtime(app, &s, &b)?;
                }
                s.next_ms = if enabling {
                    now
                } else {
                    now.saturating_add(s.interval(&b) as i64 * 1000)
                };
            } else if s.enabled {
                if s.next_ms <= now {
                    return Ok(());
                }
                s.next_ms = now;
            } else {
                return Err(bad("This dashboard is paused"));
            }
            return save(db, &key, &mut s);
        }
        Err(missing())
    })
    .await?;
    notify(app);
    Ok(())
}

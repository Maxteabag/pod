//! A local dashboard is read from the owner's source tree during preview.
//! The executable bytes are the ones kept with the approved version. An upload
//! never selects this path. The app only receives validated native JSON.
use super::*;
use crate::bound_privacy::LeftOut;
use clarp_dashboards::{ActionRequest, Dashboard, Manifest, Source};
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Published {
    pub id: String,
    pub digest: String,
    pub visible: bool,
    pub at: i64,
    pub token: String,
    spec: Value,
    pub state: Value,
    pub previous_timer: bool,
    pub switching: bool,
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
    let previous = s.page.as_ref();
    let input = json!({
        "notebook":s.memory.notebook,
        "sources":s.memory.links(app),
        "state":previous.map(|p|p.state.clone()).unwrap_or_else(||json!({})),
        "action":action.map(|a|&a.action),
        "payload":action.map(|a|&a.payload),
        "page":token,
    });
    let source = package::extract(&b.files, &job.generator)?;
    let cwd = app
        .config
        .data_dir
        .join(format!(".dashboard-{}", crate::ids::hex(16)));
    let work = tokio::task::spawn_blocking(move || -> std::io::Result<Workspace> {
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
        id: job.id.clone(),
        digest: b.digest.clone(),
        token,
        at: app.clock.now_ms(),
        spec: spec.clone(),
        state: data["state"].clone(),
        previous_timer: previous.is_some_and(|p| p.previous_timer),
        switching: false,
    })
}

impl Published {
    fn native(&self, b: &Bundle) -> Dashboard {
        Dashboard {
            id: self.id.clone(),
            updated_at: self.at,
            source: Source::JsonFile(PathBuf::new()),
            manifest: Manifest {
                maker: Some("owner".into()),
                kind: Some("native".into()),
                title: Some(b.package.name.clone()),
                icon: Some(b.package.icon.clone()),
                spec: Some(self.spec.clone()),
                ..Manifest::default()
            },
        }
    }
}

pub(crate) async fn visible(app: &App) -> Result<Vec<Dashboard>> {
    if !app.config.data_dir.join("plugins.db").is_file() {
        return Ok(Vec::new());
    }
    access(app, |app, db| {
        let mut pages = Vec::new();
        for (_, s) in store::all(db)? {
            if s.enabled
                && let Some(p) = &s.page
                && !p.switching
                && p.visible
                && worker::allowed(app, &s)
                && let Ok(b) = bundle(db, &p.digest)
            {
                pages.push(p.native(&b));
            }
        }
        Ok(pages)
    })
    .await
}

pub(crate) async fn action(
    app: &App,
    id: &str,
    out: &LeftOut,
    request: &ActionRequest,
) -> Result<Option<Value>> {
    if !app.config.data_dir.join("plugins.db").is_file() {
        return Ok(None);
    }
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
        return Ok(None);
    };
    if !out.changes_made_by(Some("owner"))
        || !out.reads_made_by(Some("owner"))
        || !worker::allowed(app, &s)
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
            || request.payload["page"] != page.token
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
        if load(db, &key)?.revision != s.revision || !worker::allowed(app, &s) {
            return Err(conflict());
        }
        save(db, &key, &mut s)
    })
    .await?;
    notify(app);
    Ok(Some(
        json!({"ok":true,"action":request.action,"refresh":true,"status":if refresh{"queued"}else{"published"}}),
    ))
}

pub(crate) async fn managed(app: &App) -> Result<Vec<(String, bool, u64)>> {
    if !app.config.data_dir.join("plugins.db").is_file() {
        return Ok(Vec::new());
    }
    access(app, |_, db| {
        let mut list = Vec::new();
        for (_, s) in store::all(db)? {
            if let Some(page) = &s.page
                && !page.switching
                && let Ok(b) = bundle(db, &s.digest)
            {
                list.push((page.id.clone(), s.enabled, s.interval(&b)));
            }
        }
        Ok(list)
    })
    .await
}

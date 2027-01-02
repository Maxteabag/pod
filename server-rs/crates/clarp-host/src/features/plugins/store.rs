use super::*;
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;

#[derive(Serialize, Deserialize, Default, Clone)]
pub(super) struct Installed {
    pub revision: u64,
    pub digest: String,
    pub previous: Option<String>,
    pub enabled: bool,
    pub contact: String,
    pub backend: String,
    pub model: String,
    pub effort: String,
    pub interval: Option<u64>,
    pub prompt: Option<String>,
    pub prompt_base: Option<String>,
    pub options: BTreeMap<String, Value>,
    pub memory: worker::Memory,
    #[serde(default)]
    pub page: Option<dashboard::Published>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<worker::Memory>,
    pub next_ms: i64,
    pub since: i64,
    pub runs: Vec<Value>,
    #[serde(default)]
    pub installed_digests: Vec<String>,
}
impl Installed {
    /// Removing a source also removes the evidence that made its page
    /// unreadable. Invalidate the page and draft in the very same save.
    pub(super) fn narrow_before_save(&mut self, app: &App, b: &Bundle, exclusions_changed: bool) {
        let dropped = self.memory.narrow(app, &self.options);
        if (dropped || exclusions_changed) && !b.package.dashboards.is_empty() {
            self.draft = None;
            self.memory.rebuild = true;
            if let Some(page) = &mut self.page {
                page.visible = false;
            }
        }
    }

    pub fn interval(&self, b: &Bundle) -> u64 {
        self.interval
            .unwrap_or(b.package.janitors[0].interval_seconds)
    }
    pub fn instructions<'a>(&'a self, b: &'a Bundle) -> &'a str {
        self.prompt.as_deref().unwrap_or(&b.prompt)
    }
    pub fn describe(&self, b: &Bundle) -> Value {
        let p = &b.package;
        let job = &p.janitors[0];
        let spec = options::present(&job.options, &json!(self.options));
        let mut janitor = json!({
            "id": job.id, "name": p.name, "description": p.description, "options": spec,
            "contact_session": self.contact, "run_log": self.runs,
            "hook": {"kind":job.hook, "interval_seconds":self.interval(b)},
            "current_config": {
                "enabled":self.enabled, "backend":self.backend, "model":self.model,
                "effort":self.effort, "default_tier":"deep", "interval_seconds":self.interval(b),
                "prompt":self.instructions(b)
            },
            "default_config": {
                "enabled":false, "backend":"", "model":"", "effort":"", "default_tier":"deep",
                "interval_seconds":job.interval_seconds, "prompt":b.prompt
            },
            "editable_fields":["enabled","backend","model","effort","interval_seconds","prompt"],
            "settings_route":format!("/plugins/{}/janitors/{}",p.id,job.id)
        });
        let latest = clarp_kernel::janitors::book::instruction_revision(&b.prompt);
        janitor["prompt_customized"] = json!(self.prompt.is_some());
        janitor["instructions_customized"] = janitor["prompt_customized"].clone();
        janitor["new_default_available"] = json!(
            self.prompt_base
                .as_ref()
                .is_some_and(|base| base != &latest)
        );
        janitor["default_revision"] = json!(latest);
        function(
            json!({
                "id":p.id, "name":p.name, "description":p.description, "icon":p.icon,
                "version":p.version, "revision":self.revision, "digest":self.digest,
                "previous_digest":self.previous, "access":p.access, "enabled":self.enabled,
                "default_enabled":false, "restart_required":false, "desired_enabled":self.enabled,
                "withheld":self.memory.has_withheld(),"held_notebooks":self.memory.held_count(),"pending_count":self.memory.wakes.len(), "scheduled_messages":self.memory.list(), "janitors":[janitor], "ui_surfaces":p.dashboards,"published_at_ms":self.page.as_ref().map(|p|p.at)
            }),
            FunctionOrigin::Plugin,
        )
    }
}
pub(super) fn disk<T>(_: T) -> ApiError {
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "plugin_store_unavailable",
    )
}
pub(super) async fn access<T: Send + 'static>(
    app: &App,
    f: impl FnOnce(&App, &Connection) -> Result<T> + Send + 'static,
) -> Result<T> {
    let app = app.clone();
    tokio::task::spawn_blocking(move || {
        let mut db = open(&app.config.data_dir)?;
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(disk)?;
        let result = f(&app, &tx)?;
        tx.commit().map_err(disk)?;
        Ok(result)
    })
    .await
    .map_err(disk)?
}
// Keep immutable file maps and the active pointer in the same transaction. A crash
// never exposes a half-written folder, nor files in any public asset directory.
fn open(data: &Path) -> Result<Connection> {
    let db = Connection::open(data.join("plugins.db")).map_err(disk)?;
    db.execute_batch("PRAGMA secure_delete=ON;
 CREATE TABLE IF NOT EXISTS versions(digest TEXT PRIMARY KEY,plugin TEXT NOT NULL, files TEXT NOT NULL);
 CREATE TABLE IF NOT EXISTS installs(id TEXT PRIMARY KEY,state TEXT NOT NULL);
 CREATE TABLE IF NOT EXISTS notices(ref TEXT PRIMARY KEY, session TEXT, title TEXT, plugin TEXT, version TEXT, digest TEXT);
 CREATE TABLE IF NOT EXISTS previews(digest TEXT PRIMARY KEY,expires INTEGER NOT NULL);
 CREATE TABLE IF NOT EXISTS generations(number INTEGER PRIMARY KEY AUTOINCREMENT);
 ").map_err(disk)?;
    Ok(db)
}
pub(super) fn load(db: &Connection, id: &str) -> Result<Installed> {
    let raw: Option<String> = db
        .query_row("SELECT state FROM installs WHERE id=?", [id], |r| r.get(0))
        .optional()
        .map_err(disk)?;
    raw.map(|s| serde_json::from_str(&s).map_err(disk))
        .transpose()
        .map(Option::unwrap_or_default)
}
pub(super) fn save(db: &Connection, id: &str, s: &mut Installed) -> Result<()> {
    db.execute("INSERT INTO generations DEFAULT VALUES", [])
        .map_err(disk)?;
    s.revision = db.last_insert_rowid() as u64;
    db.execute("DELETE FROM generations", []).map_err(disk)?;
    db.execute(
        "INSERT OR REPLACE INTO installs VALUES(?,?)",
        params![id, serde_json::to_string(s).map_err(disk)?],
    )
    .map_err(disk)?;
    Ok(())
}
pub(super) fn all(db: &Connection) -> Result<Vec<(String, Installed)>> {
    let mut stmt = db
        .prepare("SELECT id FROM installs ORDER BY id")
        .map_err(disk)?;
    let ids = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(disk)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(disk)?;
    let mut rows = Vec::new();
    for id in ids {
        match load(db, &id) {
            Ok(row) => rows.push((id, row)),
            Err(_) => eprintln!("clarp-host: plugin state unavailable for {id}"),
        }
    }
    Ok(rows)
}
pub(super) fn bundle(db: &Connection, digest: &str) -> Result<Bundle> {
    let bytes: String = db
        .query_row("SELECT files FROM versions WHERE digest=?", [digest], |r| {
            r.get(0)
        })
        .optional()
        .map_err(disk)?
        .ok_or_else(missing)?;
    let data = Bundle::inspect(serde_json::from_str(&bytes).map_err(disk)?, false)?;
    if data.digest != digest {
        return Err(conflict());
    }
    Ok(data)
}
pub(super) fn preview(db: &Connection, b: Bundle, now: i64) -> Result<Value> {
    prune(db, now)?;
    let state = load(db, &b.package.id)?;
    let old = if state.digest.is_empty() {
        None
    } else {
        Some(bundle(db, &state.digest)?)
    };
    let mut output = b.preview(old.as_ref());
    output["revision"] = json!(state.revision);
    output["retained_data"] = json!(old.is_none() && state.revision != 0);
    db.execute(
        "INSERT OR IGNORE INTO versions VALUES(?,?,?)",
        params![b.digest, b.package.id, json!(b.files).to_string()],
    )
    .map_err(disk)?;
    if state.digest != b.digest
        && state.previous.as_ref() != Some(&b.digest)
        && !state.installed_digests.contains(&b.digest)
    {
        db.execute(
            "INSERT OR REPLACE INTO previews VALUES(?,?)",
            params![b.digest, now.saturating_add(86400000)],
        )
        .map_err(disk)?;
    }
    Ok(output)
}
pub(super) fn prune(db: &Connection, now: i64) -> Result<()> {
    db.execute(
        "DELETE FROM versions WHERE digest IN (SELECT digest FROM previews WHERE expires<=?)",
        [now],
    )
    .map_err(disk)?;
    db.execute("DELETE FROM previews WHERE expires<=?", [now])
        .map_err(disk)?;
    Ok(())
}
pub(super) fn switch(
    app: &App,
    db: &Connection,
    id: Option<&str>,
    action: &str,
    body: &Value,
) -> Result<Value> {
    let b = bundle(
        db,
        body["digest"]
            .as_str()
            .ok_or_else(|| bad("digest_required"))?,
    )?;
    let key = &b.package.id;
    let mut s = load(db, key)?;
    check_revision(&s, body)?;
    if id.is_some_and(|id| key != id) {
        return Err(conflict());
    }
    if let Some(page) = b.package.dashboards.first() {
        if body["own_dashboard"] != true {
            return Err(bad("Confirm your own dashboard and its local access"));
        }
        for (other, state) in all(db)? {
            if &other != key
                && !state.digest.is_empty()
                && let Ok(package) = bundle(db, &state.digest)
                && package.package.dashboards.iter().any(|d| d.id == page.id)
            {
                return Err(conflict());
            }
        }
    }
    if !s.digest.is_empty() {
        let old = bundle(db, &s.digest)?;
        if old.package.access.background() != b.package.access.background()
            || old.package.dashboards != b.package.dashboards
        {
            s.memory.rebuild = true;
            if let Some(page) = &mut s.page {
                page.visible = false;
            }
        }
        if old.package.dashboards.first().map(|p| &p.id)
            != b.package.dashboards.first().map(|p| &p.id)
        {
            return Err(conflict());
        }
    }
    match action {
        "install" if s.digest.is_empty() => {
            if s.revision != 0 && body["reuse_data"] != true {
                return Err(conflict());
            }
            s.enabled = false;
            if s.revision == 0
                && let Some(page) = b.package.dashboards.first()
            {
                dashboard::initial(app, &mut s, page);
            }
            if s.contact.is_empty() {
                s.contact = format!("plugin-{}", crate::ids::hex(8))
            }
        }
        "rollback" if s.previous.as_ref() == Some(&b.digest) => {}
        "update" if !s.digest.is_empty() && s.digest != b.digest => {
            let old = bundle(db, &s.digest)?;
            if old.package.janitors[0].id != b.package.janitors[0].id {
                return Err(conflict());
            }
        }
        _ => return Err(conflict()),
    }
    options::check(&b.package.janitors[0].options, &s.options)?;
    if s.enabled {
        options::check_runtime(app, &s, &b)?;
    }
    if !s.digest.is_empty() {
        s.previous = Some(s.digest.clone())
    }
    db.execute("DELETE FROM previews WHERE digest=?", [&b.digest])
        .map_err(disk)?;
    if !s.installed_digests.contains(&b.digest) {
        s.installed_digests.push(b.digest.clone());
    }
    if s.draft.take().is_some() {
        s.memory.rebuild = true;
    }
    s.digest = b.digest.clone();
    if s.enabled && !b.package.dashboards.is_empty() {
        s.next_ms = app.clock.now_ms();
    }
    s.narrow_before_save(app, &b, false);
    save(db, key, &mut s)?;
    let verb = match action {
        "install" => "Installed",
        "rollback" => "Restored",
        _ => "Updated",
    };
    db.execute(
        "INSERT INTO notices VALUES(?,?,?,?,?,?)",
        params![
            format!("plugin-install:{}:{}", s.contact, s.revision),
            s.contact,
            format!("{verb} {}", b.package.name),
            key,
            b.package.version,
            b.digest
        ],
    )
    .map_err(disk)?;
    Ok(s.describe(&b))
}
pub(super) fn check_revision(s: &Installed, body: &Value) -> Result<()> {
    if body["revision"].as_u64() != Some(s.revision) {
        return Err(conflict());
    }
    Ok(())
}
pub(super) fn remove(db: &Connection, id: &str, keep: bool, revision: u64) -> Result<Value> {
    let mut s = load(db, id)?;
    if s.revision != revision || s.digest.is_empty() {
        return Err(conflict());
    }
    db.execute("DELETE FROM versions WHERE plugin=?", [id])
        .map_err(disk)?;
    let cancelled = s.memory.wakes.len();
    if keep {
        s.installed_digests.clear();
        s.enabled = false;
        s.digest.clear();
        s.previous = None;
        s.memory.wakes.clear();
        s.memory.rebuild = s.page.is_some();
        s.draft = None;
        s.page = None;
        save(db, id, &mut s)?;
    } else {
        db.execute("DELETE FROM installs WHERE id=?", [id])
            .map_err(disk)?;
    }
    Ok(json!({"removed":true,"retained_data":keep,"cancelled":cancelled}))
}

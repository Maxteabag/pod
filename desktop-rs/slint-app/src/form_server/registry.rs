//! The embedded viewer and the loopback server use the same page identity.
//! Only identical pages may reuse the same draft, URL and event bridge.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use clarp_engine::{Engine, MediaPairing};
use serde_json::{Value, json};

use super::{Events, port, validated_origins};

const MAX_SERVED_FORMS: usize = 32;
const SVG_START: &str = r#"<!doctype html><html><head><meta charset="utf-8"><style>html,body{margin:0;padding:12px;display:flex;align-items:center;justify-content:center;min-height:100vh;box-sizing:border-box;background:#ffffff;}svg{max-width:100%;height:auto;}</style></head><body>"#;
const SVG_END: &str = "</body></html>";

#[derive(PartialEq)]
pub(crate) struct FormContext {
    pub(crate) owner: String,
    pub(crate) pairing: Option<MediaPairing>,
    // Stable only after this Host and credential have been verified.
    // A connection generation alone cannot identify a saved draft.
    verified_scope: Option<String>,
    session: String,
    pub(crate) version: Value,
    schema: Value,
    pub(crate) interactive: bool,
    /// Somebody else wrote it, or may have had a part in it: see `sealed`.
    pub(crate) sealed: bool,
    /// It is a form of the person's own that hears no answers for that reason.
    pub(super) asks: bool,
    pub(super) origins: Vec<String>,
    events: bool,
}

impl FormContext {
    pub(crate) fn from_row(row: &Value, owner: String, events: bool) -> Self {
        let interactive = row["type"] == "html_form" && !clarp_presenter::artifacts::is_report(row);
        Self {
            owner,
            pairing: None,
            verified_scope: None,
            session: row["session"].as_str().unwrap_or_default().to_owned(),
            version: row["version"].clone(),
            schema: if interactive {
                row["answer_schema"].clone()
            } else {
                Value::Null
            },
            interactive,
            sealed: false,
            asks: false,
            origins: if interactive {
                validated_origins(&row["connect_origins"])
            } else {
                vec![]
            },
            events: interactive && events,
        }
    }

    /// For a page that somebody else wrote, whatever it says of itself.
    pub(crate) fn sealed(row: &Value, owner: &str, pairing: Option<MediaPairing>) -> Self {
        Self { pairing, asks: false, ..Self::from_row(row, owner.to_owned(), false).shut() }
    }

    /// For a page of the person's own that others may have changed. It stays
    /// the same page, so the one that still took answers ends with it.
    pub(crate) fn shut(self) -> Self {
        Self {
            schema: Value::Null,
            asks: self.interactive,
            interactive: false,
            sealed: true,
            origins: Vec::new(),
            events: false,
            ..self
        }
    }

    pub(crate) fn for_artifact(engine: &Engine, id: &str, row: &Value) -> Option<Self> {
        let owner = engine.form_owner(id)?;
        let mut context = Self::from_row(
            row,
            owner.form_event_origin(),
            owner.form_events_supported(),
        );
        context.pairing = owner.media_pairing_for("");
        context.verified_scope = owner.verified_artifact_scope().map(str::to_owned);
        Some(context)
    }

    fn can_restore(&self, other: &Self) -> bool {
        self.verified_scope.is_some()
            && self.verified_scope == other.verified_scope
            && self.owner == other.owner
            && self.session == other.session
            && self.version == other.version
            && self.schema == other.schema
            && self.origins == other.origins
            && self.interactive
            && other.interactive
            && self.events == other.events
    }
}

pub(super) struct Form {
    pub artifact_id: String,
    pub context: FormContext,
    pub html: Arc<String>,
    pub draft: Arc<Mutex<Arc<Value>>>,
    // A revalidated browser page inherits the original journal lease.
    // The last binding or request to let go releases that open exactly once.
    pub events: Option<Arc<Events>>,
    marker: Option<clarp_core::artifact_summary::ContentMarker>,
    active: AtomicBool,
    last_used: AtomicU64,
}

impl Form {
    pub fn active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    /// Verify the captured page, independently of LRU residency. A newer
    /// request can evict an entry without invalidating an accepted submit.
    pub fn current(&self, engine: &Engine) -> bool {
        let id = &self.artifact_id;
        if !self.active() {
            return false;
        }
        let Some(row) = engine.artifact_row(id) else {
            return false;
        };
        let Some(now) = FormContext::for_artifact(engine, id, &row) else {
            return false;
        };
        self.context == now && self.same_bytes(&row)
    }

    fn same_bytes(&self, row: &Value) -> bool {
        if let Some(html) = row["content"].as_str() {
            return self.html.as_str() == html;
        }
        // A summary can replace a hydrated row without changing its page.
        self.marker.is_some() && self.marker == clarp_core::artifact_summary::content_marker(row)
    }

    /// Create a separate binding so an old request that has crossed the
    /// event loop stays invalid even if the original browser URL is restored.
    fn resume(&self, context: FormContext) -> Self {
        Self {
            artifact_id: self.artifact_id.clone(),
            context,
            html: self.html.clone(),
            draft: self.draft.clone(),
            events: self.events.clone(),
            marker: self.marker.clone(),
            active: AtomicBool::new(true),
            last_used: AtomicU64::new(self.last_used.load(Ordering::Relaxed)),
        }
    }
}

struct Page<'a> {
    id: &'a str,
    source: &'a str,
    marker: Option<clarp_core::artifact_summary::ContentMarker>,
    context: FormContext,
    svg: bool,
}

type Pages = HashMap<String, Arc<Form>>;
static PAGES: OnceLock<Mutex<Pages>> = OnceLock::new();

fn pages() -> &'static Mutex<Pages> {
    PAGES.get_or_init(Mutex::default)
}

fn tick() -> u64 {
    static CLOCK: AtomicU64 = AtomicU64::new(1);
    CLOCK.fetch_add(1, Ordering::Relaxed)
}

pub(super) fn lookup(token: &str) -> Option<Arc<Form>> {
    let form = pages().lock().ok()?.get(token)?.clone();
    form.last_used.store(tick(), Ordering::Relaxed);
    Some(form)
}

/// Suspend writes during a reconnect or while the row is paged out.
/// Restore the same browser tab only for the verified page that issued it.
/// All inactive pages still count towards the normal page budget.
pub(crate) fn reconcile(engine: &Engine) {
    let Some(store) = PAGES.get() else {
        return;
    };
    let entries: Vec<_> = {
        let Ok(pages) = store.lock() else {
            return;
        };
        pages
            .iter()
            .filter(|(_, entry)| entry.context.interactive)
            .map(|(token, entry)| (token.clone(), Arc::clone(entry)))
            .collect()
    };
    for (token, form) in entries {
        let id = &form.artifact_id;
        let Some(row) = engine.artifact_row(id) else {
            form.active.store(false, Ordering::Release);
            if matches!(engine.artifact_hydration(id), clarp_engine::Hydration::Gone)
                && let Ok(mut pages) = store.lock()
            {
                pages.remove(&token);
            }
            continue;
        };
        let Some(context) = FormContext::for_artifact(engine, id, &row) else {
            form.active.store(false, Ordering::Release);
            continue;
        };
        let same_bytes = form.same_bytes(&row);
        if form.active() && form.context == context && same_bytes {
            continue;
        }
        form.active.store(false, Ordering::Release);
        if form.context.owner != context.owner
            || form.context.verified_scope != context.verified_scope
        {
            continue;
        }
        let same_events = form.events.as_ref().is_none_or(|journal| {
            engine
                .form_owner(id)
                .is_some_and(|owner| Arc::ptr_eq(&journal.store, &owner.form_event_store()))
        });
        let rebind = same_bytes && same_events && form.context.can_restore(&context);
        if let Ok(mut pages) = store.lock()
            && pages.get(&token).is_some_and(|old| Arc::ptr_eq(old, &form))
        {
            if rebind {
                pages.insert(token, Arc::new(form.resume(context)));
            } else {
                pages.remove(&token);
            }
        }
    }
}

impl Page<'_> {
    fn matches(&self, form: &Form) -> bool {
        if !form.active() || self.id != form.artifact_id || self.context != form.context {
            return false;
        }
        if self.svg {
            form.html
                .strip_prefix(SVG_START)
                .and_then(|s| s.strip_suffix(SVG_END))
                == Some(self.source.trim())
        } else {
            self.source == form.html.as_str()
        }
    }

    fn hit(&self, pages: &Pages, events: bool) -> Option<String> {
        let (token, entry) = pages
            .iter()
            .find(|(_, f)| f.events.is_some() == events && self.matches(f))?;
        entry.last_used.store(tick(), Ordering::Relaxed);
        Some(token.clone())
    }

    fn register(self, pages: &mut Pages, events: Option<Events>) -> String {
        if let Some(token) = self.hit(pages, events.is_some()) {
            return token;
        }
        // A new version, recipient, script or permission needs a new bridge.
        // Old read-only snapshots remain usable until normal eviction.
        pages.retain(|_, old| {
            if old.context.interactive
                && old.artifact_id == self.id
                && old.context.owner == self.context.owner
                && old.context.verified_scope == self.context.verified_scope
            {
                old.active.store(false, Ordering::Release);
                false
            } else {
                true
            }
        });
        if pages.len() >= MAX_SERVED_FORMS
            && let Some(victim) = pages
                .iter()
                .min_by_key(|(_, f)| f.last_used.load(Ordering::Relaxed))
                .map(|(k, _)| k.clone())
        {
            pages.remove(&victim);
        }
        let token = uuid::Uuid::new_v4().simple().to_string();
        let html = if self.svg {
            [SVG_START, self.source.trim(), SVG_END].concat()
        } else {
            self.source.to_owned()
        };
        pages.insert(
            token.clone(),
            Arc::new(Form {
                artifact_id: self.id.to_owned(),
                context: self.context,
                html: Arc::new(html),
                draft: Arc::new(Mutex::new(Arc::new(json!({})))),
                events: events.map(Arc::new),
                marker: self.marker,
                active: AtomicBool::new(true),
                last_used: AtomicU64::new(tick()),
            }),
        );
        token
    }
}

/// The person may not read it any more.
pub(crate) fn forget(id: &str) {
    if let Some(Ok(mut pages)) = PAGES.get().map(Mutex::lock) {
        pages.retain(|_, page| {
            let stays = page.artifact_id != id;
            page.active.fetch_and(stays, Ordering::AcqRel);
            stays
        });
    }
}

/// A sealed page in the app's own panel hands its links to the app.
pub(crate) fn stands(url: String, in_panel: bool) -> String {
    if in_panel { format!("{url}{}", super::sealed::PANEL) } else { url }
}

pub(crate) fn cached_url(id: &str, source: &str, context: &FormContext) -> Option<String> {
    // Repositioning a mounted form is not a request for a new event policy.
    let token = {
        let pages = PAGES.get()?.lock().ok()?;
        let (token, form) = pages.iter().find(|(_, form)| {
            form.active()
                && form.artifact_id == id
                && &form.context == context
                && context.events == form.events.is_some()
                && form.html.as_str() == source
        })?;
        form.last_used.store(tick(), Ordering::Relaxed);
        token.clone()
    };
    Some(format!("http://127.0.0.1:{}/form/{token}", port().ok()?))
}

pub(crate) fn serve(
    id: &str,
    row: &Value,
    context: FormContext,
    svg: bool,
    events: Option<Events>,
) -> Result<String, String> {
    let port = port()?;
    let page = Page {
        id,
        source: row["content"].as_str().ok_or("the page is missing")?,
        svg,
        context,
        marker: clarp_core::artifact_summary::content_marker(row),
    };
    let token = {
        let mut pages = pages()
            .lock()
            .map_err(|_| "the form list is poisoned".to_owned())?;
        page.register(&mut pages, events)
    };
    Ok(format!("http://127.0.0.1:{port}/form/{token}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page<'a>(owner: &str, source: &'a str) -> Page<'a> {
        Page {
            id: "trip",
            source,
            marker: None,
            svg: false,
            context: FormContext::from_row(
                &json!({"type":"html_form","session":"agent","version":"1",
                   "answer_schema":{"properties":{"place":{}}}}),
                owner.into(),
                false,
            ),
        }
    }

    #[test]
    fn only_a_byte_identical_form_with_the_same_recipient_and_grants_recovers_its_draft() {
        let mut pages = Pages::new();
        let token = page("one", "<form>Å</form>").register(&mut pages, None);
        let form = pages[&token].clone();
        let answers = Arc::new(json!({"place":"Troms"}));
        *form.draft.lock().unwrap() = answers.clone();
        assert_eq!(
            page("one", "<form>Å</form>").register(&mut pages, None),
            token
        );
        assert!(Arc::ptr_eq(&form.html, &pages[&token].html));
        assert_eq!(*pages[&token].draft.lock().unwrap(), answers);
        let peer = page("two", "<form>Å</form>").register(&mut pages, None);
        assert_ne!(token, peer);
        assert_eq!(**pages[&peer].draft.lock().unwrap(), json!({}));
        let edited = page("one", "<form>Å!</form>").register(&mut pages, None);
        assert!(!form.active() && !pages.contains_key(&token));
        assert_eq!(**pages[&edited].draft.lock().unwrap(), json!({}));
        assert_eq!(form.html.as_str(), "<form>Å</form>");
        for field in ["schema", "session", "origins", "version"] {
            let mut changed = page("one", "<form>Å!</form>");
            let previous = page("one", "<form>Å!</form>").register(&mut pages, None);
            *pages[&previous].draft.lock().unwrap() = answers.clone();
            match field {
                "schema" => changed.context.schema = json!({"properties":{"region":{}}}),
                "session" => changed.context.session = "other".into(),
                "origins" => changed.context.origins = vec!["https://api.example".into()],
                _ => changed.context.version = json!("2"),
            }
            let next = changed.register(&mut pages, None);
            assert!(!pages.contains_key(&previous));
            assert_eq!(**pages[&next].draft.lock().unwrap(), json!({}));
            assert!(pages.contains_key(&peer));
        }
    }

    #[test]
    fn reconnect_restores_only_verified_credentials_and_never_reactivates_an_old_request() {
        let mut pages = Pages::new();
        let mut p = page("home", "form");
        p.context.verified_scope = Some("credential A".into());
        let token = p.register(&mut pages, None);
        let old = pages[&token].clone();
        *old.draft.lock().unwrap() = Arc::new(json!({"choice":"reopen"}));
        old.active.store(false, Ordering::Release);
        let mut context = page("home", "form").context;
        assert!(!old.context.can_restore(&context));
        context.verified_scope = Some("credential B".into());
        assert!(!old.context.can_restore(&context));
        context.verified_scope = Some("credential A".into());
        assert!(old.context.can_restore(&context));
        let resumed = old.resume(context);
        assert!(!old.active() && resumed.active());
        assert_eq!(resumed.draft.lock().unwrap()["choice"], "reopen");
        assert!(old.same_bytes(&json!({"content":"form"})));
        assert!(!old.same_bytes(&json!({"content":"new script"})));
    }

    #[test]
    fn repeated_svg_wrapping_borrows_inner_bytes_and_preserves_older_read_only_snapshots() {
        let mut pages = Pages::new();
        let report = || {
            let mut p = page("one", "  <svg>å</svg> \n");
            p.svg = true;
            p.context.interactive = false;
            p
        };
        let token = report().register(&mut pages, None);
        let form = pages[&token].clone();
        assert_eq!(
            form.html.as_str(),
            [SVG_START, "<svg>å</svg>", SVG_END].concat()
        );
        assert_eq!(report().register(&mut pages, None), token);
        assert!(Arc::ptr_eq(&form.html, &pages[&token].html));
        let next = Page {
            source: "<svg>Æ</svg>",
            ..report()
        }
        .register(&mut pages, None);
        assert_ne!(token, next);
        assert!(pages.contains_key(&token));
        for i in 0..MAX_SERVED_FORMS {
            Page {
                id: &i.to_string(),
                ..report()
            }
            .register(&mut pages, None);
        }
        assert_eq!(pages.len(), MAX_SERVED_FORMS);
        assert!(!pages.contains_key(&token));
    }
}

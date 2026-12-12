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
    session: String,
    pub(crate) version: Value,
    schema: Value,
    pub(crate) interactive: bool,
    pub(super) origins: Vec<String>,
    events: bool,
}

impl FormContext {
    pub(crate) fn from_row(row: &Value, owner: String, events: bool) -> Self {
        let interactive = row["type"] == "html_form" && !clarp_presenter::artifacts::is_report(row);
        Self {
            owner,
            pairing: None,
            session: row["session"].as_str().unwrap_or_default().to_owned(),
            version: row["version"].clone(),
            schema: if interactive {
                row["answer_schema"].clone()
            } else {
                Value::Null
            },
            interactive,
            origins: if interactive {
                validated_origins(&row["connect_origins"])
            } else {
                vec![]
            },
            events: interactive && events,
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
        Some(context)
    }
}

pub(super) struct Form {
    pub artifact_id: String,
    pub context: FormContext,
    pub html: Arc<String>,
    pub draft: Mutex<Arc<Value>>,
    pub events: Option<Events>,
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
        if self.context != now {
            return false;
        }
        if let Some(html) = row["content"].as_str() {
            return self.html.as_str() == html;
        }
        // A summary can replace a hydrated row without changing its page.
        self.marker.is_some() && self.marker == clarp_core::artifact_summary::content_marker(&row)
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

/// Invalidate writable pages when an endpoint, row or grant changes. Never
/// keep the registry locked while inspecting the engine or writing a journal.
pub(crate) fn reconcile(engine: &Engine) {
    let Some(store) = PAGES.get() else {
        return;
    };
    let mut forms: Vec<_> = {
        let Ok(pages) = store.lock() else {
            return;
        };
        pages
            .values()
            .filter(|form| form.context.interactive)
            .cloned()
            .collect()
    };
    forms.retain(|form| !form.current(engine));
    if forms.is_empty() {
        return;
    }
    for form in forms {
        form.active.store(false, Ordering::Release);
    }
    if let Ok(mut pages) = store.lock() {
        pages.retain(|_, form| form.active());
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
                draft: Mutex::new(Arc::new(json!({}))),
                events,
                marker: self.marker,
                active: AtomicBool::new(true),
                last_used: AtomicU64::new(tick()),
            }),
        );
        token
    }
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

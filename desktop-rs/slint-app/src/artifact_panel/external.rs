//! 1-click external opening for any artifact shown in `ArtifactSidePanel`:
//! HTML reports open in the default OS browser window; PDFs, images, markdown,
//! code, JSON, CSV, text, and file artifacts materialize or locate a validated
//! local cache file with the proper extension and open in the OS default viewer.

use std::cell::RefCell;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use clarp_engine::Engine;
use serde_json::Value;
use slint::{ComponentHandle, SharedString};

use crate::{App, AppWindow, ArtifactPanelBridge};

use super::{
    CURRENT_CANVAS_KEY, CURRENT_EXTERNAL_PATH, CURRENT_ID, CURRENT_IS_HTML, CURRENT_MESSAGE,
    canvas::CanvasKey, show_save_toast,
    viewer::{self, ReportOpen, host_action},
};

/// Safe, non-executable viewer extensions allowed when materializing inline
/// text/code/media artifacts into the cache directory.
const SAFE_MATERIALIZED_EXTS: &[&str] = &[
    "pdf", "html", "htm", "svg", "md", "txt", "json", "csv", "tsv", "yaml", "yml", "xml", "log",
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "rtf", "docx", "xlsx", "pptx", "odt", "ods",
    "odp", "epub",
];

/// Pure dispatch plan for opening the currently displayed panel artifact outside
/// Clarp (tested directly without spawning external OS processes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ExternalOpenAction {
    OpenHtmlInBrowser {
        artifact_id: String,
    },
    OpenCachedFile {
        path: PathBuf,
    },
    OpenHostArtifact {
        artifact_id: String,
    },
    MaterializeAndOpen,
    None,
}

/// Snapshot of the currently displayed panel artifact used to resolve how
/// `open_external` should open it.
#[derive(Debug, Clone, Default)]
pub(crate) struct ExternalOpenInput<'a> {
    pub artifact_id: &'a str,
    pub artifact_type: Option<&'a str>,
    pub is_html: bool,
    pub browser: bool,
    pub cached_path: Option<&'a Path>,
    pub mode: &'a str,
    pub content: &'a str,
}

/// Maps an artifact's mode, kind, language, MIME type, filename, and content
/// into a safe non-executable file extension for the OS default viewer.
pub(crate) fn extension_for_artifact(
    mode: &str,
    kind: &str,
    language: &str,
    file_name: Option<&str>,
    mime_type: Option<&str>,
    is_html: bool,
    content: &str,
) -> &'static str {
    let trimmed = content.trim_start();
    let looks_svg = trimmed.get(..4).is_some_and(|tag| tag.eq_ignore_ascii_case("<svg"));

    if let Some(name) = file_name
        && let Some(ext) = Path::new(name).extension().and_then(|e| e.to_str())
    {
        let lower = ext.to_ascii_lowercase();
        if let Some(&allowed) = SAFE_MATERIALIZED_EXTS.iter().find(|&&e| e == lower) {
            return allowed;
        }
    }

    if let Some(mime) = mime_type.map(|m| m.split(';').next().unwrap_or(m).trim().to_ascii_lowercase()) {
        match mime.as_str() {
            "application/pdf" => return "pdf",
            "text/html" | "application/xhtml+xml" => return "html",
            "image/svg+xml" => return "svg",
            "image/png" => return "png",
            "image/jpeg" | "image/jpg" => return "jpg",
            "image/gif" => return "gif",
            "image/webp" => return "webp",
            "image/bmp" => return "bmp",
            "application/json" | "text/json" => return "json",
            "text/csv" => return "csv",
            "text/tab-separated-values" => return "tsv",
            "text/markdown" | "text/x-markdown" => return "md",
            "application/yaml" | "text/yaml" | "application/x-yaml" => return "yaml",
            "application/xml" | "text/xml" => return "xml",
            "text/plain" => return "txt",
            _ => {}
        }
    }

    if looks_svg {
        return "svg";
    }
    if is_html {
        return "html";
    }

    match mode {
        "pdf" => "pdf",
        "image" => "png",
        "table" => "md",
        "code" => match language.trim().to_ascii_lowercase().as_str() {
            "json" | "jsonc" => "json",
            "csv" => "csv",
            "tsv" => "tsv",
            "yaml" | "yml" => "yaml",
            "xml" | "xhtml" => "xml",
            "html" | "htm" => "html",
            "svg" => "svg",
            "md" | "markdown" => "md",
            "log" => "log",
            // Keep arbitrary code languages (sh, py, js, rs, bat, etc.) as `.txt`
            // so the OS opens them in a viewer/editor rather than executing them.
            _ => "txt",
        },
        "report" => match kind.trim().to_ascii_uppercase().as_str() {
            "HTML" => "html",
            "JSON" => "json",
            "CSV" => "csv",
            "TXT" | "TEXT" | "LOG" => "txt",
            _ => "md",
        },
        _ => "txt",
    }
}

/// Builds a sanitized filename ending with `.{ext}` for cache materialization.
pub(crate) fn build_external_filename(title: &str, existing_file_name: Option<&str>, ext: &str) -> String {
    let raw = existing_file_name
        .filter(|s| !s.trim().is_empty())
        .or_else(|| (!title.trim().is_empty()).then_some(title))
        .unwrap_or("artifact");
    let base = clarp_core::links::safe_cache_filename(raw, "artifact");
    let suffix = format!(".{ext}");
    if base.len() > suffix.len()
        && base.as_bytes()[base.len() - suffix.len()..].eq_ignore_ascii_case(suffix.as_bytes())
    {
        return base;
    }
    // Strip an existing extension only if it is already in the safe allowlist or matches
    // the fallback stem; otherwise preserve the name and append `.{ext}` (e.g. `script.sh.txt`).
    let stem = match Path::new(&base).extension().and_then(|e| e.to_str()) {
        Some(existing) if SAFE_MATERIALIZED_EXTS.contains(&existing.to_ascii_lowercase().as_str()) => {
            Path::new(&base)
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(&base)
        }
        _ => &base,
    };
    format!("{stem}.{ext}")
}

/// Derives a safe synthetic artifact identifier for panel items without a Host
/// `artifact_id` (code blocks, expanded tables, or inspected chat messages).
pub(crate) fn synthetic_panel_id(canvas_key: &str, title: &str) -> String {
    let seed = if !canvas_key.trim().is_empty() {
        canvas_key
    } else if !title.trim().is_empty() {
        title
    } else {
        "item"
    };
    let mut cleaned: String = seed
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if cleaned.is_empty() {
        cleaned.push_str("item");
    }
    format!("panel-{cleaned}")
}

/// A cancelled handoff owns only its staging file. In particular it cannot
/// unlink a previous, successful open of the very same bytes.
pub(super) struct StagedCopy {
    temporary: tempfile::TempPath,
    pub path: PathBuf,
}

impl StagedCopy {
    fn write(
        root: &Path,
        owner: &str,
        id: &str,
        name: &str,
        bytes: &[u8],
    ) -> Result<Self, String> {
        let path = clarp_core::links::artifact_copy_path(root, owner, id, name, bytes)?;
        let folder = path.parent().ok_or("invalid cache path")?;
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        let mut file = tempfile::NamedTempFile::new_in(folder).map_err(|e| e.to_string())?;
        file.write_all(bytes).map_err(|e| e.to_string())?;
        Ok(Self {
            temporary: file.into_temp_path(),
            path,
        })
    }

    // Publish only a complete, closed file, in one same-directory rename.
    fn publish(self) -> Result<PathBuf, String> {
        self.temporary
            .persist(&self.path)
            .map_err(|e| e.error.to_string())?;
        Ok(self.path)
    }
}

pub(crate) fn materialize_external_file(
    cache_root: &Path,
    artifact_id: &str,
    file_name: &str,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    StagedCopy::write(cache_root, "artifacts", artifact_id, file_name, bytes)?.publish()
}

/// Writes downloaded binary artifact bytes (e.g. an inline image file) into the
/// validated artifact cache directory for instant external opening.
pub(crate) fn write_cached_bytes(
    artifact_id: &str,
    file_name: &str,
    fallback_name: &str,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    let root = clarp_core::media::cache_dir().unwrap_or_else(std::env::temp_dir);
    let safe_name = if file_name.trim().is_empty() {
        fallback_name
    } else {
        file_name
    };
    materialize_external_file(&root, artifact_id, safe_name, bytes)
}

/// Pure dispatch decision for `open_external`.
pub(crate) fn resolve_external_open_action(input: &ExternalOpenInput<'_>) -> ExternalOpenAction {
    if input.mode == "list" {
        return ExternalOpenAction::None;
    }
    if (input.is_html || input.browser || input.artifact_type == Some("html_form"))
        && !input.artifact_id.is_empty()
    {
        return ExternalOpenAction::OpenHtmlInBrowser {
            artifact_id: input.artifact_id.to_owned(),
        };
    }
    if let Some(path) = input.cached_path.filter(|p| p.exists()) {
        return ExternalOpenAction::OpenCachedFile {
            path: path.to_path_buf(),
        };
    }
    if !input.artifact_id.is_empty()
        && matches!(
            input.artifact_type,
            Some("file" | "video" | "directory" | "workflow_run")
        )
    {
        return ExternalOpenAction::OpenHostArtifact {
            artifact_id: input.artifact_id.to_owned(),
        };
    }
    if !input.content.is_empty() {
        return ExternalOpenAction::MaterializeAndOpen;
    }
    if !input.artifact_id.is_empty() {
        return ExternalOpenAction::OpenHostArtifact {
            artifact_id: input.artifact_id.to_owned(),
        };
    }
    ExternalOpenAction::None
}

fn unavailable(window: &AppWindow) {
    // i18n: Artifact panel, the displayed page is no longer available
    show_save_toast(window, &clarp_core::tr!("Could not open this artifact"));
}

fn open_host_page(app: &App, window: &AppWindow, id: &str) -> bool {
    let opened = crate::artifacts_view::open_in_browser(app, id);
    if !opened {
        unavailable(window);
    }
    opened
}

/// Shared by the panel shortcut and the global browser command. Never
/// dispatch an unrelated selected card while inspecting a local snapshot.
pub(crate) fn open_panel_browser(app: &App, window: &AppWindow) -> bool {
    let bridge = window.global::<ArtifactPanelBridge>();
    let id = CURRENT_ID.with(|c| c.borrow().clone());
    if !super::can_refresh_report(window, &id)
        || host_action(app, &id, &bridge) != ReportOpen::Page
    {
        unavailable(window);
        return false;
    }
    open_host_page(app, window, &id)
}

/// The export property already selects the draft, including an empty draft.
/// Keep Slint's shared strings all the way to the worker. Even recognizing SVG
/// can otherwise walk a document's worth of leading whitespace on the UI thread.
#[derive(Default)]
pub(super) struct DisplayedCopy {
    pub mode: SharedString,
    pub title: SharedString,
    pub kind: SharedString,
    pub language: SharedString,
    pub content: SharedString,
    pub is_html: bool,
    pub file_name: Option<String>,
    pub mime_type: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CopySource {
    Local,
    // Includes a version chosen from history as well as an unsaved draft.
    EditedReport,
    LiveReport,
}

impl DisplayedCopy {
    pub fn name(&self, source: CopySource) -> String {
        if source == CopySource::EditedReport {
            return build_external_filename(&self.title, None, "md");
        }
        let ext = extension_for_artifact(
            &self.mode,
            &self.kind,
            &self.language,
            self.file_name.as_deref(),
            self.mime_type.as_deref(),
            self.is_html,
            &self.content,
        );
        // Metadata alone must not turn a Host document into an executable page.
        let ext = if source == CopySource::LiveReport && matches!(ext, "html" | "htm" | "svg") {
            "txt"
        } else {
            ext
        };
        build_external_filename(&self.title, self.file_name.as_deref(), ext)
    }
}

// Only the displayed revision holds a strong reference. A -> B -> A is a new
// visit, but typing, changing tabs and another click leave earlier clicks valid.
thread_local! {
    static VISIT: RefCell<Option<Arc<()>>> = const { RefCell::new(None) };
}

pub(super) fn retire() {
    VISIT.with_borrow_mut(Option::take);
}

pub(super) struct CopyTicket {
    visit: Weak<()>,
    key: CanvasKey,
    id: String,
    source: CopySource,
    report_marker: Option<String>,
}

fn local_current(engine: &Engine, key: &CanvasKey) -> bool {
    CURRENT_MESSAGE.with_borrow(|message| match message {
        Some(ctx) => {
            viewer::message_current(engine, key, ctx)
                && engine.transcript_image_pairing(&ctx.session) == key.pairing
        }
        // A standalone block or document needs no selected chat or Host.
        None => key.pairing.is_none(),
    })
}

impl CopyTicket {
    pub fn capture(engine: &Engine, id: String, source: CopySource) -> Option<Self> {
        let key = CURRENT_CANVAS_KEY.with_borrow(Clone::clone)?;
        let report_marker = if id.is_empty() {
            local_current(engine, &key).then_some(())?;
            None
        } else {
            // host_action already checked the live content on this UI turn.
            Some(viewer::report_copy_marker(engine, &id, &key, false)?)
        };
        let visit =
            VISIT.with_borrow_mut(|slot| Arc::downgrade(slot.get_or_insert_with(Arc::default)));
        Some(Self {
            visit,
            key,
            id,
            source,
            report_marker,
        })
    }

    pub fn current(&self, engine: &Engine) -> bool {
        if self.visit.strong_count() == 0
            || !CURRENT_ID.with_borrow(|id| *id == self.id)
            || !CURRENT_CANVAS_KEY.with_borrow(|key| key.as_ref() == Some(&self.key))
        {
            return false;
        }
        let Some(marker) = &self.report_marker else {
            return local_current(engine, &self.key);
        };
        let live = self.source == CopySource::LiveReport;
        viewer::report_copy_marker(engine, &self.id, &self.key, live).as_ref() == Some(marker)
    }

    pub fn stage(&self, root: &Path, copy: &DisplayedCopy) -> Result<StagedCopy, String> {
        use std::collections::hash_map::RandomState;
        use std::hash::BuildHasher;
        use std::sync::LazyLock;

        // Re-pairing can preserve every field of the canvas scope. Tag the
        // cache owner with a process-local hash of the opaque pairing too.
        static PAIRINGS: LazyLock<RandomState> = LazyLock::new(RandomState::new);
        let owner = match &self.key.pairing {
            Some(pairing) => format!("{}:{:x}", self.key.scope, PAIRINGS.hash_one(pairing)),
            None => self.key.scope.clone(),
        };
        let id = synthetic_panel_id(&self.key.scope, &copy.title);
        StagedCopy::write(
            root,
            &owner,
            &id,
            &copy.name(self.source),
            copy.content.as_bytes(),
        )
    }

    /// Check authority and hand the finished path to the opener in one UI turn.
    pub fn handoff(
        &self,
        engine: &Engine,
        staged: Result<StagedCopy, String>,
        open: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<bool, String> {
        if !self.current(engine) {
            return Ok(false);
        }
        let path = staged?.publish()?;
        open(&path)?;
        Ok(true)
    }
}

/// Opens the currently displayed side-panel artifact outside Clarp.
pub fn open_external(app: &App, window: &AppWindow) {
    let bridge = window.global::<ArtifactPanelBridge>();
    if !bridge.get_open() {
        return;
    }
    let mode = bridge.get_mode();
    if matches!(mode.as_str(), "pdf" | "image") {
        super::pdf::validate(app, &bridge);
        if !bridge.get_can_open_external() {
            return;
        }
    }

    let artifact_id = CURRENT_ID.with_borrow(Clone::clone);
    let source = if mode == "report" && !artifact_id.is_empty() {
        match host_action(app, &artifact_id, &bridge) {
            ReportOpen::Page => {
                open_host_page(app, window, &artifact_id);
                return;
            }
            ReportOpen::Unavailable => {
                unavailable(window);
                return;
            }
            ReportOpen::LocalCopy => CopySource::EditedReport,
            ReportOpen::Host => CopySource::LiveReport,
        }
    } else {
        CopySource::Local
    };

    let mut copy = DisplayedCopy {
        mode,
        title: bridge.get_title(),
        kind: bridge.get_kind(),
        language: bridge.get_code_block().language,
        content: bridge.get_export_text(),
        is_html: CURRENT_IS_HTML.with(|h| h.get()),
        ..Default::default()
    };
    let action = if source == CopySource::EditedReport {
        // An edit or historical selection never inherits a live URL or file.
        ExternalOpenAction::MaterializeAndOpen
    } else {
        let engine = app.engine.borrow();
        let artifact = (!artifact_id.is_empty())
            .then(|| engine.artifact_row(&artifact_id))
            .flatten();
        let field = |key: &str| artifact.as_ref()?.get(key).and_then(Value::as_str);
        let cached_path = CURRENT_EXTERNAL_PATH.with_borrow(Clone::clone);
        let action = resolve_external_open_action(&ExternalOpenInput {
            artifact_id: &artifact_id,
            artifact_type: field("type"),
            is_html: copy.is_html,
            browser: bridge.get_browser(),
            cached_path: cached_path.as_deref(),
            mode: &copy.mode,
            content: &copy.content,
        });
        if action == ExternalOpenAction::MaterializeAndOpen {
            copy.file_name = field("file_name").map(str::to_owned);
            copy.mime_type = field("mime_type").map(str::to_owned);
        }
        action
    };

    match action {
        ExternalOpenAction::OpenHtmlInBrowser { artifact_id } => {
            open_host_page(app, window, &artifact_id);
        }
        ExternalOpenAction::OpenCachedFile { path } => {
            if let Err(err) = crate::platform::opener::open_path(&path) {
                eprintln!("clarp-slint: could not open cached artifact externally: {err}");
            }
        }
        ExternalOpenAction::OpenHostArtifact { artifact_id } => {
            crate::artifacts_view::open_artifact_externally(app, &artifact_id);
        }
        ExternalOpenAction::MaterializeAndOpen => {
            if copy.content.is_empty() || !bridge.get_can_open_external() {
                return;
            }
            let ticket = CopyTicket::capture(&app.engine.borrow(), artifact_id, source);
            match ticket {
                Some(ticket) => open_materialized(window, ticket, copy),
                None => unavailable(window),
            }
        }
        ExternalOpenAction::None => {}
    }
}

fn open_materialized(window: &AppWindow, ticket: CopyTicket, copy: DisplayedCopy) {
    let window = window.as_weak();
    crate::platform::runtime::handle().spawn_blocking(move || {
        if ticket.visit.strong_count() == 0 {
            return;
        }
        let root = clarp_core::media::cache_dir().unwrap_or_else(std::env::temp_dir);
        let result = ticket.stage(&root, &copy);
        drop(copy);
        if ticket.visit.strong_count() == 0 {
            return;
        }
        let _ = slint::invoke_from_event_loop(move || {
            let (Some(app), Some(window)) = (crate::app(), window.upgrade()) else {
                return;
            };
            let bridge = window.global::<ArtifactPanelBridge>();
            if !bridge.get_open() || !bridge.get_can_open_external() {
                return;
            }
            let opened = ticket.handoff(
                &app.engine.borrow(),
                result,
                crate::platform::opener::open_path,
            );
            match opened {
                Ok(true) => {
                    // i18n: artifact side panel toast after opening an artifact in an external app
                    show_save_toast(&window, &clarp_core::tr!("Opened externally"));
                }
                Ok(false) => {}
                Err(err) => eprintln!("clarp-slint: could not open materialized artifact: {err}"),
            }
        });
    });
}

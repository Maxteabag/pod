//! A document that another page keeps, such as one an organization shares. No
//! Host has a row for it, so its page brings it up to date here.

use std::cell::RefCell;

use clarp_core::org_client::OrgKey;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::canvas::{self, CanvasKey};
use super::viewer::{ReportSource, show_sourced_report};
use super::{CURRENT_CANVAS_KEY, CURRENT_IS_HTML};
use crate::{App, AppWindow, ArtifactPanelBridge, model_sync};

pub(crate) struct PanelDocument<'a> {
    /// Names it among all documents, whoever they belong to.
    pub scope: &'a [&'a str],
    /// The organization that keeps it, and the pictures its text names.
    pub org: &'a OrgKey,
    pub title: &'a str,
    pub summary: &'a str,
    /// The badge beside the title.
    pub kind: &'a str,
    pub html: bool,
    pub text: &'a str,
}

thread_local! {
    static KEPT_BY: RefCell<Option<OrgKey>> = const { RefCell::new(None) };
}

/// The organization that keeps the document on the panel. None for an own
/// artifact and for a message.
pub(crate) fn document_org(window: &AppWindow) -> Option<OrgKey> {
    let shared = window.global::<ArtifactPanelBridge>().get_from_organization();
    KEPT_BY.with_borrow(|org| org.clone().filter(|_| shared))
}

/// The organization that keeps what the panel is about to show.
pub(super) fn keep_by(org: Option<OrgKey>) {
    KEPT_BY.set(org);
}

pub(crate) fn show_document(app: &App, window: &AppWindow, document: &PanelDocument<'_>) {
    let blocks = canvas::text_blocks(document.text, document.html, Some(document.org));
    show_sourced_report(
        app,
        window,
        ReportSource::Document(document.scope),
        document.title,
        document.summary,
        document.kind,
        document.html,
        false,
        0,
        ModelRc::new(VecModel::from(blocks)),
        document.text,
    );
    if *app.overlay.borrow() != "report" {
        crate::commands::open_overlay(app, window, "report");
    }
}

/// Whether the panel is open on this document.
pub(crate) fn shows_document(window: &AppWindow, scope: &[&str]) -> bool {
    window.global::<ArtifactPanelBridge>().get_open()
        && CURRENT_CANVAS_KEY.with_borrow(|key| key.as_ref() == Some(&CanvasKey::scoped(scope, None)))
}

/// Changes the document where it is read. The keyboard and the place in the
/// text stay. So does an earlier version somebody went back to, and a text
/// they are editing: then the new one waits in the list of versions.
pub(crate) fn refresh_document(window: &AppWindow, document: &PanelDocument<'_>) {
    if !shows_document(window, document.scope) {
        return;
    }
    let bridge = window.global::<ArtifactPanelBridge>();
    bridge.set_title(document.title.into());
    bridge.set_subtitle(document.summary.into());
    bridge.set_kind(document.kind.into());
    let key = CanvasKey::scoped(document.scope, None);
    let text = SharedString::from(document.text);
    if !canvas::shows_newest(&bridge, &key) {
        canvas::add_version(&bridge, &key, text, document.html);
        return;
    }
    if bridge.get_source_text() == text && CURRENT_IS_HTML.get() == document.html {
        return;
    }
    super::external::retire();
    super::reader::reset(&bridge);
    CURRENT_IS_HTML.set(document.html);
    bridge.set_has_source(!text.is_empty());
    bridge.set_can_open_external(!text.is_empty());
    bridge.set_read_only(document.html);
    bridge.set_source_text(text.clone());
    bridge.set_copy_text(text);
    let blocks = canvas::text_blocks(document.text, document.html, Some(document.org));
    model_sync::sync_model_rc(&bridge.get_blocks(), blocks, |blocks| bridge.set_blocks(blocks));
    canvas::init_canvas_content(&bridge, key, String::new(), document.html);
}

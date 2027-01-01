//! A document that has no row, such as what a teammate wrote, and whose the
//! document on the panel is.

use std::cell::RefCell;

use clarp_core::org_client::OrgKey;
use slint::{ComponentHandle, ModelRc, VecModel};

use super::CURRENT_CANVAS_KEY;
use super::canvas::{self, CanvasKey};
use super::viewer::{ReportSource, show_sourced_report};
use crate::{App, AppWindow, ArtifactPanelBridge};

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
    /// The person can keep it as an artifact of their own.
    pub can_save: bool,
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
        ReportSource::Document { scope: document.scope, can_save: document.can_save },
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

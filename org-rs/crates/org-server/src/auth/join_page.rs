//! The page that an invitation leads to as an HTTPS link, for mail programs that take away a link
//! into an app. What it is given stands behind the `#`. A browser sends that to nobody, so the code
//! of an invitation is in no log on its way, and the page is the same for everybody.
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, REFERRER_POLICY, X_CONTENT_TYPE_OPTIONS,
};
use axum::response::{Html, IntoResponse};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use ring::digest::{digest, SHA256};
use std::sync::LazyLock;

struct Page {
    html: String,
    /// Lets the page use its own script and style, and nothing else at all.
    policy: String,
}

static PAGE: LazyLock<Page> = LazyLock::new(|| {
    let script = include_str!("join_page/page.js");
    let style = include_str!("join_page/page.css");
    let hash = |text: &str| STANDARD.encode(digest(&SHA256, text.as_bytes()));
    Page {
        html: include_str!("join_page/page.html")
            .replacen("{style}", style, 1)
            .replacen("{script}", script, 1),
        policy: format!(
            "default-src 'none'; script-src 'sha256-{}'; style-src 'sha256-{}'; base-uri 'none'; \
             form-action 'none'; frame-ancestors 'none'",
            hash(script),
            hash(style)
        ),
    }
});

pub(super) async fn show() -> impl IntoResponse {
    let headers = [
        (CACHE_CONTROL, "no-store"),
        (REFERRER_POLICY, "no-referrer"),
        (X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (CONTENT_SECURITY_POLICY, PAGE.policy.as_str()),
    ];
    (headers, Html(PAGE.html.as_str()))
}

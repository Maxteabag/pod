//! The page that an invitation leads to as an HTTPS link, for mail programs that take away a link
//! into an app. What it is given stands behind the `#`. A browser sends that to nobody, so the code
//! of an invitation is in no log on its way, and the page is the same for everybody. Where calls are
//! made into text, it says so above the button.
use axum::extract::State;
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, REFERRER_POLICY, X_CONTENT_TYPE_OPTIONS,
};
use axum::response::{Html, IntoResponse};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use org_calls::consent::TEXT;
use org_core::AppState;
use ring::digest::{digest, SHA256};
use std::sync::LazyLock;

struct Page {
    html: String,
    /// The same where calls are made into text.
    told: String,
    /// Lets the page use its own script and style, and nothing else at all.
    policy: String,
}

static PAGE: LazyLock<Page> = LazyLock::new(|| {
    let script = include_str!("join_page/page.js");
    let style = include_str!("join_page/page.css");
    let hash = |text: &str| STANDARD.encode(digest(&SHA256, text.as_bytes()));
    let html = |told: &str| {
        include_str!("join_page/page.html")
            .replacen("{style}", style, 1)
            .replacen("{transcription}", told, 1)
            .replacen("{script}", script, 1)
    };
    Page {
        html: html(""),
        told: html(&format!("<p>{TEXT}</p>\n")),
        policy: format!(
            "default-src 'none'; script-src 'sha256-{}'; style-src 'sha256-{}'; base-uri 'none'; \
             form-action 'none'; frame-ancestors 'none'",
            hash(script),
            hash(style)
        ),
    }
});

pub(super) async fn show(State(state): State<AppState>) -> impl IntoResponse {
    let told = state
        .db
        .with_conn(|conn| org_calls::at_the_door(conn, &state));
    let html = match told {
        Ok(Some(_)) => PAGE.told.as_str(),
        _ => PAGE.html.as_str(),
    };
    let headers = [
        (CACHE_CONTROL, "no-store"),
        (REFERRER_POLICY, "no-referrer"),
        (X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (CONTENT_SECURITY_POLICY, PAGE.policy.as_str()),
    ];
    (headers, Html(html))
}

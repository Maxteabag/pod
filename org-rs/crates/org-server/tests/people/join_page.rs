//! The page that an invitation leads to when it is sent as an HTTPS link.
use super::*;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use org_core::AppState;
use regex::Regex;
use ring::digest::{digest, SHA256};
use std::collections::{BTreeMap, BTreeSet};

const PAGE: &str = "/join";

/// What stands in the only element of this name.
fn inside<'a>(html: &'a str, name: &str) -> &'a str {
    let (_, rest) = html.split_once(&format!("<{name}>")).unwrap();
    let (text, rest) = rest.split_once(&format!("</{name}>")).unwrap();
    assert!(!rest.contains(&format!("<{name}")), "a second {name}");
    text
}

/// What is said beside the page, but for how long it is.
fn headers(page: &Reply) -> BTreeMap<&str, &str> {
    let headers = page.headers.iter();
    headers
        .map(|(name, value)| (name.as_str(), value.to_str().unwrap()))
        .filter(|(name, _)| *name != "content-length")
        .collect()
}

#[tokio::test]
async fn the_page_is_the_same_for_everybody_and_leads_only_into_the_app() {
    let org = Org::memory();
    let nobody = Person::nobody();
    let page = org.read(PAGE, &nobody).await;
    assert_eq!(page.status, 200);
    let html = std::str::from_utf8(&page.body).unwrap();
    let hash = |name| {
        let text = inside(html, name).as_bytes();
        format!("'sha256-{}'", STANDARD.encode(digest(&SHA256, text)))
    };
    let policy = format!(
        "default-src 'none'; script-src {}; style-src {}; base-uri 'none'; form-action 'none'; \
         frame-ancestors 'none'",
        hash("script"),
        hash("style")
    );
    let expected = [
        ("cache-control", "no-store"),
        ("content-security-policy", &policy),
        ("content-type", "text/html; charset=utf-8"),
        ("referrer-policy", "no-referrer"),
        ("x-content-type-options", "nosniff"),
    ];
    assert_eq!(headers(&page), BTreeMap::from(expected));

    let address = Regex::new(r#"[a-z][a-z0-9+.-]*://[^\s"'`<>]*|["'(]//[^\s"'`<>]*"#).unwrap();
    let addresses: BTreeSet<_> = address
        .find_iter(html)
        .map(|found| found.as_str())
        .collect();
    assert_eq!(addresses, BTreeSet::from(["pod://org-join?"]));

    // It says nothing of whose server this is.
    let other = Org::over(AppState::new_in_memory("org-beta").unwrap());
    assert_eq!(other.read(PAGE, &nobody).await.body, page.body);

    let head = org.ask("HEAD", PAGE, &nobody).send("").await;
    assert_eq!((head.status, headers(&head)), (200, headers(&page)));
    assert!(head.body.is_empty());
    let post = org.ask("POST", PAGE, &nobody).send("code=code_x").await;
    assert_eq!((post.status, post.body.is_empty()), (405, true));
}

#[tokio::test]
async fn to_open_the_page_uses_no_invitation_and_leaves_nothing_of_it() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let code = org.code(&carol, "alice", json!({})).await;
    let nobody = Person::nobody();
    let page = org.read(PAGE, &nobody).await;
    assert_eq!(page.status, 200);
    let before = org.rows();
    // A browser keeps what stands behind the `#`. Here somebody put it where it is sent.
    let path = format!("{PAGE}?org_id=org_x&code={code}");
    for _ in 0..100 {
        assert_eq!(org.read(&path, &nobody).await.body, page.body);
    }
    assert_eq!(org.rows(), before);
    org.redeem(&code, "alice phone", "app").await.is(200);
}

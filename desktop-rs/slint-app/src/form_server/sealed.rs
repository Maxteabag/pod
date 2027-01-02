//! A page that somebody else wrote, or one of the person's own that others
//! may have changed. It draws itself and answers to clicks, and that is all:
//! it reaches no network, not even this server, it keeps nothing, and nobody
//! hears its answers. A link opens in the browser, and only after a click.
//!
//! It has an address of its own, in a frame of a page of ours. So what it may
//! do is said of it alone, ours can open a link for it, and the side panel,
//! which is asked about what stands in a frame too, knows the address.

use clarp_core::text::html_escaped;
use clarp_core::tr;

// i18n-screen: form card

/// What the page may do, from wherever it is opened. It has no origin.
pub(super) const POLICY: &str = "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; \
img-src data: blob:; font-src data:; media-src data: blob:; form-action 'none'; base-uri 'none'; object-src 'none'";

/// It connects to nobody, neither to another browser nor on the way out. The
/// policy has no words for these two, and this line has.
pub(super) const NOBODY: &str = "Connection-Allowlist: ()";

/// What connects two browsers is taken away from every frame without an
/// origin: from the page, and from whatever it makes for itself. The side
/// panel runs this there before anything else.
#[cfg(feature = "embedded-webview")]
pub(crate) const IN_EVERY_FRAME: &str = "if (self.origin === 'null') \
for (const it of ['RTCPeerConnection', 'webkitRTCPeerConnection', 'mozRTCPeerConnection']) delete window[it];";

/// Before the page, in its frame. It takes the same away from a page that
/// stands in the browser. Links to a place in the page move there, and the
/// rest is asked for outside.
pub(super) const INSIDE: &str = "<!doctype html><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<script>for (const it of ['RTCPeerConnection', 'webkitRTCPeerConnection', 'mozRTCPeerConnection']) delete window[it];\
addEventListener('click', (e) => {\
const a = e.target.closest && e.target.closest('a[href]'); if (!a) return; e.preventDefault();\
const to = a.getAttribute('href').trim();\
if (to.startsWith('#')) { const at = decodeURIComponent(to.slice(1));\
(document.getElementById(at) || document.getElementsByName(at)[0] || document.documentElement).scrollIntoView(); return; }\
parent.postMessage({ link: a.href }, '*');}, true);</script>";

/// What our page around it may do: show that page. Its address comes last.
pub(super) const AROUND: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; \
form-action 'none'; base-uri 'none'; object-src 'none'; frame-src ";

/// Our page, with the frame.
const OURS: &str = "<!doctype html><meta charset=\"utf-8\"><meta name=\"referrer\" content=\"no-referrer\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<style>html,body{margin:0;height:100%}iframe{display:block;width:100%;height:100%;border:0}</style>";
const FRAME: &str = "<iframe sandbox=\"allow-scripts\" src=\"";

/// A line over the frame.
const LINE: &str = "<style>body{display:flex;flex-direction:column}iframe{flex:1;min-height:0}\
p{color-scheme:light dark;margin:0;padding:8px 12px;font:13px/1.4 system-ui,sans-serif;\
color:CanvasText;background:Canvas;border-bottom:1px solid GrayText}</style><p role=\"note\">";

/// Our page, up to the address. `asks`: it is a form of the person's own, and
/// says why it takes no answers.
pub(super) fn before(asks: bool) -> String {
    let why = asks.then(|| {
        // i18n: an opened form, line above it: somebody in the organization could change it, so what is filled in goes nowhere
        let why = tr!("Others may have changed this form, so it takes no answers. To answer it, restore a version from before that.");
        format!("{LINE}{}</p>", html_escaped(&why))
    });
    [OURS, &why.unwrap_or_default(), FRAME].concat()
}

/// Our page, from the address on. The page can ask for a link by itself. The
/// browser knows whether somebody clicked just now, and one click opens one
/// link.
pub(super) const AFTER: &str = "\"></iframe><script>let last = 0;\
addEventListener('message', (e) => {\
if (e.source !== document.querySelector('iframe').contentWindow) return;\
if (!navigator.userActivation || !navigator.userActivation.isActive || Date.now() - last < 1000) return;\
let to; try { to = new URL(String(e.data && e.data.link)); } catch { return; }\
if (!['https:', 'http:', 'mailto:'].includes(to.protocol) || to.origin === location.origin) return;\
last = Date.now();\
if (location.hash === '#panel') location.href = to.href; else open(to.href, '_blank', 'noopener,noreferrer');});</script>";

/// Where a page is that stands in the app's own panel.
pub(super) const PANEL: &str = "#panel";

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use serde_json::json;

    use super::super::{FormContext, serve};
    use super::*;

    /// What a browser gets there: what it is told, and the page.
    fn get(url: &str) -> (String, String) {
        ask("GET", url)
    }

    fn ask(how: &str, url: &str) -> (String, String) {
        let (at, path) = url.strip_prefix("http://").unwrap().split_once('/').unwrap();
        let mut stream = std::net::TcpStream::connect(at).unwrap();
        write!(stream, "{how} /{path} HTTP/1.1\r\nHost: {at}\r\nContent-Length: 2\r\n\r\n{{}}").unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        let (head, page) = answer.split_once("\r\n\r\n").unwrap();
        (head.to_owned(), page.to_owned())
    }

    const WRITTEN: &str = "<p title=\"a & b\">Herons</p>\"></iframe><script>alert(1)</script>";

    #[test]
    fn what_somebody_wrote_has_an_address_and_rules_of_its_own() {
        let row = json!({"type": "html_form", "title": "Season", "content": WRITTEN});
        let url = serve("page-of-bob", &row, FormContext::sealed(&row, "org-alpha", None), false, None).unwrap();
        let (told, ours) = get(&url);
        let inside = format!("{url}/inside");
        assert!(told.starts_with("HTTP/1.1 200"), "{told}");
        assert!(told.contains(&format!("Content-Security-Policy: {AROUND}{inside}\r\n")), "ours shows that page alone: {told}");
        assert!(ours.contains(&format!("<iframe sandbox=\"allow-scripts\" src=\"{inside}\"></iframe>")), "{ours}");
        assert!(!ours.contains("Herons"), "nothing that somebody wrote stands in ours: {ours}");
        assert!(!ours.contains("role=\"note\""), "it never asked this person anything: {ours}");

        let (told, theirs) = get(&inside);
        assert!(told.starts_with("HTTP/1.1 200"), "{told}");
        assert!(told.contains(&format!("Content-Security-Policy: {POLICY}\r\n")) && told.contains(&format!("{NOBODY}\r\n")), "{told}");
        assert_eq!(theirs, format!("{INSIDE}{WRITTEN}"), "it is as it was written");

        super::super::forget("page-of-bob");
        assert!(get(&url).0.starts_with("HTTP/1.1 404") && get(&inside).0.starts_with("HTTP/1.1 404"), "neither outlives the right to read it");
    }

    /// Its owner answered it until somebody changed it.
    #[test]
    fn a_form_that_others_may_have_changed_takes_no_answers_and_says_why() {
        let form = |version: u64, content: &str| json!({
            "type": "html_form", "title": "Season", "version": version, "content": content,
            "answer_schema": {"properties": {"lake": {}}}, "connect_origins": ["https://maps.example.test"],
        });
        let own = |row: &serde_json::Value| FormContext::from_row(row, "host".into(), false);
        let first = form(1, "<h1>Which lake?</h1>");
        let open = serve("form-of-ours", &first, own(&first), false, None).unwrap();
        assert!(get(&open).1.contains("clarpForm"), "it hears the answers of the first version");

        let changed = form(2, WRITTEN);
        let shut = own(&changed).shut();
        assert!(shut != own(&changed) && shut == own(&changed).shut());
        let url = serve("form-of-ours", &changed, shut, false, None).unwrap();
        assert!(get(&open).0.starts_with("HTTP/1.1 404"), "the page before it is over");
        let (told, ours) = get(&url);
        let inside = format!("{url}/inside");
        assert!(told.contains(&format!("Content-Security-Policy: {AROUND}{inside}\r\n")) && !told.contains("maps.example.test"), "{told}");
        let (line, frame) = ours.split_once("</p>").unwrap();
        assert!(line.contains("<p role=\"note\">") && frame.starts_with(&format!("<iframe sandbox=\"allow-scripts\" src=\"{inside}\">")), "{ours}");
        assert!(!ours.contains("clarpForm") && !ours.contains("Herons"), "{ours}");
        let (told, theirs) = get(&inside);
        assert!(told.contains(&format!("Content-Security-Policy: {POLICY}\r\n")), "{told}");
        assert_eq!(theirs, format!("{INSIDE}{WRITTEN}"));
        for action in ["submit", "draft", "log"] {
            assert!(ask("POST", &format!("{url}/{action}")).0.starts_with("HTTP/1.1 403"), "{action}");
        }

        // A report never asked for answers.
        let report = json!({"type": "html_form", "title": "Season", "content": WRITTEN, "read_only": true});
        let url = serve("report-of-ours", &report, own(&report).shut(), false, None).unwrap();
        assert!(!get(&url).1.contains("role=\"note\"") && get(&format!("{url}/inside")).0.starts_with("HTTP/1.1 200"));
    }

    #[test]
    fn what_this_computer_made_has_no_page_inside() {
        let row = json!({"type": "html_form", "title": "Season", "content": "<h1>Ours</h1>", "read_only": true});
        let url = serve("page-of-ours", &row, FormContext::from_row(&row, "host".into(), false), false, None).unwrap();
        assert!(get(&url).0.starts_with("HTTP/1.1 200"));
        assert!(get(&format!("{url}/inside")).0.starts_with("HTTP/1.1 404"));
    }

    #[test]
    fn it_reaches_nothing() {
        for part in POLICY.split(';') {
            let (what, whom) = part.trim().split_once(' ').unwrap();
            assert!(!whom.contains("http") && !whom.contains("self") && !whom.contains('*'), "{what} {whom}");
            assert!(what != "sandbox" || whom == "allow-scripts", "{whom}");
        }
        assert!(POLICY.contains("default-src 'none'") && AROUND.starts_with("default-src 'none'"));
    }

    #[cfg(feature = "embedded-webview")]
    #[test]
    fn what_the_page_loses_no_frame_in_it_has_either() {
        let (whose, lost) = IN_EVERY_FRAME.split_once(") ").unwrap();
        assert_eq!(whose, "if (self.origin === 'null'", "what this computer made keeps everything");
        assert!(lost.contains("'RTCPeerConnection'") && INSIDE.contains(lost), "{lost}");
    }
}

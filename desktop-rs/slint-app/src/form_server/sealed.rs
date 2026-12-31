//! A page that somebody else wrote. It draws itself and answers to clicks,
//! and that is all. It reaches no network, not even this server, it keeps
//! nothing, and nobody hears its answers. A link opens in the browser, and
//! only after a click.

/// What the page may do. It stands in a frame that has no origin, and a
/// frame that is written into a page has the policy of that page.
pub(super) const POLICY: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; \
img-src data: blob:; font-src data:; media-src data: blob:; form-action 'none'; base-uri 'none'; object-src 'none'";

/// Links to a place in the page move there. The rest is asked for outside.
const INSIDE: &str = "<!doctype html><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<script>addEventListener('click', (e) => {\
const a = e.target.closest && e.target.closest('a[href]'); if (!a) return; e.preventDefault();\
const to = a.getAttribute('href').trim();\
if (to.startsWith('#')) { const at = decodeURIComponent(to.slice(1));\
(document.getElementById(at) || document.getElementsByName(at)[0] || document.documentElement).scrollIntoView(); return; }\
parent.postMessage({ link: a.href }, '*');}, true);</script>";

const BEFORE: &str = "<!doctype html><meta charset=\"utf-8\"><meta name=\"referrer\" content=\"no-referrer\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<style>html,body{margin:0;height:100%}iframe{display:block;width:100%;height:100%;border:0}</style>\
<iframe sandbox=\"allow-scripts\" srcdoc=\"";

/// The page can ask for a link by itself. The browser knows whether somebody
/// clicked just now, and one click opens one link.
const AFTER: &str = "\"></iframe><script>let last = 0;\
addEventListener('message', (e) => {\
if (e.source !== document.querySelector('iframe').contentWindow) return;\
if (!navigator.userActivation || !navigator.userActivation.isActive || Date.now() - last < 1000) return;\
let to; try { to = new URL(String(e.data && e.data.link)); } catch { return; }\
if (!['https:', 'http:', 'mailto:'].includes(to.protocol) || to.origin === location.origin) return;\
last = Date.now();\
if (location.hash === '#panel') location.href = to.href; else open(to.href, '_blank', 'noopener,noreferrer');});</script>";

/// Where a page is that stands in the app's own panel.
pub(super) const PANEL: &str = "#panel";

pub(super) fn page(html: &str) -> String {
    let written = format!("{INSIDE}{html}").replace('&', "&amp;").replace('"', "&quot;");
    format!("{BEFORE}{written}{AFTER}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_cannot_get_out_of_its_frame() {
        let made = page("<p title=\"a & b\">Hi</p>\"></iframe><script>alert(1)</script>");
        let (_, rest) = made.split_once("srcdoc=\"").unwrap();
        let (inside, after) = rest.split_once('"').unwrap();
        assert!(inside.contains("<p title=&quot;a &amp; b&quot;>Hi</p>&quot;></iframe><script>alert(1)</script>"), "{inside}");
        assert_eq!(format!("\"{after}"), AFTER, "nothing it wrote stands outside");
        assert_eq!(made.matches("sandbox=\"allow-scripts\"").count(), 1);
    }

    #[test]
    fn it_reaches_nothing() {
        for part in POLICY.split(';') {
            let (what, whom) = part.trim().split_once(' ').unwrap();
            assert!(!whom.contains("http") && !whom.contains("self") && !whom.contains('*'), "{what} {whom}");
        }
        assert!(POLICY.starts_with("default-src 'none'"));
    }
}

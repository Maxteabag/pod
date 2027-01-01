//! Pure headless presenter for the Updates surface and Report HTML/Markdown projection.

use clarp_core::json::{self, Object};
use clarp_core::tr;
use serde_json::Value;

use crate::artifacts::{card_label, same_words};
use crate::ports::{Presenter, UpdatesDataPort};
use crate::processes::{is_active_job, status_word};

// i18n-screen: updates

pub type ReportCacheKey = (String, bool, u64, usize);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportFingerprint {
    pub id: String,
    pub title: String,
    pub summary: String,
    pub kind: String,
    pub html: bool,
    pub raw_source: String,
    pub body: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AttentionVm {
    pub id: String,
    pub artifact_id: String,
    pub session: String,
    pub can_snooze: bool,
    pub approval: bool,
    pub allow_custom: bool,
    pub options: Vec<(String, String, String, bool)>,
    pub pending: bool,
    pub title: String,
    pub question: String,
    pub context: String,
    pub meta: String,
    pub no_label: String,
    pub yes_label: String,
    pub revision: i32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct UpdateJobVm {
    pub id: String,
    pub pending: bool,
    pub title: String,
    pub detail: String,
    pub active: bool,
    pub failed: bool,
    pub cancelled: bool,
    pub status: String,
    pub progress: f32,
    pub can_cancel: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateArtifactVm {
    pub id: String,
    pub kind: String,
    /// The stored kind, which picks the icon.
    pub raw_kind: String,
    pub agent: String,
    pub failed: bool,
    pub outcome: String,
    pub title: String,
    pub summary: String,
    pub progress: String,
    pub countdown: String,
    pub readable: bool,
    pub session: String,
    pub form: bool,
    pub can_delete: bool,
    pub confirm_delete: bool,
    pub deleting: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoryBubbleVm {
    pub session: String,
    pub name: String,
    pub initial: String,
    pub unseen: bool,
    pub count: i32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct UpdatesSurfaceVm {
    pub attention_count: i32,
    pub stories: Vec<StoryBubbleVm>,
    pub attention: Vec<AttentionVm>,
    pub snoozed: Vec<AttentionVm>,
    pub jobs: Vec<UpdateJobVm>,
    pub artifacts: Vec<UpdateArtifactVm>,
    pub loading: bool,
    pub error: String,
}

/// Stateless presenter projecting [`UpdatesSurfaceVm`] from an [`UpdatesDataPort`].
#[derive(Debug, Default, Clone, Copy)]
pub struct UpdatesPresenter;

impl<'a, P: UpdatesDataPort + ?Sized> Presenter<(&'a P, Option<(&'a str, &'a str)>), UpdatesSurfaceVm>
    for UpdatesPresenter
{
    fn project(&self, (port, armed_delete): (&'a P, Option<(&'a str, &'a str)>)) -> UpdatesSurfaceVm {
        project_updates_surface(port, armed_delete)
    }
}

fn text(object: &Object, key: &str) -> String {
    json::js_string(object.get(key))
}

fn first(object: &Object, keys: &[&str], fallback: &str) -> String {
    keys.iter()
        .map(|k| text(object, k))
        .find(|v| !v.is_empty())
        .unwrap_or_else(|| fallback.to_owned())
}

pub fn report_cache_key(id: &str, convert_html: bool, body: &str) -> ReportCacheKey {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    body.hash(&mut hasher);
    (id.to_owned(), convert_html, hasher.finish(), body.len())
}

/// The artifacts the Updates surface lists. CI runs stay in their chat.
pub fn updates_listed(values: &[Value]) -> impl Iterator<Item = &Object> {
    values
        .iter()
        .filter_map(Value::as_object)
        .filter(|artifact| {
            let kind = artifact.get("type").and_then(Value::as_str).unwrap_or_default();
            kind != "workflow_run" && !clarp_core::artifact_summary::is_story(kind)
        })
}

/// Byte offsets refer to the original source even when the target needs unescaping.
pub(crate) struct MarkdownDestination<'a> {
    pub title: &'a str,
    pub raw: &'a str,
    pub covered: (usize, usize),
    pub target: std::borrow::Cow<'a, str>,
}

fn unescape_destination(raw: &str) -> std::borrow::Cow<'_, str> {
    let Some(first) = raw.find('\\') else {
        return raw.into();
    };
    let mut target = String::with_capacity(raw.len());
    target.push_str(&raw[..first]);
    let mut chars = raw[first..].chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\'
            && let Some(escaped) = chars.next_if(|&c| matches!(c, '(' | ')' | '\\'))
        {
            target.push(escaped);
        } else {
            target.push(c);
        }
    }
    target.into()
}

/// Reports accept a bare ]( across lines. Citations require a label opener
/// and also accept file targets. The caller supplies one line for citations.
pub(crate) fn markdown_destinations(
    text: &str,
    citations: bool,
) -> impl Iterator<Item = MarkdownDestination<'_>> {
    let supported = move |url: &str| {
        url.starts_with("https://")
            || url.starts_with("http://")
            || (citations && url.starts_with("file://"))
    };
    let bytes = text.as_bytes();
    let mut search = 0;
    let mut label_from = 0;
    let mut overlap = None;
    std::iter::from_fn(move || {
        loop {
            let at = search + text[search..].find(']')?;
            search = at + 1;
            if bytes.get(search) != Some(&b'(') {
                continue;
            }
            let start = at + 2;
            let covered_from = overlap.take().unwrap_or(start);
            let label = &text[label_from..at];
            label_from = start;
            let title = if citations {
                let Some((_, title)) = label.split_once('[') else {
                    continue;
                };
                title
            } else {
                ""
            };
            let accepted = supported(text[start..].trim_start());
            // Advance even on failure. A fresh link inside an unfinished target
            // owns its own close. Never hash or copy every suffix up to that close.
            let mut escaped = false;
            let mut depth = 0usize;
            let mut close = None;
            search = text.len();
            let mut i = start;
            while i < bytes.len() {
                match bytes[i] {
                    b'\\' => {
                        escaped = true;
                        i += 1;
                    }
                    b'(' => depth += 1,
                    b')' if depth == 0 => {
                        close = Some(i);
                        search = i + 1;
                        break;
                    }
                    b')' => {
                        // Keep the legacy first close only if balancing fails.
                        close.get_or_insert(i);
                        depth -= 1;
                    }
                    b']' if bytes.get(i + 1) == Some(&b'(') => {
                        if !accepted || supported(text[i + 2..].trim_start()) {
                            // A contiguous prefix such as https://a/[x is not a
                            // second bare citation if the inner link succeeds.
                            if citations
                                && accepted
                                && close.is_none()
                                && !text[start..i].contains(char::is_whitespace)
                            {
                                overlap = Some(covered_from);
                            }
                            search = i;
                            break;
                        }
                        // Literal ]( inside a URL can still balance. If it
                        // doesn't, recover the next title after this opener.
                        label_from = i + 2;
                    }
                    _ => {}
                }
                i += 1;
            }
            let Some(end) = close else { continue };
            label_from = label_from.max(end + 1);
            if accepted {
                let raw = text[start..end].trim();
                return Some(MarkdownDestination {
                    title,
                    raw,
                    covered: (covered_from, end),
                    target: if escaped {
                        unescape_destination(raw)
                    } else {
                        raw.into()
                    },
                });
            }
        }
    })
}

/// The web links of a Markdown body, in order, once each.
pub fn extract_markdown_links(markdown: &str) -> Vec<String> {
    // Small reports need no hash table. Once promoted, keep the set for
    // membership only and retain first-seen order in the vector.
    const SMALL: usize = 32;
    let mut found: Vec<String> = Vec::new();
    let mut first = [""; SMALL];
    let mut seen = None;
    for link in markdown_destinations(markdown, false) {
        let url = link.target;
        if found.len() < SMALL {
            if found.iter().any(|s| s == url.as_ref()) {
                continue;
            }
            first[found.len()] = link.raw;
        } else {
            let seen = seen.get_or_insert_with(|| {
                std::collections::HashSet::from(first.map(unescape_destination))
            });
            if !seen.insert(url.clone()) {
                continue;
            }
        }
        found.push(url.into_owned());
    }
    found
}

pub fn project_attention(port: &(impl UpdatesDataPort + ?Sized), item: &Object) -> AttentionVm {
    let id = text(item, "decision_id");
    let session = text(item, "session");
    let name = text(item, "agent_name");
    let host = text(item, "host");
    let known = port.decision_agent(&session);
    // A session ID is never a name: without a display name the card says
    // nothing about who asks.
    let name = if known.is_empty() { name } else { known };
    let name = if name == session { String::new() } else { name };
    let meta = match (name.is_empty(), host.is_empty()) {
        (true, _) => host,
        (false, true) => name,
        (false, false) => format!("{name} ({host})"),
    };
    // i18n: updates, a decision without a title (noun)
    let title = first(item, &["title"], &tr!("Decision"));
    let mut question = first(item, &["question", "summary"], "");
    let mut context = text(item, "context");
    if same_words(&context, &title) || same_words(&context, &question) {
        context.clear();
    }
    if same_words(&question, &title) {
        question.clear();
    }
    let response = text(item, "response_type");
    let recommended = text(item, "recommended_option_id");
    let options = item.get("options").and_then(Value::as_array).into_iter().flatten()
        .filter_map(Value::as_object)
        .filter_map(|option| {
            let id = text(option, "id");
            let best = id == recommended;
            (!id.is_empty()).then(|| (id, text(option, "label"), text(option, "description"), best))
        }).collect();
    AttentionVm {
        approval: response.is_empty() || response == "approval",
        allow_custom: response == "text_input" || item.get("allow_custom_text").and_then(Value::as_bool) == Some(true),
        options,
        can_snooze: !id.is_empty() && port.can_snooze_decision(&session),
        session,
        artifact_id: text(item, "artifact_id"),
        pending: port.update_action_pending("decision", &id),
        title,
        question,
        context,
        meta,
        // i18n: decision card, answer button that declines, when the agent names none
        no_label: first(item, &["no_label"], &tr!("answer" => "No")),
        // i18n: decision card, answer button that approves, when the agent names none
        yes_label: first(item, &["yes_label"], &tr!("answer" => "Yes")),
        revision: json::js_number(item.get("revision")) as i32,
        id,
    }
}

// Keep the shared compact card labels in their original form on other surfaces.
fn sentence_label(label: &str) -> String {
    let mut chars = label.chars();
    let Some(first) = chars.next() else { return String::new() };
    first.to_uppercase().chain(chars.flat_map(char::to_lowercase)).collect()
}

/// The word for a state worth naming. Work that runs has a spinner, and a
/// result that is simply there needs no word.
fn notable_status(status: &str) -> String {
    match status {
        "" | "ready" | "completed" | "done" | "success" | "succeeded" | "active" | "running"
        | "in_progress" => String::new(),
        // i18n: Updates, a job or publication waiting to start.
        "queued" | "waiting" | "pending" => tr!("Waiting"),
        // i18n: Updates, work that did not succeed
        "failed" | "failure" => tr!("Failed"),
        other => sentence_label(&status_word(other).replace('_', " ")),
    }
}

pub fn project_update_job(port: &(impl UpdatesDataPort + ?Sized), job: &Object) -> UpdateJobVm {
    let id = text(job, "job_id");
    let status = text(job, "status");
    UpdateJobVm {
        pending: port.update_action_pending("job", &id),
        // i18n: chat list and processes, title of a background job that has none of its own (noun)
        title: first(job, &["title", "kind"], &tr!("Background job")),
        detail: text(job, "detail"),
        active: is_active_job(&status),
        failed: status == "failed",
        cancelled: matches!(status.as_str(), "cancelled" | "canceled" | "stopped" | "killed"),
        status: notable_status(&status),
        progress: port.background_job_progress(job) as f32,
        can_cancel: job.get("can_cancel") != Some(&Value::Bool(false)),
        id,
    }
}

pub fn project_update_artifact(
    port: &(impl UpdatesDataPort + ?Sized),
    artifact: &Object,
    armed_delete: Option<(&str, &str)>,
) -> UpdateArtifactVm {
    let kind = first(artifact, &["type"], "item");
    // An artifact can have a title and content without a lifecycle.
    let outcome = ["conclusion", "status"]
        .into_iter()
        .filter_map(|key| artifact.get(key)?.as_str())
        .map(str::trim)
        .find(|word| !word.is_empty() && !word.eq_ignore_ascii_case("unknown"))
        .unwrap_or_default();
    let plan = json::object(artifact, "plan");
    let count = |object: &Object, key: &str| json::js_number(object.get(key)).max(0.0) as i64;
    let (total, completed) = if kind == "plan" {
        (count(&plan, "total_count"), count(&plan, "completed_count"))
    } else {
        (
            count(artifact, "total_steps"),
            count(artifact, "completed_steps"),
        )
    };
    let progress = match kind.as_str() {
        // i18n: plan or workflow card: steps finished of all; {0} finished, {1} in all
        "plan" | "workflow_run" if total > 0 => tr!("{0} / {1} completed", completed, total),
        // i18n: plan or workflow card: work under way
        "plan" | "workflow_run" if outcome == "active" => tr!("In progress"),
        _ => String::new(),
    };
    let countdown = if kind == "countdown" {
        let zone = text(artifact, "time_zone");
        let at = match chrono::DateTime::parse_from_rfc3339(&text(artifact, "target_at")) {
            Ok(target) => {
                let tag = clarp_core::i18n::current();
                let (day, time) = (
                    clarp_core::i18n::format::date(tag, target.date_naive()),
                    clarp_core::i18n::format::time(
                        tag,
                        target.time(),
                        clarp_core::i18n::format::Clock::H24,
                    ),
                );
                // i18n: countdown card, the target as a date and time ("Nov 26, 2026 at 14:05"); {0} is the date, {1} the time
                tr!("{0} at {1}", day, time)
            }
            Err(_) => text(artifact, "target_at"),
        };
        if zone.is_empty() {
            at
        } else {
            format!("{at}, {zone}")
        }
    } else {
        String::new()
    };
    let artifact_id = text(artifact, "artifact_id");
    let can_delete = !artifact_id.is_empty() && !matches!(kind.as_str(), "decision" | "question");
    let session = text(artifact, "session");
    let deleting = port.library_discard_pending(&session, &artifact_id);
    let confirm_delete = can_delete && !deleting && armed_delete == Some((artifact_id.as_str(), session.as_str()));
    UpdateArtifactVm {
        id: artifact_id,
        raw_kind: kind.clone(),
        kind: match kind.as_str() {
            // i18n: Updates, category for a publication without a specific type.
            "item" | "unknown" => tr!("Artifact"),
            "pdf" => "PDF".into(),
            _ => sentence_label(&card_label(&kind)),
        },
        failed: matches!(
            outcome,
            "failed" | "failure" | "timed_out" | "action_required"
        ),
        outcome: notable_status(outcome),
        agent: text(artifact, "agent_name"),
        // i18n: Updates, default title for a shared item without its own name
        title: first(artifact, &["file_name", "title"], &tr!("Artifact")),
        summary: text(artifact, "summary"),
        progress,
        countdown,
        readable: kind == "native_ui" || port.artifact_is_viewable_report(artifact),
        session,
        form: kind == "html_form",
        can_delete,
        confirm_delete,
        deleting,
    }
}

pub fn project_updates_surface(
    port: &(impl UpdatesDataPort + ?Sized),
    armed_delete: Option<(&str, &str)>,
) -> UpdatesSurfaceVm {
    let stories = port
        .story_groups()
        .into_iter()
        .map(|g| StoryBubbleVm {
            initial: crate::profile::initial_of(&g.agent_name),
            session: g.session,
            name: g.agent_name,
            unseen: g.unseen_count > 0,
            count: g.slides.len() as i32,
        })
        .collect();
    let attention = port
        .attention_items()
        .iter()
        .filter_map(Value::as_object)
        .map(|item| project_attention(port, item))
        .collect();
    let snoozed = port
        .snoozed_decisions()
        .iter()
        .filter_map(Value::as_object)
        .map(|item| project_attention(port, item))
        .collect();
    let jobs = port
        .background_jobs()
        .iter()
        .filter_map(Value::as_object)
        .filter(|job| !port.is_janitor_session(&text(job, "session")))
        .map(|job| project_update_job(port, job))
        .collect();
    let decision_artifacts: std::collections::HashSet<_> = port
        .snoozed_decisions()
        .iter()
        .chain(port.attention_items())
        .filter_map(|row| Some((row["session"].as_str()?, row["artifact_id"].as_str()?)))
        .collect();
    let artifacts = updates_listed(port.update_artifacts())
        .filter(|artifact| {
            let session = artifact.get("session").and_then(Value::as_str).unwrap_or_default();
            let id = artifact.get("artifact_id").and_then(Value::as_str).unwrap_or_default();
            // An event can deliver an individual artifact outside the regular list.
            !port.is_janitor_session(session) && !decision_artifacts.contains(&(session, id))
        })
        .map(|artifact| project_update_artifact(port, artifact, armed_delete))
        .collect();
    UpdatesSurfaceVm {
        attention_count: port.attention_count() as i32,
        stories,
        attention,
        snoozed,
        jobs,
        artifacts,
        loading: port.updates_loading(),
        error: port.updates_error().to_owned(),
    }
}

/// Sanitized report HTML as Markdown: headings, paragraphs, lists, emphasis,
/// code and links survive; scripts, styles and everything else become plain text.
pub fn html_markdown(html: &str) -> String {
    fn attribute(tag: &str, name: &str) -> String {
        let lower = tag.to_ascii_lowercase();
        let Some(at) = lower.find(&format!("{name}=")) else {
            return String::new();
        };
        let value = tag[at + name.len() + 1..].trim_start();
        match value.chars().next() {
            Some(quote @ ('"' | '\'')) => value[1..].split(quote).next().unwrap_or_default().to_owned(),
            _ => value
                .split(|c: char| c.is_whitespace() || c == '>')
                .next()
                .unwrap_or_default()
                .to_owned(),
        }
    }
    fn decode(text: &str) -> std::borrow::Cow<'_, str> {
        if !text.as_bytes().contains(&b'&') { return std::borrow::Cow::Borrowed(text); }
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find('&') {
            out.push_str(&rest[..at]);
            let tail = &rest[at..];
            // An unescaped ampersand must not rescan the rest of the
            // page for a terminator outside the entity length limit.
            let end = tail.as_bytes().iter().take(11).position(|&b| b == b';');
            let entity = end.map(|e| &tail[1..e]).unwrap_or_default();
            let decoded = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" | "#39" => Some('\''),
                "nbsp" => Some(' '),
                _ => entity
                    .strip_prefix("#x")
                    .or_else(|| entity.strip_prefix("#X"))
                    .and_then(|h| u32::from_str_radix(h, 16).ok())
                    .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
                    .and_then(char::from_u32),
            };
            match (decoded, end) {
                (Some(c), Some(e)) => {
                    out.push(c);
                    rest = &tail[e + 1..];
                }
                _ => {
                    out.push('&');
                    rest = &tail[1..];
                }
            }
        }
        out.push_str(rest);
        std::borrow::Cow::Owned(out)
    }
    let mut out = String::new();
    let mut rest = html;
    let mut skip: Option<String> = None;
    let mut pre = false;
    let mut links: Vec<String> = Vec::new();
    loop {
        let (text, next) = match rest.find('<') {
            Some(at) => (&rest[..at], Some(at)),
            None => (rest, None),
        };
        if skip.is_none() {
            let text = decode(text);
            if pre {
                out.push_str(&text);
            } else {
                let mut words = text.split_whitespace();
                if let Some(first) = words.next() {
                    if text.starts_with(char::is_whitespace) && !out.ends_with(char::is_whitespace) {
                        out.push(' ');
                    }
                    out.push_str(first);
                    for word in words {
                        out.push(' ');
                        out.push_str(word);
                    }
                    if text.ends_with(char::is_whitespace) {
                        out.push(' ');
                    }
                }
            }
        }
        let Some(at) = next else { break };
        let tail = &rest[at..];
        if let Some(comment) = tail.strip_prefix("<!--") {
            rest = comment.find("-->").map_or("", |e| &comment[e + 3..]);
            continue;
        }
        let Some(end) = tail.find('>') else { break };
        let tag = &tail[1..end];
        rest = &tail[end + 1..];
        let closing = tag.starts_with('/');
        let name = tag
            .trim_start_matches('/')
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if let Some(skipped) = &skip {
            if closing && name == *skipped {
                skip = None;
            }
            continue;
        }
        match name.as_str() {
            "script" | "style" | "head" | "title" | "template" if !closing => skip = Some(name),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                out.push_str("\n\n");
                if !closing {
                    let level = name[1..].parse::<usize>().unwrap_or(1);
                    out.push_str(&"#".repeat(level));
                    out.push(' ');
                }
            }
            "pre" => {
                pre = !closing;
                out.push_str(if closing { "\n```\n\n" } else { "\n\n```\n" });
            }
            "p" | "div" | "section" | "article" | "header" | "footer" | "main" | "table" | "ul"
            | "ol" | "blockquote" | "hr" => out.push_str("\n\n"),
            "br" | "tr" => out.push('\n'),
            "li" if !closing => out.push_str("\n- "),
            "td" | "th" if !closing => out.push(' '),
            "strong" | "b" => out.push_str("**"),
            "em" | "i" => out.push('*'),
            "code" if !pre => out.push('`'),
            "a" if !closing => {
                let href = attribute(tag, "href");
                if !href.is_empty() {
                    out.push('[');
                }
                links.push(href);
            }
            "a" => {
                if let Some(href) = links.pop().filter(|h| !h.is_empty()) {
                    out.push_str("](");
                    for c in href.chars() {
                        if matches!(c, '(' | ')' | '\\') {
                            out.push('\\');
                        }
                        out.push(c);
                    }
                    out.push(')');
                }
            }
            _ => {}
        }
    }
    let mut tidy = String::with_capacity(out.len());
    let mut blank = true;
    let mut fenced = false;
    for line in out.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        let line = if fenced { line.trim_end() } else { line.trim() };
        if line.is_empty() {
            if !blank {
                tidy.push('\n');
            }
            blank = true;
            continue;
        }
        blank = false;
        tidy.push_str(line);
        tidy.push('\n');
    }
    tidy.truncate(tidy.trim_end().len());
    tidy
}

#[cfg(test)]
mod tests {
    use super::markdown_destinations;
    use std::borrow::Cow;

    #[test]
    fn destination_ranges_are_disjoint_even_before_deduplication() {
        let unit = r"🎵[bad](https://a/[内](https://b/ø(尾))[dup](https://b/ø\(尾\))";
        let text = unit.repeat(512);
        for citations in [false, true] {
            let mut next = 0;
            let mut count = 0;
            for link in markdown_destinations(&text, citations) {
                let (start, end) = link.covered;
                assert!(next <= start && start < end);
                assert!(text[start..end].ends_with(link.raw));
                assert_eq!(text.as_bytes()[end], b')');
                assert_eq!(link.target, "https://b/ø(尾)");
                assert_eq!(matches!(link.target, Cow::Borrowed(_)), count % 2 == 0);
                count += 1;
                next = end + 1;
            }
            assert_eq!(count, 1024);
            assert_eq!(next, text.len());
        }
    }
}

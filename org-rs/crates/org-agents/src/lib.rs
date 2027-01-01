use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use org_core::auth::Session;
use org_core::people::is_hidden;
use org_core::{now_ms, record_audit, settings, ApiError, AppState, OrgPolicy, Principal};
use regex::Regex;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::ops::Range;
use std::sync::OnceLock;

mod contacts;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/agents/transfer", post(transfer_agent))
        .route("/v1/agents", get(list_agents))
        .route("/v1/agents/{id}/turns", post(post_agent_turn))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptEntry {
    pub role: String,
    pub text: String,
}

#[derive(Debug, Deserialize)]
pub struct TransferAgentRequest {
    pub name: String,
    pub group_slug: String,
    #[serde(default = "default_mode")]
    pub mode: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub artifacts: Vec<String>,
    #[serde(default)]
    pub transcript: Vec<TranscriptEntry>,
}

fn default_mode() -> String {
    "clean_handoff".to_string()
}

#[derive(Debug, Serialize)]
pub struct SharedAgentView {
    pub agent_id: String,
    pub name: String,
    pub group_slug: String,
    pub mode: String,
    pub summary: String,
    pub skills: Vec<String>,
    pub artifacts: Vec<String>,
    pub transcript: Vec<TranscriptEntry>,
    pub redactions_count: usize,
    pub redacted_fields: Vec<String>,
    /// `false`: something was found in it and left there on purpose.
    pub checked: bool,
    pub created_by: String,
    pub created_at: i64,
}

#[derive(Debug, Deserialize)]
struct ListAgentsQuery {
    #[serde(default)]
    group_slug: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct PostTurnRequest {
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
}

struct DlpRule {
    regex: Regex,
    replacement: &'static str,
    really: Really,
}

/// Whether what a pattern found at this place of a text is really of its kind. `Err`: it is not,
/// and from where on the next one is looked for.
type Really = fn(&str, Range<usize>) -> Result<(), usize>;

impl DlpRule {
    fn new(pattern: &str, replacement: &'static str, really: Really) -> Option<Self> {
        let regex = Regex::new(pattern).ok()?;
        Some(Self {
            regex,
            replacement,
            really,
        })
    }
}

type Rules = OnceLock<Vec<DlpRule>>;

fn compiled(rules: &'static Rules, specs: &[(&str, &'static str)]) -> &'static [DlpRule] {
    rules.get_or_init(|| {
        let all: Really = |_, _| Ok(());
        let specs = specs.iter();
        specs
            .filter_map(|&(pattern, replacement)| DlpRule::new(pattern, replacement, all))
            .collect()
    })
}

fn dlp_rules() -> &'static [DlpRule] {
    static RULES: Rules = OnceLock::new();
    compiled(
        &RULES,
        &[
            // Tool output is often cut off. A key without its last line is a key all the same, and
            // nothing says where it ends.
            (
                r"-{5}BEGIN [A-Z0-9 ]*PRIVATE KEY-{5}[\s\S]*?(?:-{5}END [A-Z0-9 ]*PRIVATE KEY-{5}|\z)",
                "[REDACTED:PRIVATE_KEY]",
            ),
            (
                r"(?i)\bBearer\s+[A-Za-z0-9._~+/=-]{6,}",
                "Bearer [REDACTED:TOKEN]",
            ),
            (r"\bsk-[A-Za-z0-9_-]{8,}\b", "[REDACTED:API_KEY]"),
            (
                r"\bgh[pousr]_[A-Za-z0-9]{10,}\b|\bgithub_pat_[A-Za-z0-9_]{16,}\b",
                "[REDACTED:GITHUB_TOKEN]",
            ),
            (
                r"\bpod_(?:at|rt|ht|rtk|gw|scim|boot|enr)_[A-Za-z0-9_-]{8,}",
                "[REDACTED:POD_TOKEN]",
            ),
            // An invitation, as a link into the app and as the page that opens it there. The code
            // stands behind the `#` of that one.
            (
                r"(?i)\b(?:pod|clarp)://org-join\?[^\s\x22'`<>)]+",
                "[REDACTED:INVITATION]",
            ),
            (
                r"(?i)\bhttps?://[^\s\x22'`<>)#]+/join[^\s\x22'`<>)#]*#[^\s\x22'`<>)]*\bcode=[^\s\x22'`<>)]+",
                "[REDACTED:INVITATION]",
            ),
            // It lets a device into its owner's own computer.
            (
                r"(?i)\b(?:pod|clarp)://pair\?[^\s\x22'`<>)]+",
                "[REDACTED:PAIRING_LINK]",
            ),
            // Whoever asks with it first may be let in as its owner.
            (
                r"(?i)\b(?:pod|clarp)://org-device\?[^\s\x22'`<>)]+",
                "[REDACTED:SIGN_IN_LINK]",
            ),
            (r"\bxox[baprs]-[A-Za-z0-9-]{8,}\b", "[REDACTED:SLACK_TOKEN]"),
            (r"\bAKIA[0-9A-Z]{16}\b", "[REDACTED:AWS_KEY]"),
            (
                r"(?:/home/[A-Za-z0-9._-]+|/Users/[A-Za-z0-9._-]+)(?:/[^\s\x22'`<>|;)]*)?",
                "[REDACTED:LOCAL_PATH]",
            ),
        ],
    )
}

/// Scrubs sensitive credentials, tokens, private keys, and local user home paths from `input`.
/// Returns `(scrubbed_text, redactions_count)`.
pub fn scrub_text(input: &str) -> (String, usize) {
    scrub(dlp_rules(), input)
}

fn scrub_contacts(input: &str) -> (String, usize) {
    scrub(contacts::rules(), input)
}

pub fn has_contact_details(text: &str) -> bool {
    scrub_contacts(text).1 > 0
}

/// Takes out the characters that nobody sees who reads it, and says how many there were.
fn scrub_hidden(input: &str) -> (String, usize) {
    let is_hidden = |ch: &char| is_hidden(*ch) && !matches!(ch, '\n' | '\r' | '\t');
    let seen = input.chars().filter(|ch| !is_hidden(ch)).collect();
    (seen, input.chars().filter(is_hidden).count())
}

fn scrub(rules: &[DlpRule], input: &str) -> (String, usize) {
    let mut current = input.to_string();
    let mut count = 0usize;
    for rule in rules {
        let (mut left, mut done, mut from) = (String::new(), 0, 0);
        while let Some(found) = rule.regex.find_at(&current, from) {
            if let Err(next) = (rule.really)(&current, found.range()) {
                from = next;
                continue;
            }
            left.push_str(&current[done..found.start()]);
            left.push_str(rule.replacement);
            (count, done, from) = (count + 1, found.end(), found.end());
        }
        if done > 0 {
            left.push_str(&current[done..]);
            current = left;
        }
    }
    (current, count)
}

fn format_attributed_prompt(display_name: &str, body: &str) -> String {
    let cleaned: String = display_name
        .chars()
        .filter(|ch| !matches!(ch, '\r' | '\n' | '[' | ']'))
        .collect();
    let trimmed = cleaned.trim();
    let label = if trimmed.is_empty() {
        "Unknown"
    } else {
        trimmed
    };
    format!("[{label}]: {body}")
}

fn may_use_group(principal: &Principal, group_slug: &str) -> Result<(), ApiError> {
    if principal.is_external_guest() {
        return Err(ApiError::forbidden(
            "guest_forbidden",
            "external guests cannot use shared org agents",
        ));
    }
    if !principal.is_org_admin() && !principal.is_member_of(group_slug) {
        return Err(ApiError::forbidden(
            "forbidden_group",
            "caller does not belong to the agent's group",
        ));
    }
    Ok(())
}

/// Goes through the texts of an agent, and takes out what its owner or the organization does not
/// want to share.
#[derive(Default)]
struct Scrubber {
    /// Whether what it finds stays where it is, for the owner of the agent wants that.
    keeps: bool,
    /// Whether contact details do, for the organization leaves that to its members too.
    keeps_contacts: bool,
    taken: usize,
    /// Where it took something out.
    fields: Vec<String>,
    /// Whether it left something where it was.
    left: bool,
}

/// Takes something out of a text, and says how often it was in it.
type Pass = fn(&str) -> (String, usize);

impl Scrubber {
    fn of(conn: &Connection, owner: &Principal) -> Result<Self, ApiError> {
        let keeps = settings::shares_as_it_is(conn, &owner.user_id)?;
        let rule = OrgPolicy::stored(conn)?.contact_details();
        Ok(Self {
            keeps,
            keeps_contacts: keeps && rule == OrgPolicy::OWNER_DECIDES,
            ..Self::default()
        })
    }

    fn text(&mut self, field: impl Into<String>, text: &str) -> String {
        let passes: [(bool, Pass); 3] = [
            (self.keeps, scrub_hidden),
            (self.keeps, scrub_text),
            (self.keeps_contacts, scrub_contacts),
        ];
        let (mut text, mut taken) = (text.to_string(), 0);
        for (_, pass) in passes.iter().filter(|(stays, _)| !stays) {
            let (clean, found) = pass(&text);
            text = clean;
            taken += found;
        }
        // What one of them leaves may have gone with what another one took out.
        self.left |= passes
            .iter()
            .any(|(stays, pass)| *stays && pass(&text).1 > 0);
        if taken > 0 {
            self.taken += taken;
            self.fields.push(field.into());
        }
        text
    }

    fn list(&mut self, field: &str, texts: &[String]) -> Vec<String> {
        let texts = texts.iter().enumerate();
        let one = |(at, text): (usize, &String)| self.text(format!("{field}[{at}]"), text);
        texts.map(one).collect()
    }
}

async fn transfer_agent(
    State(state): State<AppState>,
    principal: Principal,
    session: Session,
    Json(req): Json<TransferAgentRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    if principal.is_external_guest() {
        return Err(ApiError::forbidden(
            "guest_forbidden",
            "external guests cannot transfer or create shared org agents",
        ));
    }
    let (seen, _) = scrub_hidden(&req.name);
    if seen.trim().is_empty() || req.group_slug.trim().is_empty() {
        return Err(ApiError::bad_request(
            "invalid_agent",
            "name and group_slug must be non-empty",
        ));
    }
    if !matches!(req.mode.as_str(), "clean_handoff" | "scrubbed_history") {
        return Err(ApiError::bad_request(
            "invalid_mode",
            "mode must be 'clean_handoff' or 'scrubbed_history'",
        ));
    }
    may_use_group(&principal, &req.group_slug)?;

    let scrubber = |conn: &Connection| Scrubber::of(conn, &principal);
    let mut scrubber = state.db.with_conn(scrubber)?;
    let name = scrubber.text("name", &req.name);
    let summary = scrubber.text("summary", &req.summary);
    let skills = scrubber.list("skills", &req.skills);
    let artifacts = scrubber.list("artifacts", &req.artifacts);
    let mut transcript = Vec::new();
    for (idx, entry) in req.transcript.iter().enumerate() {
        let text = scrubber.text(format!("transcript[{idx}].text"), &entry.text);
        let role = scrubber.text(format!("transcript[{idx}].role"), &entry.role);
        if req.mode == "scrubbed_history" {
            transcript.push(TranscriptEntry { role, text });
        }
    }
    let Scrubber {
        taken: redactions_count,
        fields: redacted_fields,
        left,
        ..
    } = scrubber;
    let checked = !left;

    let agent_id = format!("agt_{}", uuid::Uuid::new_v4().simple());
    let now = now_ms();
    let skills_json = serde_json::to_string(&skills)?;
    let artifacts_json = serde_json::to_string(&artifacts)?;
    let transcript_json = serde_json::to_string(&transcript)?;
    let redacted_fields_json = serde_json::to_string(&redacted_fields)?;

    // The body may have been long in coming: who is asking is checked again as it is written.
    session.write(&state.db, |conn, principal| {
        may_use_group(&principal, &req.group_slug)?;
        conn.execute(
            "INSERT INTO shared_agents (
                id, name, group_slug, mode, summary, skills_json, artifacts_json,
                transcript_json, redactions_count, redacted_fields_json, created_by, created_at,
                checked
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                agent_id,
                name,
                req.group_slug,
                req.mode,
                summary,
                skills_json,
                artifacts_json,
                transcript_json,
                redactions_count as i64,
                redacted_fields_json,
                principal.user_id,
                now,
                checked
            ],
        )?;
        record_audit(
            conn,
            Some(&principal.user_id),
            "agent.transfer",
            &format!("agent:{agent_id}"),
            "allowed",
            &json!({
                "agent_id": agent_id,
                "group_slug": req.group_slug,
                "mode": req.mode,
                "redactions_count": redactions_count,
                "redacted_fields": redacted_fields,
                "checked": checked,
            }),
        )?;
        Ok(())
    })?;

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "agent_id": agent_id,
            "name": name,
            "group_slug": req.group_slug,
            "mode": req.mode,
            "summary": summary,
            "redactions_count": redactions_count,
            "redacted_fields": redacted_fields,
            "checked": checked,
            "created_at": now,
        })),
    ))
}

async fn list_agents(
    State(state): State<AppState>,
    principal: Principal,
    Query(query): Query<ListAgentsQuery>,
) -> Result<Json<Value>, ApiError> {
    if principal.is_external_guest() {
        return Err(ApiError::forbidden(
            "guest_forbidden",
            "external guests cannot list shared org agents",
        ));
    }

    if let Some(ref slug) = query.group_slug {
        if !principal.is_org_admin() && !principal.is_member_of(slug) {
            return Err(ApiError::forbidden(
                "forbidden_group",
                "caller does not have access to this group's agents",
            ));
        }
    }

    let agents = state.db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT id, name, group_slug, mode, summary, skills_json, artifacts_json,
                    transcript_json, redactions_count, redacted_fields_json, created_by, created_at,
                    checked
             FROM shared_agents
             ORDER BY created_at ASC, id ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let group_slug: String = r.get(2)?;
            if let Some(ref wanted) = query.group_slug {
                if &group_slug != wanted {
                    continue;
                }
            }
            if !principal.is_org_admin() && !principal.is_member_of(&group_slug) {
                continue;
            }
            let skills_json: String = r.get(5)?;
            let artifacts_json: String = r.get(6)?;
            let transcript_json: String = r.get(7)?;
            let redactions_count: i64 = r.get(8)?;
            let redacted_fields_json: String = r.get(9)?;
            out.push(SharedAgentView {
                agent_id: r.get(0)?,
                name: r.get(1)?,
                group_slug,
                mode: r.get(3)?,
                summary: r.get(4)?,
                skills: serde_json::from_str(&skills_json).unwrap_or_default(),
                artifacts: serde_json::from_str(&artifacts_json).unwrap_or_default(),
                transcript: serde_json::from_str(&transcript_json).unwrap_or_default(),
                redactions_count: usize::try_from(redactions_count).unwrap_or(0),
                redacted_fields: serde_json::from_str(&redacted_fields_json).unwrap_or_default(),
                created_by: r.get(10)?,
                created_at: r.get(11)?,
                checked: r.get(12)?,
            });
        }
        Ok(out)
    })?;

    Ok(Json(json!({ "agents": agents })))
}

async fn post_agent_turn(
    State(state): State<AppState>,
    session: Session,
    Path(agent_id): Path<String>,
    Json(req): Json<PostTurnRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let body = req
        .body
        .or(req.prompt)
        .or(req.text)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| ApiError::bad_request("empty_body", "turn body must be non-empty"))?;

    let turn_id = format!("trn_{}", uuid::Uuid::new_v4().simple());
    let now = now_ms();

    let (principal, attributed_prompt) = session.write(&state.db, |conn, principal| {
        if principal.is_external_guest() {
            return Err(ApiError::forbidden(
                "guest_forbidden",
                "external guests cannot post turns to shared org agents",
            ));
        }
        let group_slug: Option<String> = conn
            .query_row(
                "SELECT group_slug FROM shared_agents WHERE id = ?1",
                params![agent_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(group_slug) = group_slug else {
            return Err(ApiError::not_found(
                "agent_not_found",
                "shared agent not found",
            ));
        };
        may_use_group(&principal, &group_slug)?;
        let attributed_prompt = format_attributed_prompt(&principal.display_name, &body);
        conn.execute(
            "INSERT INTO agent_turns (id, agent_id, from_user_id, from_display_name, body, attributed_prompt, ts_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                turn_id,
                agent_id,
                principal.user_id,
                principal.display_name,
                body,
                attributed_prompt,
                now
            ],
        )?;
        record_audit(
            conn,
            Some(&principal.user_id),
            "agent.turn",
            &format!("agent:{agent_id}"),
            "allowed",
            &json!({
                "turn_id": turn_id,
                "agent_id": agent_id,
                "group_slug": group_slug,
            }),
        )?;
        Ok((principal, attributed_prompt))
    })?;

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "turn_id": turn_id,
            "agent_id": agent_id,
            "from_user_id": principal.user_id,
            "from_display_name": principal.display_name,
            "attributed_prompt": attributed_prompt,
            "ts_ms": now,
        })),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use org_core::settings::BEFORE_SHARING;
    use org_core::{authenticate_token, create_test_user_and_token, verify_audit_chain, Role};
    use tower::ServiceExt;

    async fn send_json(
        app: &Router,
        method: &str,
        uri: &str,
        token: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let builder = Request::builder()
            .method(method)
            .uri(uri)
            .header("Authorization", format!("Bearer {token}"));
        let req = match body {
            Some(v) => builder
                .header("Content-Type", "application/json")
                .body(Body::from(v.to_string()))
                .expect("build req"),
            None => builder.body(Body::empty()).expect("build req"),
        };
        let resp = app.clone().oneshot(req).await.expect("oneshot");
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .expect("body");
        let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, val)
    }

    #[test]
    fn scrubs_cut_off_keys_and_every_token_family() {
        let begin = concat!("-----", "BEGIN PRIVATE KEY", "-----");
        let end = concat!("-----", "END PRIVATE KEY", "-----");
        let cut = format!("cat key.pem\n{begin}\nMIIEvExampleSecretBytes\n[output truncated]");
        assert_eq!(
            scrub_text(&cut),
            ("cat key.pem\n[REDACTED:PRIVATE_KEY]".to_string(), 1)
        );
        let whole = format!("{begin}\nMIIEv\n{end} and the rest");
        assert_eq!(scrub_text(&whole).0, "[REDACTED:PRIVATE_KEY] and the rest");
        for family in ["ghp", "gho", "ghu", "ghs", "ghr"] {
            let (text, count) = scrub_text(&format!("use {family}_1234567890abcdef1234 here"));
            assert_eq!(
                (text.as_str(), count),
                ("use [REDACTED:GITHUB_TOKEN] here", 1)
            );
        }
        for family in ["at", "rt", "ht", "rtk", "gw", "scim", "boot", "enr"] {
            let (text, count) = scrub_text(&format!("use pod_{family}_0123456789abcdef here"));
            assert_eq!((text.as_str(), count), ("use [REDACTED:POD_TOKEN] here", 1));
        }
        assert_eq!(scrub_text("run pod_at_once").1, 0);
    }

    /// Whoever reads a link that lets somebody in, and that nobody has used yet, can use it: into
    /// the organization, or into its owner's own computer.
    #[test]
    fn takes_out_every_link_that_lets_somebody_in() {
        for (what, link) in [
            ("INVITATION", "pod://org-join?org_id=org-alpha&code=abcdef"),
            ("INVITATION", "clarp://org-join?code=abcdef"),
            ("INVITATION", "Pod://Org-Join?code=abcdef"),
            (
                "INVITATION",
                "https://org.example.test/join#org_id=org-alpha&code=abcdef",
            ),
            (
                "INVITATION",
                "https://org.example.test:8443/join#org_id=org-alpha&amp;code=abcdef",
            ),
            (
                "PAIRING_LINK",
                "clarp://pair?name=Desk&url=https%3A%2F%2Fhost.example.test&code=ABCD-1234",
            ),
            ("PAIRING_LINK", "pod://pair?code=ABCD-1234"),
            ("PAIRING_LINK", "POD://PAIR?code=ABCD-1234"),
            (
                "SIGN_IN_LINK",
                "pod://org-device?org_id=org-alpha&code=ABCD-2345&url=https%3A%2F%2Forg.example.test",
            ),
        ] {
            let text = format!("Come in: [here]({link}) or <{link}>.");
            let left = format!("Come in: [here]([REDACTED:{what}]) or <[REDACTED:{what}]>.");
            assert_eq!(scrub_text(&text), (left, 2), "{link}");
        }
        // What is merely called like it lets nobody in.
        for plain in [
            "https://org.example.test/join",
            "https://org.example.test/join#about",
            "Open pod://pair and type the code in.",
        ] {
            assert_eq!(scrub_text(plain), (plain.to_string(), 0));
        }
    }

    #[tokio::test]
    async fn an_agent_is_handed_over_as_it_is_if_the_member_wants_that() {
        let state = AppState::new_in_memory("Example").unwrap();
        let person = |name: &str| {
            let email = format!("{name}@example.test");
            create_test_user_and_token(&state, &email, name, Role::Member, &["ops"], &[])
        };
        let (_, alice) = person("alice").unwrap();
        let (_, bob) = person("bob").unwrap();
        let app = router().with_state(state.clone());
        let keep = |conn: &rusqlite::Connection| {
            let who = authenticate_token(conn, &alice)?;
            BEFORE_SHARING.decide(conn, &who, "keep")
        };
        state.db.with_conn(keep).unwrap();
        for (path, left_in) in [("/home/alice/plan.md", true), ("plan.md", false)] {
            let text = format!("It is in {path}");
            let agent = json!({
                "name":"Helper","group_slug":"ops","mode":"scrubbed_history","summary":text,
                "artifacts":[text],"transcript":[{"role":"user","text":text}]
            });
            let send = send_json(&app, "POST", "/v1/agents/transfer", &alice, Some(agent));
            let (status, handed) = send.await;
            assert_eq!(status, StatusCode::CREATED);
            let (_, listed) = send_json(&app, "GET", "/v1/agents", &bob, None).await;
            let agents = listed["agents"].as_array().unwrap();
            let is_it = |agent: &&Value| agent["agent_id"] == handed["agent_id"];
            let listed = agents.iter().find(is_it).unwrap();
            assert_eq!(listed["summary"], text);
            assert_eq!(listed["artifacts"], json!([text]));
            assert_eq!(listed["transcript"][0]["text"], text);
            // Nothing was taken out, and whoever reads it knows whether something could have been.
            for said in [&handed, listed] {
                assert_eq!(said["redactions_count"], 0);
                assert_eq!(said["redacted_fields"], json!([]));
                assert_eq!(said["checked"], !left_in);
            }
        }
    }

    #[tokio::test]
    async fn agent_transfer_scrubs_all_dlp_patterns_and_attributes_turns() {
        let state = AppState::new_in_memory("Acme DLP").expect("state");
        let (_alice_id, alice_tok) = create_test_user_and_token(
            &state,
            "alice@acme.test",
            "Alice",
            Role::Member,
            &["sales"],
            &[],
        )
        .expect("alice");
        let (_bob_id, bob_tok) = create_test_user_and_token(
            &state,
            "bob@acme.test",
            "Bob",
            Role::Member,
            &["sales"],
            &[],
        )
        .expect("bob");
        let (_eng_id, eng_tok) = create_test_user_and_token(
            &state,
            "eng@acme.test",
            "Eng Carol",
            Role::Member,
            &["engineering"],
            &[],
        )
        .expect("eng");

        let app = router().with_state(state.clone());

        let pem_begin = concat!("-----", "BEGIN EC PRIVATE KEY", "-----");
        let pem_end = concat!("-----", "END EC PRIVATE KEY", "-----");
        let secret_transcript = format!(
            "Tokens: sk-proj-9988776655443322, ghp_1234567890abcdef1234, gho_abcdef1234567890abcd, \
             xoxb-1122334455-abcdef, AKIAIOSFODNN7EXAMPLE, Authorization: Bearer my_secret_jwt_99, \
             paths /home/alice/creds.json and /Users/alice/.env \
             {pem_begin}\nMHcCAQEEIExampleSecretBytes\n{pem_end}"
        );

        let (st, created) = send_json(
            &app,
            "POST",
            "/v1/agents/transfer",
            &alice_tok,
            Some(json!({
                "name": "Sales RFP Helper",
                "group_slug": "sales",
                "mode": "scrubbed_history",
                "summary": "Uses key sk-ant-secretkey123456 from /home/alice/project",
                "skills": ["sales-rfp", "ghp_skill567890abcdef"],
                "artifacts": ["art-1", "/home/alice/deal.pdf"],
                "transcript": [
                    {"role": "user", "text": secret_transcript},
                    {"role": "sk-role-1122334455", "text": "hello"}
                ]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        let agent_id = created["agent_id"].as_str().expect("agent_id").to_string();
        assert!(created["redactions_count"].as_u64().unwrap_or(0) >= 11);
        let fields = created["redacted_fields"]
            .as_array()
            .expect("redacted_fields");
        assert!(fields.contains(&json!("summary")));
        assert!(fields.contains(&json!("transcript[0].text")));
        assert!(fields.contains(&json!("transcript[1].role")));
        assert!(fields.contains(&json!("skills[1]")) && !fields.contains(&json!("skills[0]")));
        assert!(fields.contains(&json!("artifacts[1]")));

        // Verify stored agent via GET /v1/agents?group_slug=sales has zero leaked secrets.
        let (st, listed) =
            send_json(&app, "GET", "/v1/agents?group_slug=sales", &bob_tok, None).await;
        assert_eq!(st, StatusCode::OK);
        let raw_list = listed.to_string();
        for forbidden in [
            "sk-proj-998877",
            "sk-ant-secretkey",
            "ghp_123456",
            "ghp_skill",
            "sk-role-",
            "gho_abcdef",
            "xoxb-112233",
            "AKIAIOSFODNN7EXAMPLE",
            "my_secret_jwt_99",
            "MHcCAQEEIExampleSecretBytes",
            "/home/alice",
            "/Users/alice",
        ] {
            assert!(
                !raw_list.contains(forbidden),
                "leaked secret {forbidden} in {raw_list}"
            );
        }

        // Engineering member cannot list sales agents or post turns to a sales agent.
        let (st, _) = send_json(&app, "GET", "/v1/agents?group_slug=sales", &eng_tok, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN);

        let (st, _) = send_json(
            &app,
            "POST",
            &format!("/v1/agents/{agent_id}/turns"),
            &eng_tok,
            Some(json!({"body": "unauthorized turn"})),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);

        // Alice and Bob post multi-user attributed turns.
        let (st, t1) = send_json(
            &app,
            "POST",
            &format!("/v1/agents/{agent_id}/turns"),
            &alice_tok,
            Some(json!({"body": "Draft Q4 proposal"})),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        assert_eq!(t1["attributed_prompt"], json!("[Alice]: Draft Q4 proposal"));

        let (st, t2) = send_json(
            &app,
            "POST",
            &format!("/v1/agents/{agent_id}/turns"),
            &bob_tok,
            Some(json!({"body": "Add enterprise SLA tier"})),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        assert_eq!(
            t2["attributed_prompt"],
            json!("[Bob]: Add enterprise SLA tier")
        );

        let (ok, checked) = state
            .db
            .with_conn(verify_audit_chain)
            .expect("verify audit");
        assert!(ok);
        assert!(checked >= 3);
    }
}

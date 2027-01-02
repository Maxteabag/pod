//! What an agent on a Host may do for its owner only once they have said yes to this very request in
//! an app of theirs. It opens a lasting way into the organization, and the server has nothing but the
//! word of the Host for what its owner wants: whoever has got hold of its sign-in could say the same.
//!
//! The question stands among the cards that wait for the owner. After the yes the Host sends the same
//! request again, and it is done.
use crate::acts::{self, ByAgent};
use crate::events::record_me_updated;
use crate::people::is_hidden;
use crate::settings::DECIDE;
use crate::{canonical_json_bytes, hosts, now_ms, record_audit, ApiError, Principal};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde_json::{json, Value};

pub const PREFIX: &str = "act_";
/// What a Host is told that has to ask first.
pub const REQUIRED: &str = "app_required";
/// For how long a card waits for its answer, and then the answer for the request.
const TTL_MS: i64 = 10 * 60 * 1000;
/// For how long after that the Host is still told what became of it.
const TOLD_MS: i64 = 60 * 60 * 1000;

/// Signs that some names need and that show nothing by themselves. In a text for agents something could
/// stand in them, so there they have a mark too.
fn is_blank(ch: char) -> bool {
    matches!(ch, '\u{AD}' | '\u{34F}' | '\u{115F}' | '\u{1160}' | '\u{180B}'..='\u{180F}'
        | '\u{2800}' | '\u{3164}' | '\u{FFA0}' | '\u{E0100}'..='\u{E01EF}')
}

/// A joiner, or a sign that chooses a form, where nothing stands before it that needs one: a letter
/// of the scripts from Arabic to Sinhala for the joiners, and a picture for one of them and for the
/// last two forms.
fn is_out_of_place(before: Option<char>, ch: char) -> bool {
    let is_joined = matches!(before, Some('\u{600}'..='\u{DFF}'));
    let is_picture = matches!(
        before,
        Some('\u{2190}'..='\u{2BFF}' | '\u{1F000}'..='\u{1FAFF}')
    );
    match ch {
        '\u{200C}' => !is_joined,
        '\u{200D}' => !is_joined && !is_picture && before != Some('\u{FE0F}'),
        // These few are pictures only with such a sign.
        '\u{FE0E}' | '\u{FE0F}' => {
            !is_picture && !before.is_some_and(|ch| "0123456789#*©®‼⁉™ℹ〰〽㊗㊙".contains(ch))
        }
        '\u{FE00}'..='\u{FE0D}' => true,
        _ => false,
    }
}

/// What somebody wrote, as it stands in a question: in quotation marks and on one line, so that
/// nobody takes it for a part of the question. What nobody would see has a mark in its place.
pub fn whole(text: &str) -> String {
    in_marks(text, |before, ch| {
        is_hidden(ch) || is_blank(ch) || is_out_of_place(before, ch)
    })
}

fn in_marks(text: &str, is_unseen: impl Fn(Option<char>, char) -> bool) -> String {
    let mut before = None;
    let plain = |ch: char| match (before.replace(ch), ch) {
        (_, '“' | '”') => '\'',
        (_, ch) if ch.is_whitespace() => ' ',
        (before, ch) if is_unseen(before, ch) => '\u{FFFD}',
        (_, ch) => ch,
    };
    let seen: String = text.chars().map(plain).collect();
    let words = seen.split_whitespace().collect::<Vec<_>>().join(" ");
    format!("“{words}”")
}

/// An address as a computer reads it, whole, for where it leads is often at the end.
pub fn address(url: &str) -> String {
    let read = reqwest::Url::parse(url.trim());
    whole(&read.map_or_else(|_| url.to_string(), String::from))
}

/// The same for a name, of which the beginning is enough.
pub fn quoted(name: &str) -> String {
    const MOST: usize = 80;
    let name = in_marks(name, |_, ch| is_hidden(ch));
    // The quotation mark before it counts too.
    match name.char_indices().nth(MOST + 1) {
        Some((end, mark)) if mark != '”' => format!("{}…”", &name[..end]),
        _ => name,
    }
}

/// Several of a kind, such as `the groups “one” and “two”`. `None`: there are none.
pub fn named(kind: &str, names: &[String]) -> Option<String> {
    listed(kind, names.iter().map(|name| quoted(name)).collect())
}

/// The same for names that have their marks already.
pub fn listed(kind: &str, names: Vec<String>) -> Option<String> {
    let (last, others) = names.split_last()?;
    Some(match others.is_empty() {
        true => format!("the {kind} {last}"),
        false => format!("the {kind}s {} and {last}", others.join(", ")),
    })
}

/// What it is, and what it was until now, where that was something else.
pub fn since(now: String, before: Option<String>) -> String {
    match before.filter(|before| *before != now) {
        Some(before) => format!("{now} (until now {before})"),
        None => now,
    }
}

/// In an app this takes the owner's own word, and from a Host their yes in an app to this very
/// request. `question` is what they are asked, and `about` has it in parts.
pub fn only_with_a_yes(
    conn: &Connection,
    who: &Principal,
    question: impl Into<String>,
    about: Value,
) -> Result<(), ApiError> {
    let Some((by, host_id)) = who
        .by
        .as_ref()
        .and_then(|by| Some((by, by.host_id.as_ref()?)))
    else {
        return acts::only_if_asked(conn, who, &DECIDE);
    };
    acts::allow(conn, who, &DECIDE)?;
    let question = question.into();
    if has_yes(conn, &who.user_id, host_id, by, &question, &stored(&about))? {
        return Ok(());
    }
    let why = "its owner has to say yes to this in an app of theirs";
    Err(ApiError::forbidden(REQUIRED, why)
        .with("question", question)
        .with("about", about))
}

/// The same is stored in the same order, whatever it was in.
fn stored(about: &Value) -> String {
    String::from_utf8_lossy(&canonical_json_bytes(about)).into_owned()
}

/// Uses up the yes to this request, if there is one. It was said to this question: where something
/// has changed since that is in it, it is none any more.
fn has_yes(
    conn: &Connection,
    user_id: &str,
    host_id: &str,
    by: &ByAgent,
    question: &str,
    about: &str,
) -> Result<bool, ApiError> {
    let Some(request) = &by.request else {
        return Ok(false);
    };
    let last: Option<(String, String)> = conn
        .query_row(
            "SELECT id, status FROM act_cards
             WHERE user_id = ?1 AND host_id = ?2 AND by_agent = ?3 AND request = ?4
               AND question = ?5 AND about_json = ?6 AND expires_at > ?7
             ORDER BY created_at DESC, rowid DESC LIMIT 1",
            params![
                user_id,
                host_id,
                by.name,
                request,
                question,
                about,
                now_ms()
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    match last {
        Some((id, status)) if status == "approved" => {
            conn.execute("UPDATE act_cards SET status = 'used' WHERE id = ?1", [id])?;
            Ok(true)
        }
        Some((_, status)) if status == "rejected" => Err(ApiError::forbidden(
            "agents_may_not",
            "its owner has said no to this",
        )
        .with("act", DECIDE.name())
        .with("setting", DECIDE.word(conn, user_id)?)
        .with("ask_owner", false)),
        _ => Ok(false),
    }
}

struct Card {
    id: String,
    user_id: String,
    host_id: String,
    by_agent: String,
    question: String,
    about: Value,
    status: String,
    created_at: i64,
    expires_at: i64,
    resolved_at: Option<i64>,
}

impl Card {
    const COLUMNS: &str = "id, user_id, host_id, by_agent, question, about_json, status,
         created_at, expires_at, resolved_at";

    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            user_id: row.get(1)?,
            host_id: row.get(2)?,
            by_agent: row.get(3)?,
            question: row.get(4)?,
            about: serde_json::from_str(&row.get::<_, String>(5)?).unwrap_or_default(),
            status: row.get(6)?,
            created_at: row.get(7)?,
            expires_at: row.get(8)?,
            resolved_at: row.get(9)?,
        })
    }

    fn load(conn: &Connection, id: &str) -> Result<Option<Self>, ApiError> {
        let sql = format!("SELECT {} FROM act_cards WHERE id = ?1", Self::COLUMNS);
        let found = conn.prepare_cached(&sql)?.query_row([id], Self::from_row);
        Ok(found.optional()?)
    }

    /// The Host that asks, as its owner is told of it. `None`: the time is over, or this one does not
    /// work for them any more.
    fn host(&self, conn: &Connection) -> Result<Option<Value>, ApiError> {
        if self.expires_at <= now_ms() {
            return Ok(None);
        }
        hosts::serving(conn, &self.user_id, &self.host_id)
    }

    /// In the form of the other cards. An older app shows the lines of the server and the tool and no
    /// others, so those two say all of it.
    fn described(&self, host: &Value) -> Value {
        let path = format!("/v1/approvals/{}/resolve", self.id);
        let action = |label: &str, decision: &str| json!({"label":label,"method":"POST","path":path,"body":{"decision":decision}});
        let actions = match self.status.as_str() {
            "pending" => json!([action("Yes", "approved"), action("No", "rejected")]),
            _ => json!([]),
        };
        let host = host["name"]
            .as_str()
            .map_or("a Host of yours".to_string(), quoted);
        let asks = format!("{} on {host}", quoted(&self.by_agent));
        json!({
            "approval_id": self.id,
            "server_id": asks,
            "tool_name": self.question,
            "arguments": self.about,
            "requested_by_user_id": self.user_id,
            "agent_id": self.by_agent,
            "host_id": self.host_id,
            "status": self.status,
            "resolved_by_user_id": self.resolved_at.map(|_| &self.user_id),
            "resolved_at": self.resolved_at,
            "created_at": self.created_at,
            "expires_at": self.expires_at,
            "kind": "decision",
            "decision_id": self.id,
            "response_type": "approval",
            "title": format!("{asks} asks"),
            "question": self.question,
            "context": "With your yes it does exactly this, and only once.",
            "yes_label": "Yes",
            "no_label": "No",
            "urgency": "normal",
            "blocks_progress": false,
            "response_effort": "review",
            "revision": if self.resolved_at.is_some() { 2 } else { 1 },
            "actions": actions,
        })
    }
}

/// Puts the question that this refusal has before the owner, and answers with the card. The same
/// request again is the same card as long as it waits.
pub fn open(
    conn: &Connection,
    org_id: &str,
    who: &Principal,
    refusal: &Value,
) -> Result<Value, ApiError> {
    let by = who.by.as_ref();
    let asks = by.and_then(|by| Some((by, by.host_id.as_ref()?, by.request.as_ref()?)));
    let (by, host_id, request) =
        asks.ok_or_else(|| ApiError::internal("nobody asks for a yes here"))?;
    let now = now_ms();
    let question = refusal["question"].as_str().unwrap_or_default();
    let about = stored(&refusal["about"]);
    conn.execute(
        "DELETE FROM act_cards WHERE expires_at < ?1",
        [now - TOLD_MS],
    )?;
    // What was asked before something changed is asked no longer.
    conn.execute(
        "UPDATE act_cards SET expires_at = ?5
         WHERE user_id = ?1 AND host_id = ?2 AND by_agent = ?3 AND request = ?4
           AND status IN ('pending', 'approved') AND expires_at > ?5
           AND (question != ?6 OR about_json != ?7)",
        params![who.user_id, host_id, by.name, request, now, question, about],
    )?;
    let waiting: Option<String> = conn
        .query_row(
            "SELECT id FROM act_cards
             WHERE user_id = ?1 AND host_id = ?2 AND by_agent = ?3 AND request = ?4
               AND status = 'pending' AND expires_at > ?5",
            params![who.user_id, host_id, by.name, request, now],
            |row| row.get(0),
        )
        .optional()?;
    let id = match waiting {
        Some(id) => id,
        None => {
            let id = format!("{PREFIX}{}", uuid::Uuid::new_v4().simple());
            conn.execute(
                "INSERT INTO act_cards (id, user_id, host_id, by_agent, request, question,
                                        about_json, created_at, expires_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    id,
                    who.user_id,
                    host_id,
                    by.name,
                    request,
                    question,
                    about,
                    now,
                    now + TTL_MS
                ],
            )?;
            record_me_updated(conn, org_id, &who.user_id, "approvals")?;
            let said = who.noting(json!({"question": question}));
            let actor = Some(who.user_id.as_str());
            record_audit(conn, actor, "agent.act_ask", &id, "pending", &said)?;
            id
        }
    };
    let card = Card::load(conn, &id)?.ok_or_else(not_found)?;
    Ok(json!({
        "approval_id": card.id,
        "expires_in": (card.expires_at - now).max(0) / 1000,
    }))
}

fn not_found() -> ApiError {
    ApiError::not_found("approval_not_found", "approval card not found")
}

/// Those that wait for this person, in an app of theirs. A Host sees what became of its own.
pub fn of(conn: &Connection, who: &Principal) -> Result<Vec<Value>, ApiError> {
    let is_person = who.is_person() && who.private_from_ms.is_some();
    let sql = format!(
        "SELECT {} FROM act_cards
         WHERE user_id = ?1 AND iif(?2, status = 'pending', host_id = ?3)
         ORDER BY created_at DESC, rowid DESC",
        Card::COLUMNS
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    let cards = stmt.query_map(params![who.user_id, is_person, who.host_id], Card::from_row)?;
    let mut found = Vec::new();
    for card in cards {
        let card = card?;
        if let Some(host) = card.host(conn)? {
            found.push(card.described(&host));
        }
    }
    Ok(found)
}

/// What the owner says, in an app of theirs that may read their messages. An agent that uses the app
/// says no for them, and no yes: it could be the one that asks.
pub fn resolve(
    conn: &Connection,
    org_id: &str,
    person: &Principal,
    id: &str,
    decision: &str,
) -> Result<Value, ApiError> {
    if person.by.is_some() && decision == "approved" {
        let message = "only its owner says yes to this, and no agent of theirs";
        return Err(ApiError::forbidden("person_required", message));
    }
    let card = Card::load(conn, id)?.filter(|card| card.user_id == person.user_id);
    let card = card.ok_or_else(not_found)?;
    let over = || ApiError::gone("approval_expired", "approval request has expired");
    let host = card.host(conn)?.ok_or_else(over)?;
    if card.status != "pending" {
        return Err(ApiError::conflict(
            "approval_already_resolved",
            format!("approval is already '{}'", card.status),
        ));
    }
    let now = now_ms();
    conn.execute(
        "UPDATE act_cards SET status = ?2, resolved_at = ?3, expires_at = ?4 WHERE id = ?1",
        params![id, decision, now, now + TTL_MS],
    )?;
    record_me_updated(conn, org_id, &person.user_id, "approvals")?;
    record_audit(
        conn,
        Some(&person.user_id),
        "agent.act_answer",
        id,
        decision,
        &person.noting(json!({"question": card.question, "agent": card.by_agent})),
    )?;
    let card = Card::load(conn, id)?.ok_or_else(not_found)?;
    Ok(card.described(&host))
}

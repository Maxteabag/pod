//! The devices that a member signs in on. Each says what holds it, a person's app or a Host, and
//! is allowed to read direct messages from some moment on, or not at all until the member says so
//! on a device that they already use.
use crate::auth::issue_device_tokens;
use crate::{get_meta_conn, now_ms, ApiError, OrgPolicy, Principal};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    /// A person's phone or desktop.
    App,
    /// Held by a Host, which runs agents. It is not the person, whoever signed it in.
    Host,
    /// It has not said. The app or the Host on it is from before there was a difference.
    Unknown,
}

impl DeviceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Host => "host",
            Self::Unknown => "unknown",
        }
    }

    pub fn from_column(kind: &str) -> Self {
        match kind {
            "app" => Self::App,
            "host" => Self::Host,
            _ => Self::Unknown,
        }
    }

    /// What a device says of itself in `device_kind`.
    pub fn said(kind: Option<&str>) -> Result<Self, ApiError> {
        match kind {
            None => Ok(Self::Unknown),
            Some("app") => Ok(Self::App),
            Some("host") => Ok(Self::Host),
            Some(_) => Err(ApiError::bad_request(
                "invalid_device_kind",
                "device_kind must be 'app' or 'host'",
            )),
        }
    }

    /// From when on a device of this kind reads direct messages. A Host never does by a device: its
    /// agents are let into one conversation at a time.
    pub fn reads_from(self, private_from_ms: Option<i64>) -> Option<i64> {
        private_from_ms.filter(|_| self != Self::Host)
    }
}

/// A device that signs in for the first time.
pub struct NewDevice<'a> {
    pub user_id: &'a str,
    pub name: &'a str,
    pub public_key: Option<&'a str>,
    pub kind: DeviceKind,
    /// From when on it reads direct messages: 0 for all of them, and `None` for none until the
    /// member allows it.
    pub private_from_ms: Option<i64>,
    /// Whether it was the identity provider that said who this is.
    pub by_login: bool,
    /// The member's own device that let it in, where one did.
    pub let_in_by: Option<&'a str>,
}

/// What a device needs to be signed in.
pub struct SignedIn {
    pub device_id: String,
    kind: DeviceKind,
    private_from_ms: Option<i64>,
    access_token: String,
    refresh_token: String,
}

impl NewDevice<'_> {
    pub fn sign_in(&self, conn: &Connection) -> Result<SignedIn, ApiError> {
        let device_id = self.add(conn)?;
        let tokens = issue_device_tokens(conn, self.user_id, &device_id)?;
        SignedIn::with(conn, device_id, tokens)
    }

    /// Puts it among the devices of the member, without any tokens yet.
    pub fn add(&self, conn: &Connection) -> Result<String, ApiError> {
        let device_id = format!("dev_{}", uuid::Uuid::new_v4().simple());
        conn.execute(
            "INSERT INTO devices (id, user_id, name, public_key, revoked, created_at, kind,
                                  private_from_ms, by_login, let_in_by)
             VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6, ?7, ?8, ?9)",
            params![
                device_id,
                self.user_id,
                self.name.trim(),
                self.public_key,
                now_ms(),
                self.kind.as_str(),
                self.private_from_ms,
                self.by_login,
                self.let_in_by
            ],
        )?;
        Ok(device_id)
    }
}

impl SignedIn {
    /// A device that is there, with the tokens that it gets.
    pub fn with(
        conn: &Connection,
        device_id: String,
        (access_token, refresh_token): (String, String),
    ) -> Result<Self, ApiError> {
        let (kind, private_from_ms): (String, Option<i64>) = conn.query_row(
            "SELECT kind, private_from_ms FROM devices WHERE id = ?1",
            [&device_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok(Self {
            device_id,
            kind: DeviceKind::from_column(&kind),
            private_from_ms,
            access_token,
            refresh_token,
        })
    }

    /// The answer to a refresh. That to a sign-in also says who it is.
    pub fn answer(self) -> Value {
        json!({
            "device_id": self.device_id,
            "access_token": self.access_token,
            "refresh_token": self.refresh_token,
            "device_kind": self.kind.as_str(),
            "private_from_ms": self.kind.reads_from(self.private_from_ms),
        })
    }
}

/// A device may say later what it is, and an app may turn into a Host. A Host stays one: whoever
/// got hold of its session does not become the person.
pub fn declare(conn: &Connection, device_id: &str, kind: DeviceKind) -> Result<(), ApiError> {
    conn.execute(
        "UPDATE devices SET kind = ?2 WHERE id = ?1
         AND (kind = 'unknown' OR (kind = 'app' AND ?2 = 'host')) AND ?2 != 'unknown'",
        [device_id, kind.as_str()],
    )?;
    Ok(())
}

/// Whether an identity provider signs the members in. One that cannot be read may do so.
pub fn has_provider(conn: &Connection) -> Result<bool, ApiError> {
    let config = get_meta_conn(conn, "oidc_config")?;
    let config = config.map(|raw| serde_json::from_str::<Value>(&raw).unwrap_or_default());
    Ok(config.is_some_and(|config| config["enabled"] != false))
}

/// Whether the organization leaves it to a member to let in their next device on one that they use.
pub fn are_let_in_by_members(conn: &Connection) -> Result<bool, ApiError> {
    let policy = match get_meta_conn(conn, "org_policy")? {
        Some(raw) => serde_json::from_str(&raw).ok(),
        None => Some(OrgPolicy::default()),
    };
    let Some(policy) = policy else {
        return Ok(false);
    };
    Ok(policy.device_codes(has_provider(conn)?) == OrgPolicy::OWNER_DECIDES)
}

/// What came to its end with a device.
pub struct SignedOut {
    /// Whether the device was signed in until now.
    was_in: bool,
    /// The Hosts that went with it, and are not signed in by another one.
    pub hosts: Vec<String>,
    /// The other devices that went with it.
    pub devices: Vec<String>,
}

impl SignedOut {
    /// Whether anything ended. What was over before does not end again.
    pub fn is_news(&self) -> bool {
        self.was_in || !self.hosts.is_empty() || !self.devices.is_empty()
    }

    /// What ended with another device of the same member goes with this.
    pub fn add(&mut self, device_id: String, other: Self) {
        self.hosts.extend(other.hosts);
        if other.was_in {
            self.devices.push(device_id);
        }
        self.devices.extend(other.devices);
    }
}

/// Does this to the sign-ins of a member. Where an agent on a Host of their own says so, they keep an
/// app that may read their direct messages: without one nobody but an administrator could let them in
/// again, and that Host would still be theirs.
pub fn leaving_an_app<T>(
    conn: &Connection,
    who: &Principal,
    user_id: &str,
    act: impl FnOnce() -> Result<T, ApiError>,
) -> Result<T, ApiError> {
    let is_on_host = who.by.as_ref().is_some_and(|by| by.host_id.is_some());
    let may_lose_it = is_on_host && who.user_id == user_id && has_app(conn, user_id)?;
    let done = act()?;
    if may_lose_it && !has_app(conn, user_id)? {
        return Err(ApiError::conflict(
            "last_app",
            "this would sign them out of the last app that may read their direct messages",
        ));
    }
    Ok(done)
}

/// Whether the member is signed in to an app that may read their direct messages.
fn has_app(conn: &Connection, user_id: &str) -> Result<bool, ApiError> {
    let mut stmt = conn.prepare_cached(
        "SELECT 1 FROM devices d WHERE d.user_id = ?1 AND d.revoked = 0 AND d.kind = 'app'
         AND d.private_from_ms IS NOT NULL
         AND EXISTS (SELECT 1 FROM tokens t WHERE t.device_id = d.id AND t.revoked = 0
                     AND t.expires_at > ?2)",
    )?;
    Ok(stmt.exists(params![user_id, now_ms()])?)
}

/// Does what signs a device or a Host of this member out. Where somebody else says so, and only an
/// administrator can, whoever comes with such a token later is told that, and not who it was.
pub fn signed_out_by<T>(
    conn: &Connection,
    person: &Principal,
    user_id: &str,
    sign_out: impl FnOnce() -> Result<T, ApiError>,
) -> Result<T, ApiError> {
    if person.user_id == user_id {
        return sign_out();
    }
    let note = |by: Option<&str>| {
        conn.execute(
            "UPDATE tokens SET ended_by = ?2 WHERE user_id = ?1 AND revoked = 0",
            params![user_id, by],
        )
    };
    note(Some("administrator"))?;
    let out = sign_out()?;
    // What is still good was not meant.
    note(None)?;
    Ok(out)
}

/// Signs a device out. One that it let in stays, and so does a Host that was approved on it: an old
/// phone is given away, and the computer goes on. Such a Host goes
/// - with a device that was [stolen](sign_out_stolen) or never let in. Whoever has that could have
///   approved one, which would keep the member's access for a year.
/// - with one that has not said that it is an app. A computer that joins approves itself on a device
///   of its own.
///
/// What the app on it was given for itself goes in any case.
pub fn sign_out(conn: &Connection, user_id: &str, device_id: &str) -> Result<SignedOut, ApiError> {
    end(conn, user_id, device_id, false)
}

/// Signs a device out that somebody else has, or may have. They could let in others with it, so
/// those go too, with all that these let in and with the Hosts of each. Only the device `said_on`
/// which the member says so stays: it is in their own hand.
pub fn sign_out_stolen(
    conn: &Connection,
    user_id: &str,
    device_id: &str,
    said_on: Option<&str>,
) -> Result<SignedOut, ApiError> {
    let mut stmt = conn.prepare_cached(
        "WITH RECURSIVE gone(id) AS (
             SELECT ?2 UNION SELECT d.id FROM devices d JOIN gone ON d.let_in_by = gone.id
             WHERE d.user_id = ?1 AND d.id IS NOT ?3)
         SELECT id FROM gone WHERE id != ?2",
    )?;
    let others = stmt.query_map(params![user_id, device_id, said_on], |row| row.get(0))?;
    let others = others.collect::<Result<Vec<String>, _>>()?;
    let mut out = end(conn, user_id, device_id, true)?;
    for device in others {
        let gone = end(conn, user_id, &device, true)?;
        out.add(device, gone);
    }
    Ok(out)
}

fn end(
    conn: &Connection,
    user_id: &str,
    device_id: &str,
    stolen: bool,
) -> Result<SignedOut, ApiError> {
    let devices = conn.execute(
        "UPDATE devices SET revoked = 1 WHERE id = ?1 AND revoked = 0",
        [device_id],
    )?;
    conn.execute(
        "UPDATE tokens SET revoked = 1 WHERE device_id = ?1 AND revoked = 0",
        [device_id],
    )?;
    // While a Host of the organization has no key of its own, each app has a token for it.
    let mut stmt = conn.prepare_cached(
        "UPDATE tokens SET revoked = 1 WHERE kind = 'host' AND revoked = 0 AND user_id = ?1
         AND approved_by_device_id = ?2
         AND (?3 OR EXISTS (SELECT 1 FROM devices WHERE id = ?2
                            AND (kind != 'app' OR private_from_ms IS NULL))
              OR host_id IN (SELECT id FROM managed_hosts WHERE host_token_enc = ''))
         RETURNING host_id",
    )?;
    let gone = stmt.query_map(params![user_id, device_id, stolen], |row| row.get(0))?;
    let gone = gone.collect::<Result<BTreeSet<String>, _>>()?;
    let mut hosts = Vec::new();
    for host in gone {
        // One that the organization runs may have a token for each device of the member.
        if !crate::hosts::is_signed_in(conn, user_id, &host)? {
            crate::hosts::forget(conn, &host)?;
            hosts.push(host);
        }
    }
    Ok(SignedOut {
        was_in: devices > 0,
        hosts,
        devices: Vec::new(),
    })
}

/// The devices of the caller that are signed in, the newest last.
pub fn list(conn: &Connection, principal: &Principal) -> Result<Vec<Value>, ApiError> {
    let mut stmt = conn.prepare_cached(
        "SELECT d.id, d.name, d.kind, d.private_from_ms, d.created_at, first.id, first.name,
                allowed.id, allowed.name
         FROM devices d LEFT JOIN devices first ON first.id = d.let_in_by
         LEFT JOIN devices allowed ON allowed.id = d.approved_by
         WHERE d.user_id = ?1 AND d.revoked = 0
           AND EXISTS (SELECT 1 FROM tokens t WHERE t.device_id = d.id AND t.revoked = 0
                       AND t.expires_at > ?2)
         ORDER BY d.created_at, d.rowid",
    )?;
    let devices = stmt.query_map(params![principal.user_id, now_ms()], |row| {
        let id: String = row.get(0)?;
        let kind = DeviceKind::from_column(&row.get::<_, String>(2)?);
        let private_from_ms = kind.reads_from(row.get(3)?);
        let other = |at: usize| match row.get::<_, Option<String>>(at)? {
            Some(id) => Ok(json!({"device_id": id, "name": row.get::<_, String>(at + 1)?})),
            None => Ok::<_, rusqlite::Error>(Value::Null),
        };
        Ok(json!({
            "current": principal.device_id.as_ref() == Some(&id),
            "device_id": id,
            "name": row.get::<_, String>(1)?,
            "kind": kind.as_str(),
            "approved": private_from_ms.is_some(),
            "private_from_ms": private_from_ms,
            "created_at": row.get::<_, i64>(4)?,
            "let_in_by": other(5)?,
            "approved_by": other(7)?,
        }))
    })?;
    Ok(devices.collect::<Result<_, _>>()?)
}

/// A device in the words of [`list`].
fn described(conn: &Connection, principal: &Principal, id: &str) -> Result<Value, ApiError> {
    let devices = list(conn, principal)?;
    let found = devices.into_iter().find(|device| device["device_id"] == id);
    found.ok_or_else(not_found)
}

fn not_found() -> ApiError {
    ApiError::not_found("device_not_found", "device not found")
}

/// Whether the device that the caller is on waits for the member to let it in. A computer that is a
/// Host reads no direct messages by its device, and may have been let in all the same.
pub fn waits(conn: &Connection, who: &Principal) -> Result<bool, ApiError> {
    let waits = conn
        .prepare_cached("SELECT private_from_ms IS NULL FROM devices WHERE id = ?1")?
        .query_row([&who.device_id], |row| row.get(0))?;
    Ok(waits)
}

/// Lets a device of the caller read what the one they are on reads. What is closed to that one it
/// cannot open, and what is open already it does not close.
pub fn approve(conn: &Connection, person: &Principal, id: &str) -> Result<Value, ApiError> {
    let kind = conn
        .prepare_cached("SELECT kind FROM devices WHERE id = ?1 AND user_id = ?2 AND revoked = 0")?
        .query_row([id, &person.user_id], |row| row.get::<_, String>(0))
        .optional()?
        .ok_or_else(not_found)?;
    if DeviceKind::from_column(&kind) == DeviceKind::Host {
        return Err(ApiError::conflict(
            "device_is_host",
            "a Host reads a conversation when one of its agents is let into it",
        ));
    }
    // It is the first one that counts: any device of theirs may allow what it reads once more.
    conn.execute(
        "UPDATE devices SET private_from_ms = min(coalesce(private_from_ms, ?2), ?2),
             approved_by = CASE WHEN private_from_ms IS NULL THEN ?3 ELSE approved_by END
         WHERE id = ?1",
        params![id, person.private_from_ms, person.device_id],
    )?;
    trust_login(conn, &person.user_id, id)?;
    described(conn, person, id)
}

/// Lets in every app of this member that waits to be.
pub fn let_in_waiting(conn: &Connection, user_id: &str, from_ms: i64) -> Result<(), ApiError> {
    conn.execute(
        "UPDATE devices SET private_from_ms = ?2
         WHERE user_id = ?1 AND private_from_ms IS NULL AND kind != 'host' AND revoked = 0",
        params![user_id, from_ms],
    )?;
    Ok(())
}

/// Lets the caller's own device read what comes from now on, where no other device of theirs is
/// left that could allow it more. Tells whether anything changed by it.
pub fn start_fresh(conn: &Connection, person: &Principal) -> Result<(Value, bool), ApiError> {
    let own = person.device_id.as_deref().unwrap_or_default();
    if person.private_from_ms.is_some() {
        return Ok((described(conn, person, own)?, false));
    }
    // One whose sign-in ran out allows nothing any more.
    let other = conn
        .prepare_cached(
            "SELECT 1 FROM devices d WHERE d.user_id = ?1 AND d.id != ?2 AND d.revoked = 0
             AND d.kind != 'host' AND d.private_from_ms IS NOT NULL
             AND EXISTS (SELECT 1 FROM tokens t WHERE t.device_id = d.id AND t.revoked = 0
                         AND t.expires_at > ?3)",
        )?
        .exists(params![person.user_id, own, now_ms()])?;
    if other {
        return Err(ApiError::conflict(
            "approved_device_exists",
            "allow this device on one that you already use",
        ));
    }
    conn.execute(
        "UPDATE devices SET private_from_ms = ?2 WHERE id = ?1",
        params![own, now_ms()],
    )?;
    trust_login(conn, &person.user_id, own)?;
    Ok((described(conn, person, own)?, true))
}

/// The member has seen a sign-in by the identity provider and says that it was theirs. From then
/// on the provider's word is enough for the next device too, for as much as this one reads.
fn trust_login(conn: &Connection, user_id: &str, device_id: &str) -> Result<(), ApiError> {
    conn.execute(
        "UPDATE login_issuers
         SET private_from_ms = (SELECT private_from_ms FROM devices WHERE id = ?2)
         WHERE user_id = ?1 AND private_from_ms IS NULL
           AND (SELECT by_login FROM devices WHERE id = ?2) != 0",
        [user_id, device_id],
    )?;
    Ok(())
}

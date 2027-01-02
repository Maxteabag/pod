//! Joining an organization, leaving it, and inviting somebody to it.
//!
//! The calls block: they ask the organization's server, one after the other.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use super::members::{DEVICE_KIND, DeviceSession, Joined, Membership, Orgs, now_ms, valid_org_id};
use super::routes::names;
use super::server::{OnBehalf, OrgRefusal, Server};

/// What this computer calls itself there unless it is told otherwise: its own name often holds
/// its owner's.
const CALLED: &str = "Pod Host";
/// The text that whoever takes an invitation agrees to, by its number at the organization's server.
/// It says that the sound of calls is recorded ([`super::says::joins`]).
const CALLS_TEXT: u32 = 3;
/// How long a join waits for the organization's first policy before it answers without it.
const FIRST_POLICY: Duration = Duration::from_secs(8);

/// Where an organization is, and what this computer signs in with.
#[derive(Clone)]
pub(crate) struct Way {
    url: String,
    /// The organization the invitation says it is from.
    org_id: Option<String>,
    sign_in: SignIn,
    called: String,
    /// The owner was shown the text about calls, and said yes to it. Otherwise an app of theirs
    /// shows it to them once.
    agreed: bool,
}

#[derive(Clone)]
enum SignIn {
    /// An invitation's code: good once, for a person who is not a member yet.
    Invitation(String),
    /// A member's renewable sign-in. Used once: from then on it is this computer's.
    Renewable(String),
    /// A member's sign-in for as long as it lasts.
    Member(String),
    /// A Host's own sign-in, made elsewhere.
    Host(String),
}

impl SignIn {
    fn of(token: &str) -> Option<Self> {
        let token = token.trim();
        if !crate::peers::valid_token(token) {
            return None;
        }
        let token = token.to_string();
        Some(match token.get(..7) {
            Some("pod_ht_") => Self::Host(token),
            Some("pod_at_") => Self::Member(token),
            Some("pod_rt_") => Self::Renewable(token),
            _ => Self::Invitation(token),
        })
    }
}

impl Way {
    /// Reads a request to join: an invitation's whole link, or the server's address with a code
    /// or a token.
    pub(crate) fn read(asked: &Map<String, Value>) -> Result<Self, OrgRefusal> {
        let given = |key: &str| {
            let text = asked.get(key).and_then(Value::as_str).map(str::trim);
            text.filter(|text| !text.is_empty()).map(str::to_string)
        };
        let wrong = |why: &str| OrgRefusal::new(400, "invalid_invitation", why);
        let link = given("link").map(|link| Link::read(&link)).transpose()?;
        let link = link.unwrap_or_default();
        let url = given("url").or(link.url).ok_or_else(|| {
            wrong("Say where the organization's server is: this invitation does not (--url).")
        })?;
        let url = super::org_base(&url).ok_or_else(|| {
            wrong(
                "The organization's address has to begin with https:// and hold no sign-in, no \
                 query and no fragment.",
            )
        })?;
        let token = given("token").or(link.code).ok_or_else(|| {
            wrong("An invitation's code or a token is needed to join (the link, or --token).")
        })?;
        let sign_in =
            SignIn::of(&token).ok_or_else(|| wrong("The code or token cannot be read."))?;
        Ok(Self {
            url,
            org_id: given("org_id").or(link.org_id),
            sign_in,
            called: given("host_name").unwrap_or_else(|| CALLED.to_string()),
            agreed: false,
        })
    }

    /// Where the organization is.
    pub(super) fn url(&self) -> &str {
        &self.url
    }

    /// Whether it makes its owner a member, who agrees to what everybody there agrees to.
    pub(super) fn is_invitation(&self) -> bool {
        matches!(self.sign_in, SignIn::Invitation(_))
    }

    /// The same once its owner has said yes to a card that says all of it.
    pub(super) fn agreed_to(self) -> Self {
        Self {
            agreed: true,
            ..self
        }
    }
}

/// An invitation as somebody is sent it: `pod://org-join?org_id=…&code=…&url=…`, or the page of
/// the organization's server that opens that, `https://…/join#org_id=…&code=…`.
#[derive(Default)]
struct Link {
    org_id: Option<String>,
    code: Option<String>,
    url: Option<String>,
}

impl Link {
    fn read(raw: &str) -> Result<Self, OrgRefusal> {
        let link = url::Url::parse(raw.trim()).ok();
        let read = link.and_then(|link| match link.scheme() {
            "pod" if link.host_str() == Some("org-join") => Some(Self::of(link.query())),
            "https" | "http" => Self::of_page(link),
            _ => None,
        });
        read.ok_or_else(|| {
            let why = "That is no invitation to an organization: one begins with pod://org-join?, \
                       or is the page https://…/join# of its server.";
            OrgRefusal::new(400, "invalid_invitation", why)
        })
    }

    fn of(fields: Option<&str>) -> Self {
        let pairs = url::form_urlencoded::parse(fields.unwrap_or_default().as_bytes());
        let part = |key: &str| {
            let found = pairs.into_iter().find(|(name, _)| name == key);
            found
                .map(|(_, value)| value.trim().to_string())
                .filter(|value| !value.is_empty())
        };
        Self {
            org_id: part("org_id"),
            code: part("code"),
            url: part("url"),
        }
    }

    /// The page is the server's own, so that is where the organization is. What the page is given
    /// stands behind the `#`, which no browser sends: a code before that is not taken, since
    /// everybody on the way there has read it.
    fn of_page(mut page: url::Url) -> Option<Self> {
        let fields = Self::of(page.fragment());
        let base = page
            .path()
            .trim_end_matches('/')
            .strip_suffix("/join")?
            .to_owned();
        page.set_path(&base);
        page.set_query(None);
        page.set_fragment(None);
        Some(Self {
            url: Some(page.to_string()),
            ..fields
        })
    }
}

/// An organization as its server describes it to anybody.
struct Discovered {
    org_id: String,
    org_name: String,
    org_public_key: String,
}

fn discover(url: &str) -> Result<Discovered, OrgRefusal> {
    let said = Server::new(url, "").get("/.well-known/pod-org.json")?;
    let text = |key: &str| said[key].as_str().unwrap_or_default().trim().to_string();
    let found = Discovered {
        org_id: text("org_id"),
        org_name: text("org_name"),
        org_public_key: text("org_public_key"),
    };
    let known = valid_org_id(&found.org_id)
        && clarp_org::same_org_key(&found.org_public_key, &found.org_public_key);
    if known {
        Ok(found)
    } else {
        Err(OrgRefusal::unreadable(url))
    }
}

/// Joins an organization. Nothing an agent does changes by it: an agent works for the
/// organization once it is bound to it. `agent`: the one that does this for its owner, who said yes.
pub(crate) fn join(
    orgs: &Orgs,
    way: &Way,
    agent: Option<&str>,
) -> Result<Arc<Membership>, OrgRefusal> {
    let there = discover(&way.url)?;
    if let Some(expected) = way.org_id.as_deref().filter(|id| *id != there.org_id) {
        let why = format!(
            "The invitation is to {expected}, and the server at {} is {}'s. Nothing was joined.",
            way.url, there.org_id
        );
        return Err(OrgRefusal::new(409, "org_mismatch", why));
    }
    // Before a code that is good once is used.
    orgs.may_join(&there.org_id, &way.url, &there.org_public_key)?;
    let can = || Server::new(&way.url, "").card();
    let by = agent.map(|agent| OnBehalf::of(&can()?, agent, true));
    let (host, device) = sign_in(way, &there, by.transpose()?)?;
    let me = Server::new(&way.url, &host.token).get("/v1/me")?;
    let text = |key: &str| me[key].as_str().unwrap_or_default().to_string();
    let known_by = || me["host_id"].as_str().map(str::to_string);
    let user_id = Some(text("user_id"))
        .filter(|id| !id.is_empty())
        .or_else(|| Some(text("id")).filter(|id| !id.is_empty()))
        .ok_or_else(|| OrgRefusal::unreadable(&way.url))?;
    let member = orgs.add(Joined {
        org_id: there.org_id,
        org_name: there.org_name,
        url: way.url.clone(),
        org_public_key: there.org_public_key,
        user_id,
        display_name: text("display_name"),
        role: text("role"),
        joined_at_ms: now_ms(),
        host_token: host.token,
        host_id: host.id.or_else(known_by),
        device,
    })?;
    let began = Instant::now();
    while member.state.still_verified(None)
        && member.trouble().is_none()
        && began.elapsed() < FIRST_POLICY
    {
        std::thread::sleep(Duration::from_millis(25));
    }
    Ok(member)
}

/// This computer as a Host there.
struct AsHost {
    token: String,
    /// What it is known by. A sign-in that was made elsewhere does not say: its server does then.
    id: Option<String>,
}

/// This computer's own sign-in as a Host, and the member's where one was given.
fn sign_in(
    way: &Way,
    there: &Discovered,
    by: Option<OnBehalf>,
) -> Result<(AsHost, Option<DeviceSession>), OrgRefusal> {
    let unreadable = || OrgRefusal::unreadable(&way.url);
    let anybody = Server::new(&way.url, "");
    let session = match &way.sign_in {
        SignIn::Host(token) => {
            let token = token.clone();
            return Ok((AsHost { token, id: None }, None));
        }
        SignIn::Member(token) => {
            return Ok((made_host(way, there, token, by)?, None));
        }
        SignIn::Renewable(token) => {
            let answer = anybody.post("/v1/auth/refresh", &DeviceSession::renews(token))?;
            DeviceSession::read(&answer).ok_or_else(unreadable)?
        }
        SignIn::Invitation(code) => {
            let mut asked = json!({
                "code": code, "device_name": way.called, "device_kind": DEVICE_KIND,
            });
            if way.agreed {
                asked["transcription_text_version"] = json!(CALLS_TEXT);
            }
            let answer = anybody.post("/v1/auth/join", &asked)?;
            DeviceSession::read(&answer).ok_or_else(unreadable)?
        }
    };
    let host = made_host(way, there, &session.access_token, by)?;
    Ok((host, Some(session)))
}

/// Has the member approve this computer as a Host of theirs, and answers its sign-in.
fn made_host(
    way: &Way,
    there: &Discovered,
    member: &str,
    by: Option<OnBehalf>,
) -> Result<AsHost, OrgRefusal> {
    let unreadable = || OrgRefusal::unreadable(&way.url);
    let anybody = Server::new(&way.url, "");
    let asked = json!({ "host_name": way.called, "mode": "personal" });
    let started = anybody.post("/v1/auth/device/start", &asked)?;
    let (Some(device_code), Some(user_code)) = (
        started["device_code"].as_str(),
        started["user_code"].as_str(),
    ) else {
        return Err(unreadable());
    };
    let member = Server::new(&way.url, member).on_behalf(by);
    member.post(
        "/v1/auth/device/approve",
        &json!({ "user_code": user_code }),
    )?;
    let approved = anybody.post(
        "/v1/auth/device/poll",
        &json!({ "device_code": device_code }),
    )?;
    let token = approved["host_token"].as_str().unwrap_or_default().trim();
    let key = approved["org_public_key"].as_str().unwrap_or_default();
    let same = approved["org_id"] == json!(there.org_id)
        && clarp_org::same_org_key(key, &there.org_public_key);
    if !same || !crate::peers::valid_token(token) {
        return Err(unreadable());
    }
    Ok(AsHost {
        token: token.to_string(),
        id: approved["host_id"].as_str().map(str::to_string),
    })
}

/// Leaves an organization, and takes this computer's sign-in back at its server where it can.
/// Answers whether its server took it. `by`: who does this, as its server is told; what it cannot
/// be told is asked of it no more.
pub(crate) fn leave(
    orgs: &Orgs,
    org_id: &str,
    by: Result<Option<OnBehalf>, OrgRefusal>,
) -> Result<bool, OrgRefusal> {
    let member = joined(orgs, org_id)?;
    // The device that approved this Host is this computer too, and takes the Host's sign-in with it.
    let Joined {
        device, host_id, ..
    } = member.joined();
    let device = device.and_then(|device| device.device_id);
    let signed_out = device.is_some_and(|device_id| {
        let path = format!("/v1/devices/{}", crate::edge::path_segment(&device_id));
        let server = by.and_then(|by| Ok(orgs.device(&member)?.on_behalf(by)));
        let gone = server.and_then(|server| server.delete(&path));
        gone.is_ok_and(|gone| went_with_it(&gone, host_id.as_deref()))
    });
    orgs.remove(org_id)?;
    Ok(signed_out)
}

/// Whether this Host's sign-in went with the device's. A server names those that did.
fn went_with_it(gone: &Value, host_id: Option<&str>) -> bool {
    let Some(hosts) = gone["revoked_host_ids"].as_array() else {
        return true;
    };
    host_id.map_or(!hosts.is_empty(), |id| hosts.iter().any(|host| host == id))
}

/// Whom somebody asks to have invited, as the server is asked for it.
pub(super) fn invitation(asked: &Map<String, Value>) -> Result<Value, OrgRefusal> {
    let text = |key: &str| {
        let text = asked.get(key).and_then(Value::as_str).unwrap_or_default();
        text.trim().to_string()
    };
    let email = text("email");
    if email.is_empty() {
        let why = "An invitation is to somebody: say their address (--email).";
        return Err(OrgRefusal::new(400, "email_required", why));
    }
    let name = Some(text("display_name")).filter(|name| !name.is_empty());
    let mut body = json!({
        "email": email,
        "display_name": name.unwrap_or_else(|| email.clone()),
    });
    for key in ["role", "ttl_seconds"] {
        if let Some(value) = asked.get(key).filter(|value| !value.is_null()) {
            body[key] = value.clone();
        }
    }
    // Whoever says yes to it reads the name of each of these.
    for key in ["groups", "room_ids"] {
        let named = names(asked, key)?;
        if !named.is_empty() {
            body[key] = json!(named);
        }
    }
    Ok(body)
}

/// Invites somebody, as the member this computer belongs to. Answers what the server said, with
/// where the organization is in the link: whoever gets it may have no other way to know.
pub(crate) fn invite(
    orgs: &Orgs,
    org_id: &str,
    whom: &Value,
    by: Option<OnBehalf>,
) -> Result<Value, OrgRefusal> {
    let member = joined(orgs, org_id)?;
    let server = orgs.device(&member)?.on_behalf(by);
    let mut made = server.post("/v1/invites", whom)?;
    let url = member.joined().url;
    let Some(link) = made["join_url"]
        .as_str()
        .map(|link| with_address(link, &url))
    else {
        return Err(OrgRefusal::unreadable(&url));
    };
    made["join_url"] = json!(link);
    Ok(made)
}

/// An invitation's link with the address of the organization's server in it.
fn with_address(link: &str, url: &str) -> String {
    let Ok(mut link) = url::Url::parse(link) else {
        return link.to_string();
    };
    let others: Vec<(String, String)> = link
        .query_pairs()
        .filter(|(name, _)| name != "url")
        .map(|(name, value)| (name.into_owned(), value.into_owned()))
        .collect();
    link.query_pairs_mut()
        .clear()
        .extend_pairs(others)
        .append_pair("url", url);
    link.to_string()
}

/// The organization this computer joined under this id. The one the Host was started for is
/// neither left nor written to as a member: this computer has no member's sign-in for it.
pub(super) fn joined(orgs: &Orgs, org_id: &str) -> Result<Arc<Membership>, OrgRefusal> {
    if let Some(member) = orgs.member(org_id) {
        return Ok(member);
    }
    if orgs.knows(org_id) {
        let why = format!(
            "This Host was started for {org_id} (--org) and did not join it. That is changed where \
             the Host is started."
        );
        return Err(OrgRefusal::new(409, "started_for_org", why));
    }
    Err(OrgRefusal::not_joined(org_id))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn asked(fields: Value) -> Result<Way, String> {
        Way::read(fields.as_object().unwrap()).map_err(|why| why.code)
    }

    #[test]
    fn an_invitation_is_read_whole_or_with_the_address_beside_it() {
        let whole = "pod://org-join?org_id=org-alpha&code=ABC-123&url=https%3A%2F%2Forg.example%2F";
        let way = asked(json!({ "link": whole })).unwrap();
        assert_eq!(way.url, "https://org.example");
        assert_eq!(way.org_id.as_deref(), Some("org-alpha"));
        assert!(matches!(&way.sign_in, SignIn::Invitation(code) if code == "ABC-123"));
        assert_eq!(way.called, CALLED);

        let short = "pod://org-join?org_id=org-alpha&code=ABC-123";
        assert_eq!(
            asked(json!({ "link": short })).err().unwrap(),
            "invalid_invitation"
        );
        let way = asked(json!({ "link": short, "url": "https://org.example" })).unwrap();
        assert_eq!(way.url, "https://org.example");

        // The page of the organization's server, as a mail holds it.
        for page in [
            "https://org.example/join#org_id=org-alpha&code=ABC-123",
            "https://org.example/join/?from=mail&code=READ-BY-ALL#code=ABC-123&org_id=org-alpha",
            " https://org.example/join#org_id=org-alpha&code=ABC-123&url=https%3A%2F%2Fa.example\n",
        ] {
            let way = asked(json!({ "link": page })).unwrap();
            assert_eq!(way.url, "https://org.example", "{page}");
            assert_eq!(way.org_id.as_deref(), Some("org-alpha"), "{page}");
            assert!(
                matches!(&way.sign_in, SignIn::Invitation(code) if code == "ABC-123"),
                "{page}"
            );
        }
        let under = "https://example.test/pod/join#code=ABC";
        assert_eq!(
            asked(json!({ "link": under })).unwrap().url,
            "https://example.test/pod"
        );

        for (token, kind) in [
            ("pod_ht_0123456789", "host"),
            ("pod_at_0123456789", "member"),
            ("pod_rt_0123456789", "renewable"),
            ("ABC-123", "invitation"),
        ] {
            let way = asked(json!({ "url": "https://org.example", "token": token })).unwrap();
            let read = match way.sign_in {
                SignIn::Host(_) => "host",
                SignIn::Member(_) => "member",
                SignIn::Renewable(_) => "renewable",
                SignIn::Invitation(_) => "invitation",
            };
            assert_eq!(read, kind);
        }
    }

    #[test]
    fn what_is_no_invitation_or_no_safe_address_joins_nothing() {
        for wrong in [
            json!({}),
            json!({ "url": "https://org.example" }),
            json!({ "token": "ABC-123" }),
            json!({ "link": "https://org.example/join?code=ABC" }),
            json!({ "link": "https://org.example/join?code=ABC#org_id=org-alpha" }),
            json!({ "link": "https://org.example/joined#code=ABC" }),
            json!({ "link": "https://org.example/#code=ABC" }),
            json!({ "link": "http://org.example/join#code=ABC" }),
            json!({ "link": "https://user:secret@org.example/join#code=ABC" }),
            json!({ "link": "pod://elsewhere?code=ABC&url=https://org.example" }),
            json!({ "url": "http://org.example", "token": "ABC-123" }),
            json!({ "url": "https://user:secret@org.example", "token": "ABC-123" }),
            json!({ "url": "https://org.example?next=1", "token": "ABC-123" }),
            json!({ "url": "https://org.example", "token": "two words" }),
        ] {
            assert_eq!(
                asked(wrong.clone()).err().as_deref(),
                Some("invalid_invitation"),
                "{wrong}"
            );
        }
    }

    #[test]
    fn a_link_that_is_handed_on_says_where_the_organization_is() {
        let link = with_address(
            "pod://org-join?org_id=org-alpha&code=ABC",
            "http://127.0.0.1:4100",
        );
        let way = asked(json!({ "link": link })).unwrap();
        assert_eq!(way.url, "http://127.0.0.1:4100");
        assert_eq!(way.org_id.as_deref(), Some("org-alpha"));
        // Said once, also where it stood there already.
        let again = with_address(&link, "https://org.example");
        assert_eq!(again.matches("url=").count(), 1);
    }
}

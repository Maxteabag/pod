//! What the agent has in its organizations goes along with it: where it sits and what it
//! remembers of it, what it asked for, what it follows and where it shares what it made.
//!
//! The Host it leaves tells it here, and lets go of it with the move mark. So nobody is asked
//! again, and nothing is answered twice. Where one of the two Hosts is from before that, or is not
//! in an organization as the same person, all of it stays where it is, and the agent is quiet
//! there.

use serde_json::{Map, Value, json};

use super::{Side, Way, has_feature};
use crate::admin::{get, get_if_known};
use crate::ids;

/// What a Host says it can, where it tells of these.
const FEATURE: &str = "agent_places";

/// How often what the agent shares may change while its library is read, before the move is left
/// for another time.
pub(super) const ROUNDS: usize = 5;

/// What one Host tells of the agent: what the Host is known by at the organizations that the agent
/// works for (`at`), and what the agent has there (`along`). `None`: it is from before that, by
/// what it says of itself.
fn told_by(side: Side<'_>, info: Option<&Value>, session: &str) -> Result<Option<Value>, String> {
    let asked;
    let info = match info {
        Some(info) => Some(info),
        None => {
            asked = get_if_known(side.address, "/server-info", side.token)?;
            asked.as_ref()
        }
    };
    if !info.is_some_and(|info| has_feature(info, FEATURE)) {
        return Ok(None);
    }
    let path = format!("/agents/places?session={}", ids::in_a_link(session));
    get(side.address, &path, side.token).map(Some)
}

/// What the agent has where it comes from.
pub(super) fn there(way: &Way<'_>) -> Result<Option<Value>, String> {
    told_by(way.source(), None, way.session)
}

/// Where what it made is shared, by what each is called at its Host.
pub(super) fn links(places: Option<&Value>) -> Option<&Value> {
    places.map(|places| &places["along"]["links"])
}

/// What one of its artifacts was, with which one that is in the organization it is shared with. Its
/// link comes along, so this can be said here too.
pub(super) fn known_as_there(places: Option<&Value>, artifact: &Value, revisions: &mut [Value]) {
    let artifact_id = artifact["artifact_id"].as_str().unwrap_or("");
    let link = links(places).and_then(|links| links.get(artifact_id));
    let Some(known_as) = link.map(|link| &link["org_artifact_id"]) else {
        return;
    };
    let in_org = |revision: &&mut Value| revision["org_revision"].is_u64();
    for revision in revisions.iter_mut().filter(in_org) {
        revision["org_artifact_id"] = known_as.clone();
    }
}

fn count(along: &Value, what: &str) -> usize {
    match &along[what] {
        Value::Array(all) => all.len(),
        Value::Object(all) => all.len(),
        _ => 0,
    }
}

/// So many of something, as it is said.
fn so_many(count: usize, one: &str, many: &str) -> Option<String> {
    match count {
        0 => None,
        1 => Some(format!("one {one}")),
        count => Some(format!("{count} {many}")),
    }
}

fn listed(parts: Vec<String>) -> String {
    match parts.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, others)) => format!("{} and {last}", others.join(", ")),
        None => String::new(),
    }
}

fn has_nothing(along: &Value) -> bool {
    let all = ["seats", "asked", "follows", "links"];
    all.iter().all(|what| count(along, what) == 0)
}

/// What the other Host is known by at each organization that both are in as the same person: there
/// it may have what this one has.
fn same_person(one: &Value, other: &Value) -> Map<String, Value> {
    let (one, other) = (one["at"].as_object(), other["at"].as_object());
    let (Some(one), Some(other)) = (one, other) else {
        return Map::new();
    };
    let is_same = |(org_id, here): &(&String, &Value)| {
        let there = one.get(*org_id);
        there.is_some_and(|there| {
            there["user_id"].is_string() && there["user_id"] == here["user_id"]
        }) && here["host_id"].is_string()
    };
    let same = other.iter().filter(is_same);
    same.map(|(org_id, here)| (org_id.clone(), here["host_id"].clone()))
        .collect()
}

/// The move of what the agent has in its organizations, from one of two Hosts to the other.
pub(super) struct Places {
    /// What the Host it goes to is known by, by organization; empty where nothing goes along.
    hosts: Map<String, Value>,
    /// What the agent had before, and what the Host it goes from is known by.
    before: Value,
    /// The same of the Host it goes to.
    to: Value,
    /// Why all of it stays where it is, where it does.
    stays: Option<&'static str>,
}

impl Places {
    /// Of an agent that goes from the first of these to the second. Each comes with what it says of
    /// itself, where that is known already.
    pub(super) fn between(
        (from, of_from): (Side<'_>, Option<&Value>),
        (to, of_to): (Side<'_>, Option<&Value>),
        session: &str,
    ) -> Result<Self, String> {
        let from = told_by(from, of_from, session)?;
        Self::of(from, || told_by(to, of_to, session))
    }

    fn of(
        from: Option<Value>,
        to: impl FnOnce() -> Result<Option<Value>, String>,
    ) -> Result<Self, String> {
        let nowhere = |before: Value, stays| Self {
            hosts: Map::new(),
            before,
            to: Value::Null,
            stays,
        };
        let Some(before) = from else {
            return Ok(nowhere(Value::Null, None));
        };
        let Some(to) = to()? else {
            let why = "the Host it goes to is from before such places go along";
            return Ok(nowhere(before, Some(why)));
        };
        Ok(Self {
            hosts: same_person(&before, &to),
            before,
            to,
            stays: None,
        })
    }

    /// What is said to the Host that the agent leaves. `null`: nothing goes along.
    pub(super) fn goes(&self) -> Value {
        match self.hosts.is_empty() {
            true => Value::Null,
            false => json!({ "hosts": self.hosts, "along": self.to["along"] }),
        }
    }

    /// And to the one that it goes to, of what the other one let go of.
    pub(super) fn comes(&self, gave: &Value) -> Value {
        match gave["along"].is_null() {
            true => Value::Null,
            false => json!({ "along": gave["along"] }),
        }
    }

    /// What is said of what went along, what is still to go and what stays where it was. `gave` is
    /// what the Host said that let go of it.
    pub(super) fn told(&self, gave: &Value) -> String {
        let named = |org_id: &str| {
            let name = self.before["at"][org_id]["name"].as_str();
            let name = name.filter(|name| !name.trim().is_empty());
            name.unwrap_or(org_id).to_owned()
        };
        let mut told = String::new();
        let along = &gave["along"];
        let parts = [
            so_many(
                count(along, "seats"),
                "room or chat it sits in",
                "rooms and chats it sits in",
            ),
            so_many(
                count(along, "asked"),
                "chat it asked to come into",
                "chats it asked to come into",
            ),
            so_many(
                count(along, "follows"),
                "thing it follows",
                "things it follows",
            ),
            so_many(count(along, "links"), "shared artifact", "shared artifacts"),
        ];
        let parts: Vec<String> = parts.into_iter().flatten().collect();
        if !parts.is_empty() {
            let parts = listed(parts);
            told.push_str(&format!(
                "What it has in its organizations goes along: {parts}.\n"
            ));
        }
        let places = |which: &str| gave[which].as_array().cloned().unwrap_or_default();
        for place in places("waits") {
            let org = named(place["org_id"].as_str().unwrap_or(""));
            told.push_str(&format!(
                "The server of {org} could not be told of {} yet. The Host it was on goes on \
                 trying, and until then the agent is quiet there.\n",
                called(&place)
            ));
        }
        for place in places("asks") {
            let org = named(place["org_id"].as_str().unwrap_or(""));
            told.push_str(&format!(
                "{org} runs the Host it goes to, so its administrators can then read what the agent \
                 reads there. Its owner is asked in a Pod app whether it may go on from there in {}. \
                 Until they say yes the agent is quiet there, and then it goes on as it was.\n",
                called(&place)
            ));
        }
        for place in places("stays") {
            let org = named(place["org_id"].as_str().unwrap_or(""));
            told.push_str(&format!(
                "{} of {org} does not go along, and the agent is quiet there: {}.\n",
                capital(&called(&place)),
                because(&place)
            ));
        }
        told.push_str(&self.left_behind(&named));
        told
    }

    /// Where the agent has something in an organization that the other Host is not in as the same
    /// person.
    fn left_behind(&self, named: &impl Fn(&str) -> String) -> String {
        // Of one that went already, what stayed is told for itself.
        let has = [&self.before["along"], &self.before["stays"]];
        if has.iter().all(|along| has_nothing(along)) {
            return String::new();
        }
        if let Some(why) = self.stays {
            return format!(
                "What it has in its organizations stays where it was, and it is quiet there: \
                 {why}.\n"
            );
        }
        let mut orgs: Vec<&str> = Vec::new();
        for along in has {
            let listed = ["seats", "asked", "follows"].iter();
            let listed = listed.filter_map(|what| along[what].as_array()).flatten();
            let links = along["links"].as_object().into_iter().flatten();
            for it in listed.chain(links.map(|(_, link)| link)) {
                let Some(org_id) = it["org_id"].as_str() else {
                    continue;
                };
                if !self.hosts.contains_key(org_id) && !orgs.contains(&org_id) {
                    orgs.push(org_id);
                }
            }
        }
        let each = orgs.iter().map(|org_id| {
            format!(
                "What it has in {} stays where it was, and it is quiet there: the Host it goes to \
                 is not in that organization as the same person, or the agent does not work for it \
                 there.\n",
                named(org_id)
            )
        });
        each.collect()
    }
}

/// A place, as it is said of one that does not go along.
fn called(place: &Value) -> String {
    let id = place["room_id"].as_str().unwrap_or("");
    match (place["asked"] == true, place["room"].as_str()) {
        (true, _) => format!("the chat {id} that it asked to come into"),
        (false, Some(name)) if !name.is_empty() && name != id => format!("the chat {name} ({id})"),
        _ => format!("the chat {id}"),
    }
}

fn capital(text: &str) -> String {
    let mut chars = text.chars();
    let first = chars.next().map(|first| first.to_uppercase().to_string());
    first.unwrap_or_default() + chars.as_str()
}

/// Why a server does not hand a place over, by what it said.
fn because(place: &Value) -> String {
    match place["why"].as_str().unwrap_or("") {
        "host_not_found" => "its server knows the other Host as somebody else's".to_owned(),
        "seat_exists" => {
            "an agent of that name sits there from the other Host, or has asked to".to_owned()
        }
        "seat_moves_unknown" => "its server does not hand over places between Hosts yet".to_owned(),
        other => format!("its server answered {other}"),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn at(user_id: &str, host_id: &str) -> Value {
        json!({ "user_id": user_id, "host_id": host_id, "name": "Alpha" })
    }

    fn seat(org_id: &str) -> Value {
        json!({ "org_id": org_id, "room_id": "room-one" })
    }

    #[test]
    fn it_goes_along_where_both_hosts_are_in_an_organization_as_the_same_person() {
        let from = json!({
            "at": {
                "org-alpha": at("alice", "host-old"),
                "org-beta": at("alice", "host-old"),
                "org-gamma": at("alice", "host-old"),
            },
            "along": { "seats": [seat("org-alpha"), seat("org-beta")] },
        });
        let to = json!({
            "at": {
                "org-alpha": at("alice", "host-new"),
                "org-beta": at("bob", "host-new"),
                "org-delta": at("alice", "host-new"),
            },
        });
        let places = Places::of(Some(from), || Ok(Some(to))).unwrap();
        assert_eq!(
            Value::Object(places.hosts.clone()),
            json!({ "org-alpha": "host-new" })
        );
        let told = places.told(&json!({ "along": { "seats": [seat("org-alpha")] } }));
        assert!(told.contains("one room or chat it sits in"), "{told}");
        assert!(
            told.contains("is not in that organization as the same person"),
            "{told}"
        );
        assert_eq!(told.matches("stays where it was").count(), 1, "{told}");
    }

    #[test]
    fn whoever_moves_it_hears_where_its_owner_is_asked() {
        let has = json!({
            "at": { "org-alpha": at("alice", "host-old") },
            "along": { "seats": [seat("org-alpha")] },
        });
        let to = json!({ "at": { "org-alpha": at("alice", "host-new") } });
        let places = Places::of(Some(has), || Ok(Some(to))).unwrap();
        let asks = json!({
            "org_id": "org-alpha", "room_id": "room-one", "room": "Alice and Bob", "asked": false,
        });
        let gave = json!({ "along": { "seats": [seat("org-alpha")] }, "asks": [asks] });
        let told = places.told(&gave);
        assert!(told.contains("Alpha runs the Host it goes to"), "{told}");
        assert!(
            told.contains("go on from there in the chat Alice and Bob (room-one)."),
            "{told}"
        );
    }

    #[test]
    fn a_host_from_before_is_said_to_be_one() {
        let has = json!({ "at": {}, "along": { "seats": [seat("org-alpha")] } });
        let places = Places::of(Some(has), || Ok(None)).unwrap();
        assert!(places.hosts.is_empty());
        assert!(
            places
                .told(&Value::Null)
                .contains("from before such places go along")
        );
        // Nothing is known of what it has there, and nothing is said.
        let places = Places::of(None, || unreachable!()).unwrap();
        assert_eq!(places.told(&Value::Null), "");
        // And it has nothing.
        let none = json!({ "at": {}, "along": {} });
        let places = Places::of(Some(none), || Ok(None)).unwrap();
        assert_eq!(places.told(&Value::Null), "");
    }

    #[test]
    fn what_an_artifact_was_in_its_organization_is_named_by_its_link() {
        let places =
            json!({ "along": { "links": { "artifact-1": { "org_artifact_id": "a-1" } } } });
        let mut revisions = [json!({ "org_revision": 3 }), json!({ "revision": 2 })];
        known_as_there(
            Some(&places),
            &json!({ "artifact_id": "artifact-1" }),
            &mut revisions,
        );
        assert_eq!(revisions[0]["org_artifact_id"], "a-1");
        assert!(revisions[1]["org_artifact_id"].is_null());
    }
}

//! Every route of the server is either one of the doors, or known to have nothing to do with a
//! conversation. A new one is in neither, and fails here until somebody has looked at it.
use super::doors::doors;
use super::scene::Scene;
use super::LISTS;
use regex::Regex;
use std::collections::BTreeSet;

/// What neither reads nor writes a room, a message, a call, an artifact, a file or an event for
/// anybody. The media server and the transcriber have doors of their own, and `calls.rs` tries them
/// with everybody else's credentials.
const ELSEWHERE: &str = "
GET /.well-known/pod-org.json
GET /healthz
GET /join
POST /scim/v2/Groups
PATCH /scim/v2/Groups/{id}
GET /scim/v2/Users
POST /scim/v2/Users
PATCH /scim/v2/Users/{id}
GET /v1/agents
POST /v1/agents/transfer
POST /v1/agents/{id}/turns
GET /v1/approvals
POST /v1/approvals/{id}/resolve
POST /v1/audio/speech
POST /v1/audio/transcriptions
GET /v1/audit
GET /v1/audit/verify
POST /v1/auth/bootstrap
POST /v1/auth/device/approve
POST /v1/auth/device/join
POST /v1/auth/device/join/poll
POST /v1/auth/device/poll
POST /v1/auth/device/start
POST /v1/auth/join
POST /v1/auth/oidc/callback
GET /v1/auth/oidc/config
PUT /v1/auth/oidc/config
POST /v1/auth/oidc/start
POST /v1/auth/refresh
POST /v1/auth/scim/token
GET /v1/bundle
POST /v1/calls/webhook
POST /v1/chat/completions
GET /v1/compliance/snapshot
GET /v1/connectors
DELETE /v1/connectors/{id}
GET /v1/connectors/{id}
POST /v1/connectors/{id}
PUT /v1/connectors/{id}
GET /v1/connectors/{id}/{action}
POST /v1/connectors/{id}/{action}
DELETE /v1/devices/{device_id}
GET /v1/effective-catalog
GET /v1/front-desk
GET /v1/front-desk/approvals
DELETE /v1/front-desk/{desk_id}
POST /v1/front-desk/{desk_id}/accept
POST /v1/front-desk/{desk_id}/ask
GET /v1/front-desk/{desk_id}/requests/{id}
GET /v1/groups
POST /v1/groups
POST /v1/groups/{slug}/members
GET /v1/groups/{slug}/policy
PUT /v1/groups/{slug}/policy
GET /v1/groups/{slug}/raw-models
PUT /v1/groups/{slug}/raw-models
GET /v1/groups/{slug}/routing
PUT /v1/groups/{slug}/routing
POST /v1/hosts/me/buffered-sends
GET /v1/hosts/me/buffered-sends/{id}
POST /v1/hosts/me/wake-intent
GET /v1/invites
POST /v1/invites
DELETE /v1/invites/{id}
GET /v1/live/gemini/ws
GET /v1/managed-hosts
POST /v1/managed-hosts
DELETE /v1/managed-hosts/{id}
POST /v1/managed-hosts/{id}/wake
POST /v1/mcp/gateway/{server_id}
GET /v1/mcp/servers
POST /v1/mcp/servers
DELETE /v1/mcp/servers/{id}
PUT /v1/mcp/servers/{id}
GET /v1/me
PATCH /v1/me
DELETE /v1/me/avatar
PUT /v1/me/avatar
GET /v1/me/devices
POST /v1/me/devices/codes
GET /v1/me/devices/codes/{id}
POST /v1/me/devices/codes/{id}/answer
POST /v1/me/devices/start-fresh
POST /v1/me/devices/{id}/approve
POST /v1/me/host
POST /v1/me/host/activity
POST /v1/me/host/credential
DELETE /v1/me/push
PUT /v1/me/push
GET /v1/me/transcription-consent
PUT /v1/me/transcription-consent
GET /v1/members
GET /v1/members/{id}
GET /v1/members/{id}/avatar
GET /v1/me/hosts
DELETE /v1/me/hosts/{id}
PATCH /v1/me/hosts/{id}
PATCH /v1/me/settings
DELETE /v1/org/artifact-types
GET /v1/org/artifact-types
PUT /v1/org/artifact-types
DELETE /v1/org/artifact-types/{type_id}
GET /v1/org/artifact-types/{type_id}
PUT /v1/org/artifact-types/{type_id}
POST /v1/org/compliance/attestations
GET /v1/org/compliance/audit
PUT /v1/org/compliance/frameworks
GET /v1/org/compliance/posture
POST /v1/org/compliance/remediate
GET /v1/peers/{id}/card
GET /v1/policies/org
PUT /v1/policies/org
GET /v1/policy/bundle
GET /v1/routing/org
PUT /v1/routing/org
GET /v1/runners
POST /v1/runners
POST /v1/runners/enroll
DELETE /v1/runners/{id}
POST /v1/scribe/doctor
POST /v1/scribe/jobs
POST /v1/scribe/jobs/{id}/captured
POST /v1/scribe/jobs/{id}/failed
POST /v1/scribe/jobs/{id}/heartbeat
POST /v1/scribe/jobs/{id}/transcript
GET /v1/skills
POST /v1/skills
GET /v1/skills/proposals
POST /v1/skills/proposals
POST /v1/skills/proposals/{id}/approve
POST /v1/skills/proposals/{id}/reject
POST /v1/skills/proposals/{id}/withdraw
GET /v1/skills/subscriptions
PUT /v1/skills/subscriptions
DELETE /v1/skills/{id}
PUT /v1/skills/{id}
DELETE /v1/subscriptions/{id}
GET /v1/usage/budgets
PUT /v1/usage/budgets
POST /v1/usage/events
GET /v1/usage/roi
GET /v1/usage/summary
GET /v1/usage/value-feedback
POST /v1/usage/value-feedback
GET /v1/users
PATCH /v1/users/{id}
POST /v1/users/{id}/host-reservation
GET /v1/users/{id}/hosts
DELETE /v1/users/{id}/hosts/{host}
POST /v1/users/{id}/offboard
";

/// The routes of the server, as the router describes itself.
fn routes(app: &axum::Router) -> BTreeSet<String> {
    let told = format!("{app:?}");
    let own = told.split("fallback_router:").next().unwrap();
    let path = Regex::new(r#"RouteId\((\d+)\): "([^"]+)""#).unwrap();
    let methods = Regex::new(r"RouteId\((\d+)\): MethodRouter\(MethodRouter \{ (.*?) fallback:");
    let methods = methods.unwrap();
    let method = Regex::new(r"(\w+): (?:Route|BoxedHandler)\b").unwrap();
    let mut routes = BTreeSet::new();
    for found in methods.captures_iter(own) {
        let mut paths = path.captures_iter(own);
        let path = paths.find(|path| path[1] == found[1]).expect("a path");
        for method in method.captures_iter(&found[2]) {
            routes.insert(format!("{} {}", method[1].to_uppercase(), &path[2]));
        }
    }
    routes
}

#[tokio::test]
async fn every_route_is_a_door_or_known_to_be_none() {
    let scene = Scene::new().await;
    let found = routes(&scene.org.app);
    assert!(found.len() > 100, "{found:#?}");
    let mut known: BTreeSet<String> = doors(&scene, "")
        .iter()
        .map(|door| format!("{} {}", door.method, door.route))
        .collect();
    let lists = LISTS
        .iter()
        .map(|(path, _)| path.split('?').next().unwrap());
    known.extend(lists.map(|path| format!("GET {path}")));
    // These are tried in tests of their own.
    let own = [
        "GET /v1/events",
        "GET /v1/pull",
        "POST /v1/dms",
        "POST /v1/rooms",
    ];
    known.extend(own.map(String::from));
    let elsewhere: BTreeSet<_> = ELSEWHERE.lines().filter(|line| !line.is_empty()).collect();
    for route in &elsewhere {
        assert!(!known.contains(*route), "{route} is in both");
    }
    known.extend(elsewhere.into_iter().map(String::from));
    let unknown: Vec<_> = found.difference(&known).collect();
    let gone: Vec<_> = known.difference(&found).collect();
    assert!(
        unknown.is_empty() && gone.is_empty(),
        "nobody has looked at {unknown:#?}, and there is no {gone:#?}"
    );
}

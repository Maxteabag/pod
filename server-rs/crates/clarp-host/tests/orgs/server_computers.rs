//! What the stand-in for an organization's server tells an administrator of somebody's computers.

use super::super::OrgServer;
use super::*;

pub(super) fn routes() -> Router<Arc<World>> {
    Router::new()
        .route("/v1/users/{id}/hosts", get(list))
        .route("/v1/users/{id}/hosts/{host}", delete(sign_out))
}

/// Refuses everybody but an administrator, signed in as themselves.
fn administrates(world: &World, headers: &HeaderMap) -> Result<(), Refused> {
    let who = themselves(world, headers)?;
    let state = world.state();
    match state.people[&who.person].role.as_str() {
        "admin" | "owner" => Ok(()),
        _ => Err(refused(403, "forbidden")),
    }
}

async fn list(In(world): In<Arc<World>>, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    administrates(&world, &headers)?;
    let state = world.state();
    let all = state.computers.get(&id).into_iter().flatten();
    let hosts = all.map(|(host_id, name)| {
        json!({ "host_id": host_id, "name": name, "managed": false, "let_in_by": null })
    });
    done(200, json!({ "hosts": hosts.collect::<Vec<_>>() }))
}

async fn sign_out(
    In(world): In<Arc<World>>,
    Path((id, host)): Path<(String, String)>,
    headers: HeaderMap,
) -> Answer {
    administrates(&world, &headers)?;
    let mut state = world.state();
    let all = state.computers.entry(id).or_default();
    let before = all.len();
    all.retain(|(host_id, _)| *host_id != host);
    match all.len() < before {
        true => done(204, Value::Null),
        false => Err(refused(404, "host_not_found")),
    }
}

impl OrgServer {
    /// Somebody there is signed in with these computers, each by its id and its name.
    pub fn has_computers(&self, person: &str, computers: &[(&str, &str)]) {
        let all = computers.iter();
        let all = all.map(|(id, name)| ((*id).to_owned(), (*name).to_owned()));
        let all = all.collect();
        self.state().computers.insert(person.to_owned(), all);
    }

    /// Has it be a server from before an administrator could look at them.
    pub fn before_computers(&self) {
        self.state().before_computers = true;
    }
}

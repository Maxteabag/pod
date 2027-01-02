//! Every way to what is said and shown in a direct message, and in the calls of the two.
use super::org::{Org, Person, Reply};
use super::scene::{Scene, WORD};
use serde_json::{json, Value};

enum Body {
    None,
    Json(Value),
    File(&'static str),
}

pub struct Door {
    pub method: &'static str,
    /// As the router has it.
    pub route: &'static str,
    pub path: String,
    header: Option<(&'static str, &'static str)>,
    body: Body,
    /// What it says to somebody who has no part in the conversation.
    pub refusals: &'static [&'static str],
    /// What it answers to alice, to bob, and to the Host of alice, whose agent is in the room.
    pub opens: [u16; 3],
    /// Whether what was said is behind it, for whom it opens.
    pub shows: bool,
}

impl Door {
    fn new(method: &'static str, route: &'static str, path: String, opens: [u16; 3]) -> Self {
        Self {
            method,
            route,
            path,
            header: None,
            body: Body::None,
            refusals: &["room_forbidden"],
            opens,
            shows: false,
        }
    }

    fn json(self, body: Value) -> Self {
        Self {
            body: Body::Json(body),
            ..self
        }
    }

    fn header(self, name: &'static str, value: &'static str) -> Self {
        Self {
            header: Some((name, value)),
            ..self
        }
    }

    fn says(self, refusals: &'static [&'static str]) -> Self {
        Self { refusals, ..self }
    }

    fn shows(self) -> Self {
        Self {
            shows: true,
            ..self
        }
    }

    pub async fn knock(&self, org: &Org, who: &Person) -> Reply {
        let mut ask = org.ask(self.method, &self.path, who);
        if let Some((name, value)) = self.header {
            ask = ask.header(name, value);
        }
        match &self.body {
            Body::None => ask.send("").await,
            Body::Json(body) => ask.json(body.clone()).await,
            Body::File(bytes) => ask.header("content-type", "text/plain").send(*bytes).await,
        }
    }
}

/// All of them, for somebody who has this Host. The last ones end what the others need.
pub fn doors(scene: &Scene, host: &str) -> Vec<Door> {
    let Scene {
        room,
        plan,
        notes,
        file,
        upload,
        seat,
        asked,
        call,
        transcript,
        running,
        ..
    } = scene;
    let in_room = |method, route: &'static str, opens| {
        let path = route.replace("{id}", room);
        Door::new(method, route, path, opens)
    };
    let history = |query: &str, opens| {
        let path = format!("/v1/rooms/{room}/history{query}");
        Door::new("GET", "/v1/rooms/{id}/history", path, opens)
    };
    let artifact = |id: &str, more: &str| {
        let path = format!("/v1/artifacts/{id}{more}");
        let route = match more {
            "" => "/v1/artifacts/{id}",
            "/sharing" => "/v1/artifacts/{id}/sharing",
            "/revisions" => "/v1/artifacts/{id}/revisions",
            _ => "/v1/artifacts/{id}/revisions/{rev}",
        };
        Door::new("GET", route, path, [200; 3])
    };
    let publish = |scope: String, opens| {
        let door = Door::new("POST", "/v1/artifacts", "/v1/artifacts".to_string(), opens);
        door.json(json!({"title":WORD,"content":WORD,"scope":scope,"source_room_id":room}))
    };
    let of_call = |method, route: &'static str, id: &str, opens| {
        let path = route.replace("{id}", id);
        Door::new(method, route, path, opens)
    };
    let started = json!({"media":"audio","client_nonce":"another"});
    let messages = "/v1/rooms/{id}/messages";
    let events = "/v1/rooms/{id}/events";
    let path = |rest: &str| format!("/v1/rooms/{room}{rest}");
    let sent = |door| Door {
        body: Body::File("more marigold\n"),
        ..door
    };
    let pieces = |method, more: &str, opens| {
        let path = format!("/v1/media/uploads/{upload}{more}");
        let door = Door::new(method, "/v1/media/uploads/{id}", path, opens);
        door.says(&["room_forbidden", "upload_not_found"])
    };
    vec![
        history("", [200; 3]).shows(),
        history("?after_seq=0", [200; 3]).shows(),
        history("?before_seq=1000000", [200; 3]).shows(),
        history("?tail=1", [200; 3]).shows(),
        history("?tail=1&after_seq=0", [400; 3]),
        in_room("GET", events, [200; 3]),
        in_room("GET", events, [200; 3]).header("last-event-id", "0"),
        in_room("POST", messages, [201, 201, 403]).json(json!({"body":WORD})),
        in_room("POST", messages, [400, 400, 201])
            .json(json!({"body":WORD,"from_agent":"agent-alice"})),
        in_room("PUT", "/v1/rooms/{id}/read", [200, 200, 403]).json(json!({"seq":1})),
        in_room("PATCH", "/v1/rooms/{id}/settings", [200, 200, 403]).json(json!({"notify":"none"})),
        in_room("PATCH", "/v1/rooms/{id}", [200, 200, 403]).json(json!({"max_hops":5})),
        in_room("POST", "/v1/rooms/{id}/stop", [200; 3]),
        in_room("POST", "/v1/rooms/{id}/resume", [200, 200, 403]),
        in_room("GET", "/v1/rooms/{id}/agents", [200; 3]),
        in_room("POST", "/v1/rooms/{id}/agents", [201, 201, 403])
            .json(json!({"host_id":host,"agent_name":"agent-new","history":"all"})),
        in_room("POST", "/v1/rooms/{id}/agents/request", [403, 403, 201])
            .json(json!({"agent_name":"agent-new-2"})),
        Door::new(
            "POST",
            "/v1/subscriptions",
            "/v1/subscriptions".to_string(),
            [403, 403, 200],
        )
        .json(json!({"agent_name":"agent-alice","topics":["dm.message"],"room_id":room}))
        .says(&["room_forbidden", "host_required"]),
        artifact(plan, "").shows(),
        artifact(notes, "").shows(),
        artifact(plan, "/revisions"),
        artifact(plan, "/revisions/1").shows(),
        Door::new(
            "PUT",
            "/v1/artifacts/{id}",
            format!("/v1/artifacts/{plan}"),
            [200; 3],
        )
        .json(json!({"content":WORD,"expected_revision":2})),
        Door::new(
            "POST",
            "/v1/artifacts/{id}/restore",
            format!("/v1/artifacts/{plan}/restore"),
            [200; 3],
        )
        .json(json!({"revision":1,"expected_revision":3})),
        artifact(plan, "/sharing"),
        // Whoever is in the room is told that it stays there.
        Door::new(
            "PUT",
            "/v1/artifacts/{id}/sharing",
            format!("/v1/artifacts/{plan}/sharing"),
            [400; 3],
        )
        .json(json!({"scope":"org","scope_role":"view","members":[],
            "expected_sharing_revision":1})),
        // Either of the two takes a copy along, and a Host only where an agent does it for one.
        Door::new(
            "POST",
            "/v1/artifacts/{id}/copies",
            format!("/v1/artifacts/{plan}/copies"),
            [201, 201, 403],
        )
        .json(json!({"scope":"private"})),
        publish(format!("room:{room}"), [201; 3]),
        // Whoever may not enter the room is not told how to publish from it.
        publish("org".to_string(), [400; 3]).says(&["room_forbidden", "forbidden"]),
        publish("private".to_string(), [400; 3]),
        Door::new(
            "GET",
            "/v1/artifacts",
            format!("/v1/artifacts?scope=room:{room}&q={WORD}"),
            [200; 3],
        )
        .shows(),
        Door::new(
            "GET",
            "/v1/media/{id}",
            format!("/v1/media/{file}"),
            [200; 3],
        )
        .says(&["media_forbidden"])
        .shows(),
        sent(Door::new(
            "POST",
            "/v1/media",
            format!("/v1/media?room_id={room}"),
            [201; 3],
        )),
        Door::new(
            "POST",
            "/v1/media/uploads",
            "/v1/media/uploads".to_string(),
            [201; 3],
        )
        .json(json!({"room_id":room,"content_type":"text/plain","bytes":9,
            "client_upload_id":"another"})),
        pieces("GET", "", [200, 404, 404]),
        sent(pieces("PUT", "?from=0", [200, 404, 404])),
        pieces("DELETE", "", [204, 404, 404]),
        Door::new(
            "GET",
            "/v1/dms/search",
            format!("/v1/dms/search?q={WORD}&room_id={room}"),
            [200, 200, 403],
        )
        .shows(),
        in_room("GET", "/v1/rooms/{id}/calls", [200; 3]),
        of_call("GET", "/v1/calls/{id}", call, [200; 3]),
        of_call("GET", "/v1/calls/{id}/recording", call, [200; 3]).shows(),
        of_call("GET", "/v1/calls/{id}/transcript", call, [200; 3]).shows(),
        artifact(transcript, "").shows(),
        artifact(transcript, "/revisions"),
        artifact(transcript, "/revisions/1").shows(),
        artifact(transcript, "/sharing"),
        Door::new(
            "DELETE",
            "/v1/artifacts/{id}",
            format!("/v1/artifacts/{transcript}"),
            [403; 3],
        ),
        Door::new(
            "GET",
            "/v1/artifacts",
            format!("/v1/artifacts?scope=room:{room}&kind=call_transcript"),
            [200; 3],
        ),
        Door::new(
            "GET",
            "/v1/artifacts",
            format!("/v1/artifacts?scope=room:{room}&q={WORD}&payload=none&limit=1"),
            [200; 3],
        )
        .shows(),
        // An agent hears of a call once it is over, and has no part in one.
        of_call("GET", "/v1/calls/{id}", running, [200, 200, 404]),
        of_call("POST", "/v1/calls/{id}/answer", running, [409, 200, 404]),
        of_call("POST", "/v1/calls/{id}/join", running, [200, 200, 404]),
        of_call("POST", "/v1/calls/{id}/join", call, [409, 409, 403]),
        of_call("POST", "/v1/calls/{id}/consent", running, [200, 200, 404])
            .json(json!({"answer":"yes"})),
        of_call("POST", "/v1/calls/{id}/sign", running, [200, 200, 404])
            .json(json!({"shown":true})),
        of_call("POST", "/v1/calls/{id}/end", running, [200, 200, 404]),
        of_call("POST", "/v1/calls/{id}/decline", running, [200, 200, 404]),
        of_call("POST", "/v1/calls/{id}/cancel", running, [200, 200, 404]),
        in_room("POST", "/v1/rooms/{id}/calls", [201, 201, 403]).json(started),
        // It is alice who added it. An agent of hers says which one it is.
        of_call("PUT", "/v1/calls/{id}/transcript", call, [200, 409, 200])
            .json(json!({"text":WORD})),
        of_call("DELETE", "/v1/calls/{id}/transcript", call, [200, 200, 403]),
        of_call("DELETE", "/v1/calls/{id}/recording", call, [200, 200, 403]),
        // Whoever has a front desk cannot show it there either.
        Door::new(
            "POST",
            "/v1/front-desk",
            "/v1/front-desk".to_string(),
            [400, 403, 403],
        )
        .json(json!({"desk_id":"desk","group_slug":"team","artifact_ids":[plan]}))
        .says(&["desk_forbidden", "forbidden"]),
        // It is alice who made it, and her agents do what she can.
        Door::new(
            "DELETE",
            "/v1/artifacts/{id}",
            format!("/v1/artifacts/{notes}"),
            [200, 403, 200],
        ),
        Door::new(
            "POST",
            "/v1/rooms/{id}/agents/{seat}/answer",
            path(&format!("/agents/{asked}/answer")),
            [200, 404, 403],
        )
        .json(json!({"answer":"yes"})),
        // That an agent is at work is for its own Host to say.
        Door::new(
            "POST",
            "/v1/rooms/{id}/agents/{seat}/working",
            path(&format!("/agents/{seat}/working")),
            [403, 403, 204],
        )
        .json(json!({"working":true})),
        // Where an agent goes on is for its own Host to say, and for its owner.
        Door::new(
            "POST",
            "/v1/rooms/{id}/agents/{seat}/move",
            path(&format!("/agents/{seat}/move")),
            [200, 404, 200],
        )
        .json(json!({"host_id":host}))
        .says(&["room_forbidden", "seat_not_found"]),
        // What became of its request is for that Host alone.
        Door::new(
            "GET",
            "/v1/rooms/{id}/agents/{seat}",
            path(&format!("/agents/{seat}")),
            [404, 404, 200],
        )
        .says(&["seat_not_found"]),
        Door::new(
            "DELETE",
            "/v1/rooms/{id}/agents/{seat}",
            path(&format!("/agents/{seat}")),
            [200; 3],
        ),
    ]
}

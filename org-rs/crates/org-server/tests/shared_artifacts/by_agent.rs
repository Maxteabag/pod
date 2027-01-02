//! What an agent makes of artifacts in the app of its owner. To open one to somebody goes by what
//! they leave to their agents as `share`, and the rest by `decide`.
use super::*;

async fn leaves(scene: &Scene, share: &str, decide: &str) {
    let settings = json!({"agents_may":{"share":share,"decide":decide}});
    let ask = scene
        .org
        .ask("PATCH", "/v1/me/settings", scene.who("alice"));
    ask.json(settings).await.is(200);
}

/// The same request as from alice, made by an agent in her app because of this.
async fn does(scene: &Scene, method: &str, path: &str, turn: &str, body: &Value) -> Reply {
    let ask = scene.org.ask(method, path, scene.who("alice"));
    let ask = ask.header("pod-by-agent", "agent-alice");
    ask.header("pod-turn", turn).json(body.clone()).await
}

#[tokio::test]
async fn whom_an_agent_opens_an_artifact_to_is_asked_apart_from_what_else_it_does() {
    let scene = Scene::memory().await;
    let id = scene.publish("alice", json!({"content":"stripes"})).await;
    let sharing = format!("{ARTIFACTS}/{id}/sharing");
    let new = |scope: &str, members: &[(&str, &str)]| {
        let members = scene.members(members);
        json!({"title":TITLE,"content":"stripes","scope":scope,"members":members})
    };
    let steps = [
        ("decide", ARTIFACTS, new("private", &[])),
        ("share", ARTIFACTS, new("private", &[("erin", "view")])),
        ("share", ARTIFACTS, new("org", &[])),
        // Somebody more, somebody who may do more, another one instead, and everybody.
        ("share", &sharing, new("private", &[("erin", "view")])),
        ("share", &sharing, new("private", &[("erin", "edit")])),
        ("share", &sharing, new("private", &[("frank", "view")])),
        ("share", &sharing, new("org", &[("frank", "edit")])),
        // And back.
        ("decide", &sharing, new("org", &[("frank", "view")])),
        ("decide", &sharing, new("private", &[("frank", "view")])),
        ("decide", &sharing, new("private", &[])),
    ];
    for (step, (act, path, mut body)) in steps.into_iter().enumerate() {
        let method = match path == sharing {
            true => "PUT",
            false => "POST",
        };
        if path == sharing {
            let now = scene.read("alice", path).await.is(200);
            let seen = json!({"scope_role":"view",
                "expected_sharing_revision":now["sharing_revision"]});
            merge(&mut body, seen);
        }
        let refused = |reply: &Reply, word: &str| {
            reply.refused(403, "agents_may_not");
            let said = reply.json();
            let got = (&said["act"], &said["setting"]);
            assert_eq!(got, (&json!(act), &json!(word)), "step {step}");
        };
        let (never, always) = match act {
            "share" => (["never", "always"], ["always", "never"]),
            _ => (["always", "never"], ["never", "always"]),
        };
        leaves(&scene, never[0], never[1]).await;
        refused(&does(&scene, method, path, "owner", &body).await, "never");
        leaves(&scene, always[0], always[1]).await;
        refused(&does(&scene, method, path, "person", &body).await, "always");
        let done = does(&scene, method, path, "other", &body).await;
        assert!(done.status < 300, "step {step}: {}", done.json());
    }
    let sharing = scene.read("alice", &sharing).await.is(200);
    assert_eq!(sharing["sharing_revision"], 8);
    assert_eq!(sharing["mode"], "private");
}

/// A Host may name its agent in the request. An app has it in the headers only, and everybody who
/// reads the artifact sees who wrote it.
#[tokio::test]
async fn what_an_agent_writes_says_that_it_was_the_agent() {
    let scene = Scene::memory().await;
    let id = scene.publish("alice", json!({"content":"stripes"})).await;
    let path = format!("{ARTIFACTS}/{id}");
    let spots = json!({"expected_revision":1,"content":"spots"});
    does(&scene, "PUT", &path, "other", &spots).await.is(200);
    let back = json!({"revision":1,"expected_revision":2});
    let restore = format!("{path}/restore");
    does(&scene, "POST", &restore, "other", &back).await.is(200);
    let revisions = format!("{path}/revisions");
    let revisions = scene.read("alice", &revisions).await.is(200);
    let revisions = revisions["revisions"].as_array().unwrap().iter();
    let by: Vec<_> = revisions
        .map(|one| one["updated_by_agent"].clone())
        .collect();
    assert_eq!(
        by,
        [json!("agent-alice"), json!("agent-alice"), Value::Null]
    );
    let new = json!({"title":TITLE,"content":"stripes","scope":"org"});
    let made = does(&scene, "POST", ARTIFACTS, "other", &new).await.is(201);
    assert_eq!(made["updated_by_agent"], "agent-alice");
    let host = scene.org.host(scene.who("alice")).await;
    let ask = scene.org.ask("POST", ARTIFACTS, &host);
    let made = ask.header("pod-by-agent", "agent-alice").json(new).await;
    assert_eq!(made.is(201)["updated_by_agent"], "agent-alice");
}

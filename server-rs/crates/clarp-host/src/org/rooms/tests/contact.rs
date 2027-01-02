//! Whether it stays in what an agent says and writes how somebody is reached. Where the organization
//! leaves that to its members it is the owner's to say, and a key stays in none of it.

use super::*;

#[tokio::test]
async fn contact_details_stay_in_an_agents_words_where_its_owner_keeps_them() {
    let scene = Scene::new("rooms-contact").await;
    let words = format!("Ask bob@example.test or +1 202 555 0143. The key: {KEY}");
    let model = words.clone();
    scene.answers(move |_, before| match before % 2 {
        0 => wants("publish_org_artifact", "", "Who to ask", &model),
        _ => says(&model),
    });
    let asks = async |method: Method, more: &str, what: Value| {
        let path = format!("/orgs/org-alpha/artifacts{more}");
        let (status, said) = scene.host.agent_asks(HERS, method, &path, what).await;
        assert!((200..=201).contains(&status), "{said}");
        said["artifact"]["artifact_id"].as_str().unwrap().to_owned()
    };
    let content = |id: &str| scene.org.artifact(id).unwrap()["content"].clone();
    let in_every_way = async |round: usize| {
        scene.bob("@agent-alice who do I ask?");
        // In the answer of a turn, and in what it publishes there.
        let answer = scene.answered(2 * round + 1).await;
        let published = content(answer["artifacts"][0].as_str().unwrap());
        // From its own conversation: in a message, in what it makes and in what it changes.
        let sent = scene.org_room(HERS, &["send", "--text", &words]).await;
        assert_eq!(sent.exit, 0, "{sent:?}");
        let sent = scene.answered(2 * round + 2).await;
        let new = json!({ "title": "Who to ask", "content": words });
        let id = asks(Method::POST, "", new).await;
        let made = content(&id);
        let next = json!({ "content": format!("{words}\n"), "expected_revision": 1 });
        asks(Method::PUT, &format!("/{id}"), next).await;
        let changed = content(&id).as_str().unwrap().trim_end().to_owned();
        [
            answer["body"].clone(),
            published,
            sent["body"].clone(),
            made,
            json!(changed),
        ]
    };
    let all = |words: &str| [(); 5].map(|()| json!(format!("{words} The key: {TAKEN_OUT}")));
    let (kept, taken_out) = (
        all("Ask bob@example.test or +1 202 555 0143."),
        all("Ask [REDACTED:EMAIL] or [REDACTED:PHONE]."),
    );

    assert_eq!(in_every_way(0).await, taken_out, "nobody left it to her");
    let leaves_it = |policy: &mut serde_json::Map<String, Value>| {
        policy.insert("contact_details".to_owned(), json!("owner_decides"));
    };
    scene.host.goes_by(&scene.org, leaves_it).await;
    assert_eq!(in_every_way(1).await, kept);
    let settings = "/orgs/org-alpha/settings";
    let scrub = json!({ "scrub_contact_info": true });
    done(scene.host.asks(Method::PATCH, settings, scrub).await);
    assert_eq!(in_every_way(2).await, taken_out, "she does not want it");
    assert!(!scene.org.knows(KEY));
}

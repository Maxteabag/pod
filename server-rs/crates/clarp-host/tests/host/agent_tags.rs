//! Tags belong to agents, travel with them and are editable by the user's agents.
use super::*;

const PATH: &str = "/agent-tags";

#[test]
fn tags_are_manual_and_survive_renaming_archiving_restart_and_import() {
    let place = Place::new("agent-tags");
    let host = place.start_with_token("secret");
    let scout = host.new_agent("Scout");
    let get = |name: &str| host.get(&format!("/agents/{name}"));
    assert_eq!(host.get(PATH)["tags"], json!([]));
    let initial = get(&scout);
    let add =
        json!({"action":"add","session":scout,"tag":"  Blue sky  ","agent_id":initial["agent_id"]});
    assert_eq!(host.post(PATH, add.clone())["changed"], 1);
    assert_eq!(host.post(PATH, add)["changed"], 0);
    host.post("/agent-rename", json!({"session":scout,"name":"Guide"}));
    let other = host.new_agent("Scout");
    assert_ne!(get(&other)["tags"], json!(["Blue sky"]));
    let snapshot = host.get("/agents/snapshot");
    let row = snapshot["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["session"] == scout)
        .unwrap();
    assert_eq!(row["tags"], json!(["Blue sky"]));
    assert_eq!(get(&scout)["tags"], row["tags"]);

    let destination = Place::new("agent-tags-import");
    let there = destination.start_with_token("secret");
    there.post(
        "/agents/import",
        json!({
            "agent": row, "from":"http://test-host",
            "turns":[{"id":"t","role":"assistant","text":"Test message"}]
        }),
    );
    assert_eq!(
        there.get(PATH)["agents"][0]["agent_id"],
        initial["agent_id"]
    );
    assert_eq!(there.get(PATH)["agents"][0]["tags"], row["tags"]);

    host.post(
        "/agent-moved",
        json!({"session":scout,"moved_to":{"host":"Here","id":"other"}}),
    );
    assert_eq!(host.get(PATH)["agents"], json!([]));
    let late = json!({"action":"remove","session":scout,"tag":"Blue sky"});
    assert_eq!(host.ask("POST", PATH, Some(&late)).0, 409);
    host.post("/agent-moved", json!({"session":scout,"moved_to":null}));
    host.post("/agent-archive", json!({"session":scout,"archived":true}));
    drop(host);
    let host = place.start_with_token("secret");
    let archived = host.get("/agent-tags?tag=Blue%20sky");
    assert_eq!(archived["agents"].as_array().unwrap().len(), 1);
    assert_eq!(archived["agents"][0]["archived"], true);
    assert_eq!(
        host.post(
            PATH,
            json!({"action":"rename","tag":"Blue sky","to":"Reading"})
        )["changed"],
        1
    );
    host.post("/agent-archive", json!({"session":scout,"archived":false}));
    assert_eq!(
        host.get(&format!("/agents/{scout}"))["tags"],
        json!(["Reading"])
    );
}

#[test]
fn the_cli_tags_several_agents_in_one_turn_without_touching_private_chats() {
    let place = Place::new("agent-tags-cli");
    let at = agent_capabilities::scene(&place);
    let second = at.host.new_agent("Harbor");
    let (private, _) = at.private(&place);
    at.host.post(
        PATH,
        json!({"session":private,"action":"add","tag":"Only here"}),
    );
    let run = |args: &[&str]| {
        let mut line = vec!["pod-admin", "agent", "tags"];
        line.extend_from_slice(args);
        at.said(&place, &line)
    };
    assert_eq!(run(&["list"])["tags"], json!([]));
    assert_eq!(run(&["add", "Work", &at.open, &second])["changed"], 2);
    assert_eq!(
        run(&["agents", "Work"])["agents"].as_array().unwrap().len(),
        2
    );
    run(&["add", "Travel", &second]);
    run(&["remove", "Work", &second]);
    assert_eq!(run(&["agents", "Work"])["agents"][0]["session"], at.open);
    run(&["rename", "Travel", "Work"]);
    assert_eq!(run(&["list"])["tags"], json!(["Work"]));
    assert_eq!(run(&["delete", "Work"])["changed"], 2);
    assert_eq!(at.host.get(PATH)["tags"], json!(["Only here"]));
}

#[test]
fn a_bad_member_or_stale_profile_does_not_partly_apply_a_batch() {
    let place = Place::new("agent-tags-invalid");
    let host = place.start_with_token("secret");
    let first = host.new_agent("First");
    for (code, body) in [
        (
            404,
            json!({"action":"add","tag":"Work","sessions":[first,"missing"]}),
        ),
        (
            409,
            json!({"action":"add","tag":"Work","session":first,"agent_id":"old"}),
        ),
        (400, json!({"action":"add","tag":"   ","session":first})),
        (400, json!({"action":"add","tag":"Work","sessions":[]})),
        (
            400,
            json!({"action":"add","tag":"Work\ntravel","session":first}),
        ),
    ] {
        assert_eq!(host.ask("POST", PATH, Some(&body)).0, code, "{body}");
    }
    assert_eq!(host.get(PATH)["tags"], json!([]));
}

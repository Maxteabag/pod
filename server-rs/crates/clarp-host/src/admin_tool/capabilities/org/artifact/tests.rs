use super::super::tests::{asks, get, post};
use super::*;

#[test]
fn what_is_published_there_is_read_made_and_changed() {
    let all = "/orgs/org-alpha/artifacts";
    assert_eq!(get(&["org", "artifact", "list", "--org", "org-alpha"]), all);
    let sought = [
        "org",
        "artifact",
        "list",
        "--org",
        "org-alpha",
        "--query",
        "the plan",
        "--scope",
        "group:design",
    ];
    assert_eq!(
        get(&sought),
        format!("{all}?q=the+plan&scope=group%3Adesign")
    );
    let show = ["org", "artifact", "show", "art_1", "--org", "org-alpha"];
    assert_eq!(get(&show), format!("{all}/art_1"));
    let before = [&show[..], &["--revision", "2"]].concat();
    assert_eq!(get(&before), format!("{all}/art_1?revision=2"));
    let revisions = [
        "org",
        "artifact",
        "revisions",
        "art_1",
        "--org",
        "org-alpha",
    ];
    assert_eq!(get(&revisions), format!("{all}/art_1/revisions"));
    let older = [&revisions[..], &["--before", "7", "--limit", "20"]].concat();
    assert_eq!(
        get(&older),
        format!("{all}/art_1/revisions?before=7&limit=20")
    );
    let wrong = [&revisions[..], &["--before", "last"]].concat();
    assert!(asks(&wrong).unwrap_err().contains("--before"));

    let create = [
        "org",
        "artifact",
        "create",
        "--org",
        "org-alpha",
        "--title",
        "Plan",
    ];
    post(
        &[
            &create[..],
            &[
                "--content",
                "Text",
                "--summary",
                "Short",
                "--room",
                "room-shared",
            ],
        ]
        .concat(),
        all,
        json!({
            "title": "Plan", "summary": "Short", "content": "Text",
            "source_room_id": "room-shared",
        }),
    );
    post(
        &[
            &create[..],
            &[
                "--file",
                "page.html",
                "--scope",
                "group:design",
                "--role",
                "edit",
            ],
            &[
                "--with",
                "usr-bob:edit",
                "--with=usr-carol:view",
                "--version-label",
                "v1",
            ],
        ]
        .concat(),
        all,
        json!({
            "title": "Plan", "version_label": "v1", "content": "<p>The page</p>",
            "content_type": "text/html", "scope": "group:design", "scope_role": "edit",
            "members": [
                { "user_id": "usr-bob", "role": "edit" }, { "user_id": "usr-carol", "role": "view" },
            ],
        }),
    );
    assert!(asks(&create).unwrap_err().contains("--content, --file"));
    let twice = [&create[..], &["--content", "a", "--file", "plan.md"]].concat();
    assert!(asks(&twice).unwrap_err().contains("not allowed"));
    let gone = [&create[..], &["--file", "gone.md"]].concat();
    assert!(asks(&gone).unwrap_err().contains("gone.md"));

    let update = ["org", "artifact", "update", "art_1", "--org", "org-alpha"];
    assert_eq!(
        asks(&[&update[..], &["--revision", "3", "--file", "plan.md"]].concat()).unwrap(),
        Ask::with(
            Method::PUT,
            format!("{all}/art_1"),
            json!({ "content": "# The plan", "expected_revision": 3 }),
        )
    );
    let blind = [&update[..], &["--content", "Text"]].concat();
    assert!(asks(&blind).unwrap_err().contains("--revision"));
    let nothing = [&update[..], &["--revision", "3"]].concat();
    assert!(asks(&nothing).unwrap_err().contains("what to change"));

    let restore = ["org", "artifact", "restore", "art_1", "--org", "org-alpha"];
    post(
        &[&restore[..], &["--revision", "2"]].concat(),
        &format!("{all}/art_1/restore"),
        json!({ "revision": 2 }),
    );
    assert!(asks(&restore).unwrap_err().contains("--revision"));
}

#[test]
fn who_can_read_it_is_shown_and_changed() {
    let line = ["org", "artifact", "sharing", "art_1", "--org", "org-alpha"];
    let path = "/orgs/org-alpha/artifacts/art_1/sharing";
    assert_eq!(get(&line), path);
    let more = [
        "--scope",
        "private",
        "--role",
        "view",
        "--with",
        "usr-bob:edit",
        "--with",
        "usr-carol:view",
        "--without",
        "usr-dave",
    ];
    assert_eq!(
        asks(&[&line[..], &more].concat()).unwrap(),
        Ask::with(
            Method::PUT,
            path,
            json!({
                "scope": "private", "scope_role": "view",
                "with": [
                    { "user_id": "usr-bob", "role": "edit" },
                    { "user_id": "usr-carol", "role": "view" },
                ],
                "without": ["usr-dave"],
            }),
        )
    );
    for wrong in ["usr-bob", "usr-bob:owner", ":view"] {
        let why = asks(&[&line[..], &["--with", wrong]].concat()).unwrap_err();
        assert!(why.contains("USER:view"), "{wrong}: {why}");
    }
    let nobody = [&line[..], &["--without"]].concat();
    assert!(asks(&nobody).unwrap_err().contains("--without"));
}

/// What the Host has the tool do that was called with this line.
fn saves(line: &[&str], artifact: &Value) -> Result<Save, String> {
    let rest: Vec<String> = line.iter().map(ToString::to_string).collect();
    let answer = to_save(&rest, "/orgs/org-alpha/artifacts/art_1", artifact);
    // A tool that is older than this knows only of these.
    assert!(answer.exit == 1 && !answer.stderr.is_empty() && answer.stdout.is_empty());
    answer.save.map(|save| *save).ok_or(answer.stderr)
}

#[test]
fn files_are_saved_where_the_command_is_called() {
    let line = [
        "org",
        "artifact",
        "download",
        "art_1",
        "--org",
        "org-alpha",
        "--output",
        "x",
    ];
    assert_eq!(get(&line), "/orgs/org-alpha/artifacts/art_1");
    assert!(asks(&line[..6]).unwrap_err().contains("--output"));
    let both = [&line[..], &["--media", "med_1", "--all"]].concat();
    assert!(asks(&both).unwrap_err().contains("not allowed"));
    let piped = [&line[..7], &["-"]].concat();
    assert!(asks(&piped).unwrap_err().contains("a file or a folder"));

    let podcast = json!({
        "media_id": "med_1",
        "files": [{ "media_id": "med_1" }, { "media_id": "med_2" }],
        "note": "Written by others.",
    });
    let ids = |save: &Save| -> Vec<String> {
        save.files
            .iter()
            .map(|file| file.media_id.clone())
            .collect()
    };
    let own = saves(&["art_1", "--output", "talk.mp3"], &podcast).unwrap();
    assert_eq!(
        (own.output.as_str(), own.folder, own.force),
        ("talk.mp3", false, false)
    );
    assert_eq!(
        own.files[0].path,
        "/orgs/org-alpha/artifacts/art_1/media/med_1"
    );
    assert_eq!(ids(&own), ["med_1"]);
    // What an agent is told of the artifact it is told of the files.
    assert_eq!(own.note, "Written by others.");
    let one = ["art_1", "--output", "a.png", "--media", "med_2", "--force"];
    let one = saves(&one, &podcast).unwrap();
    assert_eq!((ids(&one), one.force), (vec!["med_2".to_owned()], true));
    let all = saves(&["art_1", "--output", "talk", "--all"], &podcast).unwrap();
    assert_eq!((ids(&all).len(), all.folder), (2, true));

    let refused = |line: &[&str], artifact: &Value, why: &str| {
        let said = saves(line, artifact).unwrap_err();
        assert!(said.contains(why), "{said}");
    };
    refused(
        &["art_1", "--output", "x", "--media", "med_9"],
        &podcast,
        "no file with this id",
    );
    let text = json!({ "content": "Words.", "files": [{ "media_id": "med_2" }] });
    refused(&["art_1", "--output", "x"], &text, "--all");
    refused(
        &["art_1", "--output", "x", "--all"],
        &json!({ "content": "Words." }),
        "no files",
    );
}

#[test]
fn an_artifact_of_ones_own_is_shared_and_kept_up_to_date() {
    let share = [
        "org",
        "artifact",
        "share",
        "artifact-1",
        "--org",
        "org-alpha",
    ];
    let path = "/artifacts/artifact-1/share-to-org";
    post(
        &share,
        path,
        json!({ "org_id": "org-alpha", "auto_push": true }),
    );
    let once = [
        &share[..],
        &[
            "--no-auto",
            "--scope",
            "private",
            "--room",
            "room-shared",
            "--with",
            "usr-bob:view",
        ],
    ];
    post(
        &once.concat(),
        path,
        json!({
            "scope": "private", "source_room_id": "room-shared",
            "members": [{ "user_id": "usr-bob", "role": "view" }], "org_id": "org-alpha",
            "auto_push": false,
        }),
    );
    assert!(asks(&["org", "artifact", "share", "artifact-1"]).is_err());

    let sync = |more: &[&'static str], body: Value| {
        let line = [&["org", "artifact", "sync", "artifact-1"], more].concat();
        post(&line, "/artifacts/artifact-1/org-sync", body);
    };
    sync(&[], json!({}));
    sync(&["--org", "org-alpha"], json!({ "org_id": "org-alpha" }));
    sync(&["--over"], json!({ "over": true }));
    sync(&["--theirs"], json!({ "theirs": true }));
    sync(&["--stop"], json!({ "stop": true }));
    sync(&["--auto", "off"], json!({ "auto_push": false }));
    let both = ["org", "artifact", "sync", "artifact-1", "--over", "--stop"];
    assert!(asks(&both).unwrap_err().contains("not allowed"));
    let ends = [
        "org",
        "artifact",
        "sync",
        "artifact-1",
        "--stop",
        "--auto",
        "on",
    ];
    assert!(asks(&ends).unwrap_err().contains("not allowed"));
    let unshare = ["org", "artifact", "unshare", "artifact-1"];
    post(
        &unshare,
        "/artifacts/artifact-1/org-sync",
        json!({ "stop": true }),
    );
    // One that is not here any more is the organization's to name.
    let there = [&unshare[..], &["--org", "org-alpha"]].concat();
    assert_eq!(
        asks(&there).unwrap(),
        Ask::delete("/orgs/org-alpha/artifacts/artifact-1")
    );
    // What is missing is missing here, so that is said of one of this computer's.
    let without = [&unshare[..], &["--without-missing"]].concat();
    for (line, body) in [
        (
            without.clone(),
            json!({ "stop": true, "without_missing": true }),
        ),
        (
            [&without[..], &["--org", "org-alpha"]].concat(),
            json!({ "stop": true, "without_missing": true, "org_id": "org-alpha" }),
        ),
    ] {
        post(&line, "/artifacts/artifact-1/org-sync", body);
    }
}

#[test]
fn an_artifact_is_thrown_away_as_it_stands_here() {
    let discard = |id, updated_at: i64| {
        post(
            &["org", "artifact", "discard", id],
            &format!("/artifacts/{id}/discard"),
            json!({ "expected_updated_at": updated_at }),
        );
    };
    discard("artifact-1", 1_700);
    // That nobody here has it is for the route to say.
    discard("artifact-2", 0);
}

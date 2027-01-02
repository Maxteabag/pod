//! What goes there: everything an artifact is, without what must not leave this computer.

use super::*;

#[tokio::test]
async fn a_shared_artifact_goes_out_scrubbed_and_follows_each_change() {
    let scene = Scene::new("artifacts-shared").await;
    let id = scene
        .writes(OWN, &format!("# First\n\nThe key: {KEY}"))
        .await;
    let shared = scene
        .artifact("", &["share", &id, "--org", "org-alpha"])
        .await;
    assert_eq!(shared.exit, 0, "{shared:?}");
    assert_eq!(
        taken_out(&shared.out["taken_out"]),
        (1, vec!["github_token"])
    );
    let sync = &shared.out["org_sync"];
    assert_eq!(
        (
            &sync["org_id"],
            &sync["auto_push"],
            &sync["state"],
            &sync["revision"]
        ),
        (&json!("org-alpha"), &json!(true), &json!("live"), &json!(1))
    );
    // Apps of before read the revision under this name.
    assert_eq!(sync["last_pushed_revision"], 1);
    let there = sync["org_artifact_id"].as_str().unwrap();
    let copy = scene.org.artifact(there).unwrap();
    assert_eq!(copy["content"], format!("# First\n\nThe key: {TAKEN_OUT}"));
    assert_eq!(
        (&copy["title"], &copy["scope"], &copy["artifact_kind"]),
        (&json!("The plan"), &json!("org"), &json!("document"))
    );
    assert_eq!(
        (&copy["owner_user_id"], &copy["source_agent"]),
        (&json!("usr-alice"), &Value::Null)
    );

    // Each change follows by itself, on top of what was sent before; the same words do not.
    scene.rewrites(&id, &format!("# Second {KEY}")).await;
    assert_eq!(
        scene.there(there, 2).await["content"],
        format!("# Second {TAKEN_OUT}")
    );
    scene.stands(&id, "live", 2).await;
    scene.rewrites(&id, &format!("# Second {KEY}")).await;
    settled().await;
    assert_eq!(scene.sent(), 1);
    // The owner's own text is as they wrote it. Neither the key nor what this computer calls the
    // artifact was told there.
    assert_eq!(scene.text_of(&id).await, format!("# Second {KEY}"));
    assert!(!scene.org.knows(KEY) && !scene.org.knows(&id));

    // By hand alone.
    let line = ["sync", &id, "--auto", "off"];
    assert_eq!(
        scene.artifact("", &line).await.out["org_sync"]["auto_push"],
        false
    );
    scene.rewrites(&id, "# Third").await;
    settled().await;
    assert_eq!(scene.sent(), 1);
    assert_eq!(scene.sync_of(&id).await["state"], "sending");
    let sent = scene.artifact("", &["sync", &id]).await;
    assert_eq!(
        (sent.exit, &sent.out["sent"]),
        (0, &json!(true)),
        "{sent:?}"
    );
    assert_eq!(scene.there(there, 3).await["content"], "# Third");
}

/// Whose change it is stands beside each: a person is known by the sign-in, an agent by name.
#[tokio::test]
async fn a_change_is_told_by_the_name_of_the_agent_that_made_it() {
    let scene = Scene::new("artifacts-by").await;
    let id = scene.writes(HERS, "One.").await;
    let there = scene.shares(&id).await;
    assert_eq!(
        scene.there(&there, 1).await["updated_by_agent"],
        Value::Null
    );
    let change = json!({ "payload_patch": { "content": "Two." }, "version_label": "v2" });
    scene.changes(HERS, &id, change).await;
    let copy = scene.there(&there, 2).await;
    assert_eq!(
        (
            &copy["updated_by"],
            &copy["updated_by_agent"],
            &copy["version_label"]
        ),
        (&json!("usr-alice"), &json!(HERS), &json!("v2"))
    );
    scene.rewrites(&id, "Three.").await;
    assert_eq!(
        scene.there(&there, 3).await["updated_by_agent"],
        Value::Null
    );

    // What the owner calls an agent of their own is told to nobody there. It stands in the
    // history here.
    let id = scene.writes(OWN, "One.").await;
    let there = scene.shares(&id).await;
    let change = json!({ "payload_patch": { "content": "Two." } });
    scene.changes(OWN, &id, change).await;
    scene.there(&there, 2).await;
    scene.stands(&id, "live", 2).await;
    let (path, back) = (format!("/artifacts/{id}/restore"), json!({ "revision": 1 }));
    done(scene.host.agent_asks(OWN, Method::POST, &path, back).await);
    scene.stands(&id, "live", 3).await;
    let back = ["restore", &there, "--org", "org-alpha", "--revision", "2"];
    let back = scene.artifact("", &back).await;
    assert_eq!(back.exit, 0, "{back:?}");
    scene.stands(&id, "live", 4).await;
    for copy in scene.org.revisions(&there) {
        assert_eq!(
            (
                &copy["updated_by"],
                &copy["updated_by_agent"],
                &copy["source_agent"]
            ),
            (&json!("usr-alice"), &Value::Null, &Value::Null)
        );
    }
    assert!(!scene.org.knows(OWN));
    let rows = scene.history(&id).await;
    let authors: Vec<&Value> = rows.iter().map(|row| &row["author"]).collect();
    let own = json!(format!("agent:{OWN}"));
    assert_eq!(authors[..3], [&json!("human"), &own, &own], "{rows:?}");
}

#[tokio::test]
async fn files_go_along_once_and_one_of_another_agents_stops_all_of_it() {
    let scene = Scene::new("artifacts-files").await;
    let (own, hers) = (png(b"own"), png(b"hers"));
    let picture = scene.stores(OWN, "own.png", "image/png", &own).await;
    let other = scene.stores(HERS, "hers.png", "image/png", &hers).await;
    let shows = |words: &str| format!("{words} ![a](clarp-media://asset/{picture})");
    let id = scene.writes(OWN, &shows("First.")).await;
    let there = scene.shares(&id).await;
    assert_eq!(scene.org.files(), [("image/png".to_string(), own.clone())]);
    let copy = scene.there(&there, 1).await;
    let content = copy["content"].as_str().unwrap();
    assert!(
        content.starts_with("First. ![a](/v1/media/med_"),
        "{content}"
    );
    // It is not uploaded once more for other words.
    scene.rewrites(&id, &shows("Second.")).await;
    let copy = scene.there(&there, 2).await;
    assert!(
        copy["content"]
            .as_str()
            .unwrap()
            .starts_with("Second. ![a](/v1/media/med_")
    );
    assert_eq!(scene.org.asked("POST", "/v1/media"), 1);

    // An artifact that is a file is that file there too.
    let file = json!({
        "url": format!("/media/{picture}"), "mime_type": "image/png", "file_name": "own.png",
    });
    let id = scene.publishes(OWN, "file", file).await;
    let there = scene.shares(&id).await;
    let copy = scene.there(&there, 1).await;
    assert_eq!(copy["content_type"], "image/png");
    assert!(copy["media_id"].as_str().unwrap().starts_with("med_"));

    // Half of it would be worse than nothing, and it is said which file it is.
    let both = format!("![a](/media/{picture}) ![b](/media/{other})");
    let id = scene.writes(OWN, &both).await;
    let made = scene.org.asked("POST", "/v1/artifacts");
    let refused = scene
        .artifact("", &["share", &id, "--org", "org-alpha"])
        .await;
    assert!(
        refused.exit == 1
            && refused.err.contains("file_of_another")
            && refused.err.contains(&other),
        "{refused:?}"
    );
    assert_eq!(scene.org.asked("POST", "/v1/artifacts"), made);
    assert_eq!(scene.sync_of(&id).await, Value::Null);
}

/// No name of a file of this computer's is left in what others get, at whatever depth it stood.
#[tokio::test]
async fn everything_a_podcast_shows_goes_along_by_the_names_it_has_there() {
    let scene = Scene::new("artifacts-podcast").await;
    let mut payload = json!({
        "mime_type": "audio/wav", "file_name": "talk.wav", "duration_ms": 3000,
        "transcript": format!("With {KEY}."),
    });
    let sound = |nth: u8| [b"RIFF\0\0\0\0WAVE".as_slice(), &[nth]].concat();
    let whole = scene.stores(HERS, "talk.wav", "audio/wav", &sound(0)).await;
    payload["url"] = json!(format!("/media/{whole}"));
    let cover = scene
        .stores(HERS, "cover.png", "image/png", &png(b"cover"))
        .await;
    payload["thumbnail_url"] = json!(format!("/media/{cover}"));
    let mut chapters = Vec::new();
    for nth in 1..=3_u8 {
        let part = scene
            .stores(HERS, "part.wav", "audio/wav", &sound(nth))
            .await;
        let picture = scene
            .stores(HERS, "part.png", "image/png", &png(&[nth]))
            .await;
        chapters.push(json!({
            "title": format!("Part {nth}"), "start_ms": 0, "duration_ms": 1000,
            "url": format!("/media/{part}"), "thumbnail_url": format!("/media/{picture}"),
        }));
    }
    payload["chapters"] = json!([{ "title": "Act I", "children": chapters }]);
    let id = scene.publishes(HERS, "audio", payload).await;
    let there = scene.shares(&id).await;
    let copy = scene.there(&there, 1).await;
    assert_eq!(scene.org.files().len(), 8);
    let got = copy.to_string();
    let received = scene.org.received();
    let sent = received
        .iter()
        .map(|one| one.body.as_str())
        .collect::<String>();
    for name in ["\"/media/", "clarp-media://", "asset_"] {
        assert!(!got.contains(name) && !sent.contains(name), "{name}: {got}");
    }
    assert!(!scene.org.knows(KEY));
    assert_eq!(copy["artifact_kind"], "audio");
    assert_eq!(copy["payload"]["chapters"].as_array().unwrap().len(), 3);
    assert_eq!(copy["payload"]["chapter_sections"][0]["title"], "Act I");
    for chapter in copy["payload"]["chapters"].as_array().unwrap() {
        for name in ["url", "thumbnail_url"] {
            assert!(
                chapter[name]
                    .as_str()
                    .unwrap()
                    .starts_with("/v1/media/med_"),
                "{chapter}"
            );
        }
    }
}

#[tokio::test]
async fn a_report_too_long_for_a_request_is_a_file_there_until_it_is_short_again() {
    let scene = Scene::new("artifacts-long").await;
    let report = |words: &str, version: &str| json!({ "content": format!("<p>{words}</p>"), "version": version, "read_only": true });
    let long = "word ".repeat(320_000);
    let id = scene.publishes(OWN, "html_form", report(&long, "1")).await;
    let there = scene.shares(&id).await;
    let copy = scene.there(&there, 1).await;
    assert_eq!(
        (&copy["content"], &copy["content_type"]),
        (&json!(""), &json!("text/html"))
    );
    let files = scene.org.files();
    assert_eq!((files.len(), files[0].0.as_str()), (1, "text/html"));
    assert!(String::from_utf8_lossy(&files[0].1).contains(&long));
    let change = json!({ "expected_version": "1", "payload": report("Short.", "2") });
    scene.changes("", &id, change).await;
    let copy = scene.there(&there, 2).await;
    assert!(copy["content"].as_str().unwrap().contains("<p>Short.</p>"));
    assert_eq!(copy["media_id"], Value::Null);
    // What is written there directly has no other way to go.
    let line = [
        "create",
        "--org",
        "org-alpha",
        "--title",
        "Long",
        "--content",
        &long,
    ];
    let refused = scene.artifact("", &line).await;
    assert!(
        refused.exit == 1 && refused.err.contains("content_too_long"),
        "{refused:?}"
    );
}

/// Contact details stay in what is shared, by the owner or by an agent, where the organization and
/// the owner both let them. A key never does.
#[tokio::test]
async fn contact_details_stay_only_where_both_let_them() {
    let scene = Scene::new("artifacts-contact").await;
    let words = format!(
        "Write to _alice@example.test_ or alice@example.test, or call +1 202 555 0143. The key: {KEY}"
    );
    let shares = async |by: &str| {
        let id = scene.writes(HERS, &words).await;
        let shared = scene
            .artifact(by, &["share", &id, "--org", "org-alpha"])
            .await;
        assert_eq!(shared.exit, 0, "{shared:?}");
        let there = shared.out["org_sync"]["org_artifact_id"]
            .as_str()
            .unwrap()
            .to_owned();
        // What its owner reads is what was written, whatever was taken out for others.
        assert_eq!(scene.text_of(&id).await, words);
        let content = scene.org.artifact(&there).unwrap()["content"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            !content.contains(KEY) && content.contains(TAKEN_OUT),
            "{content}"
        );
        (
            content.contains("alice@example.test"),
            content.contains("+1 202 555 0143"),
        )
    };
    assert_eq!(
        shares("").await,
        (false, false),
        "the organization has not left it to her"
    );
    scene
        .host
        .goes_by(&scene.org, |policy| {
            policy.insert("contact_details".to_owned(), json!("owner_decides"));
        })
        .await;
    for by in ["", HERS] {
        assert_eq!(shares(by).await, (true, true), "{by}");
    }
    let scrub = json!({ "scrub_contact_info": true });
    done(
        scene
            .host
            .asks(Method::PATCH, "/orgs/org-alpha/settings", scrub)
            .await,
    );
    for by in ["", HERS] {
        assert_eq!(
            shares(by).await,
            (false, false),
            "she does not want it: {by}"
        );
    }
}

#[tokio::test]
async fn what_did_not_get_through_is_sent_when_the_server_is_back() {
    let scene = Scene::new("artifacts-away").await;
    let id = scene.writes(OWN, "First.").await;
    let there = scene.shares(&id).await;
    scene.org.away(true);
    scene.rewrites(&id, "Second.").await;
    until("the failure", async || {
        scene.sync_of(&id).await["failed"] == "unavailable"
    })
    .await;
    let sync = scene.sync_of(&id).await;
    assert_eq!(
        (&sync["state"], &sync["pending"]["base_revision"]),
        (&json!("sending"), &json!(1))
    );
    scene.org.away(false);
    assert_eq!(scene.there(&there, 2).await["content"], "Second.");
    scene.stands(&id, "live", 2).await;
    assert!(scene.sync_of(&id).await["failed"].is_null());
}

#[tokio::test]
async fn an_artifact_goes_to_one_organization_and_never_from_one_into_another() {
    let scene = Scene::new("artifacts-across").await;
    let beta = OrgServer::start("org-beta");
    beta.person("alice", "member");
    scene.host.joins(&beta, "usr-alice").await;
    let hers = scene.writes(HERS, "canary-alpha").await;
    let own = scene.writes(OWN, "canary-own").await;
    let refused = async |by: &str, id: &str, org_id: &str, code: &str| {
        let said = scene.artifact(by, &["share", id, "--org", org_id]).await;
        assert!(
            said.exit == 1 && said.err.contains(code),
            "{by} {org_id}: {said:?}"
        );
    };
    // What an organization's agent made stays with that one, whoever asks.
    for by in ["", HERS, OWN] {
        refused(by, &hers, "org-beta", "other_organization").await;
    }
    // It does not take the owner's own there either.
    refused(HERS, &own, "org-alpha", "other_organization").await;
    refused("", &own, "org-gamma", "org_not_joined").await;
    let shared = scene
        .artifact(OWN, &["share", &own, "--org", "org-alpha"])
        .await;
    assert_eq!(shared.exit, 0, "{shared:?}");
    refused(OWN, &own, "org-beta", "already_shared").await;
    // What asks the owner something is not for others to read.
    let asked = json!({ "session": OWN, "question": "Shall it go on?" });
    let asked = done(scene.host.asks(Method::POST, "/decisions", asked).await);
    let asked = asked["artifact"]["artifact_id"]
        .as_str()
        .unwrap()
        .to_string();
    refused("", &asked, "org-alpha", "not_shareable").await;
    assert!(!beta.knows("canary"));

    // An agent that comes to work for another organization takes nothing back to the first.
    let there = scene.shares(&hers).await;
    let moved = ["org", "bind", "--session", HERS, "--org", "org-beta"];
    assert_eq!(scene.host.admin("", &moved).await.exit, 0);
    scene.rewrites(&hers, "canary-beta").await;
    until("the refusal", async || {
        scene.sync_of(&hers).await["failed"] == "other_organization"
    })
    .await;
    assert!(!scene.org.knows("canary-beta"));
    assert_eq!(
        scene.org.artifact(&there).unwrap()["content"],
        "canary-alpha"
    );
}

#[tokio::test]
async fn an_organizations_agent_shares_nothing_that_an_agent_of_the_owners_own_made() {
    let scene = Scene::new("artifacts-not-theirs").await;
    let own = scene.writes(OWN, "canary-own").await;
    let hers = scene.writes(HERS, "Of the organization's.").await;
    let refused = scene
        .artifact(HERS, &["share", &own, "--org", "org-alpha"])
        .await;
    assert_ne!(refused.exit, 0, "{refused:?}");
    // The guard at the door refused that. Past the door it is refused too.
    let app = &scene.host.app;
    let may = |by: &str, id: &str| {
        let reader = Reader::agent(&scene.host.record(by));
        let asker = Asker::of(app, None, reader, &HeaderMap::new());
        let may = Shared::find(app, id).unwrap().may(app, &asker, "org-alpha");
        may.map_err(|why| (why.status, why.code))
    };
    let refused = Err((403, OTHER_ORG.to_string()));
    assert_eq!(
        (may(HERS, &own), may(OWN, &hers)),
        (refused.clone(), refused)
    );
    assert_eq!((may(HERS, &hers), may(OWN, &own)), (Ok(()), Ok(())));
    let owner = Shared::find(app, &own).unwrap();
    let in_person = Asker::of(app, None, Reader::Owner, &HeaderMap::new());
    assert!(owner.may(app, &in_person, "org-alpha").is_ok());
    assert!(!scene.org.knows("canary-own"));
}

/// An app of its owner's lends an agent nothing: through it, one shares what it may share itself.
/// Where the app does not say which one it is, nobody can tell on which side of the line it stands.
#[tokio::test]
async fn an_agent_shares_by_an_app_what_it_may_share_itself() {
    let scene = Scene::new("artifacts-lent").await;
    let own = scene.writes(OWN, "canary-own").await;
    let hers = scene.writes(HERS, "canary-hers").await;
    let shared = scene.writes(OWN, "One.").await;
    let there = scene.shares(&shared).await;
    let refused = async |by: &[&str], id: &str, what: &str, code: &str| {
        let before = scene.sync_of(id).await;
        let (status, why) = scene.by_an_app_of(by, id, what).await;
        let told = (status, &why["error"]);
        assert_eq!(told, (403, &json!(code)), "{by:?}: {why}");
        assert_eq!(scene.sync_of(id).await, before, "{by:?}: {id}");
    };
    // Which one it is nobody can say: the app does not, that one is gone, or it is one of two.
    for by in [
        &[][..],
        &["gone"],
        &[OWN, HERS],
        &[HERS, OWN],
        &[OWN, "gone"],
    ] {
        for (id, what) in [
            (&own, "share-to-org"),
            (&hers, "share-to-org"),
            (&shared, "org-sync"),
        ] {
            refused(by, id, what, "verified_turn_required").await;
        }
    }
    refused(&[HERS], &own, "share-to-org", OTHER_ORG).await;
    refused(&[OWN], &hers, "share-to-org", OTHER_ORG).await;
    refused(&[HERS], &shared, "org-sync", OTHER_ORG).await;
    assert!(!scene.org.knows("canary-"));
    assert_eq!(scene.org.revisions(&there).len(), 1);

    done(scene.by_an_app_of(&[OWN, OWN], &shared, "org-sync").await);
    for (by, id) in [(OWN, &own), (HERS, &hers)] {
        let shared = done(scene.by_an_app_of(&[by], id, "share-to-org").await);
        assert_eq!(shared["org_sync"]["state"], "live", "{by}: {shared}");
    }
    assert!(scene.cards(OWN).is_empty() && scene.cards(HERS).is_empty());
}

/// A server that does not keep what an artifact is gets it in words, as it always did, and is not
/// asked for what it has no word for.
#[tokio::test]
async fn a_server_that_is_behind_gets_what_it_knows_and_nothing_new_is_asked_of_it() {
    let scene = Scene::new("artifacts-behind").await;
    scene.org.before_refs();
    let id = scene.writes(OWN, "First.").await;
    let line = ["share", &id, "--org", "org-alpha", "--with", "usr-bob:edit"];
    let refused = scene.artifact("", &line).await;
    assert!(
        refused.exit == 1 && refused.err.contains("org_server_outdated"),
        "{refused:?}"
    );
    let there = scene.shares(&id).await;
    scene.rewrites(&id, "Second.").await;
    assert_eq!(scene.there(&there, 2).await["content"], "Second.");
    scene.stands(&id, "live", 2).await;
    let received = scene.org.received();
    let artifact = |one: &&crate::org::testing::Received| {
        one.path.starts_with("/v1/artifacts") && one.method != "GET"
    };
    for one in received.iter().filter(artifact) {
        for name in [
            "artifact_kind",
            "payload",
            "on_conflict",
            "updated_by_agent",
        ] {
            assert!(!one.body.contains(name), "{name}: {}", one.body);
        }
    }
    // It could not take it back for good, so it says so and leaves it as it is.
    let refused = scene.artifact("", &["unshare", &id]).await;
    assert!(
        refused.exit == 1 && refused.err.contains("org_server_outdated"),
        "{refused:?}"
    );
    assert_eq!(scene.sync_of(&id).await["state"], "live");
}

use super::*;

fn names(page: &Value) -> Vec<String> {
    let members = page["members"].as_array().unwrap();
    members.iter().map(|m| text(&m["display_name"])).collect()
}

#[tokio::test]
async fn the_members_are_listed_by_name_in_pages() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    for (n, name) in ["Dave", "alice", "bob", "Bob", "erin", "gone"]
        .iter()
        .enumerate()
    {
        let more = json!({"display_name":name});
        let who = org.join(&carol, &format!("member-{n}"), more).await;
        if *name == "gone" {
            org.offboard(&carol, &who).await;
        }
    }
    let guest = json!({"role":"external_guest"});
    org.join(&carol, "guest", guest).await;

    let all = org.get(MEMBERS, &carol).await;
    assert_eq!(all["next_after"], Value::Null);
    let listed = names(&all);
    let folded: Vec<_> = listed.iter().map(|name| name.to_lowercase()).collect();
    assert_eq!(folded, ["alice", "bob", "bob", "carol", "dave", "erin"]);
    assert!(!all.to_string().contains("example.test"), "{all}");

    for limit in [1, 2, 4] {
        let (mut path, mut paged, mut pages) = (format!("{MEMBERS}?limit={limit}"), vec![], 0);
        loop {
            let page = org.get(&path, &carol).await;
            paged.extend(names(&page));
            pages += 1;
            let Some(after) = page["next_after"].as_str() else {
                break;
            };
            assert_eq!(names(&page).len(), limit);
            path = format!("{MEMBERS}?limit={limit}&after={after}");
        }
        assert_eq!(paged, listed);
        assert_eq!(pages, 6usize.div_ceil(limit));
    }
    let found = org.get(&format!("{MEMBERS}?q=BO"), &carol).await;
    assert_eq!(names(&found).len(), 2);
    // A search is for a name as it is written, and not for an address.
    for q in ["%25", "_", "example", "guest", "gone", "bob%20erin"] {
        let found = org.get(&format!("{MEMBERS}?q={q}"), &carol).await;
        assert_eq!(names(&found), Vec::<String>::new(), "{q}");
    }
    let nowhere = format!("{MEMBERS}?after=nonsense");
    let reply = org.read(&nowhere, &carol).await;
    reply.refused(400, "invalid_paging");
}

#[tokio::test]
async fn a_page_holds_at_most_two_hundred() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let many = (0..250).map(|n| {
        format!(
            "INSERT INTO users(id,email,display_name,role,active,created_at)
             VALUES('usr_{n}','{n}@example.test','member {n:03}','member',1,1);"
        )
    });
    org.sql(&many.collect::<String>());
    for query in ["", "?limit=100000"] {
        let page = org.get(&format!("{MEMBERS}{query}"), &carol).await;
        assert_eq!(names(&page).len(), 200);
        assert!(page["next_after"].is_string());
    }
}

#[tokio::test]
async fn a_guest_knows_only_those_it_shares_a_room_with() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let team = json!({"groups":["team"]});
    let alice = org.join(&carol, "alice", json!({})).await;
    let bob = org.join(&carol, "bob", team).await;
    let erin = org.join(&carol, "erin", json!({})).await;
    let guest = json!({"role":"external_guest"});
    let dave = org.join(&carol, "dave", guest.clone()).await;
    let other = org.join(&carol, "other", guest).await;
    for who in [&alice, &bob, &erin] {
        let ask = org.ask("PUT", AVATAR, who);
        ask.send(pictures::png(20, 20)).await.is(200);
        org.read(&who.path(), &dave)
            .await
            .refused(404, "member_not_found");
    }
    let room = json!({"name":"room-shared","member_user_ids":[alice.id],
        "guest_user_ids":[dave.id],"group_slug":"team"});
    org.post("/v1/rooms", &carol, room).await.is(201);
    // Alice is in it, bob through his group.
    for who in [&alice, &bob, &carol] {
        let seen = org.get(&who.path(), &dave).await;
        assert_eq!(seen["user_id"], who.id);
        assert!(seen.get("email").is_none());
    }
    for who in [&alice, &bob] {
        assert_eq!(org.read(&who.avatar(), &dave).await.status, 200);
    }
    for path in [
        erin.path(),
        erin.avatar(),
        other.path(),
        format!("{MEMBERS}/usr_none"),
    ] {
        let reply = org.read(&path, &dave).await;
        reply.refused(404, "member_not_found");
    }
    assert_eq!(org.get(&dave.path(), &dave).await["display_name"], "dave");
    for path in [MEMBERS.to_string(), format!("{MEMBERS}?q=alice")] {
        let reply = org.read(&path, &dave).await;
        reply.refused(403, "guest_forbidden");
    }
}

/// What they wrote is still there, and so is who they were.
#[tokio::test]
async fn somebody_who_left_is_still_known() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let bob = org.join(&carol, "bob", json!({})).await;
    let ask = org.ask("PUT", AVATAR, &bob);
    ask.send(pictures::png(20, 20)).await.is(200);
    let host = org.host(&carol).await;
    org.offboard(&carol, &bob).await;
    for who in [&carol, &host] {
        let seen = org.get(&bob.path(), who).await;
        assert_eq!(seen["status"], "inactive");
        assert_eq!(seen["display_name"], "bob");
        assert_eq!(org.read(&bob.avatar(), who).await.status, 200);
        assert_eq!(names(&org.get(MEMBERS, who).await), ["carol"]);
    }
    let reply = org.read(&bob.path(), &bob).await;
    assert_eq!(reply.status, 401);
}

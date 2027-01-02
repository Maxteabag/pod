//! The sign that an agent is at work on an answer. It holds for seconds, and nothing of it is kept.
use super::*;

async fn says(two: &Two, who: &Person, seat: &Value, body: Value) -> Reply {
    let path = two.path(&format!("/agents/{}/working", text(&seat["seat_id"])));
    two.org.post(&path, who, body).await
}

#[tokio::test]
async fn both_see_that_an_agent_is_at_work() {
    let two = Two::new().await;
    let Two {
        org,
        carol,
        alice,
        bob,
        ..
    } = &two;
    let host = org.host(alice).await;
    let seat = two.seat(alice, &host, "agent-alice", "new").await;
    let waiting = org.again(carol, "alice", "alice tablet", "app").await;
    // Before anybody writes, bob does not know of the conversation.
    two.say(alice, "hello").await;
    let (mut hers, mut his) = (
        org.listen(EVENTS, alice, "").await.opened().await,
        org.listen(EVENTS, bob, "").await.opened().await,
    );
    // An agent hears nothing of it, and neither does an app that may not read along.
    let mut others = Vec::new();
    for who in [&host, &waiting] {
        others.push(org.listen(EVENTS, who, "").await.opened().await);
    }
    let kept = org.rows();
    let until = org_core::now_ms() + 30_000;
    for (working, until) in [(true, json!(until)), (false, Value::Null)] {
        let said = json!({"working":working,"until_ms":until});
        says(&two, &host, &seat, said).await.is(204);
        for events in [&mut hers, &mut his] {
            let place = events.place.clone();
            let mut told = events.next("agent_working").await;
            // There is no place in the log to come back to.
            assert_eq!(told.id, place);
            assert!(told.data["ts_ms"].take().is_i64());
            let expected = json!({"org_id":org.state.org_id,"room_id":two.room,"ts_ms":null,
                "seat_id":seat["seat_id"],"working":working,"until_ms":until});
            assert_eq!(told.data, expected);
        }
    }
    assert_eq!(org.rows(), kept);
    org.rename(carol, json!({"bio":"over"})).await;
    for events in &mut others {
        assert_eq!(events.event().await.unwrap().event, "member_updated");
    }
}

#[tokio::test]
async fn only_its_own_host_says_that_an_agent_is_at_work() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    let (host, other) = (org.host(alice).await, org.host(alice).await);
    let his = org.host(bob).await;
    let seat = two.seat(alice, &host, "agent-alice", "new").await;
    for (host, name) in [(&other, "agent-alice"), (&his, "agent-bob")] {
        let owner = if host.id == alice.id { alice } else { bob };
        two.seat(owner, host, name, "new").await;
    }
    let working = || json!({"working":true});
    for who in [alice, bob] {
        let refused = says(&two, who, &seat, working()).await;
        refused.refused(403, "host_required");
    }
    for host in [&other, &his] {
        let refused = says(&two, host, &seat, working()).await;
        refused.refused(404, "seat_not_found");
    }
    let asked = json!({"agent_name":"agent-two"});
    let asked = org.post(&two.path("/agents/request"), &host, asked).await;
    let refused = says(&two, &host, &asked.is(201), working()).await;
    refused.refused(404, "seat_not_found");

    says(&two, &host, &seat, working()).await.is(204);
    let path = two.path(&format!("/agents/{}", text(&seat["seat_id"])));
    org.ask("DELETE", &path, bob).send("").await.is(200);
    let refused = says(&two, &host, &seat, working()).await;
    refused.refused(403, "room_forbidden");
}

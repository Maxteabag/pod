//! A phone that an agent paired, whose user has not said yet that it is theirs.

use super::*;
use crate::edge::Principal;
use crate::org::artifacts::by_hand;
use crate::pairing::Scope;

/// What came to its owner by a link goes on to others from a phone of theirs, and not from one that
/// an agent paired and nobody knows yet. What an agent made goes from either.
#[tokio::test]
async fn what_came_by_a_link_is_handed_on_from_a_phone_once_it_is_known_to_be_theirs() {
    let scene = Scene::new("new-device").await;
    let app = &scene.host.app;
    let by = Some(format!("agent:{OWN}"));
    let code = app.fleet.issue_for("Phone".to_owned(), Scope::Full, 60, by);
    let code = code.await.unwrap().unwrap().code;
    let phone = app.fleet.exchange(code, String::new());
    let phone = phone.await.unwrap().unwrap().device_id;
    let from_the_phone = || {
        let principal = Principal::Device {
            device_id: phone.clone(),
            scope: Scope::Full,
        };
        Asker::of(app, Some(&principal), Reader::Owner, &HeaderMap::new())
    };
    let asked = json!({ "org_id": "org-alpha" });
    let asked = asked.as_object().unwrap();
    let shares = async |id: &str| {
        let shared = by_hand::share(app, &from_the_phone(), id, asked).await;
        shared.map_err(|why| (why.status, why.code))
    };

    let own = scene.writes(OWN, "An agent made this.").await;
    assert!(shares(&own).await.is_ok());
    let came = scene.receives("Somebody sent this.").await;
    let waits = Err((403, "device_unconfirmed".to_owned()));
    assert_eq!(shares(&came).await, waits);
    assert_eq!(shares(&came).await, waits);
    assert!(!scene.org.knows("Somebody sent this."));
    let cards = scene.cards(OWN);
    assert_eq!(cards.len(), 1, "{cards:?}");
    let answered = scene.answers("", &cards[0], "accepted").await;
    assert_eq!(answered, 200);
    assert!(shares(&came).await.is_ok());
    until("it to be there", async || {
        scene.org.knows("Somebody sent this.")
    })
    .await;
}

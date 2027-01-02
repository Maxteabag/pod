//! Child of the share_links::tests module. Uses its two real disposable Hosts.
use super::*;

#[tokio::test]
async fn a_received_item_keeps_its_other_shelf_after_return_and_primary_deletion() {
    let scene = Scene::new("membership-home").await;
    let bob = &scene.bob;
    let url = scene.link(Value::Null).await;
    let copy = gets(bob, &url).await;
    let id = copy["artifact_id"].as_str().unwrap();
    let edit = format!("/artifacts/{id}/libraries");
    let old_move = format!("/artifacts/{id}/library");
    let detail = format!("/artifacts/{id}?memberships=1");
    let read = async || done(bob.asks(Method::GET, &detail, Value::Null).await)["artifact"].clone();
    assert_eq!(read().await["library_ids"], json!(["received"]));
    for library in ["lib-book", "lib-extra"] {
        let body = json!({"library_id":library,"name":library});
        done(bob.asks(Method::POST, "/artifact-libraries", body).await);
    }
    done(
        bob.asks(
            Method::POST,
            &edit,
            json!({"action":"add","library_id":"lib-extra"}),
        )
        .await,
    );
    for home in [Some("received"), Some(""), None] {
        done(
            bob.asks(Method::POST, &old_move, json!({"library_id":"lib-book"}))
                .await,
        );
        let away = read().await;
        assert_eq!(away["library_ids"], json!(["lib-book", "lib-extra"]));
        assert!(received(bob).await.is_empty());
        if let Some(destination) = home {
            let body = json!({"action":"move","library_id":destination,"if_revision":away["library_revision"]});
            done(bob.asks(Method::POST, &edit, body).await);
        } else {
            done(
                bob.asks(Method::DELETE, "/artifact-libraries/lib-book", Value::Null)
                    .await,
            );
        }
        let back = read().await;
        assert_eq!(back["library_ids"], json!(["received", "lib-extra"]));
        assert_eq!(back["library_id"], "received");
        assert_eq!(back["from_outside"], copy["from_outside"]);
        assert_eq!(received(bob).await, [id]);
        let extra = done(
            bob.asks(
                Method::GET,
                "/artifacts?memberships=1&library_id=lib-extra",
                Value::Null,
            )
            .await,
        );
        assert_eq!(extra["artifacts"].as_array().unwrap().len(), 1);
        assert_eq!(extra["artifacts"][0]["artifact_id"], id);
        let catalog = done(
            bob.asks(
                Method::GET,
                "/artifact-libraries?memberships=1",
                Value::Null,
            )
            .await,
        );
        let rows = catalog["libraries"].as_array().unwrap();
        for library in ["received", "lib-extra"] {
            let row = rows
                .iter()
                .find(|row| row["library_id"] == library)
                .unwrap();
            assert_eq!(row["artifact_count"], 1);
        }
        let hidden = format!(
            "agent:{}",
            bob.app
                .fleet
                .directory()
                .received()
                .unwrap()
                .record
                .agent_id
        );
        assert!(rows.iter().all(|row| row["library_id"] != hidden));
    }
    let ours = format!("/artifacts/{}/libraries", scene.artifact);
    let (status, reply) = scene
        .alice
        .asks(
            Method::POST,
            &ours,
            json!({"action":"add","library_id":"received"}),
        )
        .await;
    assert_eq!(status, 409, "{reply}");
}

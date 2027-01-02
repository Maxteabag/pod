//! What the phones of those who run the organization are told: that a disk is full.
use super::*;
use org_server::attention::tell;

const HOUR: i64 = 3_600_000;

impl Scene {
    /// What the phones are told once the server has looked at what there is.
    async fn looks(&self, after_ms: i64) -> Vec<(String, Notification)> {
        tell(&self.org.state, now_ms() + after_ms).unwrap();
        self.told_by(after_ms).await
    }

    /// What carol's phone shows of this.
    fn shows(&self, id: &str, aps: Value, key: &str, args: Value) -> (String, Notification) {
        let payload = json!({
            "aps": aps,
            "body_loc_key": format!("notify.body.{key}"),
            "body_loc_args": args,
            "kind": "org-attention",
            "org_id": self.org.state.org_id,
            "origin": "https://org-alpha.example.test",
            "device_id": self.carol.device,
            "id": id,
        });
        let name = format!("org-attention:{id}");
        ("pg1.carol".to_string(), Notification::alert(name, payload))
    }
}

#[tokio::test]
async fn whoever_runs_the_organization_hears_once_that_a_disk_is_full() {
    let mut scene = Scene::with_calls().await;
    let mut state = scene.org.state.clone();
    // A place like this has no room for anything.
    state.call_audio = Some("/proc".into());
    scene.org = Org::over(state);
    let host = scene.org.host(&scene.carol).await;
    let heard = scene.org.listen(EVENTS, &scene.carol, "").await;
    let mut heard = heard.opened().await;
    let aps = json!({
        "alert": {"body": "The disk of org-alpha is full. It takes no more recordings."},
        "sound": "default",
        "mutable-content": 1,
    });
    let full = scene.shows("disk:recordings", aps, "disk_full", json!(["org-alpha"]));
    assert_eq!(scene.looks(0).await, [full]);
    assert_eq!(heard.next("me_updated").await.data["change"], "attention");
    for hours in [1, 30] {
        assert_eq!(scene.looks(hours * HOUR).await, []);
    }
    // Their own Host reads what it is, as their app does.
    for (who, status) in [(&scene.carol, 200), (&host, 200), (&scene.alice, 403)] {
        let read = scene.org.ask("GET", "/v1/org/attention", who);
        read.send("").await.is(status);
    }
}

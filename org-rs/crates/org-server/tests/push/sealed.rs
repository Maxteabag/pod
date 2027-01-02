//! What is told to a phone that gave a key.
use super::key::Key;
use super::*;
use org_server::attention::tell;

const KEY: Key = Key([7; 32]);

impl Scene {
    /// bob has a phone that gave no key, and this one that did. Registers both, with these fields.
    async fn both_phones(&self, other: &Person, more: Value) {
        for (who, name, key) in [
            (&self.bob, "bob", Value::Null),
            (other, "other", json!(KEY.public())),
        ] {
            let mut body = registration(name);
            body["voip_grant"] = json!(format!("pg1.{name}-voip"));
            body["features"] = json!(["org_call/1"]);
            body["sealing_key"] = key.clone();
            merge(&mut body, more.clone());
            let answer = register(&self.org, who, body).await.is(200);
            assert_eq!(answer["sealed"], key != Value::Null);
        }
    }

    /// Both are told the same, but that of the other one nobody can read more on the way than these
    /// words, and what is in both but names nobody.
    async fn tells_both(&self, other: &Person, words: Option<(&str, &str)>) {
        let told = self.told().await;
        let [(_, plain), (_, sealed)] = &told[..] else {
            panic!("{told:?}");
        };
        let mut same = plain.clone();
        if let Some(device) = same.payload.get_mut("device_id") {
            *device = json!(other.device);
        }
        let mut opened = sealed.clone();
        opened.payload = KEY.opens(&sealed.payload);
        assert_eq!(opened, same);

        let mut readable = same.payload;
        let fields = readable.as_object_mut().unwrap();
        for name in ["caller_name", "media", "body_loc_key", "body_loc_args"] {
            fields.remove(name);
        }
        if let Some((key, english)) = words {
            readable["aps"]["alert"] = json!({ "body": english });
            readable["body_loc_key"] = json!(format!("notify.body.{key}"));
        }
        let mut outside = sealed.payload.clone();
        let inside = outside.as_object_mut().unwrap().remove("sealed").unwrap();
        assert_eq!(outside, readable);
        // How long it is says nothing about a name or a text.
        assert_eq!(text(&inside).len(), 747);
    }
}

#[tokio::test]
async fn a_phone_with_a_key_is_told_the_same_and_nobody_reads_it_on_the_way() {
    let mut scene = Scene::with_calls().await;
    let Scene {
        org, carol, bob, ..
    } = &scene;
    let other = org.second(carol, bob, "bob").await;
    let path = format!("/v1/users/{}", bob.id);
    let role = json!({"role":"org_admin"});
    org.ask("PATCH", &path, carol).json(role).await.is(200);
    org.ask("DELETE", PUSH, carol).send("").await.is(200);

    let message = Some(("message_sealed", "New message"));
    for previews in [false, true] {
        let more = json!({ "previews": previews });
        scene.both_phones(&other, more).await;
        scene.say(&scene.alice, "the marigold plan").await;
        scene.tells_both(&other, message).await;
    }
    let call = scene.call().await;
    scene.tells_both(&other, None).await;
    scene.act(&scene.alice, &call, "cancel").await;
    let missed = Some(("call_missed_sealed", "Missed call"));
    scene.tells_both(&other, missed).await;
    scene.both_phones(&other, json!({"voip_grant":null})).await;
    scene.call().await;
    let rings = Some(("call_ringing_sealed", "Incoming call"));
    scene.tells_both(&other, rings).await;

    let mut state = scene.org.state.clone();
    // A place like this has no room for anything.
    state.call_audio = Some("/proc".into());
    scene.org = Org::over(state);
    tell(&scene.org.state, now_ms()).unwrap();
    let needed = ("attention_sealed", "Your organization needs attention");
    scene.tells_both(&other, Some(needed)).await;
}

/// It may be an older one than the app that was there before.
#[tokio::test]
async fn an_app_that_gives_no_key_any_more_is_told_in_the_open() {
    let scene = Scene::new().await;
    let mut body = registration("bob");
    body["sealing_key"] = json!(KEY.public());
    for body in [body, registration("bob")] {
        let sealed = register(&scene.org, &scene.bob, body).await.is(200)["sealed"].clone();
        scene.say(&scene.alice, "hello").await;
        let told = scene.told().await;
        let shown = match &sealed {
            Value::Bool(true) => "New message",
            _ => "New message from alice",
        };
        assert_eq!(told[0].1.payload["aps"]["alert"]["body"], shown);
    }
}

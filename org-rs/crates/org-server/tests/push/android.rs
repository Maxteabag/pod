//! What an Android phone is told. Google passes it on, so there is no name and no word in it.
use super::*;
use org_core::push::Kind;
use org_server::attention::tell;

#[tokio::test]
async fn an_android_phone_is_told_of_which_kind_it_is_and_where_and_no_more() {
    let mut scene = Scene::with_calls().await;
    for (who, name) in [(&scene.bob, "bob"), (&scene.carol, "carol")] {
        let mut body = android(name);
        // It is for the app to show the words, or not to.
        merge(
            &mut body,
            json!({"previews":true,"origin":"https://org-alpha.example.test"}),
        );
        register(&scene.org, who, body).await.is(200);
    }
    let org_id = scene.org.state.org_id.clone();
    let news = |about: String, who: &Person, more: Value| {
        let mut payload = json!({"org_id":org_id,"device_id":who.device});
        merge(&mut payload, more);
        Notification {
            push_type: Kind::Data,
            ..Notification::alert(about, payload)
        }
    };
    let said = scene.say(&scene.alice, "the marigold plan").await;
    let message = news(
        format!("org-message:{}", scene.room),
        &scene.bob,
        json!({"kind":"org-message","room_id":scene.room,"seq":said["seq"]}),
    );
    assert_eq!(scene.told().await, [("pg1.bob".to_string(), message)]);

    // Its app has nothing that shows a call.
    let call = scene.call().await;
    assert_eq!(scene.told_by(0).await, []);
    scene.act(&scene.alice, &call, "cancel").await;
    assert_eq!(scene.told().await, []);

    let mut state = scene.org.state.clone();
    // A place like this has no room for anything.
    state.call_audio = Some("/proc".into());
    scene.org = Org::over(state);
    tell(&scene.org.state, now_ms()).unwrap();
    let full = news(
        "org-attention:disk:recordings".to_string(),
        &scene.carol,
        json!({"kind":"org-attention","id":"disk:recordings"}),
    );
    assert_eq!(scene.told().await, [("pg1.carol".to_string(), full)]);
}

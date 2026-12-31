use super::*;
use std::time::{Duration, Instant};

const NOT_YET: Outcome = Outcome::Later(Duration::ZERO);

fn waiting(org: &Org) -> Value {
    org.look("SELECT count(*) FROM push_queue")
}

#[tokio::test]
async fn a_message_is_told_by_itself_once_nobody_read_it() {
    let scene = Scene::new().await;
    let server = tokio::spawn(run(scene.org.state.clone()));
    let at = Instant::now();
    scene.say(&scene.alice, "hello").await;
    let given = || scene.phones.given.lock().unwrap().len();
    while given() == 0 && at.elapsed() < Duration::from_secs(20) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(at.elapsed() >= Duration::from_secs(2), "{:?}", at.elapsed());
    assert_eq!(given(), 1);
    // The next one wakes it up again.
    scene.say(&scene.bob, "hello yourself").await;
    while given() == 1 && at.elapsed() < Duration::from_secs(40) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(given(), 2);
    assert!(!server.is_finished());
    server.abort();
}

#[tokio::test]
async fn what_did_not_get_through_is_tried_again_until_it_is_read() {
    let scene = Scene::new().await;
    let answers = [NOT_YET, NOT_YET, Outcome::Later(Duration::from_secs(300))];
    scene.phones.answers.lock().unwrap().extend(answers);
    scene.say(&scene.alice, "hello").await;
    // Each time it waits for longer, and at least for as long as it is told to.
    for (too_early, late_enough) in [(1_500, 2_500), (500, 1_500), (1_500, 2_500), (290_000, 0)] {
        assert_eq!(scene.told_by(too_early).await, [], "{too_early}");
        if late_enough > 0 {
            assert_eq!(scene.told_by(late_enough).await.len(), 1, "{late_enough}");
        }
    }
    let read = scene.org.ask("PUT", &scene.path("/read"), &scene.bob);
    read.json(json!({"seq":99})).await.is(200);
    assert_eq!(scene.told_by(310_000).await, []);
    assert_eq!(waiting(&scene.org), 0);
}

#[tokio::test]
async fn it_is_given_up_after_about_an_hour() {
    let scene = Scene::new().await;
    scene.say(&scene.alice, "hello").await;
    let (mut wait, mut waited) = (LATER, 0);
    loop {
        scene.phones.answers.lock().unwrap().push_back(NOT_YET);
        assert_eq!(scene.told_by(wait).await.len(), 1, "after {waited}");
        let next = scene.org.look("SELECT max(due_ms) FROM push_queue");
        let Some(next) = next.as_i64() else { break };
        // A little later than that, for the next look.
        wait = next - now_ms() + 100;
        waited += wait;
    }
    assert!((1_800_000..7_200_000).contains(&waited), "{waited}");
    scene.say(&scene.alice, "hello again").await;
    assert_eq!(scene.told().await.len(), 1);
}

#[tokio::test]
async fn a_push_that_nobody_takes_is_not_repeated() {
    let scene = Scene::new().await;
    let refused = Outcome::Refused("BadCollapseId".to_string());
    scene.phones.answers.lock().unwrap().push_back(refused);
    scene.say(&scene.alice, "hello").await;
    assert_eq!(scene.told().await.len(), 1);
    assert_eq!(waiting(&scene.org), 0);
    // The phone is not to blame for it.
    scene.say(&scene.alice, "again").await;
    assert_eq!(scene.told().await.len(), 1);
}

#[tokio::test]
async fn a_phone_that_took_its_leave_back_is_forgotten() {
    let scene = Scene::new().await;
    let Scene { org, bob, .. } = &scene;
    let reached = || org.look("SELECT json_group_array(json_array(alert, voip)) FROM push_devices");
    let gone = || {
        scene
            .phones
            .answers
            .lock()
            .unwrap()
            .push_back(Outcome::Gone)
    };
    org.ask("DELETE", PUSH, &scene.carol).send("").await.is(200);
    org.ask("DELETE", PUSH, &scene.alice).send("").await.is(200);
    let mut body = registration("bob");
    body["voip_grant"] = json!("pg1.bob-voip");
    register(org, bob, body).await.is(200);
    gone();
    scene.say(&scene.alice, "hello").await;
    assert_eq!(scene.told().await.len(), 1);
    assert_eq!(reached(), json!([[null, "pg1.bob-voip"]]));
    // Nothing is left to be told by, and nothing waits for it.
    scene.say(&scene.alice, "hello?").await;
    assert_eq!(waiting(org), 0);

    register(org, bob, registration("old")).await.is(200);
    gone();
    scene.say(&scene.alice, "are you there?").await;
    let on_its_way = scene.taken(LATER);
    // Meanwhile the app has given a new one, which is not the one that is gone.
    register(org, bob, registration("new")).await.is(200);
    for push in on_its_way {
        push.send(&org.state).await.unwrap();
    }
    assert_eq!(reached(), json!([["pg1.new", null]]));
    gone();
    scene.say(&scene.alice, "hello again").await;
    scene.told().await;
    assert_eq!(reached(), json!([]));
}

#[tokio::test]
async fn what_comes_while_another_is_on_its_way_is_told_too() {
    let scene = Scene::new().await;
    for answer in [Outcome::Sent, NOT_YET] {
        scene.say(&scene.alice, "one").await;
        let on_its_way = scene.taken(LATER);
        assert_eq!(on_its_way.len(), 1);
        let next = scene.say(&scene.alice, "two").await;
        scene.phones.answers.lock().unwrap().push_back(answer);
        for push in on_its_way {
            push.send(&scene.org.state).await.unwrap();
        }
        scene.phones.given.lock().unwrap().clear();
        let told = scene.told().await;
        assert_eq!(told.len(), 1);
        assert_eq!(told[0].1.payload["seq"], next["seq"]);
        assert_eq!(waiting(&scene.org), 0);
    }
}

#[tokio::test]
async fn of_two_servers_one_tells_it_and_the_other_goes_on_where_it_stopped() {
    let disk = Disk::new();
    let phones: Arc<Phones> = Arc::default();
    let open = || {
        let opened = AppState::open(&disk.0, Some("org-alpha"), Some("test-bootstrap-token"));
        with_phones(opened.unwrap().0, &phones)
    };
    let scene = Scene::of(open(), phones.clone()).await;
    let other = open();
    scene.say(&scene.alice, "hello").await;
    let now = now_ms() + LATER;
    let taken = due(&scene.org.state, now).unwrap();
    assert_eq!(taken.len(), 1);
    assert_eq!(due(&other.state, now).unwrap().len(), 0);
    // The first one stops before it has sent anything.
    drop(taken);
    let taken = due(&other.state, now + 60_000).unwrap();
    assert_eq!(taken.len(), 1);
    for push in taken {
        push.send(&other.state).await.unwrap();
    }
    assert_eq!(phones.given.lock().unwrap().len(), 1);
    assert_eq!(waiting(&scene.org), 0);
}

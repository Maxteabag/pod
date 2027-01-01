//! What a call tells of the cards that wait for the user.
use super::*;

async fn a_worker(app: &App) -> crate::fleet::AgentRecord {
    let asked = CreateAgentRequest {
        name: "Worker".into(),
        backend: Some("scripted".into()),
        ..CreateAgentRequest::default()
    };
    app.fleet.create(asked).await.unwrap().unwrap()
}

/// A call that is resumed between two turns, when it may announce a waiting question.
async fn resumed<'a>(
    app: &'a App,
    call: &'a mut Call,
) -> (Session<'a>, mpsc::UnboundedReceiver<Came>) {
    call.key = Some("fixture".into());
    let (prior, _) = open(app, call).await;
    let at = app.clock.now_ms();
    with_memory(app, |memory| {
        memory.save(prior.opened(), &json!({"call_active_ms":at}), at)
    })
    .await
    .unwrap()
    .unwrap();
    drop(prior);
    call.token = "resumed".into();
    let (mut session, events) = open(app, call).await;
    assert!(session.machine.opening_answered());
    session.began -= Duration::from_secs(10);
    (session, events)
}

/// Everything the voice was told.
fn voiced(session: &Session<'_>) -> String {
    let told = session.said.0.iter().filter_map(|event| match event {
        Output::Voice(value) => Some(value.to_string()),
        _ => None,
    });
    told.collect()
}

/// A card in the Host's own words tells how somebody is reached. The voice runs at somebody's
/// service, and hears of it whom it is about by name.
#[tokio::test]
async fn a_call_tells_of_a_card_by_name() {
    use crate::janitors::reading::tests::{goes_by_name, of_somebody};
    let place = crate::unkept::at_the_port::place("oracle-card-by-name");
    let app = place.app().await;
    let worker = app.member(&a_worker(&app).await.session).unwrap();
    let asks = library::Want::Request(Box::new(of_somebody()), None);
    library::publish_request(&app, &worker, asks).await.unwrap();
    let mut call = call_for("delegate_to_agent", &worker.record.session);
    let (mut session, _events) = resumed(&app, &mut call).await;
    session.ticked().await;
    goes_by_name(&voiced(&session));
}

#[tokio::test]
async fn personal_call_leaves_janitor_questions_in_updates_but_announces_ordinary_ones() {
    let place = crate::unkept::at_the_port::place("oracle-quiet-janitor");
    let app = place.app().await;
    crate::janitors::install(&app, &[clarp_kernel::goals::keeper::ROLE.into()])
        .await
        .unwrap();
    let worker = a_worker(&app).await;
    let directory = app.fleet.directory();
    let janitor = directory.janitor("clarp-goal-keeper").unwrap();
    let request = json!({"question":"QUIET-QUESTION"});
    library::asked_of(&app, janitor, request.as_object().unwrap())
        .await
        .unwrap();
    assert_eq!(
        library::inbox(&app, Side::Owner, true, false)["items"][0]["question"],
        "QUIET-QUESTION"
    );

    let mut call = call_for("delegate_to_agent", &worker.session);
    let (mut session, _events) = resumed(&app, &mut call).await;
    session.ticked().await;
    assert!(
        !session
            .said
            .0
            .iter()
            .any(|event| matches!(event, Output::Voice(_)))
    );

    let ordinary = json!({"session":worker.session, "question":"ORDINARY-QUESTION"});
    library::request(&app, ordinary.as_object().unwrap())
        .await
        .unwrap();
    session.began -= Duration::from_secs(10);
    session.ticked().await;
    let voice = voiced(&session);
    assert!(
        voice.contains("ORDINARY-QUESTION") && !voice.contains("QUIET-QUESTION"),
        "{voice}"
    );
}

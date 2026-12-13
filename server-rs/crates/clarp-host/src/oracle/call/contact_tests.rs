//! Contact selection at the socket boundary, before reaching a voice.
#![allow(clippy::unwrap_used)]

use super::{App, Asked, CONTACT_KEY, Strategy, rules};
use crate::fleet::AgentRecord;
use crate::oracle::OracleControlPort;
use clarp_protocol::requests::CreateAgentRequest;
use serde_json::json;

async fn create(app: &App, name: &str, session: &str) -> AgentRecord {
    app.fleet
        .create(CreateAgentRequest {
            name: name.into(),
            session: Some(session.into()),
            backend: Some("scripted".into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn managed_default_rejects_a_reused_choice_and_preserves_explicit_overrides() {
    let place = crate::unkept::at_the_port::place("oracle-managed-contact");
    let app = place.app().await;
    let casey = create(&app, "Casey", "alpha").await;
    let other = create(&app, "Taylor", "beta").await;
    app.contact_choose(json!("  cAseY ")).await.unwrap();
    let (first, _) = Asked::read(&app, &[], true).await.unwrap();
    assert_eq!(first.strategy, Strategy::DirectContact);
    assert_eq!(first.direct_agent_id.as_ref(), Some(&casey.agent_id));

    assert!(app.fleet.remove("alpha".into()).await.unwrap());
    let robin = create(&app, "Robin", "alpha").await;
    assert_ne!(casey.agent_id, robin.agent_id);
    let echo = [("oracle_session".into(), " alpha ".into())];
    for query in [&[][..], &echo[..]] {
        assert!(matches!(
            Asked::read(&app, query, true).await,
            Err(why) if why == rules::NO_SUCH_CONTACT
        ));
    }
    let different = [("oracle_session".into(), "beta".into())];
    let (direct, _) = Asked::read(&app, &different, true).await.unwrap();
    assert_eq!(direct.direct_agent_id.as_ref(), Some(&other.agent_id));
    assert_eq!(app.contact_read().await.unwrap()["stale"], "alpha");
    let (internal, id) = Asked::read(&app, &[], true).await.unwrap();
    assert_eq!(internal.contact, rules::INTERNAL_PRIMARY_SESSION);
    assert!(internal.direct_agent_id.is_none() && id.is_none());

    // Only the operator accepts a persona on the socket.
    let alias = [("oracle_session".into(), "tAYLOR".into())];
    assert!(Asked::read(&app, &alias, true).await.is_err());
    let (operator, id) = Asked::read(&app, &alias, false).await.unwrap();
    assert_eq!(operator.contact, "beta");
    assert_eq!(id, Some(other.agent_id));
    assert!(operator.direct_agent_id.is_none());
}

#[tokio::test]
async fn legacy_contact_keeps_the_exact_session_until_that_session_is_reused() {
    let place = crate::unkept::at_the_port::place("oracle-legacy-contact");
    let app = place.app().await;
    let casey = create(&app, "Casey", "alpha").await;
    create(&app, "Alpha", "beta").await;
    app.fleet
        .set(vec![(CONTACT_KEY.into(), "alpha".into())])
        .await
        .unwrap();
    assert_eq!(
        app.contact_read().await.unwrap(),
        json!({"session":"alpha","persona":"Casey","stale":""})
    );
    let directory = app.fleet.directory();
    assert_eq!(directory.setting(CONTACT_KEY), Some("alpha"));
    assert_eq!(
        directory.setting(rules::CONTACT_AGENT_KEY),
        Some(casey.agent_id.as_str())
    );
    // Reading a saved session is exact. A new choice by an ambiguous
    // session-or-name still fails without changing the previous choice.
    assert!(app.contact_choose(json!("alpha")).await.is_err());
    let (operator, id) = Asked::read(&app, &[], false).await.unwrap();
    assert_eq!(operator.contact, "alpha");
    assert_eq!(id, Some(casey.agent_id));

    // The same legacy setting first encountered *after* a deletion
    // cannot be upgraded from either a matching persona or a new owner.
    app.fleet
        .set(vec![(rules::CONTACT_AGENT_KEY.into(), String::new())])
        .await
        .unwrap();
    assert!(app.fleet.remove("alpha".into()).await.unwrap());
    assert!(Asked::read(&app, &[], true).await.is_err());
    assert_eq!(app.contact_read().await.unwrap()["stale"], "alpha");
    create(&app, "Robin", "alpha").await;
    app.fleet
        .set(vec![(CONTACT_KEY.into(), "alpha".into())])
        .await
        .unwrap();
    assert!(Asked::read(&app, &[], true).await.is_err());
    assert_eq!(app.contact_read().await.unwrap()["stale"], "alpha");
    let directory = app.fleet.directory();
    assert_eq!(directory.setting(CONTACT_KEY), Some(""));
    assert_eq!(directory.setting(rules::CONTACT_AGENT_KEY), Some(""));
}

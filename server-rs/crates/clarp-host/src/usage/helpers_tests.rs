#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use super::super::{Told, Works, keep};
use super::*;
use crate::hub::Hub;
use crate::unkept::at_the_port::{Place, place};

/// The moment the test Host's clock stands at.
const NOW: i64 = 1_795_000_000_000;

/// A turn of a helper that the turn `t-1` of `lead` launched.
fn helped(at_ms: i64, turn: u64, tokens: u64) -> (String, Used) {
    let used = Used {
        agent_id: Some("helper".into()),
        turn_id: Some(turn.to_string()),
        parent_agent_id: Some("lead".into()),
        parent_turn_id: Some("t-1".into()),
        ..Used::said("claude", at_ms, (Some(tokens), Some(1)), None, false).unwrap()
    };
    (format!("{at_ms:013}-helper-{turn}"), used)
}

async fn store(place: &Place, (name, used): (String, Used)) {
    let written = serde_json::to_vec(&used).unwrap();
    place.fleet.keep(KIND, name, Some(written)).await.unwrap();
}

/// Tells the one that keeps count of these turns, and waits until it has kept them.
async fn tell(place: &Place, app: &App, turns: Vec<(String, Used)>) {
    let (tx, told) = tokio::sync::mpsc::unbounded_channel();
    for (name, used) in turns {
        tx.send(Told::Used(name, used)).unwrap();
    }
    drop(tx);
    let works = Works {
        clock: place.clock.clone(),
        hub: Arc::new(Hub::new(0)),
        limits: Arc::default(),
        helpers: app.helper_use.clone(),
        server_id: "host".into(),
    };
    keep(place.fleet.clone(), told, works).await;
}

async fn turns_and_tokens(app: &App) -> Option<(u64, u64)> {
    let costs = helper_turn_costs(app, "lead").await;
    let cost = costs.get("t-1")?;
    Some((cost.helper_turns, cost.helper_tokens_in))
}

#[tokio::test]
async fn the_kept_turns_are_read_once_and_the_sums_follow_what_is_kept_after() {
    let place = place("helper-use");
    let app = place.app().await;
    store(&place, helped(NOW - 3_000, 1, 100)).await;
    store(&place, helped(NOW - 2_000, 2, 20)).await;
    assert_eq!(turns_and_tokens(&app).await, Some((2, 120)));

    // From here on nobody can read every kept turn: a chat is read without doing so.
    place.refuse_lists(KIND);
    assert!(place.fleet.kept_listed(KIND).await.is_err());
    assert_eq!(turns_and_tokens(&app).await, Some((2, 120)));
    assert!(helper_turn_costs(&app, "helper").await.is_empty());

    let third = helped(NOW - 1_000, 3, 3);
    tell(&place, &app, vec![third.clone()]).await;
    assert_eq!(turns_and_tokens(&app).await, Some((3, 123)));

    // A Host that starts again tells an agent's last turn once more: it is one turn.
    tell(&place, &app, vec![third]).await;
    assert_eq!(turns_and_tokens(&app).await, Some((3, 123)));
}

#[tokio::test]
async fn turns_that_are_let_go_leave_the_sums() {
    let place = place("helper-use-old");
    let app = place.app().await;
    let old = NOW - clarp_kernel::usage::KEPT_FOR_MS - 1;
    store(&place, helped(old, 1, 100)).await;
    store(&place, helped(NOW - 2_000, 2, 20)).await;
    assert_eq!(turns_and_tokens(&app).await, Some((2, 120)));
    tell(&place, &app, vec![helped(NOW - 1_000, 3, 3)]).await;
    assert_eq!(turns_and_tokens(&app).await, Some((2, 23)));
}

#[tokio::test]
async fn a_turn_that_could_not_be_kept_is_not_counted() {
    let place = place("helper-use-refused");
    let app = place.app().await;
    store(&place, helped(NOW - 2_000, 1, 20)).await;
    assert_eq!(turns_and_tokens(&app).await, Some((1, 20)));
    place.refuse_writes(Some(KIND));
    tell(&place, &app, vec![helped(NOW - 1_000, 2, 3)]).await;
    place.refuse_writes(None);
    assert_eq!(turns_and_tokens(&app).await, Some((1, 20)));
}

#[test]
fn sums_read_while_a_turn_is_written_are_not_kept() {
    let held = |sums: &HelperUse| sums.held().ledger.is_some();
    let (_, used) = helped(NOW, 1, 1);

    // Read before the write began, kept while it goes on, and after it is done.
    let sums = HelperUse::default();
    let moves = sums.held().moves;
    sums.writing();
    sums.keep(HelperLedger::default(), moves);
    assert!(!held(&sums));
    sums.wrote(Wrote::Turn(&used));
    sums.keep(HelperLedger::default(), moves);
    assert!(!held(&sums));

    // Read while it goes on: the store may have had the turn already, or not.
    sums.writing();
    let moves = sums.held().moves;
    sums.keep(HelperLedger::default(), moves);
    assert!(!held(&sums));
    sums.wrote(Wrote::Nothing);

    let moves = sums.held().moves;
    sums.keep(HelperLedger::default(), moves);
    assert!(held(&sums));
}

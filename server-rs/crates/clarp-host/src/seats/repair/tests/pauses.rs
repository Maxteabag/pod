//! What becomes of an account whose repair ended without a clear result: it alone is paused, its
//! owner is told once, and signing in to it again ends the pause.

use clarp_kernel::seats::Seats;

use super::super::ledger::*;
use super::durable::{controller, seats_with_salt};
use super::*;

const MINUTE_MS: i64 = 60_000;

fn reserve(ledger: &mut RepairLedger, alias: &str, run: &str, now: i64) -> Option<RepairClaim> {
    ledger
        .reserve(
            &seats_with_salt(),
            &sample_profile(alias),
            "owner1",
            1,
            run,
            format!("nonce-{run}"),
            controller(),
            |_| false,
            now,
        )
        .unwrap()
}

fn finish(
    ledger: &mut RepairLedger,
    claim: &RepairClaim,
    code: RepairCode,
    cleanup_confirmed: bool,
    now: i64,
) {
    let seats = seats_with_salt();
    for phase in [RepairPhase::SpawnPending, RepairPhase::Running] {
        assert!(
            ledger
                .advance_phase(&seats, claim, &controller(), phase, now)
                .unwrap()
        );
    }
    assert!(
        ledger
            .finish(
                &seats,
                claim,
                &controller(),
                code,
                cleanup_confirmed,
                true,
                now
            )
            .unwrap()
    );
}

/// A ledger whose `saved-a` was paused by an attempt that could not say how it ended.
fn with_a_paused(now: i64) -> RepairLedger {
    let mut ledger = RepairLedger::default();
    let claim = reserve(&mut ledger, "saved-a", "run-a", now).unwrap();
    finish(
        &mut ledger,
        &claim,
        RepairCode::TransientFailure,
        false,
        now,
    );
    ledger
}

fn row<'a>(ledger: &'a RepairLedger, seats: &Seats, alias: &str) -> &'a ProfileRecord {
    let profile = sample_profile(alias);
    let key = RepairLedger::identity_key(seats, alias, &profile.email, &profile.org_uuid);
    &ledger.profiles[&key]
}

fn told(ledger: &mut RepairLedger, aliases: &[&str]) -> Vec<String> {
    let aliases: Vec<String> = aliases.iter().map(ToString::to_string).collect();
    ledger
        .take_untold_pauses(&seats_with_salt(), &aliases)
        .into_iter()
        .map(|pause| pause.alias)
        .collect()
}

fn reloaded(ledger: &RepairLedger) -> RepairLedger {
    serde_json::from_str(&serde_json::to_string(ledger).unwrap()).unwrap()
}

/// A check whose reading, begun at `read_at`, shows `saved-a` signed in and usable.
fn check_signed_in(ledger: &mut RepairLedger, read_at: i64, now: i64) -> bool {
    let payload = json!({
        "accounts": [usable_row("saved-a", "saved-a@example.invalid", ORG_A)]
    });
    ledger
        .verify_and_quarantine(&seats_with_salt(), &mut [], &payload, "Fable", read_at, now)
        .unwrap()
}

#[test]
fn an_uncertain_repair_pauses_its_account_and_leaves_the_others_repaired() {
    let seats = seats_with_salt();
    let mut ledger = with_a_paused(NOW);
    assert!(ledger.active.is_none(), "the slot is free for the others");
    assert_eq!(row(&ledger, &seats, "saved-a").paused_at, Some(NOW));
    assert_eq!(ledger.preview(), "Auth repair: paused: 1");

    let mut ledger = reloaded(&ledger);
    let of_b = reserve(&mut ledger, "saved-b", "run-b", NOW + MINUTE_MS).unwrap();
    finish(
        &mut ledger,
        &of_b,
        RepairCode::Repaired,
        true,
        NOW + MINUTE_MS,
    );
    let b = row(&ledger, &seats, "saved-b");
    assert_eq!(b.status, RepairStatus::RepairedUnverified);
    assert_eq!(b.paused_at, None);

    // The paused account waits for its owner, however long that takes.
    assert!(reserve(&mut ledger, "saved-a", "run-a2", NOW + 3 * DAY_MS).is_none());
    assert!(reserve(&mut ledger, "saved-c", "run-c", NOW + 3 * DAY_MS).is_some());
}

#[test]
fn a_pause_is_told_once_and_only_for_an_account_that_is_there() {
    let mut ledger = with_a_paused(NOW);
    // An account the reading does not list stays to be told of when it is back.
    assert!(told(&mut ledger, &["saved-b"]).is_empty());
    assert_eq!(told(&mut ledger, &["saved-b", "saved-a"]), ["saved-a"]);
    assert!(told(&mut ledger, &["saved-b", "saved-a"]).is_empty());
    assert!(told(&mut reloaded(&ledger), &["saved-a"]).is_empty());
}

#[test]
fn signing_in_again_ends_the_pause_and_a_later_one_is_told_anew() {
    let seats = seats_with_salt();
    let mut ledger = with_a_paused(NOW);
    assert_eq!(told(&mut ledger, &["saved-a"]), ["saved-a"]);

    // A reading from before the repair ended proves nothing.
    assert!(!check_signed_in(&mut ledger, NOW - 1, NOW + 1));
    assert!(row(&ledger, &seats, "saved-a").paused_at.is_some());

    let signed_in = NOW + MINUTE_MS;
    assert!(check_signed_in(&mut ledger, signed_in, signed_in));
    let a = row(&ledger, &seats, "saved-a");
    assert_eq!((a.paused_at, a.unverified), (None, false));
    assert_eq!(ledger.preview(), "");

    // It is repaired again without waiting out the failed attempt's backoff.
    let again = signed_in + MINUTE_MS;
    let claim = reserve(&mut ledger, "saved-a", "run-a2", again).unwrap();
    finish(
        &mut ledger,
        &claim,
        RepairCode::TransientFailure,
        false,
        again,
    );
    assert_eq!(told(&mut ledger, &["saved-a"]), ["saved-a"]);
}

#[test]
fn an_uncertain_attempt_that_needs_the_user_frees_the_slot_and_is_told_of_as_that() {
    let seats = seats_with_salt();
    let mut ledger = RepairLedger::default();
    let claim = reserve(&mut ledger, "saved-a", "run-a", NOW).unwrap();
    finish(&mut ledger, &claim, RepairCode::NeedsUser, false, NOW);
    assert_eq!(
        row(&ledger, &seats, "saved-a").status,
        RepairStatus::NeedsUser
    );
    assert!(told(&mut ledger, &["saved-a"]).is_empty());
    assert!(reserve(&mut ledger, "saved-a", "run-a2", NOW + 3 * DAY_MS).is_none());
    assert!(reserve(&mut ledger, "saved-b", "run-b", NOW + 3 * DAY_MS).is_some());
}

#[test]
fn a_repair_that_still_runs_keeps_the_slot() {
    let seats = seats_with_salt();
    let mut ledger = RepairLedger::default();
    let claim = reserve(&mut ledger, "saved-a", "run-a", NOW).unwrap();
    for phase in [RepairPhase::SpawnPending, RepairPhase::Running] {
        ledger
            .advance_phase(&seats, &claim, &controller(), phase, NOW)
            .unwrap();
    }
    assert!(!ledger.release_ended(&seats, |_| false, NOW + 1).unwrap());
    assert!(reserve(&mut ledger, "saved-b", "run-b", NOW + 1).is_none());
    assert!(ledger.release_ended(&seats, |_| true, NOW + 2).unwrap());
    assert!(reserve(&mut ledger, "saved-b", "run-b2", NOW + 3).is_some());
}

/// A ledger as a Host wrote it that kept the slot for an uncertain attempt for good.
fn from_before_pauses() -> RepairLedger {
    let mut ledger = RepairLedger::default();
    let claim = reserve(&mut ledger, "saved-a", "run-a", NOW).unwrap();
    let mut held = serde_json::to_value(ledger.active.clone()).unwrap();
    held["phase"] = json!("uncertain");
    finish(
        &mut ledger,
        &claim,
        RepairCode::TransientFailure,
        false,
        NOW,
    );
    let mut kept = serde_json::to_value(&ledger).unwrap();
    kept["active"] = held;
    let kept_row = kept["profiles"][&claim.key].as_object_mut().unwrap();
    assert!(kept_row.remove("paused_at").is_some());
    assert!(kept_row.remove("pause_told").is_some());
    serde_json::from_value(kept).unwrap()
}

#[test]
fn a_ledger_from_before_pauses_frees_every_other_account() {
    let seats = seats_with_salt();
    let mut ledger = from_before_pauses();
    assert_eq!(row(&ledger, &seats, "saved-a").paused_at, None);

    let later = NOW + DAY_MS;
    assert!(ledger.release_ended(&seats, |_| false, later).unwrap());
    assert_eq!(told(&mut ledger, &["saved-a"]), ["saved-a"]);
    assert!(reserve(&mut ledger, "saved-a", "run-a2", later).is_none());
    assert!(reserve(&mut ledger, "saved-b", "run-b", later).is_some());

    // Where the owner signed in to it since, the same check ends the pause before it is told.
    let mut ledger = from_before_pauses();
    assert!(ledger.release_ended(&seats, |_| false, later).unwrap());
    assert!(check_signed_in(&mut ledger, later, later));
    assert!(told(&mut ledger, &["saved-a"]).is_empty());
}

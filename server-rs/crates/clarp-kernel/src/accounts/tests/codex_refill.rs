//! A previously exhausted active account can be refilled without a switch.
use super::*;

const HOUR: i64 = 3_600_000;
const OLD: i64 = 120 * HOUR;
const REFILLED: i64 = HOUR / 6;
const NEW: i64 = REFILLED + 168 * HOUR;

fn reading(alias: &str, used: f64, end: i64) -> Value {
    json!({"accounts":[{"alias":alias,"is_active":true,"usage":{"worst_used":used,
        "windows":[{"label":"codex primary weekly","used":used,"reset":end/1000}]}}]})
}

fn add_window(body: &mut Value, window: Value) {
    let Value::Array(windows) = &mut body["accounts"][0]["usage"]["windows"] else {
        panic!("the fixture needs a list of windows")
    };
    windows.push(window);
}

fn exhausted(told: Option<i64>) -> Pool {
    let mut pool = Pool::for_codex();
    pool.carry_turn(starting("chat", "1"), 0, false, told, 1);
    pool.fired(Timer::Recovery, 2);
    pool.hotseat_answer(Some(&reading("active", 1.0, OLD)), 3);
    assert_eq!(pool.waiting(), ["chat"]);
    pool
}

fn answer(pool: &mut Pool, body: &Value, now: i64) -> Vec<Effect> {
    let ask = pool.recheck_available(false, now);
    assert!(matches!(ask.as_slice(), [Effect::Ask { .. }]));
    pool.hotseat_answer(Some(body), now + 1)
}

#[test]
fn a_manual_weekly_refill_wakes_the_chat_whether_codex_named_the_reset_or_not() {
    for told in [Some(OLD), None] {
        let mut pool = exhausted(told);
        let fresh = reading("active", 0.01, NEW);
        assert_eq!(
            answer(&mut pool, &fresh, REFILLED),
            [resume("chat")],
            "{told:?}"
        );
        assert!(pool.waiting().is_empty());
    }
}

#[test]
fn stale_readings_and_another_accounts_or_models_reset_cannot_release_a_turn() {
    let mut pool = exhausted(None);
    let old = reading("active", 0.0, OLD);
    let mut other = old.clone();
    add_window(
        &mut other,
        json!({"label":"codex_other primary weekly","used":0.0,"reset":NEW/1000}),
    );
    let mut cached = reading("active", 0.0, NEW);
    cached["accounts"][0]["cached"] = json!(true);
    let mut blocked = reading("active", 0.0, NEW);
    blocked["accounts"][0]["usage"]["blocked_models"] = json!(["m1"]);
    for body in [
        old,
        other,
        cached,
        blocked,
        reading("other", 0.0, NEW),
        reading("active", 0.0, OLD + 1000),
        reading("active", 0.0, OLD + REFILLED),
    ] {
        answer(&mut pool, &body, REFILLED);
        assert_eq!(pool.waiting(), ["chat"], "{body}");
    }
}

fn confirmed(alias: &str) -> crate::banked_reset::Ledger {
    let mut ledger = crate::banked_reset::Ledger::default();
    ledger.holds.insert(
        alias.to_owned(),
        crate::banked_reset::Hold {
            id: "receipt".into(),
            until: OLD,
            unknown: false,
            since: REFILLED,
            model: None,
        },
    );
    ledger
}

#[test]
fn a_confirmed_refill_waits_for_room_even_after_an_initial_full_reading() {
    for told in [Some(OLD), None] {
        let mut pool = exhausted(told);
        let proof = confirmed("active");
        let ask = pool.hotseat_refills(&proof, REFILLED);
        assert!(matches!(ask.as_slice(), [Effect::Ask { .. }]));
        pool.hotseat_answer(Some(&reading("active", 1.0, OLD)), REFILLED + 1);
        assert_eq!(pool.waiting(), ["chat"]);
        assert!(pool.hotseat_refills(&proof, REFILLED + 2).is_empty());
        let room = reading("active", 0.1, OLD);
        assert_eq!(answer(&mut pool, &room, REFILLED + 3), [resume("chat")]);

        // The provider refuses again. The first receipt cannot undo relapse backoff.
        assert!(!pool.register(starting("chat", "1"), REFILLED + 5).0);
        assert!(pool.request("chat", "1", true, false, REFILLED + 6).0);
        pool.fired(Timer::Recovery, REFILLED + 6);
        pool.stopped("chat", REFILLED + 7);
        assert!(pool.hotseat_refills(&proof, REFILLED + 8).is_empty());
        pool.fired(Timer::Recovery, REFILLED + 2 * RECHECK_MS);
        pool.hotseat_answer(Some(&room), REFILLED + 2 * RECHECK_MS + 1);
        assert_eq!(pool.waiting(), ["chat"]);
    }
}

#[test]
fn late_confirmation_does_not_replace_another_selected_account_or_trust_an_older_read() {
    let mut pool = exhausted(None);
    let ask = pool.hotseat_switched("second", REFILLED);
    let proof = confirmed("active");
    assert!(pool.hotseat_refills(&proof, REFILLED + 1).is_empty());
    assert_eq!(
        pool.hotseat_answer(Some(&reading("active", 0.1, OLD)), REFILLED + 2),
        ask
    );
    assert_eq!(pool.waiting(), ["chat"]);
    assert_eq!(
        pool.hotseat_answer(Some(&reading("second", 0.1, OLD)), REFILLED + 3),
        [resume("chat")]
    );
}

#[test]
fn restart_after_confirmation_rechecks_the_saved_receipt_for_a_waiting_turn() {
    let mut pool = Pool::for_codex();
    pool.carry_turn(starting("chat", "1"), 0, false, Some(OLD), REFILLED + 1);
    let ask = pool.fired(Timer::Recovery, REFILLED + 2);
    let body = reading("active", 0.0, OLD);
    let mut proof = confirmed("active");
    let Some(hold) = proof.holds.get_mut("active") else {
        panic!("missing active hold")
    };
    hold.unknown = true;
    assert!(pool.hotseat_refills(&proof, REFILLED + 3).is_empty());
    pool.hotseat_answer(Some(&body), REFILLED + 4);
    assert_eq!(pool.waiting(), ["chat"]);
    assert_eq!(
        pool.hotseat_refills(&confirmed("active"), REFILLED + 5),
        ask
    );
    assert_eq!(
        pool.hotseat_answer(Some(&body), REFILLED + 6),
        [resume("chat")]
    );
}

#[test]
fn a_five_hour_refusal_is_not_evidence_of_an_exhausted_week() {
    let mut pool = Pool::for_codex();
    pool.carry_turn(starting("chat", "1"), 0, false, None, 1);
    pool.fired(Timer::Recovery, 2);
    let mut full = reading("active", 0.3, OLD);
    add_window(
        &mut full,
        json!({"label":"codex primary 5-hour","used":1.0,"reset":18000}),
    );
    pool.hotseat_answer(Some(&full), 3);
    answer(&mut pool, &reading("active", 0.1, NEW), REFILLED);
    assert_eq!(pool.waiting(), ["chat"]);
}

#[test]
fn a_new_full_week_retires_the_old_receipt() {
    let mut pool = exhausted(None);
    let proof = confirmed("active");
    pool.hotseat_refills(&proof, REFILLED);
    pool.hotseat_answer(Some(&reading("active", 1.0, NEW)), REFILLED + 1);
    assert!(pool.hotseat_refills(&proof, REFILLED + 2).is_empty());
    answer(&mut pool, &reading("active", 0.1, NEW), REFILLED + 3);
    assert_eq!(pool.waiting(), ["chat"]);
}

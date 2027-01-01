
use super::*;
use serde_json::json;

const NOW: i64 = 1_800_000_000_000;
const H: i64 = 3_600_000;

fn codex(accounts: &[(&str, f64, i64)]) -> Value {
    json!({"accounts": accounts.iter().map(|(alias, used, back)| json!({
            "alias": alias,
            "usage": {"windows": [
                {"label": "codex secondary weekly", "used": used, "reset": (NOW + back) as f64 / 1000.0},
                {"label": "codex primary 5-hour", "used": 0.1, "reset": (NOW + H) as f64 / 1000.0},
            ]},
        })).collect::<Vec<_>>()})
}

#[test]
fn the_owners_48_hours_47_refuses_and_49_spends() {
    assert!(!due(
        "codex",
        &codex(&[("a", 1.0, 47 * H), ("b", 1.0, 100 * H)]),
        NOW
    ));
    assert!(due(
        "codex",
        &codex(&[("a", 1.0, 49 * H), ("b", 1.0, 100 * H)]),
        NOW
    ));
}

#[test]
fn an_account_with_room_or_unreadable_means_no_reset_is_due() {
    assert!(!due(
        "codex",
        &codex(&[("a", 0.5, 100 * H), ("b", 1.0, 100 * H)]),
        NOW
    ));
    let mut body = codex(&[("a", 1.0, 100 * H), ("b", 1.0, 100 * H)]);
    body["accounts"][1]["usage"] = json!({"error": "auth"});
    assert!(!due("codex", &body, NOW));
    assert!(!due("codex", &json!({"accounts": []}), NOW));
}

#[test]
fn claude_counts_only_windows_blocking_the_requested_model() {
    let seat = |alias: &str, week: f64, back: i64| {
        json!({"alias": alias, "usage": {
                "used_5h": 0.2, "reset_5h": (NOW + H) / 1000,
                "used_7d": week, "reset_7d": (NOW + back) / 1000,
                "scoped": [{"model": "Fable", "used": 1.0, "reset": (NOW + back) / 1000}]}})
    };
    let body = json!({"accounts": [seat("first", 0.2, 72 * H), seat("second", 0.2, 60 * H)]});
    assert!(!due("claude", &body, NOW));
    assert!(natural_resets_for("claude", &body, NOW, Some("opus")).is_none());
    let back = natural_resets_for("claude", &body, NOW, Some("claude-fable-5-2")).unwrap();
    assert_eq!(back["second"], NOW + 60 * H);
    let soon = json!({"accounts": [seat("first", 0.2, 72 * H), seat("second", 0.2, 40 * H)]});
    assert_eq!(
        natural_resets_for("claude", &soon, NOW, Some("Fable")).unwrap()["second"],
        NOW + 40 * H
    );
}

#[test]
fn extra_usage_or_a_different_models_week_cannot_extend_a_short_claude_wait() {
    let mut body = json!({"accounts":[{"alias":"first","usage":{
        "used_5h":1.0,"reset_5h":(NOW+H)/1000,"used_7d":1.0,
        "reset_7d":(NOW+120*H)/1000,"overage_status":"allowed",
        "scoped":[{"model":"Fable","used":1.0,"reset":(NOW+120*H)/1000}]
    }}]});
    assert_eq!(
        natural_resets_for("claude", &body, NOW, Some("opus")).unwrap()["first"],
        NOW + H
    );
    body["accounts"][0]["cached"] = json!(true);
    assert!(natural_resets_for("claude", &body, NOW, Some("Fable")).is_none());
}

#[test]
fn other_models_and_short_windows_cannot_authorize_a_codex_reset() {
    let mut body = codex(&[("first", 0.2, 120 * H), ("second", 1.0, 120 * H)]);
    let windows = &mut body["accounts"][0]["usage"]["windows"];
    windows[1]["used"] = json!(1.0);
    windows
        .as_array_mut()
        .unwrap()
        .push(json!({"label":"codex_other primary weekly","used":1.0,"reset":(NOW+120*H)/1000}));
    assert!(!due("codex", &body, NOW));
    body["accounts"][0]["usage"]["windows"][0]["label"] = json!("unknown");
    assert!(!due("codex", &body, NOW));
}

fn attempt(account: Option<&str>) -> Attempt {
    Attempt {
        id: "synthetic".into(),
        command_id: [1; 32],
        models: Vec::new(),
        model: None,
        account: account.map(str::to_owned),
        started: NOW,
        no_claim: false,
        windows: BTreeMap::from([
            ("first".into(), NOW + 60 * H),
            ("second".into(), NOW + 72 * H),
        ]),
    }
}

#[test]
fn a_lost_reply_is_checked_once_and_counts_on_the_day_it_was_sent() {
    let mut ledger = Ledger::default();
    let saved = ["first".into()];
    assert_eq!(refused(&ledger, Some(0), NOW), Some("off"));
    ledger.begin(attempt(Some("first")));
    let timeout = receipt(false, "", &saved, false);
    ledger.settle(&timeout, false, NOW + 1);
    let mut ledger: Ledger = serde_json::from_value(json!(ledger)).unwrap();
    assert!(reconcile_due(&ledger, NOW + H));
    assert_eq!(refused(&ledger, None, NOW + H), Some("reconcile_first"));
    let missing = receipt(true, r#"{"status":"no_pending"}"#, &saved, true);
    ledger.settle(&missing, true, NOW + H);
    assert_eq!(ledger.redeemed, [NOW]);
    assert_eq!(refused(&ledger, Some(1), NOW + 2 * H), Some("daily_cap"));
    assert_eq!(refused(&ledger, Some(1), NOW + 24 * H), None);
    assert!(!reconcile_due(&ledger, NOW + 2 * H));
    assert!(ledger.needs_reconcile && ledger.attempts == MAX_RECONCILE_ATTEMPTS);
    assert!(ledger.holds["first"].unknown);
    assert!(!ledger.holds.contains_key("second"));
    let healthy = codex(&[("first", 0.1, 60 * H)]);
    assert!(!ledger.release("codex", &healthy, NOW + 2 * H));
    assert!(ledger.release("codex", &healthy, NOW + 60 * H));
    assert!(!ledger.needs_reconcile);
}

#[test]
fn an_old_retry_ceiling_cannot_block_the_new_read_only_check() {
    let ledger: Ledger =
        serde_json::from_value(json!({"attempts":6,"needs_reconcile":true})).unwrap();
    assert!(ledger.legacy_pending() && reconcile_due(&ledger, NOW));
}

#[test]
fn the_first_check_can_be_offline_and_the_second_can_settle_either_way() {
    for spent in [true, false] {
        let mut ledger = Ledger::default();
        let a = attempt(Some("first"));
        ledger.begin(a.clone());
        ledger.settle(&Receipt::default(), true, NOW);
        assert!(ledger.to_check(NOW + 1).is_none());
        let later = NOW + CHECK_INTERVAL_MS;
        assert_eq!(ledger.to_check(later), Some(&a));
        assert!(ledger.looked_again(&a, &Receipt::default(), later));
        assert!(ledger.to_check(later + CHECK_INTERVAL_MS).is_none());
        let mut kept: Ledger = serde_json::from_value(json!(ledger)).unwrap();
        let answer = if spent {
            receipt(
                true,
                r#"{"status":"reconciled","account":"first","verified":true}"#,
                &["first".into()],
                true,
            )
        } else {
            Receipt {
                status: "not_spent".into(),
                ..Receipt::default()
            }
        };
        assert!(kept.looked_again(&a, &answer, NOW + H));
        assert!(kept.to_check(NOW + 2 * H).is_none());
        assert_eq!(kept.redeemed.len(), usize::from(spent));
        assert_eq!(
            kept.holds.get("first").map(|h| h.unknown),
            spent.then_some(false)
        );
    }
}

#[test]
fn a_verified_spend_waits_for_a_fresh_refill_and_is_never_counted_twice() {
    let mut ledger = Ledger::default();
    let saved = ["first".into()];
    ledger.begin(attempt(Some("first")));
    let claim = receipt(
        true,
        r#"{"status":"redeemed","verified":false}"#,
        &saved,
        false,
    );
    ledger.settle(&claim, false, NOW);
    let proof = receipt(
        true,
        r#"{"status":"reconciled","verified":true,"account":"first"}"#,
        &saved,
        true,
    );
    ledger.settle(&proof, true, NOW + H);
    assert_eq!(ledger.redeemed, [NOW]);
    assert_eq!(refused(&ledger, Some(2), NOW + 2 * H), None);
    let room = codex(&[("first", 0.1, 60 * H)]);
    assert!(!ledger.release("codex", &room, NOW));
    assert!(!ledger.release("codex", &codex(&[("first", 1.0, 60 * H)]), NOW + 2 * H));
    assert!(ledger.release("codex", &room, NOW + 2 * H));
    assert!(ledger.holds.is_empty());
}

#[test]
fn unknown_legacy_target_holds_each_possible_account_until_its_own_turnover() {
    let mut ledger = Ledger::default();
    ledger.begin(attempt(None));
    ledger.settle(&Receipt::default(), true, NOW + H);
    assert_eq!(ledger.holds.len(), 2);
    assert_eq!(ledger.redeemed, [NOW]);
    assert!(ledger.release("claude", &Value::Null, NOW + 60 * H));
    assert_eq!(ledger.holds.len(), 1);
    assert!(ledger.release("claude", &Value::Null, NOW + 72 * H));
    assert!(ledger.holds.is_empty());
    assert_eq!(refused(&ledger, None, NOW + 73 * H), None);
}

#[test]
fn a_receipt_that_names_no_saved_account_or_failed_is_not_verified() {
    let foreign = receipt(
        true,
        r#"{"status":"redeemed","verified":true,"account":"x"}"#,
        &["a".into()],
        false,
    );
    assert!(!foreign.verified && foreign.status == "unverified" && foreign.needs_reconcile);
    let timeout = receipt(false, "", &["a".into()], false);
    assert!(timeout.needs_reconcile);
    let wait = receipt(
        true,
        r#"{"status":"cooldown","verified":false,"reason":"natural_reset_within_48h"}"#,
        &[],
        false,
    );
    assert_eq!(wait.status, "cooldown");
    assert!(!wait.needs_reconcile && !wait.claimed);
    let none = receipt(
        true,
        r#"{"status":"no_pending","verified":false}"#,
        &[],
        true,
    );
    assert!(none.needs_reconcile);
}

#[test]
fn the_owner_is_told_which_account_which_grant_and_when_its_own_reset_would_have_come() {
    let spent = Receipt {
        status: "redeemed".into(),
        verified: true,
        claimed: true,
        account: Some("ai2".into()),
        grant: Some("fable-launch".into()),
        resets_left: Some(0),
        needs_reconcile: false,
        no_claim: false,
    };
    let text = told("claude", &spent, Some(NOW + 60 * H), NOW);
    assert!(
        text.contains("ai2") && text.contains("fable-launch") && text.contains("60 h"),
        "{text}"
    );
}

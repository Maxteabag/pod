
/// Every account's own limits have room; only ANOTHER model's weekly limit is full, for five
/// days. Is a banked reset asked for?
#[test]
fn review_another_models_full_limit_asks_for_no_banked_reset() {
    use crate::{banked_reset, seat_switch};
    let now = 1_800_000_000_000_i64;
    let far = now / 1000 + 5 * 86_400;
    let soon = now / 1000 + 3_600;
    let row = |alias: &str, active: bool| {
        json!({"alias":alias,"is_active":active,"usage":{"usable":true,"blocked":false,
            "error":null,"worst_used":1.0,"reset":soon,"windows":[
            {"label":"codex primary 5-hour","used":0.1,"reset":soon},
            {"label":"codex secondary weekly","used":0.2,"reset":far},
            {"label":"codex_other primary weekly","used":1.0,"reset":far}]}})
    };
    let body = json!({"quota_read":true,"accounts":[row("a", true), row("b", false)]});
    let seats = seat_switch::parse("codex", &body);
    let decision = seat_switch::decide(
        &seats,
        seat_switch::Demand {
            floor: 10, required: &[], running: &[], last: &Value::Null, now, cooldown: 900_000,
        },
    );
    let due = banked_reset::due("codex", &body, now);
    // The cap where the owner set none.
    let none = banked_reset::refused(&banked_reset::Ledger {
        redeemed: vec![now - 3_600_000, now - 1_800_000], ..Default::default()
    }, None, now);
    println!("REVIEW decision {} due {due}", decision["action"]);
    println!("REVIEW two spent today, no cap set: refused {none:?}");
    assert!(!(decision["action"] == "exhausted" && due), "a banked reset would be asked for");
}

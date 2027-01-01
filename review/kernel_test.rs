
/// Claude: when is a banked reset asked for, and when is the wanted model back by itself?
#[test]
fn review_claude_banked_reset_cases() {
    use crate::{banked_reset, seat_switch};
    let now = 1_800_000_000_000_i64;
    let far = now / 1000 + 5 * 86_400;
    let soon = now / 1000 + 3_600;
    let ask = |five: f64, week: f64, fable: f64, overage: bool, wanted: &[&str]| {
        let row = |alias: &str, active: bool| {
            json!({"alias":alias,"is_active":active,"usage":{"used_5h":five,"reset_5h":soon,
                "used_7d":week,"reset_7d":far,"extra_usage_enabled":overage,
                "overage_status":if overage { json!("allowed") } else { Value::Null },
                "scoped":[{"model":"Fable","used":fable,"reset":far}]}})
        };
        let body = json!({"accounts":[row("a", true), row("b", false)]});
        let seats = seat_switch::parse("claude", &body);
        let wanted: Vec<String> = wanted.iter().map(|m| m.to_string()).collect();
        let decision = seat_switch::decide(&seats, seat_switch::Demand {
            floor: 25, required: &wanted, running: &[], last: &Value::Null, now, cooldown: 900_000,
        });
        decision["action"] == "exhausted" && banked_reset::due("claude", &body, now)
    };
    let opus = ["claude-opus-5-6"];
    println!("REVIEW A opus wanted, 5h full for 1 h, week has room, Fable week full: asks {}", ask(1.0, 0.3, 1.0, false, &opus));
    println!("REVIEW B opus wanted, all has room, Fable week full: asks {}", ask(0.3, 0.3, 1.0, false, &opus));
    println!("REVIEW C fable wanted, Fable week full: asks {}", ask(0.3, 0.3, 1.0, false, &["claude-fable-5-2"]));
    println!("REVIEW D nobody waits, week full: asks {}", ask(0.3, 1.0, 0.3, false, &[]));
    println!("REVIEW E opus wanted, extra usage allowed, 5h full for 1 h, week full: asks {}", ask(1.0, 1.0, 0.3, true, &opus));
    println!("REVIEW F opus wanted, week full: asks {}", ask(0.3, 1.0, 0.3, false, &opus));
    println!("REVIEW G opus wanted, only 5h full for 1 h: asks {}", ask(1.0, 0.3, 0.3, false, &opus));
}

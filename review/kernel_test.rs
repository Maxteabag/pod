
/// How long a turn waits whose own tool said "again at 2 h", while a limit of ANOTHER model
/// is full for five days. Its own account has room again at 2 h.
fn waits_until(hotseat: bool) -> i64 {
    const MINUTE: i64 = 60_000;
    const HOUR: i64 = 60 * MINUTE;
    let mut pool = Pool::for_codex();
    let mut due: Vec<(i64, Timer)> = Vec::new();
    let mut todo = pool.carry_turn(starting("a", "1"), 1, false, Some(2 * HOUR), 1);
    // The turn itself comes back a little after the reset it was told.
    let mut itself = Some(2 * HOUR + 2 * MINUTE);
    let mut now = 1;
    loop {
        while let Some(effect) = todo.pop() {
            match effect {
                Effect::Resume { .. } => return now,
                Effect::Timer { timer, after_ms } => due.push((now + after_ms.max(1), timer)),
                Effect::Ask { .. } => {
                    let main = if now < 2 * HOUR { 1.0 } else { 0.0 };
                    let body = json!({"quota_read":true,"accounts":[{"alias":"current","is_active":true,
                        "usage":{"usable":main < 1.0,"blocked":false,"error":null,"worst_used":1.0,
                        "reset":if main < 1.0 { 432_000 } else { 7_200 },"windows":[
                        {"label":"codex primary weekly","used":main,"reset":7_200},
                        {"label":"codex_other primary weekly","used":1.0,"reset":432_000}]}}]});
                    todo.extend(if hotseat {
                        pool.hotseat_answer(Some(&body), now)
                    } else {
                        pool.answered(Verdict::Failed, now)
                    });
                }
                _ => {}
            }
        }
        due.sort_by_key(|(at, _)| *at);
        let next = due.first().map_or(i64::MAX, |(at, _)| *at);
        if let Some(at) = itself.filter(|at| *at <= next) {
            now = at;
            itself = None;
            let (waits, effects) = pool.register(starting("a", "1"), now);
            if !waits {
                return now;
            }
            todo = effects;
        } else if next == i64::MAX || next > 144 * HOUR {
            return i64::MAX;
        } else {
            let (at, timer) = due.remove(0);
            now = at;
            todo = pool.fired(timer, now);
        }
    }
}

#[test]
fn review_another_models_full_limit_does_not_hold_the_turn_for_days() {
    let minutes = |at: i64| if at == i64::MAX { -1 } else { at / 60_000 };
    let (before, after) = (waits_until(false), waits_until(true));
    println!("REVIEW runs again after minutes: before {} after {}", minutes(before), minutes(after));
    assert!(after <= before.saturating_add(10 * 60_000), "before {} after {}", minutes(before), minutes(after));
}

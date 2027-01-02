
/// A banked reset refills the account that is active already: when do its waiting chats go on?
#[test]
fn review_reset_on_the_active_account() {
    const H: i64 = 3_600_000;
    let end = 120 * H;
    let body = |used: f64| {
        json!({"accounts":[{"alias":"current","is_active":true,"usage":{"worst_used":used,
            "windows":[{"label":"codex primary weekly","used":used,"reset":end / 1000}]}}]})
    };
    let hours = |told: Option<i64>, seats: bool, repaired: bool| {
        let mut pool = Pool::for_codex();
        pool.carry_turn(starting("a", "1"), 0, false, told, 1);
        pool.fired(Timer::Recovery, 2);
        if seats {
            pool.hotseat_answer(Some(&body(1.0)), 3);
        } else {
            pool.answered(Verdict::Failed, 3);
        }
        // Ten minutes later the account is refilled. The Host reads it every ten minutes.
        let mut now = H / 6;
        if repaired {
            pool.hotseat_switched("current", now);
        }
        while now < 200 * H {
            if !pool.checking() {
                pool.recheck_available(false, now);
            }
            if !pool.checking() {
                pool.fired(Timer::Recovery, now);
            }
            if pool.checking() {
                if seats {
                    pool.hotseat_answer(Some(&body(0.0)), now + 1);
                } else {
                    pool.answered(Verdict::Failed, now + 1);
                }
            }
            if pool.waiting().is_empty() {
                return format!("{:.1} h", now as f64 / H as f64);
            }
            now += H / 6;
        }
        "never in 200 h".to_string()
    };
    for (what, told) in [("Codex named the reset", Some(end)), ("Codex named none", None)] {
        println!("REVIEW {what}: before SE1 {}, joined {}, with the pool told {}",
            hours(told, false, false), hours(told, true, false), hours(told, true, true));
    }
}

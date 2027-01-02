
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

/// What becomes of a NEW message after the active account was refilled, while an old chat waits.
#[test]
fn review_new_message_after_the_refill() {
    const H: i64 = 3_600_000;
    let end = 120 * H;
    let body = |used: f64, end: i64| {
        json!({"accounts":[{"alias":"current","is_active":true,"usage":{"worst_used":used,
            "windows":[{"label":"codex primary weekly","used":used,"reset":end / 1000}]}}]})
    };
    for (what, later, receipt) in [("old reset still shown, no receipt", end, false),
        ("old reset still shown, receipt", end, true), ("reset moved, no receipt", H / 6 + 168 * H, false)] {
        let mut pool = Pool::for_codex();
        pool.carry_turn(starting("old", "1"), 0, false, Some(end), 1);
        pool.fired(Timer::Recovery, 2);
        pool.hotseat_answer(Some(&body(1.0, end)), 3);
        let t = H / 6;
        let waits = pool.register(of_model("new", "2", "m1"), t).0;
        if receipt {
            let mut ledger = crate::banked_reset::Ledger::default();
            ledger.holds.insert("current".into(), crate::banked_reset::Hold {
                id: "r".into(), until: end, unknown: false, since: t, model: None });
            pool.hotseat_refills(&ledger, t + 1);
        } else {
            pool.recheck_available(false, t + 1);
        }
        pool.hotseat_answer(Some(&body(0.0, later)), t + 2);
        let after = pool.waiting().len();
        let mut now = t + 3;
        while !pool.waiting().is_empty() && now < 200 * H {
            pool.recheck_available(false, now);
            pool.fired(Timer::Recovery, now);
            pool.hotseat_answer(Some(&body(0.0, later)), now + 1);
            now += H / 6;
        }
        println!("REVIEW {what}: the new message has to wait {waits}; still waiting after the reading with room {after}; all gone after {:.1} h", now as f64 / H as f64);
    }
}

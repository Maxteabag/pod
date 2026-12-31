use super::*;

fn said(body: Value) -> Result<Asked, String> {
    asked(body.as_object().unwrap())
}

#[test]
fn a_browser_is_shown_on_this_machine_or_not_at_all() {
    let of = |host: Value| {
        said(
            json!({ "title": "Sign in", "reason": "A password", "vnc_port": 5901, "vnc_host": host }),
        )
    };
    for (host, address) in [
        (Value::Null, "127.0.0.1:5901"),
        (json!("127.0.0.1"), "127.0.0.1:5901"),
        (json!("::1"), "[::1]:5901"),
    ] {
        let asked = of(host).unwrap();
        let address: SocketAddr = address.parse().unwrap();
        assert_eq!(SocketAddr::new(asked.vnc_host, asked.vnc_port), address);
    }
    for host in [
        json!("0.0.0.0"),
        json!("10.0.0.5"),
        json!("localhost"),
        json!("127.0.0.1.example.com"),
        json!("::ffff:10.0.0.5"),
        json!("169.254.169.254"),
        json!(""),
        json!(2_130_706_433),
    ] {
        assert!(of(host.clone()).is_err(), "{host}");
    }
}

#[test]
fn what_is_asked_for_is_held_to_its_bounds() {
    let with = |name: &str, value: Value| {
        let mut body = json!({ "title": "Sign in", "reason": "A password", "vnc_port": 5901 });
        body[name] = value;
        said(body)
    };
    assert_eq!(with("title", json!(" Sign in ")).unwrap().title, "Sign in");
    assert_eq!(
        with("expires_in_secs", Value::Null).unwrap().stands_secs,
        3600
    );
    for secs in [30, 3600] {
        assert_eq!(
            with("expires_in_secs", json!(secs)).unwrap().stands_secs,
            secs
        );
    }
    for (name, value) in [
        ("title", json!(" ")),
        ("title", json!("x".repeat(301))),
        ("reason", Value::Null),
        ("vnc_port", json!(1023)),
        ("vnc_port", json!(65_536)),
        ("vnc_port", json!("5901")),
        ("expires_in_secs", json!(29)),
        ("expires_in_secs", json!(3601)),
        ("expires_in_secs", json!(-1)),
    ] {
        assert!(with(name, value.clone()).is_err(), "{name}: {value}");
    }
}

fn kept(host: &str, port: u16) -> Record {
    Record {
        handoff_id: "bh_1".into(),
        artifact_id: "browser-handoff-1".into(),
        agent_id: "agent".into(),
        session: "echo".into(),
        title: "Sign in".into(),
        reason: "A password".into(),
        status: Status::Active,
        created_at_ms: 0,
        expires_at_ms: 1_000,
        resolved_at_ms: None,
        cancelled_by: None,
        card: None,
        vnc_host: host.parse().unwrap(),
        vnc_port: port,
        told: false,
    }
}

#[test]
fn a_record_that_names_another_machine_is_not_dialled() {
    assert!(kept("127.0.0.1", 5901).address().is_some());
    assert!(kept("192.168.1.10", 5901).address().is_none());
    assert!(kept("127.0.0.1", 22).address().is_none());
}

#[test]
fn a_handoff_is_over_at_its_time_whatever_is_written() {
    let record = kept("127.0.0.1", 5901);
    assert_eq!(record.stands(999), Status::Active);
    assert_eq!(record.stands(1_000), Status::Expired);
    assert_eq!(record.shown(1_000)["status"], "expired");
    assert!(record.shown(0).get("vnc_port").is_none());
}

#[test]
fn a_ticket_opens_one_handoff_once_and_for_a_moment() {
    let desk = Desk::default();
    let owner = || Principal::Administrator;
    let (ticket, until) = desk.ticket("bh_1", owner(), 0);
    assert_eq!(until, TICKET_MS);
    assert_eq!(desk.redeemed("bh_1", &ticket, 1), Some(owner()));
    assert_eq!(desk.redeemed("bh_1", &ticket, 1), None, "taken twice");

    let (ticket, _) = desk.ticket("bh_1", owner(), 0);
    assert_eq!(desk.redeemed("bh_2", &ticket, 1), None, "of another");
    assert_eq!(desk.redeemed("bh_1", &ticket, 1), None, "and it is spent");

    let (ticket, until) = desk.ticket("bh_1", owner(), 0);
    assert_eq!(desk.redeemed("bh_1", &ticket, until), None, "too late");
}

#[tokio::test]
async fn the_end_of_a_handoff_is_heard_by_whoever_serves_it() {
    let desk = Desk::default();
    let _first = desk.opened("bh_1");
    let mut over = desk.over("bh_1").unwrap();
    assert!(desk.over("bh_2").is_none());
    desk.closed("bh_1");
    assert!(over.changed().await.is_err());
    assert!(desk.over("bh_1").is_none());
}

#[test]
fn a_browser_that_does_not_answer_is_told_of_once_until_it_does() {
    let desk = Desk::default();
    let _over = desk.opened("bh_1");
    assert!(desk.silent("bh_1") && desk.is_silent("bh_1"));
    assert!(!desk.silent("bh_1"), "told already");
    desk.answers("bh_1");
    assert!(!desk.is_silent("bh_1"));
    assert!(desk.silent("bh_1"), "gone again");
    desk.closed("bh_1");
    assert!(!desk.is_silent("bh_1"), "nobody waits for it any more");
}

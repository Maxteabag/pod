use super::*;

fn start_wake(f: &Fixture) -> tokio::task::JoinHandle<(StatusCode, Value)> {
    let app = f.app.clone();
    let member = f.member.clone();
    tokio::spawn(async move { post(app, WAKE, &member, Value::Null).await })
}

#[tokio::test]
async fn idle_wake_cancels_the_pending_ping_even_when_the_idle_report_was_lost() {
    let mut f = Fixture::new().await;
    f.report(true).await;
    let due = f.due().unwrap();
    let wake = start_wake(&f);
    f.incoming()
        .await
        .send(Json(work(false)).into_response())
        .unwrap();
    assert_eq!(wake.await.unwrap(), (StatusCode::OK, work(false)));
    assert_eq!(
        f.due(),
        None,
        "an idle Host must not receive a scheduled ping"
    );
    leases::check(f.state.clone(), "mine".into(), due)
        .await
        .unwrap();
    assert!(f.requests.try_recv().is_err());
}

#[tokio::test]
async fn late_idle_wake_cannot_end_a_new_report_or_a_confirmed_busy_probe() {
    for new_report in [true, false] {
        let mut f = Fixture::new().await;
        f.report(true).await;
        let wake = start_wake(&f);
        let pending = f.incoming().await;
        if new_report {
            f.report(false).await;
            f.report(true).await;
        } else {
            f.dispatch(Json(work(true))).await;
        }
        let due = f.due().unwrap();
        pending.send(Json(work(false)).into_response()).unwrap();
        assert_eq!(wake.await.unwrap(), (StatusCode::OK, work(false)));
        assert_eq!(f.due(), Some(due));
    }
}

#[tokio::test]
async fn job_only_survives_eight_hours_of_scheduled_http_checks_then_goes_idle() {
    let mut f = Fixture::new().await;
    f.exec("UPDATE tokens SET expires_at=expires_at+86400000 WHERE kind='host'");
    f.report(true).await;
    // Advance the manager's due time. Every activity GET still goes through
    // the normal HTTP transport to the authenticated loopback fixture.
    let start = f.due().unwrap() - 90_000;
    for slot in 1..=320 {
        let at = start + slot * 90_000;
        assert!(leases::due(&f.state, at - 1, 32).unwrap().is_empty());
        assert_eq!(leases::due(&f.state, at, 32).unwrap(), ["mine"]);
        f.dispatch(Json(work(true))).await;
        assert_eq!(f.due(), Some(at + 90_000));
    }
    f.report(false).await;
    assert!(leases::due(&f.state, i64::MAX, 32).unwrap().is_empty());
    let wake = start_wake(&f);
    f.incoming()
        .await
        .send(Json(work(false)).into_response())
        .unwrap();
    assert_eq!(wake.await.unwrap(), (StatusCode::OK, work(false)));
    assert_eq!(f.due(), None);
    assert!(f.requests.try_recv().is_err());
}

#[tokio::test]
async fn wake_only_observes_existing_work_and_never_delays_a_ping() {
    let mut f = Fixture::new().await;
    let wake = start_wake(&f);
    f.incoming()
        .await
        .send(Json(work(true)).into_response())
        .unwrap();
    assert_eq!(wake.await.unwrap(), (StatusCode::OK, work(true)));
    assert_eq!(f.due(), None, "only a bound Host can enroll work");

    f.report(true).await;
    let due = f.due();
    let slow = start_wake(&f);
    let pending = f.incoming().await;
    let newer = start_wake(&f);
    f.incoming()
        .await
        .send(Json(work(true)).into_response())
        .unwrap();
    assert_eq!(newer.await.unwrap(), (StatusCode::OK, work(true)));
    pending.send(Json(work(false)).into_response()).unwrap();
    assert_eq!(slow.await.unwrap(), (StatusCode::OK, work(false)));
    assert_eq!(f.due(), due);
    let failed = start_wake(&f);
    f.incoming()
        .await
        .send(StatusCode::SERVICE_UNAVAILABLE.into_response())
        .unwrap();
    assert_eq!(failed.await.unwrap().0, StatusCode::BAD_GATEWAY);
    assert_eq!(f.due(), due);
}

#[tokio::test]
async fn idle_wake_and_its_audit_record_commit_together() {
    let mut f = Fixture::new().await;
    f.report(true).await;
    let due = f.due();
    f.exec(
        "CREATE TRIGGER reject_wake BEFORE INSERT ON audit_log
            WHEN NEW.action='managed_host.wake' BEGIN SELECT RAISE(ABORT, 'test'); END;",
    );
    let wake = start_wake(&f);
    f.incoming()
        .await
        .send(Json(work(false)).into_response())
        .unwrap();
    assert!(wake.await.unwrap().0.is_server_error());
    assert_eq!(f.due(), due);
}

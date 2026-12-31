//! A member's own sign-in is renewed while everything else goes on.

use super::*;
use crate::org::testing::done;

/// Has the member's sign-in be over.
fn over(member: &Membership) {
    let mut joined = member.joined.write().unwrap();
    joined.device.as_mut().unwrap().expires_at_ms = 0;
}

const RENEWS: &str = "/v1/auth/refresh";

/// Renews this member's sign-in on a thread of its own, as the Host does.
fn renewing(
    orgs: &Orgs,
    member: &Arc<Membership>,
) -> std::thread::JoinHandle<Result<Server, OrgRefusal>> {
    let (orgs, member) = (orgs.clone(), member.clone());
    std::thread::spawn(move || orgs.device(&member))
}

/// The sign-in that is kept for this organization.
fn kept(host: &Host, org_id: &str) -> Option<Joined> {
    let file = std::fs::read(host.data.path().join("orgs").join(MEMBERSHIPS)).unwrap();
    let mut file: File = serde_json::from_slice(&file).unwrap();
    file.orgs.remove(org_id)
}

#[tokio::test]
async fn a_computer_that_signs_in_as_its_owner_says_that_it_is_none_of_their_apps() {
    let host = Host::new("orgs-kind").await;
    let alpha = OrgServer::start("org-alpha");
    let link = json!({ "link": alpha.invitation("alice", &[]) });
    done(host.asks(Method::POST, "/orgs", link).await);
    let orgs = &host.app.org;
    let member = orgs.member("org-alpha").unwrap();
    over(&member);
    let renewal = renewing(orgs, &member);
    until("the renewal", async || renewal.is_finished()).await;
    renewal.join().unwrap().unwrap();
    host.joins(&alpha, "usr-alice").await;
    let mut signed_in = alpha.received();
    signed_in.retain(|asked| [RENEWS, "/v1/auth/join"].contains(&asked.path.as_str()));
    let said = signed_in.iter().map(|asked| {
        let body: Value = serde_json::from_str(&asked.body).unwrap();
        (asked.path.as_str(), body["device_kind"].clone())
    });
    let is_host = |path| (path, json!("host"));
    let all = [is_host("/v1/auth/join"), is_host(RENEWS), is_host(RENEWS)];
    assert_eq!(said.collect::<Vec<_>>(), all);
    // What it is known by there is kept with its sign-in as a Host.
    let known = Some(alpha.host_of("usr-alice"));
    assert_eq!(member.joined().host_id, known);
    assert_eq!(kept(&host, "org-alpha").unwrap().host_id, known);
}

#[tokio::test]
async fn a_server_that_takes_its_time_keeps_nobody_else_waiting() {
    let host = Host::new("orgs-slow-renewal").await;
    let (alpha, beta) = (OrgServer::start("org-alpha"), OrgServer::start("org-beta"));
    for org in [&alpha, &beta] {
        org.person("alice", "member");
    }
    host.joins(&alpha, "usr-alice").await;
    let orgs = &host.app.org;
    let member = orgs.member("org-alpha").unwrap();
    over(&member);
    let before = alpha.asked("POST", RENEWS);
    alpha.holds(RENEWS);
    let renewals = [renewing(orgs, &member), renewing(orgs, &member)];
    until("the renewal to be asked for", async || {
        alpha.asked("POST", RENEWS) > before
    })
    .await;

    // Another is joined, signed in to and left while the first server thinks.
    let meanwhile = async {
        host.joins(&beta, "usr-alice").await;
        let other = orgs.member("org-beta").unwrap();
        over(&other);
        let renewed = renewing(orgs, &other);
        until("the other renewal", async || renewed.is_finished()).await;
        renewed.join().unwrap().unwrap();
        let left = host
            .asks(Method::DELETE, "/orgs/org-beta", Value::Null)
            .await;
        assert_eq!(left.0, 200, "{left:?}");
    };
    let in_time = tokio::time::timeout(Duration::from_secs(10), meanwhile).await;
    assert!(in_time.is_ok(), "it waited for the slow one");
    assert!(renewals.iter().all(|renewal| !renewal.is_finished()));

    alpha.lets_through();
    until("the renewals", async || {
        renewals.iter().all(std::thread::JoinHandle::is_finished)
    })
    .await;
    for renewal in renewals {
        renewal.join().unwrap().unwrap();
    }
    // The old one is good once: the second waited for what the first was given.
    assert_eq!(alpha.asked("POST", RENEWS), before + 1);
    let now = member.joined().device.unwrap();
    assert!(now.expires_at_ms > now_ms());
    assert_eq!(
        kept(&host, "org-alpha")
            .unwrap()
            .device
            .unwrap()
            .refresh_token,
        now.refresh_token
    );
}

#[tokio::test]
async fn a_renewal_does_not_undo_what_happened_meanwhile() {
    let host = Host::new("orgs-late-renewal").await;
    let alpha = OrgServer::start("org-alpha");
    alpha.person("alice", "member");
    host.joins(&alpha, "usr-alice").await;
    let orgs = &host.app.org;
    let member = orgs.member("org-alpha").unwrap();
    let held_back = async || {
        over(&member);
        let before = alpha.asked("POST", RENEWS);
        alpha.holds(RENEWS);
        let renewal = renewing(orgs, &member);
        until("the renewal to be asked for", async || {
            alpha.asked("POST", RENEWS) > before
        })
        .await;
        renewal
    };
    let through = async |renewal: std::thread::JoinHandle<Result<Server, OrgRefusal>>| {
        alpha.lets_through();
        until("the renewal", async || renewal.is_finished()).await;
        renewal.join().unwrap()
    };

    // It is joined anew: that sign-in is the newer one, whether its server still takes the old
    // one or took it back.
    for taken_back in [false, true] {
        let renewal = held_back().await;
        if taken_back {
            alpha.sign_out("usr-alice");
        }
        let link = json!({ "link": alpha.invitation("alice", &[]) });
        done(host.asks(Method::POST, "/orgs", link).await);
        let anew = member.joined().device.unwrap().refresh_token;
        assert!(through(renewal).await.is_ok());
        for joined in [member.joined(), kept(&host, "org-alpha").unwrap()] {
            assert_eq!(joined.device.unwrap().refresh_token, anew);
        }
    }

    // It is left: no sign-in of it comes back to this computer.
    let renewal = held_back().await;
    orgs.remove("org-alpha").unwrap();
    let refused = through(renewal).await.err().unwrap();
    assert_eq!(refused.code, "org_not_joined");
    assert!(kept(&host, "org-alpha").is_none() && orgs.member("org-alpha").is_none());
}

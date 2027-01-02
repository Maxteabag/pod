//! What gives somebody more rights in an organization. Where an agent asks for
//! that, it waits for the person's own word.

use clarp_core::org_client::console::{Change, Member, is_above};
use serde_json::json;

const ROLES: [&str; 5] = ["external_guest", "member", "group_admin", "org_admin", "org_owner"];

/// bob, as an administrator sees them.
fn bob(role: &str, active: bool) -> Member {
    Member::parse(&json!({
        "id": "usr_bob", "display_name": "bob", "email": "bob@example.test", "role": role, "groups": [],
        "active": active, "created_at": 1_767_225_600_000_i64,
    }))
    .unwrap()
}

#[test]
fn each_role_may_do_more_than_the_ones_below_it() {
    for (at, role) in ROLES.iter().enumerate() {
        for (below, other) in ROLES.iter().enumerate() {
            assert_eq!(is_above(role, other), at > below, "{role} and {other}");
        }
        assert!(is_above("auditor", role) && is_above(role, "auditor"), "nobody here knows what an auditor may do");
    }
}

#[test]
fn a_change_says_whether_it_gives_somebody_more() {
    let gives = |role: &str, before: &str| Change::Role(role.into()).gives_rights(&bob(before, true));
    assert!(gives("group_admin", "member") && gives("org_owner", "org_admin") && gives("member", "external_guest"));
    assert!(!gives("member", "member") && !gives("member", "org_admin") && !gives("external_guest", "member"));
    // They come back with the role that they had.
    assert!(Change::Active(true).gives_rights(&bob("org_admin", false)));
    assert!(!Change::Active(true).gives_rights(&bob("member", false)) && !Change::Active(true).gives_rights(&bob("org_admin", true)));
    assert!(ROLES.iter().all(|role| !Change::Active(false).gives_rights(&bob(role, true))), "to take it away gives nobody more");
}

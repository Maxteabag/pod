//! A script that already uses "add" still moves the primary. Only "include"
//! adds another membership and leaves the primary unchanged.
use super::*;

#[test]
fn include_adds_an_extra_membership_but_add_still_moves_home() {
    let ask = |args: &[&str]| asked(&args.iter().map(ToString::to_string).collect::<Vec<_>>());
    let (method, path, body) = ask(&["include", "lib-trip", "art/1"]).unwrap();
    assert_eq!(
        (method, path.as_str()),
        (Method::POST, "/artifacts/art%2F1/libraries")
    );
    assert_eq!(body, Some(json!({"action":"add","library_id":"lib-trip"})));
    let (method, path, body) = ask(&["add", "", "art/1"]).unwrap();
    assert_eq!(
        (method, path.as_str()),
        (Method::POST, "/artifacts/art%2F1/library")
    );
    assert_eq!(body, Some(json!({"library_id":""})));
    assert!(ask(&["include", "", "art/1"]).is_err());
    assert_eq!(
        ask(&["list"]).unwrap(),
        (Method::GET, "/artifact-libraries".into(), None)
    );
    assert_eq!(
        ask(&["list", "art/1"]).unwrap(),
        (Method::GET, "/artifacts/art%2F1?memberships=1".into(), None)
    );
    assert!(ask(&["remove", "lib-trip", "art/1"]).is_err());
    let (method, path, body) =
        ask(&["remove", "lib-trip", "art/1", "--if-revision", "m1"]).unwrap();
    assert_eq!(method, Method::POST);
    assert_eq!(path, "/artifacts/art%2F1/libraries");
    assert_eq!(
        body,
        Some(json!({"action":"remove","library_id":"lib-trip","if_revision":"m1"}))
    );
}

#[test]
fn set_requires_an_artifact_and_accepts_a_checked_set_including_empty() {
    let ask = |args: &[&str]| asked(&args.iter().map(ToString::to_string).collect::<Vec<_>>());
    let (verb, path, body) = ask(&[
        "set",
        "art/1",
        "lib-book",
        "lib-trip",
        "--if-revision",
        "m2",
    ])
    .unwrap();
    assert_eq!(verb, Method::POST);
    assert_eq!(path, "/artifacts/art%2F1/libraries");
    assert_eq!(
        body,
        Some(json!({"action":"set","library_ids":["lib-book","lib-trip"],"if_revision":"m2"}))
    );
    assert_eq!(
        ask(&["set", "art-1"]).unwrap().2,
        Some(json!({"action":"set","library_ids":[]}))
    );
    assert!(ask(&["set"]).is_err());
    assert!(ask(&["set", "art-1", "--bogus"]).is_err());
}

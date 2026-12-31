use crate::{Asking, Conflict, Held, OrgSync, Push};

fn shared(auto_push: bool) -> OrgSync {
    OrgSync {
        org_id: "org-alpha".into(),
        org_artifact_id: "art_1".into(),
        auto_push,
        last_pushed_revision: 1,
        last_pushed_sha256: "aa".into(),
        ..OrgSync::default()
    }
}

#[test]
fn a_new_revision_is_sent_on_top_of_the_last_one_sent() {
    let mut sync = shared(true);
    let next = Push::Send {
        expected_revision: 1,
    };
    assert_eq!(sync.push("bb", Asking::Itself), next);
    sync.pushed(2, "bb");
    assert_eq!(sync.push("bb", Asking::Itself), Push::Unchanged);
    assert_eq!(sync.push("bb", Asking::ByHand), Push::Unchanged);
    assert_eq!(
        sync.push("cc", Asking::Itself),
        Push::Send {
            expected_revision: 2
        }
    );
}

#[test]
fn what_is_shared_by_hand_waits_for_the_hand() {
    let sync = shared(false);
    assert_eq!(sync.push("bb", Asking::Itself), Push::Held(Held::ByHand));
    assert_eq!(
        sync.push("bb", Asking::ByHand),
        Push::Send {
            expected_revision: 1
        }
    );
}

#[test]
fn a_change_made_in_the_organization_is_not_written_over_unasked() {
    let mut sync = shared(true);
    sync.conflicted(4);
    assert_eq!(sync.conflict, Some(Conflict { org_revision: 4 }));
    assert_eq!(sync.push("bb", Asking::Itself), Push::Held(Held::Conflict));
    assert_eq!(sync.push("bb", Asking::ByHand), Push::Held(Held::Conflict));
    // Even the same content: what is there now is another's.
    assert_eq!(
        sync.push("aa", Asking::Over),
        Push::Send {
            expected_revision: 4
        }
    );
    sync.pushed(5, "bb");
    assert_eq!(sync.conflict, None);
    assert_eq!(
        sync.push("cc", Asking::Itself),
        Push::Send {
            expected_revision: 5
        }
    );
}

#[test]
fn it_is_written_as_the_contract_has_it() -> Result<(), serde_json::Error> {
    let kept: OrgSync = serde_json::from_str(
        r#"{"org_id":"org-alpha","org_artifact_id":"art_1","auto_push":true,"last_pushed_revision":3}"#,
    )?;
    assert_eq!(kept.last_pushed_revision, 3);
    let written = serde_json::to_value(shared(true))?;
    for field in [
        "org_id",
        "org_artifact_id",
        "auto_push",
        "last_pushed_revision",
    ] {
        assert!(written.get(field).is_some(), "{field}");
    }
    assert!(written.get("conflict").is_none());
    Ok(())
}

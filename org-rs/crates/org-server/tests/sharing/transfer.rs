//! What is taken out of an agent that is handed over, and what whoever gets it is told of that.
use super::*;

const TRANSFER: &str = "/v1/agents/transfer";

/// An agent of the group that knows this.
async fn handed(s: &Server, who: &str, text: &str) -> Value {
    let agent = json!({"name":"helper","group_slug":"ops","summary":text});
    let handed = s.post(TRANSFER, who, agent, 201).await;
    let listed = s.get("/v1/agents", who).await;
    let is_it = |agent: &&Value| agent["agent_id"] == handed["agent_id"];
    let listed = listed["agents"].as_array().unwrap().iter().find(is_it);
    for said in ["summary", "redactions_count", "redacted_fields", "checked"] {
        assert_eq!(listed.unwrap()[said], handed[said], "{said}");
    }
    handed
}

/// The organization's rule on contact details holds whatever the member wants. All the rest is the
/// member's own.
#[tokio::test]
async fn an_agent_is_handed_over_without_what_its_owner_or_the_organization_holds_back() {
    let s = Server::memory().await;
    let (_, owner) = s.account("owner", Role::OrgOwner);
    let (_, author) = s.person("author", "ops", false);
    for (rule, word) in [
        ("scrub", "clean"),
        ("scrub", "keep"),
        ("owner_decides", "clean"),
        ("owner_decides", "keep"),
    ] {
        let policy = json!({"contact_details":rule});
        s.expect(Method::PUT, "/v1/policies/org", &owner, policy, 200)
            .await;
        s.before_sharing(&author, word).await;
        let own = word == "keep";
        let contact = own && rule == "owner_decides";
        for (found, stays) in [
            ("help@example.test", contact),
            ("help%40example.test", contact),
            ("+1 555 123 9876", contact),
            ("+1 (555) 010-1234", contact),
            ("+1.555.123.9876", contact),
            ("/home/alice/plan.md", own),
            ("\u{200b}", own),
            ("\u{202e}", own),
        ] {
            let text = format!("Look for {found} there.");
            let agent = handed(&s, &author, &text).await;
            let case = format!("{rule}, {word}: {found:?}");
            let left = agent["summary"].as_str().unwrap();
            assert_eq!(left.contains(found), stays, "{case}");
            assert_eq!(agent["checked"], !stays, "{case}");
            assert_eq!(agent["redactions_count"], u32::from(!stays), "{case}");
            let fields = if stays { json!([]) } else { json!(["summary"]) };
            assert_eq!(agent["redacted_fields"], fields, "{case}");
        }
        // Lines and pictures made of several characters are no findings.
        let plain = "Check the build:\n\t1. the log \u{1F469}\u{200D}\u{1F4BB}\r\n\t2. 12 +3 of 15";
        let agent = handed(&s, &author, plain).await;
        assert_eq!(agent["summary"], plain);
        let nothing = (&json!(true), &json!(0));
        assert_eq!((&agent["checked"], &agent["redactions_count"]), nothing);
    }

    // One finding goes as the organization wants it, and the other stays as its owner does. What
    // nobody sees in an address goes with that.
    let policy = json!({"contact_details":"scrub"});
    s.expect(Method::PUT, "/v1/policies/org", &owner, policy, 200)
        .await;
    for (rest, checked) in [(" for /home/alice/plan.md", false), ("", true)] {
        for contact in ["help@example.test", "help\u{200b}@example.test"] {
            let agent = handed(&s, &author, &format!("Ask {contact}{rest}")).await;
            assert_eq!(agent["summary"], format!("Ask [REDACTED:EMAIL]{rest}"));
            let one = (&json!(checked), &json!(1));
            assert_eq!((&agent["checked"], &agent["redactions_count"]), one);
        }
    }

    let unseen = json!({"name":"\u{200b} ","group_slug":"ops","summary":"Checks the build."});
    let refused = s.post(TRANSFER, &author, unseen, 400).await;
    assert_eq!(refused["error"], "invalid_agent");
}

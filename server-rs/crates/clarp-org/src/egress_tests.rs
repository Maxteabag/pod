//! What is taken out before something leaves, and what only looks like it.

use crate::egress::{Scrub, scrub_all_but_contact_details, scrub_egress};

/// Keys and the like are put together here, so that no text of this file is one.
fn key() -> String {
    format!("ghp_{}", "abcdefghij1234567890")
}

#[test]
fn an_address_is_told_from_what_only_has_its_sign() {
    for plain in [
        "1600x1000@1.5",
        "logo@2x.png",
        "icon@3x.webp",
        "shot@1.5x.jpeg",
        "package@1.2.3",
        "npm install @scope/package",
        "@scope/package@4.0.1",
        "tile@16x16",
        "a@b",
        "12:30@office",
        "node@18.2.0-rc.1",
    ] {
        let done = scrub_egress(plain);
        assert_eq!((done.scrubbed.as_str(), done.redactions_count), (plain, 0));
    }
    for (text, left) in [
        ("alice@example.test", "[REDACTED:EMAIL]"),
        ("alice.b+c@mail.example.test", "[REDACTED:EMAIL]"),
        ("Ask alice@example.test.", "Ask [REDACTED:EMAIL]."),
        (
            "<alice@example.test>, bob@example.test!",
            "<[REDACTED:EMAIL]>, [REDACTED:EMAIL]!",
        ),
        (
            "mailto:alice@example.test?subject=Hello",
            "mailto:[REDACTED:EMAIL]?subject=Hello",
        ),
        ("ALICE@EXAMPLE.TEST", "[REDACTED:EMAIL]"),
        ("carol_1@post.example.test", "[REDACTED:EMAIL]"),
        // What follows it without a space does not hide it.
        ("alice@example.test.2", "[REDACTED:EMAIL].2"),
        ("alice@example.test.Next", "[REDACTED:EMAIL]"),
        // An organization may well be called like a scale or a number.
        ("alice@2x.example.test", "[REDACTED:EMAIL]"),
        ("alice@10x.example", "[REDACTED:EMAIL]"),
        ("alice@163.example", "[REDACTED:EMAIL]"),
        ("alice@xn--bcher-kva.xn--zckzah", "[REDACTED:EMAIL]"),
        ("åse@blåbær.example", "[REDACTED:EMAIL]"),
    ] {
        let done = scrub_egress(text);
        assert_eq!(done.scrubbed, left, "{text}");
        assert_eq!(done.redacted_categories, ["email_address"], "{text}");
    }
}

#[test]
fn a_phone_number_is_told_from_versions_dates_and_sizes() {
    for plain in [
        "1.2.3+20261231",
        "v2.0.0+build20261231",
        "2026-12-31T10:00:00+01:00",
        "2026-12-31",
        "1600x1000",
        "75 MiB, 1 048 576 bytes",
        "2+2=4",
        "+1",
        "C++ 20261231",
    ] {
        let done = scrub_egress(plain);
        assert_eq!((done.scrubbed.as_str(), done.redactions_count), (plain, 0));
    }
    for (text, left) in [
        ("+12025550143", "[REDACTED:PHONE]"),
        ("Call +1 202 555 0143.", "Call [REDACTED:PHONE]."),
        ("(+1-202-555-0143)", "([REDACTED:PHONE])"),
        ("tel:+12025550143", "tel:[REDACTED:PHONE]"),
    ] {
        let done = scrub_egress(text);
        assert_eq!((done.scrubbed.as_str(), done.redactions_count), (left, 1));
        assert_eq!(done.redacted_categories, ["international_phone"]);
    }
}

#[test]
fn an_invitation_is_taken_out_in_every_form_it_has() {
    for link in [
        "pod://org-join?url=https://org.example.test&code=abcdef",
        "https://org.example.test/join#org_id=org-alpha&code=abcdef",
        "https://org.example.test:8443/a/join#code=abcdef&org_id=org-alpha",
        "HTTPS://ORG.EXAMPLE.TEST/join#org_id=org-alpha&amp;code=abcdef",
        // How apps were called by before. They still open it.
        "clarp://org-join?org_id=org-alpha&code=abcdef",
        "Pod://Org-Join?code=abcdef",
    ] {
        let done = scrub_egress(&format!("Come in: [here]({link}) or <{link}>."));
        let left = "Come in: [here]([REDACTED:ORG_INVITATION]) or <[REDACTED:ORG_INVITATION]>.";
        assert_eq!(done.scrubbed, left, "{link}");
    }
    // A page that is merely called like it invites nobody.
    for plain in [
        "https://org.example.test/join",
        "https://org.example.test/join#about",
    ] {
        assert_eq!(scrub_egress(plain).redactions_count, 0, "{plain}");
    }
}

/// Whoever opens it is let into the owner's own computer.
#[test]
fn a_link_that_pairs_a_device_is_taken_out() {
    for link in [
        "clarp://pair?name=Desk&url=https%3A%2F%2Fhost.example.test&code=ABCD-1234",
        "pod://pair?code=ABCD-1234",
    ] {
        let done = scrub_all_but_contact_details(&format!("Open [this]({link}) there."));
        assert_eq!(done.scrubbed, "Open [this]([REDACTED:PAIRING_LINK]) there.");
        assert_eq!(done.redacted_categories, ["org_invitation"], "{link}");
    }
    let plain = "Open pod://pair and type the code in.";
    assert_eq!(scrub_egress(plain).scrubbed, plain);
}

#[test]
fn every_sign_in_an_organization_gives_is_taken_out() {
    for kind in ["at", "rt", "ht", "rtk", "gw", "scim", "boot", "enr"] {
        let token = format!("pod_{kind}_{}", "Ab3-_".repeat(6));
        let done = scrub_all_but_contact_details(&format!("It is {token}, says bob."));
        assert_eq!(
            (done.scrubbed.as_str(), done.redactions_count),
            ("It is [REDACTED:ORG_TOKEN], says bob.", 1),
            "{kind}"
        );
        assert_eq!(done.redacted_categories, ["org_token"]);
    }
    // What is only called like one opens nothing.
    for plain in ["pod_ui_v1_elements", "run pod_at_once", "pod_scimitar_long"] {
        assert_eq!(scrub_egress(plain).redactions_count, 0, "{plain}");
    }
}

/// The first or the last line of a key, put together here.
fn line_of_a_key(which: &str, kind: &str) -> String {
    format!("{0}{which} {kind}{0}", "-".repeat(5))
}

#[test]
fn a_key_is_taken_out_whole() {
    let row = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7ab12cd34ef56".to_owned();
    for kind in [
        "PRIVATE KEY",
        "RSA PRIVATE KEY",
        "OPENSSH PRIVATE KEY",
        "PGP PRIVATE KEY BLOCK",
    ] {
        let (first, last) = (line_of_a_key("BEGIN", kind), line_of_a_key("END", kind));
        let text = format!("Here:\n{first}\n{row}\n{row}\nab=\n{last}\nKeep this.");
        let done = scrub_egress(&text);
        let left = "Here:\n[REDACTED:PRIVATE_KEY]\nKeep this.";
        assert_eq!((done.scrubbed.as_str(), done.redactions_count), (left, 1));
        assert_eq!(done.redacted_categories, ["private_key"]);
    }
}

/// What a tool wrote is often cut off, and with it the last line of a key.
#[test]
fn a_key_that_was_cut_off_is_taken_out_and_what_follows_it_stays() {
    let row = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7ab12cd34ef56";
    let first = line_of_a_key("BEGIN", "RSA PRIVATE KEY");
    for (text, left) in [
        // At the end of what there is, in the midst of a row.
        (
            format!("{first}\n{row}\n{row}\nab12"),
            "[REDACTED:PRIVATE_KEY]",
        ),
        (
            format!("{first}\r\n{row}\r\n{row}"),
            "[REDACTED:PRIVATE_KEY]",
        ),
        // With more behind it.
        (
            format!("{first}\n{row}\n{row}\n\nThen restart it."),
            "[REDACTED:PRIVATE_KEY]\n\nThen restart it.",
        ),
        (
            format!("{first}\n{row}\n[cut off]"),
            "[REDACTED:PRIVATE_KEY]\n[cut off]",
        ),
        // In a file of settings, with numbers before its rows, quoted, and as one row.
        (
            format!("key: |\n  {first}\n  {row}\n  {row}\nport: 1"),
            "key: |\n  [REDACTED:PRIVATE_KEY]\nport: 1",
        ),
        (
            format!("     1\t{first}\n     2\t{row}\n     3\t{row}\n"),
            "     1\t[REDACTED:PRIVATE_KEY]\n",
        ),
        (
            format!("> {first}\n> {row}\n> {row}\n\nWhose is it?"),
            "> [REDACTED:PRIVATE_KEY]\n\nWhose is it?",
        ),
        (
            format!(r#"{{"key":"{first}\n{row}\n{row}","port":1}}"#),
            r#"{"key":"[REDACTED:PRIVATE_KEY]","port":1}"#,
        ),
        // One under a password says so first.
        (
            format!(
                "{first}\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,AB12\n\n{row}\n{row}\nDone."
            ),
            "[REDACTED:PRIVATE_KEY]\nDone.",
        ),
        // Two of them.
        (
            format!("{first}\n{row}\nand\n{first}\n{row}\nare two."),
            "[REDACTED:PRIVATE_KEY]\nand\n[REDACTED:PRIVATE_KEY]\nare two.",
        ),
    ] {
        let done = scrub_all_but_contact_details(&text);
        assert_eq!(done.scrubbed, left, "{text}");
        assert_eq!(done.redacted_categories, ["private_key"]);
        let again = scrub_all_but_contact_details(&done.scrubbed);
        assert_eq!((again.scrubbed.as_str(), again.redactions_count), (left, 0));
    }
    // A text that says how one begins has none in it.
    for plain in [
        format!("It begins with `{first}`.\nKeep it to yourself."),
        format!("Look for {first}\n\nThe port is 8443 and the path is /etc/example/key.pem."),
        first.clone(),
    ] {
        let done = scrub_egress(&plain);
        assert_eq!(
            (done.scrubbed.as_str(), done.redactions_count),
            (plain.as_str(), 0)
        );
    }
}

#[test]
fn contact_details_stay_only_where_that_is_asked_for_by_name() {
    let text = format!(
        "alice@example.test, +1 202 555 0143, {}, /home/alice/notes, Bearer abcdefgh1234, \
         pod://org-join?code=abc",
        key()
    );
    let all = scrub_egress(&text);
    assert_eq!(all.redactions_count, 6);
    assert_eq!(Scrub::Everything.done(&text), all);
    let less = scrub_all_but_contact_details(&text);
    assert_eq!(less.redactions_count, 4);
    assert!(
        less.scrubbed
            .starts_with("alice@example.test, +1 202 555 0143, [REDACTED:GITHUB_")
    );
    for gone in [key().as_str(), "/home/alice", "abcdefgh1234", "code=abc"] {
        assert!(
            !less.scrubbed.contains(gone) && !all.scrubbed.contains(gone),
            "{gone}"
        );
    }
    assert_eq!(Scrub::AllButContactDetails.done(&text), less);
    // The strict one is what a call that says nothing gets.
    assert_eq!(Scrub::default(), Scrub::Everything);
}

#[test]
fn what_everybody_there_reads_already_is_no_contact_to_take_out() {
    let text = format!("bob@example.test and alice@example.test, {}", key());
    let there = |contact: &str| contact == "bob@example.test";
    let done = Scrub::Everything.done_but_for(&text, &there);
    assert_eq!(
        done.scrubbed,
        "bob@example.test and [REDACTED:EMAIL], [REDACTED:GITHUB_TOKEN]"
    );
    // A key goes wherever it stands.
    let done = Scrub::Everything.done_but_for(&text, &|_| true);
    assert_eq!(
        (done.redactions_count, done.scrubbed.contains(&key())),
        (1, false)
    );
}

#[test]
fn what_was_scrubbed_once_is_not_scrubbed_again() {
    let text = format!("alice@example.test {} /home/alice/x +12025550143", key());
    let once = scrub_egress(&text).scrubbed;
    let again = scrub_egress(&once);
    assert_eq!((again.scrubbed, again.redactions_count), (once, 0));
}

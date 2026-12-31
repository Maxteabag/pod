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
        ("kari_1@post.example.test", "[REDACTED:EMAIL]"),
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

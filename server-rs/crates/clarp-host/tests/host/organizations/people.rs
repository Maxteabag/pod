//! What the others in an organization see of a person. An agent shows its owner a picture, and the
//! organization is brought that very one once they have said yes. Where they told it to do
//! that themselves, they have said it already.

use std::io::Cursor;

use image::{ImageFormat, Rgb, RgbImage};

use super::artifacts::text;
use super::*;

/// Stands behind the picture in the file.
const BEHIND: &str = "canary-video-4410";

/// More than a Host takes in one request.
const LARGE: usize = 17 * 1024 * 1024;

/// A photo of 600 by 400 with a video behind it, as telephones take them, in a file on this
/// computer.
pub(super) fn photo(computer: &Computer) -> String {
    let mut photo = Cursor::new(Vec::new());
    let red = RgbImage::from_pixel(600, 400, Rgb([200, 40, 40]));
    red.write_to(&mut photo, ImageFormat::Jpeg).unwrap();
    let mut photo = photo.into_inner();
    photo.extend(BEHIND.as_bytes());
    photo.resize(LARGE, 0);
    let file = computer.place.root.join("photo.jpg");
    std::fs::write(&file, photo).unwrap();
    file.to_str().unwrap().to_owned()
}

/// How wide and how high a picture is.
pub(super) fn sides(picture: &[u8]) -> (u32, u32) {
    let picture = image::load_from_memory(picture).unwrap();
    (picture.width(), picture.height())
}

#[test]
fn a_person_is_seen_with_the_picture_that_their_agent_showed_them() {
    let alpha = OrgServer::start(ALPHA);
    let alice = Computer::new("people-picture");
    let person = alpha.person("alice", "member");
    joins(&alice, &alpha, &person);
    for agent in ["agent-alice", "agent-second"] {
        alice.agent(agent, Some(ALPHA));
    }

    let taken = photo(&alice);
    let sets = ["pod-admin", "org", "profile", "set", "--avatar", &taken];
    let asked = alice.passes_on("agent-second", "agent-alice", &sets).done();
    assert_eq!(asked["changed"], false, "{asked}");
    let cards = alice.cards("agent-alice");
    assert_eq!((cards.len(), alpha.picture(&person)), (1, None));
    // What the app opens for the owner to look at.
    let shown = format!("/media/{}", text(&asked["picture"]["asset_id"]));
    let shown = fetch(alice.host(), OWNER, "GET", &shown, &[], &[]).body;
    assert_eq!(sides(&shown), (400, 400));
    alice.answers(&cards[0], "accepted");
    wait_for("the picture there", || alpha.picture(&person).is_some());
    assert!(alpha.picture(&person).unwrap() == shown);
    assert!(!alpha.knows(BEHIND));

    // Its owner asks nobody.
    let none = alice.org(&["profile", "set", "--no-avatar", "--org", ALPHA]);
    let none = none.done();
    assert_eq!(none["profile"]["has_avatar"], false, "{none}");
    assert_eq!(alpha.picture(&person), None);

    // Nor does an agent that they tell to do it.
    let set = alice.run("agent-alice", &sets).done();
    assert_eq!(set["changed"], true, "{set}");
    assert!(alpha.picture(&person).unwrap() == shown);
    assert!(alice.cards("agent-alice").is_empty());
}

use clarp_presenter::transcript::user_uploads;

#[test]
fn transcript_user_uploads_follow_the_owning_pane() {
    let name = "u-1234567890abcdef12345678-snow-day.webp";
    let text = format!("**literal** /srv/data/uploads/anna/{name}");
    for session in ["anna", "@peer/anna"] {
        let (caption, images) = user_uploads(&text, session);
        assert_eq!(caption, "**literal**");
        assert_eq!(images[0].name, "snow-day.webp");
        assert_eq!(images[0].route, format!("/upload-image/anna/{name}"));
    }
    let (caption, files) = user_uploads(&text, "bob");
    assert_eq!(caption, "**literal**");
    assert_eq!(files[0].route, format!("/upload-file/anna/{name}"));
}

#[test]
fn file_cards_hide_storage_prefix_and_keep_original_owner() {
    for (ext, badge) in [
        ("m4a", "Audio"),
        ("PDF", "PDF"),
        ("mov", "Video"),
        ("zip", "File"),
    ] {
        let name = format!("u-1234567890abcdef12345678-week-one.{ext}");
        let (caption, files) = user_uploads(
            &format!("Review /home/a/data/uploads/anna/{name}"),
            "@peer/bob",
        );
        assert_eq!(caption, "Review");
        assert_eq!(files[0].name, format!("week-one.{ext}"));
        assert_eq!(files[0].badge, badge);
        assert_eq!(files[0].route, format!("/upload-file/anna/{name}"));
    }
}

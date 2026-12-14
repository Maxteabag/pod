use clarp_presenter::transcript::user_uploads;

#[test]
fn transcript_user_uploads_follow_the_owning_pane() {
    let name = "u-1234567890abcdef12345678-snow-day.webp";
    let text = format!("**literal** /srv/data/uploads/anna/{name}");
    for session in ["anna", "@peer/anna"] {
        let (caption, images) = user_uploads(&text, session);
        assert_eq!(caption, "**literal**");
        assert_eq!(images, [("snow-day.webp".into(), format!("/upload-image/anna/{name}"))]);
    }
    assert_eq!(user_uploads(&text, "bob"), (text.clone(), vec![]));
}

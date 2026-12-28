use super::*;

#[test]
fn retired_judgment_settings_are_inert() {
    let place = Place::new("judgments-retired");
    let host = place.start_in("judgments-token", &[], &[("OPENAI_API_KEY", "synthetic")]);
    let path = "/judgments/settings";
    let initial = host.get(path);
    assert_eq!(initial["settings"]["enabled"], false);
    assert_eq!(initial["settings"]["credential_present"], false);
    assert_eq!(initial["recommended_models"], json!({}));
    assert_eq!(
        host.post(path, json!({"enabled":true,"model":"unused"})),
        initial
    );
    assert_eq!(host.get(path), initial);
}

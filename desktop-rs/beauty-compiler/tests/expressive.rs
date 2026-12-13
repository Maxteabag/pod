//! V1 documents and v2 authoring use the same public parser. These fixtures
//! deliberately do not refer to generated internal types.
use beauty_compiler::{Object, validate};
use serde_json::json;

fn studio() -> Object {
    let mut docs: Vec<Object> =
        serde_json::from_str(include_str!("../../core/src/reading_themes.json")).unwrap();
    docs.remove(0)
}

#[test]
fn existing_documents_can_opt_into_each_visual_axis() {
    for (key, value) in [
        ("composerStyle", "sheet"),
        ("sidebarStyle", "slot"),
        ("stream", "tactile"),
        ("displayFace", "grotesque"),
        ("panelChrome", "hairline"),
        ("texture", "dot-grid"),
    ] {
        let mut doc = studio();
        doc["grammar"][key] = json!(value);
        assert!(validate(doc.clone()).is_ok(), "{key}: {:?}", validate(doc));
        doc["grammar"][key] = json!("misspelled");
        assert!(validate(doc).is_err());
    }
}

#[test]
fn a_legacy_width_infers_chrome_but_contradictions_are_rejected() {
    let mut doc = studio();
    assert!(validate(doc.clone()).is_ok());
    doc["grammar"]["panelChrome"] = json!("borderless");
    doc["grammar"]["stroke"] = json!(2);
    let error = validate(doc).unwrap_err();
    assert!(
        error.contains("stroke") && error.contains("panelChrome"),
        "{error}"
    );
}

#[test]
fn backdrop_must_prove_the_middle_stop_too() {
    let mut doc = studio();
    let dark = doc["window"].clone();
    doc["grammar"]["backdropGradient"] = json!({
        "kind":"radial", "stops":[dark,dark,dark]
    });
    validate(doc.clone()).unwrap();
    doc["grammar"]["backdropGradient"]["stops"][1] = json!("#ffffff");
    assert!(validate(doc).is_err());
}

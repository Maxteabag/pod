//! A selection must remain visible even when the glyph ink does not change.
use beauty_compiler::{Object, parse, validate};
use serde_json::json;

fn draft(selection: &str) -> Object {
    let themes: Vec<Object> =
        serde_json::from_str(include_str!("../../core/src/personalities.json")).unwrap();
    let mut doc = themes.into_iter().find(|t| t["id"] == "zen-dark").unwrap();
    doc.insert("id".into(), json!("custom-selection"));
    doc.insert("selection".into(), json!(selection));
    doc.insert("selectedText".into(), doc["text"].clone());
    doc["grammar"]["stroke"] = json!(1);
    doc["grammar"]["panelChrome"] = json!("hairline");
    accepts(&doc);
    doc
}

fn accepts(doc: &Object) {
    validate(doc.clone()).unwrap();
    parse(&serde_json::to_string(doc).unwrap()).unwrap();
}

fn rejects(doc: &Object, context: &[&str]) {
    let message = validate(doc.clone()).unwrap_err();
    assert_eq!(
        parse(&serde_json::to_string(doc).unwrap()).unwrap_err(),
        message
    );
    for part in ["selection against", "ΔL", "ΔE00"].iter().chain(context) {
        assert!(message.contains(*part), "missing {part} in {message}");
    }
}

fn wash(doc: &mut Object, stops: [&str; 3]) {
    doc["grammar"]["backdropGradient"] = json!({"kind": "linear", "stops": stops});
}

#[test]
fn unchanged_ink_and_a_matching_stop_hide_the_entire_selection() {
    let mut doc = draft("#000028");
    wash(&mut doc, ["#000028"; 3]);
    rejects(&doc, &["window", "backdropGradient.stops[0]", "#000028"]);
}

#[test]
fn passing_stops_can_hide_a_selection_halfway_between_them() {
    let mut doc = draft("#000028");
    for stop in ["#000000", "#000050"] {
        wash(&mut doc, [stop; 3]);
        accepts(&doc);
    }
    // The second segment crosses #000028 at 384/512. The first failing
    // byte can precede the exact match because separation has two floors.
    wash(&mut doc, ["#000000", "#000000", "#000050"]);
    rejects(&doc, &["window", "backdropGradient", "/512"]);
}

#[test]
fn lightness_alone_does_not_prove_selection_visibility() {
    let mut doc = draft("#000028");
    // ΔL 0.04278 passes but ΔE00 is only 7.13.
    wash(&mut doc, ["#000040"; 3]);
    rejects(&doc, &["window", "#000040", "7.13"]);
}

#[test]
fn only_the_last_texture_level_crosses_the_lightness_floor() {
    let mut doc = draft("#00002f");
    wash(&mut doc, ["#000000"; 3]);
    accepts(&doc);
    // ΔL is 0.0410 on #030303 and 0.0313 on the dot centre.
    doc["grammar"]["texture"] = json!("dot-grid");
    rejects(&doc, &["window", "texture", "#040404"]);
}

#[test]
fn translucent_card_can_fail_with_both_opaque_colours_safe() {
    let mut doc = draft("#000028");
    doc["grammar"]["stream"] = json!("bubble");
    doc.insert("bubble".into(), json!("#141414"));
    wash(&mut doc, ["#000000"; 3]);
    accepts(&doc);
    // At 70% over black even ideal rounding gives #0e0e0e, ΔL 0.03862.
    doc["grammar"]["surfaceOpacity"] = json!(0.70);
    rejects(
        &doc,
        &["bubble", "surfaceOpacity", "window", "backdropGradient"],
    );
}

#[test]
fn glass_must_check_mixed_rounding_even_if_both_extrema_pass() {
    let mut doc = draft("#000027");
    doc["grammar"]["stream"] = json!("bubble");
    doc.insert("bubble".into(), json!("#152139"));
    wash(&mut doc, ["#000000"; 3]);
    accepts(&doc);
    // The bounding colours #0e1727 and #0f1829 give ΔE00 8.56 and 8.26.
    // Rounding 70% over black to #0f1728 gives just 7.93.
    doc["grammar"]["surfaceOpacity"] = json!(0.70);
    rejects(
        &doc,
        &["bubble", "surfaceOpacity", "window", "backdropGradient"],
    );
}

#[test]
fn texture_cannot_mix_unrelated_channels_from_different_levels() {
    let mut doc = draft("#000029");
    wash(&mut doc, ["#130140"; 3]);
    // Each of the five actual colours gives ΔE00 >= 8.36. Combining
    // the brightest green with the darkest red and blue would give 7.71.
    doc["grammar"]["texture"] = json!("fine-noise");
    accepts(&doc);
}

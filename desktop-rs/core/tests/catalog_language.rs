//! Use a separate test binary because the current language is process-wide.
use clarp_core::{
    catalog::{Tier, efforts_for_model, models_for_backend},
    i18n,
};
use serde_json::json;

#[test]
fn launch_choices_translate_generated_labels_and_keep_the_wire_values() {
    let options = json!({"providers": {"demo": {
        "models": [{"id":"high", "label":"High"}],
        "supported_efforts":["minimal","low","medium","high","xhigh","custom"]
    }}});
    let catalog = options.as_object().unwrap();
    i18n::set_current("nb");
    let models = models_for_backend(catalog, "demo");
    assert_eq!(models[0], json!({"id":"","label":"Standard"}));
    assert_eq!(models[1], json!({"id":"high","label":"High"}));
    let collision = json!({"providers": {"demo": {
        "label":"Demo", "models":[{"id":"kept", "label":"Standard"}]
    }}});
    assert_eq!(
        models_for_backend(collision.as_object().unwrap(), "demo"),
        [
            json!({"id":"", "label":"Standard (Demo)"}),
            json!({"id":"kept", "label":"Standard"})
        ]
    );
    let efforts = efforts_for_model(catalog, "demo", "high");
    let pairs: Vec<_> = efforts
        .iter()
        .map(|item| {
            (
                item["id"].as_str().unwrap(),
                item["label"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        pairs,
        [
            ("", "Standard"),
            ("minimal", "Minimal"),
            ("low", "Lav"),
            ("medium", "Middels"),
            ("high", "Høy"),
            ("xhigh", "Ekstra høy"),
            ("custom", "Custom")
        ]
    );
    let tier = Tier {
        efforts: vec!["high".into()],
        ..Tier::default()
    };
    assert_eq!(tier.effort_choices()[0], efforts[4]);
    i18n::set_current("en");
    assert_eq!(models_for_backend(catalog, "demo")[0]["label"], "Default");
    assert_eq!(
        efforts_for_model(catalog, "demo", "high")[4]["label"],
        "High"
    );
}

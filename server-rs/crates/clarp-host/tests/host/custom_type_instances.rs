//! A type made of fields (`ArtifactTypeSpec`) is a definition with a form. No app draws an
//! artifact of one, so the Host files none: neither under the type's own name nor as a
//! `native_ui` artifact of it. A Host that begins to must check what it is given with
//! `clarp_artifacts::custom_types::validate_instance_payload` first
//! (docs/architecture/custom-artifact-types.md).

use super::*;

#[test]
fn no_artifact_of_a_type_made_of_fields_is_filed() {
    let place = Place::new("custom-type-instances");
    let host = place.start_with("", &[]);
    let session = host.new_agent("Lab");
    let invoice = clarp_artifacts::custom_types::starter_template("invoice").unwrap();
    let invoice = serde_json::to_value(&invoice).unwrap();
    let (status, saved) = host.ask("POST", "/artifact-types", Some(&invoice));
    assert_eq!(status, 201, "{saved}");

    // Not even with values its fields would refuse.
    let values = json!({ "no_such_field": true });
    for body in [
        json!({ "session": session, "type": "invoice", "title": "Bill", "payload": values }),
        json!({ "session": session, "type": "native_ui", "title": "Bill",
                "payload": { "type_id": "invoice", "data": values } }),
    ] {
        let (status, said) = host.ask("POST", "/artifacts", Some(&body));
        assert!((400..500).contains(&status), "{status} {said}");
    }
    assert_eq!(host.get("/artifacts")["artifacts"], json!([]));
}

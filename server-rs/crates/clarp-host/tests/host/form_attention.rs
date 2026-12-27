//! An HTML form waits for its user in Updates while a request asks for it, and not because it
//! is a form. The apps list what blocks under "Needs your response", and archive what is there
//! for review when its chat opens.

use super::*;

pub(super) const PICK: &str = r#"{"type":"object","properties":{"choice":{"type":"string"}}}"#;

/// A form as an agent publishes it, or a page that takes no answers where `schema` is null.
pub(super) fn publish_form(host: &Host, session: &str, id: &str, schema: Value) {
    let mut payload = json!({"version":"1","content":"<p>Plan</p>"});
    if schema.is_null() {
        payload["read_only"] = json!(true);
    } else {
        payload["answer_schema"] = schema;
    }
    let body = json!({"session":session,"type":"html_form","artifact_id":id,
        "title":id,"status":"ready","payload":payload});
    let (status, made) = host.ask("POST", "/artifacts", Some(&body));
    assert_eq!(status, 201, "{made}");
}

pub(super) fn submit_form(host: &Host, form: &str, id: &str, undo_ms: u64) {
    let answers = json!({"version":"1","submission_id":id,"undo_ms":undo_ms,
        "answers":{"choice":"yes"}});
    let path = format!("/artifacts/{form}/submit");
    let (status, receipt) = host.ask("POST", &path, Some(&answers));
    assert_eq!(status, 200, "{receipt}");
}

/// Where each artifact stands in Updates, by its id.
pub(super) fn buckets(host: &Host) -> std::collections::BTreeMap<String, String> {
    let of = |row: &Value, key: &str| row[key].as_str().unwrap().to_string();
    let page = host.get("/attention/inbox?representation=summary-v1");
    let rows = page["artifacts"].as_array().unwrap().iter();
    rows.map(|row| (of(row, "artifact_id"), of(row, "attention_bucket")))
        .collect()
}

#[test]
fn a_form_blocks_while_a_request_asks_for_it_and_its_answers_close_the_request() {
    let place = Place::new("form-attention");
    let host = place.start();
    let session = host.new_agent("Planner");
    let pick: Value = serde_json::from_str(PICK).unwrap();
    publish_form(&host, &session, "a-plan", pick.clone());
    publish_form(&host, &session, "b-cockpit", pick);
    publish_form(&host, &session, "c-report", Value::Null);
    let quiet = buckets(&host);
    assert_eq!(quiet.len(), 3);
    assert!(quiet.values().all(|bucket| bucket == "review"), "{quiet:?}");

    let ask = json!({"session":session,"title":"Choose","question":"Which one?",
        "response_type":"text_input","payload":{"form_artifact_id":"a-plan"}});
    let (status, asked) = host.ask("POST", "/decisions", Some(&ask));
    assert_eq!(status, 201, "{asked}");
    let card = || host.get("/attention?decision_format=2");
    let waits = || {
        let card = card();
        let buckets = buckets(&host);
        assert_eq!(card["count"], 1, "{card}");
        assert_eq!(card["items"][0]["form_artifact_id"], "a-plan");
        assert_eq!(buckets["a-plan"], "blocking");
        assert_eq!(buckets["b-cockpit"], "review");
    };
    waits();

    submit_form(&host, "a-plan", "submission-taken-back", 5_000);
    assert_eq!(card()["count"], 0);
    assert_eq!(buckets(&host), quiet);
    let id = asked["artifact"]["artifact_id"].as_str().unwrap();
    let closed = &host.get(&format!("/artifacts/{id}"))["artifact"]["decision"];
    assert_eq!(
        (&closed["status"], &closed["delivery_pending"]),
        (&json!("answered"), &json!(false))
    );

    let undo = "/artifacts/a-plan/submissions/submission-taken-back/undo";
    let (status, undone) = host.ask("POST", undo, Some(&json!({})));
    assert_eq!(status, 200, "{undone}");
    waits();
    submit_form(&host, "a-plan", "submission-for-good", 0);
    assert_eq!(card()["count"], 0);
    assert_eq!(buckets(&host), quiet);
}

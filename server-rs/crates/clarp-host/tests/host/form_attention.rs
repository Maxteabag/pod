//! An HTML form waits for its user in Updates until it is answered. The apps list what blocks
//! under "Needs your response", and archive what is there for review when its chat opens.

use super::*;

#[test]
fn an_unanswered_form_blocks_until_it_is_answered_and_again_when_the_answers_are_taken_back() {
    let place = Place::new("form-attention");
    let host = place.start();
    let session = host.new_agent("Planner");
    let publish = |id: &str, more: Value| {
        let mut payload = json!({"version":"1","content":"<p>Plan</p>"});
        let fields = payload.as_object_mut().unwrap();
        fields.extend(more.as_object().unwrap().clone());
        let body = json!({"session":session,"type":"html_form","artifact_id":id,
            "title":id,"status":"ready","payload":payload});
        let (status, made) = host.ask("POST", "/artifacts", Some(&body));
        assert_eq!(status, 201, "{made}");
    };
    let schema = json!({"type":"object","properties":{"choice":{"type":"string"}}});
    publish("a-plan", json!({"answer_schema":schema}));
    publish("b-report", json!({"read_only":true}));
    // A page that takes no answers has none to wait for, whether or not it says it is a report.
    let nothing = json!({"type":"object","properties":{},"additionalProperties":false});
    publish("c-page", json!({"answer_schema":nothing}));

    let buckets = || -> Vec<(String, String)> {
        let of = |row: &Value, key: &str| row[key].as_str().unwrap().to_string();
        let page = host.get("/attention/inbox?representation=summary-v1");
        let rows = page["artifacts"].as_array().unwrap().iter();
        rows.map(|row| (of(row, "artifact_id"), of(row, "attention_bucket")))
            .collect()
    };
    let pair = |id: &str, bucket: &str| (id.to_string(), bucket.to_string());
    let waiting = [
        pair("a-plan", "blocking"),
        pair("b-report", "review"),
        pair("c-page", "review"),
    ];
    let answered = waiting.clone().map(|(id, _)| (id, "review".to_string()));
    assert_eq!(buckets(), waiting);

    let submit = |id: &str, undo_ms: u64| {
        let answers = json!({"version":"1","submission_id":id,"undo_ms":undo_ms,
            "answers":{"choice":"yes"}});
        let (status, receipt) = host.ask("POST", "/artifacts/a-plan/submit", Some(&answers));
        assert_eq!(status, 200, "{receipt}");
    };
    submit("submission-taken-back", 5_000);
    assert_eq!(buckets(), answered);
    let undo = "/artifacts/a-plan/submissions/submission-taken-back/undo";
    let (status, undone) = host.ask("POST", undo, Some(&json!({})));
    assert_eq!(status, 200, "{undone}");
    assert_eq!(buckets(), waiting);
    submit("submission-for-good", 0);
    assert_eq!(buckets(), answered);
}

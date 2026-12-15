use super::*;

#[derive(Clone)]
pub(super) struct Arrival {
    pub chatter: String,
    pub model: String,
    pub user_messages: usize,
    pub began: Instant,
    pub ended: Instant,
    pub total: u64,
}

pub(super) async fn start(
    arrivals: Arc<Mutex<Vec<Arrival>>>,
    expected_model: &'static str,
) -> (String, JoinHandle<()>) {
    serve(Router::new().route("/v1/chat/completions", post(
        move |headers: HeaderMap, Json(body): Json<Value>| {
            let arrivals = arrivals.clone();
            async move {
                assert_eq!(headers[header::AUTHORIZATION], format!("Bearer {SECRET}"));
                let messages = body["messages"].as_array().unwrap();
                let count = |text: &str| {
                    static BPE: OnceLock<tiktoken_rs::CoreBPE> = OnceLock::new();
                    BPE.get_or_init(|| tiktoken_rs::cl100k_base().unwrap()).encode_ordinary(text).len() as u64
                };
                let last = messages.last().unwrap()["content"].as_str().unwrap_or("");
                let model = body["model"].as_str().unwrap();
                assert_eq!(model, expected_model, "gateway forwarded to the wrong tier endpoint");
                let input = serde_json::from_str::<Value>(last).ok()
                    .filter(|json| json["open_intentions"].is_array());
                let (output, observed) = if let Some(input) = input {
                    let rows = input["messages"].as_array().unwrap();
                    let users: Vec<_> = rows.iter().filter(|r| r["role"] == "user").collect();
                    let chatter = users.iter().map(|r| r["text"].as_str().unwrap()).collect::<Vec<_>>().join(" ");
                    let id = &input["open_intentions"][0]["id"];
                    let reply_has_receipt = rows.iter().any(|r| r["role"] == "assistant"
                        && r["text"].as_str().is_some_and(|s| s.contains(RECEIPT)));
                    let answer = if chatter.contains("verify") || (reply_has_receipt && !id.is_null()) {
                        json!({"action":"verify_done", "id":id, "evidence":RECEIPT})
                    } else if chatter.contains("refine") {
                        json!({"action":"refine_merge", "id":id, "summary":"Include the desktop trace."})
                    } else if !id.is_null() {
                        json!({"action":"set_state", "id":id, "state":"in_progress"})
                    } else if !users.is_empty() {
                        json!({"action":"create", "title":"Investigate the module sandbox", "summary":chatter})
                    } else {
                        json!({"action":"ignore"})
                    };
                    let began = Instant::now();
                    sleep(Duration::from_millis(450)).await;
                    let ended = Instant::now();
                    (answer.to_string(), Some((chatter, users.len(), began, ended)))
                } else if last.contains("evidence please") {
                    (RECEIPT.to_string(), None)
                } else {
                    ("I'll do it after the tests are ready.".into(), None)
                };
                let prompt: u64 = messages.iter().map(|m| count(&m["content"].to_string())).sum();
                let completion = count(&output);
                let usage = json!({"prompt_tokens":prompt,"completion_tokens":completion,
                    "total_tokens":prompt+completion,"prompt_tokens_details":{"cached_tokens":0}});
                if let Some((chatter, user_messages, began, ended)) = observed {
                    arrivals.lock().unwrap().push(Arrival {
                        chatter, user_messages, model:model.into(), began, ended, total:prompt+completion,
                    });
                }
                if body["stream"] == true {
                    let chunk = json!({"choices":[{"index":0,"delta":{"content":output},"finish_reason":"stop"}]});
                    let bill = json!({"choices":[],"usage":usage});
                    return (
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        format!("data: {chunk}\n\ndata: {bill}\n\ndata: [DONE]\n\n"),
                    ).into_response();
                }
                Json(json!({"id":"fixture","model":model,
                    "choices":[{"message":{"role":"assistant","content":output}}],"usage":usage}))
                    .into_response()
            }
        },
    ))).await
}

pub(super) const RECEIPT: &str = "Verified 12 tests passed at commit ab123456.";

//! To join an organization whose calls are made into text is the yes to that, for whoever joined
//! below the text that says so. What a yes is good for in a call is in `consent.rs`.
use super::*;
use crate::idp::Idp;

const TEXT: &str =
    "Calls in this organization are turned into text. Both people in a call can read \
    it, and so can the agents they allow. The speech engine is the organization's own or a service \
    that it chooses. By joining you agree to this. You can turn it off for yourself later in \
    Account.";

/// An organization with calls that nobody is in yet.
fn empty(engine: Option<Locality>) -> Org {
    let mut state = AppState::new_in_memory("org-alpha").unwrap();
    state.calls = Some(Arc::new(sfu::calls(&Arc::default(), engine)));
    Org::over(state)
}

/// What an app says that showed the text above the button.
fn shown() -> Value {
    json!({"transcription_text_version":2})
}

/// Somebody new, whose app also says this.
async fn joins(org: &Org, by: &Person, name: &str, invited: Value, said: &Value) -> Person {
    let code = org.code(by, name, invited).await;
    let mut body = json!({"code":code,"device_name":"phone","device_kind":"app"});
    merge(&mut body, said.clone());
    let joined = org.post("/v1/auth/join", &Person::nobody(), body).await;
    signed_in(&joined.is(200))
}

/// What an app is told that nobody is signed in to yet.
async fn announced(org: &Org) -> Option<Value> {
    let health = org.get("/healthz", &Person::nobody()).await;
    assert_eq!(health["ok"], true);
    health.get("transcription").cloned()
}

fn answers(org: &Org) -> Value {
    org.look("SELECT count(*) FROM transcription_consents")
}

#[tokio::test]
async fn whoever_joins_below_the_text_has_agreed_to_it() {
    let org = empty(Some(Locality::Local));
    let told = json!({"text_version":2,"locality":"local"});
    assert_eq!(announced(&org).await, Some(told));

    let mut first = json!({"bootstrap_token":"test-bootstrap-token","display_name":"carol",
        "email":"carol@example.test","device_name":"carol phone","device_kind":"app"});
    merge(&mut first, shown());
    let nobody = Person::nobody();
    let carol = signed_in(&org.post("/v1/auth/bootstrap", &nobody, first).await.is(200));
    let alice = joins(&org, &carol, "alice", json!({}), &shown()).await;
    // The company's directory entered dave before he came. He joins all the same.
    let scim = org.post("/v1/auth/scim/token", &carol, json!({})).await;
    let mut directory = Person::nobody();
    directory.token = text(&scim.is(201)["token"]);
    let made = json!({"userName":"dave@example.test","displayName":"dave",
        "externalId":"dave-at-idp"});
    org.post("/scim/v2/Users", &directory, made).await.is(201);
    let idp = Idp::of(&org, &carol).await;
    let dave = idp.sign_in_saying(&org, "dave", json!({}), shown()).await;
    let bob = idp.sign_in_saying(&org, "bob", json!({}), shown()).await;
    let [dave, bob] = [dave, bob].map(|came| signed_in(&came.is(200)));
    for who in [&carol, &alice, &bob, &dave] {
        let said = org.get(STANDING, who).await;
        let said = (&said["answer"], &said["text_version"], &said["locality"]);
        assert_eq!(said, (&json!("always"), &json!(2), &json!("local")));
    }

    // So nobody is asked anything in a call.
    let calls = format!("/v1/rooms/{}/calls", open(&org, &alice, &bob).await);
    let call = json!({"media":"audio","client_nonce":"first"});
    let call = org.post(&calls, &alice, call).await.is(201);
    let answer = format!("/v1/calls/{}/answer", text(&call["call"]["call_id"]));
    let call = org.post(&answer, &bob, json!({})).await.is(200)["call"].take();
    assert_eq!(call["transcript_state"], "waiting");
    for person in call["people"].as_array().unwrap() {
        assert_eq!(person["consent_source"], "standing");
    }
}

#[tokio::test]
async fn who_has_not_seen_it_or_was_here_before_joins_and_has_agreed_to_nothing() {
    let org = empty(Some(Locality::Local));
    let carol = org.found("carol").await;
    for (n, said) in [
        json!({}),
        json!({"transcription_text_version":1}),
        json!({"transcription_text_version":3}),
        json!({"transcription_text_version":"2"}),
        json!({"transcription_text_version":null}),
        // A Host is nobody's answer, and an app from before does not say what it is.
        json!({"transcription_text_version":2,"device_kind":"host"}),
        json!({"transcription_text_version":2,"device_kind":null}),
    ]
    .iter()
    .enumerate()
    {
        joins(&org, &carol, &format!("person-{n}"), json!({}), said).await;
        assert_eq!(answers(&org), 0, "{said}");
    }
    // A guest calls nobody, and there is nothing to ask them.
    let guest = json!({"role":"external_guest"});
    let guest = joins(&org, &carol, "guest", guest, &shown()).await;
    let asked = org.get(STANDING, &guest).await;
    let said = json!([asked["answer"], asked["available"], asked["reason"]]);
    assert_eq!(said, json!([null, false, "not_for_guests"]));
    // The code went to an administrator, who may not answer for her.
    let alice = org.join(&carol, "alice", json!({})).await;
    joins(&org, &carol, "alice", json!({}), &shown()).await;
    assert_eq!(answers(&org), 0);
    let off = json!({"answer":"off","text_version":2});
    org.ask("PUT", STANDING, &alice).json(off).await.is(200);
    joins(&org, &carol, "alice", json!({}), &shown()).await;
    assert_eq!(org.get(STANDING, &alice).await["answer"], "off");
}

#[tokio::test]
async fn where_no_call_is_made_into_text_nobody_is_told_so_or_agrees_to_it() {
    for (engine, rule) in [
        (None, json!({})),
        (Some(Locality::Local), json!({"call_transcription":"off"})),
        // The engine is one outside, and nothing that is said may go there.
        (Some(Locality::Hosted), json!({"require_local_stt":true})),
    ] {
        let org = empty(engine);
        let carol = org.found("carol").await;
        let mut policy = json!({"rules":[],"data_classification":"internal"});
        merge(&mut policy, rule.clone());
        let put = org.ask("PUT", "/v1/policies/org", &carol);
        put.json(policy).await.is(200);
        assert_eq!(announced(&org).await, None, "{rule}");
        joins(&org, &carol, "alice", json!({}), &shown()).await;
        assert_eq!(answers(&org), 0, "{rule}");
        let page = org.read("/join", &Person::nobody()).await;
        let page = String::from_utf8(page.body.to_vec()).unwrap();
        assert!(!page.contains("turned into text"), "{rule}");
    }
}

#[tokio::test]
async fn the_page_of_an_invitation_says_it_above_the_button() {
    let org = empty(Some(Locality::Hosted));
    let told = json!({"text_version":2,"locality":"hosted"});
    assert_eq!(announced(&org).await, Some(told));
    let page = org.read("/join", &Person::nobody()).await;
    let html = std::str::from_utf8(&page.body).unwrap();
    let said = html.find(&format!("<p>{TEXT}</p>"));
    let button = html.find(r#"<a id="open""#);
    assert!(said.is_some() && said < button, "{html}");
    // It is the same page but for that, with the same script, which its policy lets run.
    let plain = Org::memory().read("/join", &Person::nobody()).await;
    let policy = "content-security-policy";
    assert_eq!(page.header(policy), plain.header(policy));
    let without = html.replace(&format!("<p>{TEXT}</p>\n"), "");
    assert_eq!(without.as_bytes(), plain.body);
}

#![allow(clippy::unwrap_used)]
use pod_provider::{
    gateway::{Gateway, Route},
    ledger::CreditLedger,
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tracing::{
    Event, Metadata, Subscriber,
    span::{Attributes, Id, Record},
};

struct Capture(Arc<Mutex<String>>);
impl Subscriber for Capture {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, attrs: &Attributes<'_>) -> Id {
        self.0.lock().unwrap().push_str(&format!("{attrs:?}"));
        Id::from_u64(1)
    }
    fn record(&self, _: &Id, values: &Record<'_>) {
        self.0.lock().unwrap().push_str(&format!("{values:?}"))
    }
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, event: &Event<'_>) {
        self.0.lock().unwrap().push_str(&format!("{event:?}"))
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}
#[test]
fn settlement_releases_unused_hold_and_traces_only_usage() {
    let route: Route = toml::from_str(
        r#"
 driver="loopback"
 rates={input_tokens=3,output_tokens=5}
 limits={input_tokens=10,output_tokens=10}
 fixture={input_tokens=2,output_tokens=1}
 margin_bps=1250
 budget_micros=90
 "#,
    )
    .unwrap();
    let path = std::env::temp_dir().join(format!(
        "podprov-e2e-meter-{}-{}",
        std::process::id(),
        time::OffsetDateTime::now_utc().unix_timestamp_nanos()
    ));
    let ledger = CreditLedger::open(&path).unwrap();
    ledger.credit("account", "seed", 90).unwrap();
    let gateway = Gateway::new(HashMap::from([("messages".into(), route)])).unwrap();
    let logs = Arc::new(Mutex::new(String::new()));
    tracing::subscriber::with_default(Capture(logs.clone()), || {
        gateway
            .proxy(
                &ledger,
                "account",
                "messages",
                &Default::default(),
                "prompt-needle".into(),
            )
            .unwrap();
    });
    let trace = logs.lock().unwrap();
    assert!(trace.contains("cost_micros"));
    assert!(!trace.contains("prompt-needle") && !trace.contains("loopback-response"));
    let balance = CreditLedger::open(&path)
        .unwrap()
        .balance("account")
        .unwrap();
    assert_eq!(balance.balance_micros, 77);
    assert_eq!(balance.recent[0].cost_micros, 13);
    assert_eq!(balance.recent[0].usage.input_tokens, 2);
    std::fs::remove_file(path).unwrap();
}

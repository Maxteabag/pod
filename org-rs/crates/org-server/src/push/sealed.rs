//! For a phone that gave a key: whatever names somebody or says something goes to it sealed, so
//! that it can be read there, and by nobody on the way.
use org_core::push::seal;
use serde_json::{json, Map, Value};

/// What stays readable: of which kind it is, where it belongs, and how it is shown.
const READABLE: [&str; 10] = [
    "aps",
    "kind",
    "org_id",
    "origin",
    "device_id",
    "room_id",
    "seq",
    "call_id",
    "id",
    "expires_at",
];

/// What a push of this kind is about, and what a phone shows that cannot open it: the key of the
/// words, and the words.
fn outside(kind: &str) -> [&'static str; 3] {
    match kind {
        "org-message" => ["seq", "message_sealed", "New message"],
        "org-call-missed" => ["call_id", "call_missed_sealed", "Missed call"],
        "org-attention" => [
            "id",
            "attention_sealed",
            "Your organization needs attention",
        ],
        // For a ring the phone has words of its own.
        _ => ["call_id", "call_ringing_sealed", "Incoming call"],
    }
}

fn text(fields: &Map<String, Value>, name: &str) -> String {
    match fields.get(name) {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    }
}

/// Seals a push with this key.
pub(super) fn seal_push(payload: &mut Value, key: &str) {
    let Some(fields) = payload.as_object_mut() else {
        return;
    };
    let mut inside = Map::new();
    fields.retain(|name, value| {
        let stays = READABLE.contains(&name.as_str());
        if !stays {
            inside.insert(name.clone(), value.take());
        }
        stays
    });
    let [what, words, english] = outside(&text(fields, "kind"));
    if let Some(aps) = fields.get_mut("aps") {
        if let Value::Object(alert) = aps["alert"].take() {
            inside.extend(alert);
        }
        aps["alert"] = json!({ "body": english });
        fields.insert(
            "body_loc_key".to_string(),
            json!(format!("notify.body.{words}")),
        );
    }
    let about = ["kind", "org_id", "device_id", what].map(|name| text(fields, name));
    match seal(key, &about.join("\n"), &Value::Object(inside)) {
        Some(sealed) => {
            fields.insert("sealed".to_string(), json!(sealed));
        }
        // It was good when the phone gave it. What the phone shows then names nobody.
        None => eprintln!("could not seal what a phone is told"),
    }
}

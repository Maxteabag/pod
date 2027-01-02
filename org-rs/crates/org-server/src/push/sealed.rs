//! What names somebody or says something is read by nobody on the way. To a phone that gave a key
//! it goes sealed. To an Android phone it does not go at all.
use org_core::push::{seal, Kind, Notification};
use serde_json::{json, Map, Value};

/// What anybody may read: of which kind it is, and where it belongs.
const IDS: [&str; 8] = [
    "kind",
    "org_id",
    "device_id",
    "room_id",
    "seq",
    "call_id",
    "id",
    "expires_at",
];
/// How it is shown, and the address at which the app knows this organization.
const SHOWN: [&str; 2] = ["aps", "origin"];

/// What a push of this kind is about, and what a phone shows that cannot open it: the key of the
/// words, and the words.
fn outside(kind: &str) -> [&'static str; 3] {
    match kind {
        "org-message" => ["seq", "message_sealed", "New message"],
        "org-call-missed" => ["call_id", "call_missed_sealed", "Missed call"],
        // For a ring the phone has words of its own.
        "org-call" | "org-call-alert" => ["call_id", "call_ringing_sealed", "Incoming call"],
        _ => [
            "id",
            "attention_sealed",
            "Your organization needs attention",
        ],
    }
}

/// For an Android phone. Its app asks this server for the rest, at the address that it has kept:
/// none is in the push, so nobody can lead it anywhere else.
pub(super) fn only_ids(push: &mut Notification) {
    push.push_type = Kind::Data;
    if let Some(fields) = push.payload.as_object_mut() {
        fields.retain(|name, _| IDS.contains(&name.as_str()));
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
        let stays = IDS.iter().chain(&SHOWN).any(|known| known == name);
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

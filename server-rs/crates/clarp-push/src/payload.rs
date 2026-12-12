//! Limit the serialized alert after adding every device-specific field.
//! Counting characters misses UTF-8, JSON escaping and the signed portrait URL.

use serde_json::{Value, json};

const MAX_BYTES: usize = 4096;

fn fits(value: &Value) -> bool {
    value.to_string().len() <= MAX_BYTES
}

fn remove(value: &mut Value, keys: &[&str]) {
    if let Some(fields) = value.as_object_mut() {
        for key in keys {
            fields.remove(*key);
        }
    }
}

/// Keep the original alert whenever possible. If labels do not fit, open
/// the card without buttons rather than offer a truncated choice as an
/// instruction. Routing, revision and ordering fields must remain exact.
pub fn fit_alert(payload: &mut Value) -> bool {
    if payload["aps"]["thread-id"]
        .as_str()
        .is_some_and(|s| s.encode_utf16().count() > 128)
    {
        remove(&mut payload["aps"], &["thread-id"]);
    }
    if fits(payload) {
        return true;
    }
    remove(payload, &["avatar_url", "avatar_custom", "preview_parts"]);
    if fits(payload) {
        return true;
    }
    remove(&mut payload["aps"]["alert"], &["subtitle"]);
    remove(
        payload,
        &[
            "title_loc_key",
            "title_loc_args",
            "body_loc_key",
            "body_loc_args",
        ],
    );
    if fits(payload) {
        return true;
    }
    if payload.get("options").is_some() {
        remove(payload, &["options", "response_type"]);
        remove(&mut payload["aps"], &["category"]);
        if fits(payload) {
            return true;
        }
    }
    remove(payload, &["persona"]);
    remove(&mut payload["aps"]["alert"], &["title"]);
    // A short, non-empty suffix also handles strings full of escaped
    // control characters. Reduce the preview, never the target identity.
    let body = payload["aps"]["alert"]["body"]
        .as_str()
        .unwrap_or("")
        .to_owned();
    let mut end = body.len();
    while end != 0 {
        end = body.floor_char_boundary(end / 2);
        payload["aps"]["alert"]["body"] = json!(format!("{}…", &body[..end]));
        if fits(payload) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question() -> Value {
        json!({"kind":"user-notification","session":"oak","agent_id":"a1","server_instance_id":"one",
            "order_epoch":"before","event_at_ms":50,"event_seq":7,
            "event":"needs_you","decision_id":"d1","revision":4,"response_type":"approval",
            "options":[{"id":"accepted","label":"Ship"},{"id":"rejected","label":"Wait"}],
            "aps":{"alert":{"body":"Continue?"},"category":"decision-approval","sound":"default",
                "interruption-level":"time-sensitive"}})
    }

    #[test]
    fn a_long_signed_portrait_gives_way_before_the_buttons() {
        let mut alert = question();
        let original = alert.clone();
        assert!(fit_alert(&mut alert));
        assert_eq!(alert, original);
        alert["avatar_url"] = json!("x".repeat(4000));
        alert["avatar_custom"] = json!(true);
        assert!(fit_alert(&mut alert));
        assert_eq!(alert, original);
    }

    #[test]
    fn an_oversize_question_keeps_a_safe_open_action_and_the_original_order() {
        let mut alert = question();
        alert["options"][0]["label"] = json!("🧪".repeat(990));
        alert["aps"]["alert"]["body"] = json!("🎵\n\"".repeat(1200));
        alert["aps"]["thread-id"] = json!("🧪".repeat(65));
        assert!(fit_alert(&mut alert));
        assert!(fits(&alert));
        for key in [
            "server_instance_id",
            "agent_id",
            "session",
            "event_seq",
            "decision_id",
            "revision",
        ] {
            assert_eq!(alert[key], question()[key]);
        }
        assert!(alert.get("options").is_none() && alert.get("response_type").is_none());
        assert!(alert["aps"].get("category").is_none() && alert["aps"].get("thread-id").is_none());
        assert_eq!(alert["aps"]["sound"], "default");
        assert_eq!(alert["aps"]["interruption-level"], "time-sensitive");
    }

    #[test]
    fn an_impossible_route_is_never_truncated_to_another_agent() {
        let mut alert = question();
        let id = "x".repeat(MAX_BYTES);
        alert["agent_id"] = json!(id);
        assert!(!fit_alert(&mut alert));
        assert_eq!(alert["agent_id"], id);
    }
}

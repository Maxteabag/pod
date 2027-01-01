use super::{App, Value, json};

pub(super) fn status(app: &App) -> Value {
    let enabled = app.config.contact_pictures;
    let has_key = enabled && app.ears.key("openai").is_some();
    let warning = (enabled && !has_key).then_some(
        "Contact pictures are enabled but no OpenAI key is configured. Configure one or turn off contact pictures."
    );
    json!({"enabled": enabled, "configured": enabled && has_key, "warning": warning})
}

use super::*;

impl Args<'_> {
    pub(super) fn wave2(&mut self, words: &[&str]) -> Result<(String, Value)> {
        let (name, params) = match words {
            ["open", "settings", section] => ("nav.settings_section", json!({"section":section})),
            [
                "open",
                item @ ("artifact" | "decision" | "story" | "dashboard" | "media" | "goal"),
                id,
            ] => return Ok((format!("open.{item}"), json!({"id":id}))),
            ["composer", verb @ ("set" | "append" | "send"), text] => {
                return Ok((format!("composer.{verb}"), json!({"text":text})));
            }
            ["composer", "send"] => ("composer.send", json!({})),
            ["composer", "clear"] => ("composer.clear", json!({})),
            ["chat", "list"] => ("chat.list", json!({})),
            ["chat", "search", query] => ("chat.filter", json!({"query":query})),
            ["chat", "new", rest @ ..] if rest.len() <= 1 => {
                let mut p = json!({});
                if let Some(name) = rest.first() {
                    p["name"] = json!(name);
                } else if let Some(name) = self.flags.remove("name") {
                    p["name"] = json!(name);
                }
                for key in ["backend", "model", "cwd", "persona"] {
                    if let Some(value) = self.flags.remove(key) {
                        p[key] = json!(value);
                    }
                }
                ("chat.new", p)
            }
            [
                "chat",
                verb @ ("pin" | "unpin" | "snooze" | "unsnooze" | "mute" | "unmute" | "archive"
                | "unarchive"),
                session,
            ] => return Ok((format!("chat.{verb}"), json!({"session":session}))),
            [
                "theme-studio",
                verb @ ("open" | "save" | "preview" | "close" | "reset"),
            ] => return Ok((format!("theme_studio.{verb}"), json!({}))),
            ["theme-studio", verb @ ("open" | "preview" | "delete"), id] => {
                return Ok((format!("theme_studio.{verb}"), json!({"theme_id":id})));
            }
            ["theme-studio", "save", name] => ("theme_studio.save", json!({"name":name})),
            ["theme-studio", "set-token", key, value] => (
                "theme_studio.set_token",
                json!({"key":key,"value":scalar(value)}),
            ),
            ["call", "start", session] => ("call.start", json!({"session":session})),
            ["call", verb @ ("status" | "end" | "mute" | "unmute")] => {
                return Ok((format!("call.{verb}"), json!({})));
            }
            ["call", "speaker"] => ("call.speaker_toggle", json!({})),
            [
                "call",
                verb @ ("add" | "hold" | "resume" | "switch" | "remove"),
                session,
            ] => return Ok((format!("call.{verb}_agent"), json!({"session":session}))),
            ["app", "dismiss-sheet"] => ("sheet.dismiss", json!({})),
            ["app", "focus-search"] => ("nav.search_open", json!({})),
            [
                "app",
                verb @ ("check-update" | "apply-update" | "reload" | "copy-diagnostics"),
            ] => return Ok((format!("app.{}", verb.replace('-', "_")), json!({}))),
            _ => return Err(bad(USAGE)),
        };
        Ok((name.into(), params))
    }
}

pub(super) fn filtered(state: &Value, category: Option<&str>, search: Option<&str>) -> Value {
    let query = search.map(str::to_lowercase);
    let commands = schema::catalog(state)
        .iter()
        .filter(|c| {
            category.is_none_or(|name| {
                c["category"]
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case(name))
            }) && query.as_ref().is_none_or(|q| {
                ["id", "category", "description"].iter().any(|key| {
                    c[*key]
                        .as_str()
                        .is_some_and(|s| s.to_lowercase().contains(q))
                })
            })
        })
        .collect::<Vec<_>>();
    json!({"commands":commands})
}

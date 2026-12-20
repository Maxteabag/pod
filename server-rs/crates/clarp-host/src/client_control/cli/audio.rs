use super::*;
use serde_json::Number;

fn number(value: &str, field: &str) -> Result<Number> {
    value.parse().map_err(|_| bad(&format!("invalid {field}")))
}

fn position(value: &str) -> Result<Number> {
    let seconds = number(value, "position")?;
    if seconds.as_f64().is_some_and(|s| s >= 0.0) {
        Ok(seconds)
    } else {
        Err(bad("expected a nonnegative position in seconds"))
    }
}

fn chapter(value: &str) -> Result<u64> {
    value.parse().map_err(|_| bad("invalid chapter index"))
}

impl Args<'_> {
    pub(super) fn playback(&mut self, words: &[&str]) -> Result<(&'static str, Value)> {
        Ok(match words {
            ["play-artifact", id] if !id.trim().is_empty() => {
                let mut params = json!({"id":id});
                if self.number("background", false)? {
                    params["open_player"] = json!(false);
                }
                if let Some(value) = self.flags.remove("position") {
                    params["position_sec"] = json!(position(value)?);
                }
                if let Some(value) = self.flags.remove("chapter") {
                    params["chapter_index"] = json!(chapter(value)?);
                }
                if let Some(value) = self.flags.remove("speed") {
                    let speed = number(value, "speed")?;
                    if speed.as_f64().is_none_or(|s| s <= 0.0) {
                        return Err(bad("expected a positive playback speed"));
                    }
                    params["speed"] = json!(speed);
                }
                ("audio.play_artifact", params)
            }
            ["pause"] => ("audio.pause", json!({})),
            ["resume"] => ("audio.resume", json!({})),
            ["stop"] => ("audio.stop", json!({})),
            ["status"] => ("audio.status", json!({})),
            ["seek", value] => ("audio.seek", json!({"position_sec":position(value)?})),
            ["seek"] => {
                let delta = self
                    .flags
                    .remove("delta")
                    .ok_or_else(|| bad("expected SEC or --delta SEC"))?;
                ("audio.seek", json!({"delta_sec":number(delta, "delta")?}))
            }
            ["chapter", index] => ("audio.chapter", json!({"index":chapter(index)?})),
            ["chapter"] => {
                let delta = match (self.flags.remove("next"), self.flags.remove("prev")) {
                    (Some("true"), None) => 1,
                    (None, Some("true")) => -1,
                    _ => return Err(bad("expected INDEX, --next or --prev")),
                };
                ("audio.chapter", json!({"delta":delta}))
            }
            _ => return Err(bad(USAGE)),
        })
    }
}

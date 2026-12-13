//! Independently validate either a single Studio document or an installed
//! preset array. Print proof bounds for authenticating the same rendered UI.
use beauty_compiler::{Object, parse, validate};
use serde_json::{Value, json};
use std::{env, fs};

fn main() -> Result<(), String> {
    let mut reports = vec![];
    for file in env::args_os().skip(1) {
        let source = fs::read_to_string(&file).map_err(|e| format!("{file:?}: {e}"))?;
        let source = source.trim_start_matches('\u{feff}').trim();
        let themes =
            if source.starts_with('[') && serde_json::from_str::<Vec<Value>>(source).is_ok() {
                let items: Vec<Object> = serde_json::from_str(source).map_err(|e| e.to_string())?;
                items
                    .into_iter()
                    .map(validate)
                    .collect::<Result<Vec<_>, _>>()?
            } else {
                vec![parse(source)?]
            };
        for theme in themes {
            let g = theme.grammar;
            reports.push(json!({
                "id": theme.spec["id"], "proof": theme.surfaces,
                "minimumOpacity":theme.window_minimum, "clearance":g.clearance(), "composerRadius":g.composer_radius(),
                "texture":g.texture.token(), "face":g.display_face.family(),
                "chrome":g.panel_chrome.token(), "stream":g.stream.token(),
                "composer":g.composer_style.token(), "sidebar":g.sidebar_style.token(),
            }));
        }
    }
    if reports.is_empty() {
        return Err("Supply at least one theme document".into());
    }
    println!("{}", json!(reports));
    Ok(())
}

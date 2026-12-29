//! Preserve hue as lightness changes. The canvas anchors a directed OKLab
//! surface ladder, leaving room on both sides for the rail and controls.
use super::OMARCHY_ID;
use crate::reading_theme::theme;
use beauty_compiler::{
    Verified,
    color::{Rgb, oklch, parse_rgb, to_srgb},
    validate,
};
use serde_json::Value;

fn hex([r, g, b]: Rgb) -> Value {
    Value::String(format!("#{r:02x}{g:02x}{b:02x}"))
}

// Keep as much of the original chroma as the target tone and sRGB permit.
// Neutral is always in gamut, including at the ends of the ramp.
fn tone(source: Rgb, level: f64, max_chroma: f64) -> Value {
    let (_, c, h) = oklch(source);
    let rgb = (0..=24)
        .rev()
        .find_map(|i| to_srgb(level, c.min(max_chroma) * f64::from(i) / 24., h))
        .expect("neutral tone");
    hex(rgb)
}

pub(super) fn compile(colors: &toml::Table, marker: bool, name: &str) -> Option<Verified> {
    let string = |key: &str| colors.get(key)?.as_str();
    let get = |keys: &[&str]| keys.iter().find_map(|key| parse_rgb(string(key)?));
    let bg = get(&["background", "bg", "color0"])?;
    let fg = get(&["foreground", "fg", "color7"])?;
    let light = match string("mode").or_else(|| string("theme_type")) {
        Some("light") => true,
        Some("dark") => false,
        _ => marker || bg.map(u16::from).iter().sum::<u16>() > 382,
    };
    let accent = get(&["accent", "blue", "color4", "bright_blue", "color12"]).unwrap_or(fg);
    let link = get(&["blue", "color4", "cyan", "color6"]).unwrap_or(accent);
    let muted = get(&["muted", "dark_foreground", "dark_fg", "color8"]).unwrap_or(fg);
    let rail = get(&["dark_background", "dark_bg"]).unwrap_or(bg);
    let raised = get(&["lighter_background", "lighter_bg"]).unwrap_or(bg);
    let selection = get(&["selection", "selection_background"]).unwrap_or(accent);
    let red = get(&["red", "color1", "bright_red", "color9"]);
    let yellow = get(&["yellow", "color3", "bright_yellow", "color11"]);
    let green = get(&["green", "color2", "bright_green", "color10"]);

    // Use the same lifted panels and reading metrics in both polarities.
    let mut spec = theme(if light { "studio-light" } else { "studio-dark" }).clone();
    spec.insert("id".into(), OMARCHY_ID.into());
    spec.insert("label".into(), "Omarchy".into());
    spec.insert("detail".into(), name.into());
    let choose = |dark: f64, day: f64| if light { day } else { dark };
    let raw = oklch(bg).0;
    let canvas = raw.clamp(choose(0.14, 0.956), choose(0.28, 0.974));
    let step = choose(0.031, -0.025);
    let window = if canvas == raw && oklch(bg).1 <= 0.06 {
        hex(bg)
    } else {
        tone(bg, canvas, 0.06)
    };
    let mut set = |role: &str, value| {
        spec.insert(role.into(), value);
    };
    set("background", window.clone());
    set("window", window);
    set("sunken", tone(rail, canvas - step, 0.045));
    set("raised", tone(raised, canvas + step, 0.055));
    set("control", tone(raised, canvas + 2. * step, 0.055));
    set("hover", tone(accent, canvas + 1.7 * step, 0.04));
    set("bubble", tone(accent, canvas + 2.1 * step, 0.065));
    set(
        "dangerSurface",
        tone(red.unwrap_or(bg), canvas + step, 0.05),
    );
    set("shadow", tone(bg, canvas - step, 0.04));
    set("border", tone(muted, choose(0.55, 0.66), 0.045));
    set("rule", tone(muted, canvas + step * 3., 0.035));
    set("selection", tone(selection, choose(0.515, 0.785), 0.10));
    set("selectedText", tone(fg, choose(0.98, 0.18), 0.03));
    set("focus", tone(accent, choose(0.94, 0.29), 0.12));
    set("accentText", tone(bg, choose(0.13, 0.99), 0.02));
    for role in ["text", "chromeText"] {
        set(role, tone(fg, choose(0.97, 0.21), 0.05));
    }
    for role in ["secondary", "mutedText"] {
        set(role, tone(fg, choose(0.875, 0.39), 0.05));
    }
    set("faintText", tone(muted, choose(0.835, 0.45), 0.04));

    // A terminal palette can use the same color for every signal. Try its
    // hues first, then borrow a proven signal group. Keep the desktop's
    // accent and link hues, increasing contrast if they collide with danger.
    let groups = if light {
        ["arctic-glass", "zen-light", "monochrome-zen"]
    } else {
        ["obsidian-frost-dark", "aurora-prism", "teenage-tactile"]
    };
    let signals = [
        ("danger", red, choose(0.825, 0.32)),
        ("warning", yellow, choose(0.935, 0.47)),
        ("success", green, choose(0.915, 0.435)),
    ];
    for (level, chroma) in [(choose(0.845, 0.47), 0.16), (choose(0.87, 0.415), 0.10)] {
        spec.insert("accent".into(), tone(accent, level, chroma));
        spec.insert("link".into(), tone(link, level, chroma));
        for group in std::iter::once(None).chain(groups.map(Some)) {
            for (role, source, level) in signals {
                let value = match (group, source) {
                    (None, Some(source)) => tone(source, level, 0.17),
                    _ => theme(group.unwrap_or(groups[0]))[role].clone(),
                };
                spec.insert(role.into(), value);
            }
            if let Ok(verified) = validate(spec.clone()) {
                return Some(verified);
            }
        }
    }
    // If both a link and an accent still read as errors, keep the
    // desktop tint on the panels and focus ring and use one intact set
    // of accessible inks. Never publish an unverified combination.
    let ink = theme(if light { "arctic-glass" } else { "teams-dark" });
    for role in ["accent", "link", "danger", "warning", "success"] {
        spec.insert(role.into(), ink[role].clone());
    }
    validate(spec).ok()
}

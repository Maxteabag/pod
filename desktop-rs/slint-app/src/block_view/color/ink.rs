//! Resolve each token role once per source block against the actual code surface.
use beauty_compiler::{
    color::{Rgb, apca, contrast},
    readability::Tier,
};
use slint::Color;

fn opaque(color: Color) -> Option<Rgb> {
    (color.alpha() == 255).then(|| [color.red(), color.green(), color.blue()])
}

/// Return no override when the surface cannot be proven opaque or the
/// candidate would need to revert entirely to the ordinary foreground.
pub(super) fn source_ink(role: Color, text: Color, surface: Color) -> Option<Rgb> {
    let background = opaque(surface)?;
    let ink = opaque(role)?;
    let body = opaque(text)?;
    let (lc, ratio) = Tier::Body.minimum();
    let readable = |rgb| contrast(rgb, background) >= ratio && apca(rgb, background).abs() >= lc;
    // Test the rounded bytes the renderer receives, including the original
    // role. If already readable the palette value stays exact.
    for step in 0..16_u16 {
        let mixed = std::array::from_fn(|i| {
            let a = u16::from(ink[i]);
            let b = u16::from(body[i]);
            ((a * (16 - step) + b * step + 8) / 16) as u8
        });
        if mixed == body {
            break;
        }
        if readable(mixed) {
            return Some(mixed);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_colors_retain_body_readability_across_presets() {
        let (lc, ratio) = Tier::Body.minimum();
        for theme in clarp_core::reading_theme::themes() {
            let color = |name: &str| crate::view::color(theme[name].as_str().unwrap()).unwrap();
            let surface = color("sunken");
            let body = color("text");
            let background = opaque(surface).unwrap();
            for key in ["accent", "success", "warning", "mutedText", "link"] {
                let role = color(key);
                let rgb = source_ink(role, body, surface).unwrap_or_else(|| opaque(body).unwrap());
                let acceptable = |value| {
                    contrast(value, background) >= ratio && apca(value, background).abs() >= lc
                };
                assert!(acceptable(rgb), "{} {key}", theme["id"]);
                let original = opaque(role).unwrap();
                if acceptable(original) {
                    assert_eq!(rgb, original);
                }
            }
        }
    }

    #[test]
    fn unproven_code_colors_keep_the_native_foreground() {
        let black = Color::from_rgb_u8(0, 0, 0);
        let white = Color::from_rgb_u8(255, 255, 255);
        assert_eq!(source_ink(white, white, black), None);
        assert_eq!(source_ink(black, black, black), None);
        assert_eq!(source_ink(white, black, Color::default()), None);
        assert_eq!(source_ink(Color::default(), white, black), None);
    }
}

//! Byte-exact Slint inputs. The desktop can apply a compiled palette without
//! looking up JSON keys or decoding individual colors on every refresh.
use crate::{Object, color, color::Rgb};

macro_rules! channels {
    ($($name:ident => $key:literal),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct Paint {
            $(pub $name: [u8; 4],)+
            pub count_surface: [u8; 4],
            pub count_text: [u8; 4],
        }

        impl Paint {
            pub const KEYS: &'static [&'static str] = &[$($key),+];

            pub(crate) fn compile(spec: &Object) -> Result<Self, String> {
                let rgb = |key: &str| color::parse_rgb(spec[key].as_str().unwrap()).unwrap();
                let (fill, ink) = passive_count(rgb("sunken"), rgb("raised"), rgb("mutedText"));
                check_count(rgb("sunken"), fill, ink)?;
                let opaque = |[r, g, b]: Rgb| [255, r, g, b];
                Ok(Self {
                    $($name: argb(spec[$key].as_str().expect("verified color")),)+
                    count_surface: opaque(fill),
                    count_text: opaque(ink),
                })
            }

            pub(crate) fn emit(&self, code: &mut String) {
                use std::fmt::Write;
                code.push_str("Paint {\n");
                $(writeln!(code, "{}: {:?},", stringify!($name), self.$name).unwrap();)+
                writeln!(code, "count_surface: {:?}, count_text: {:?},", self.count_surface, self.count_text).unwrap();
                code.push('}');
            }
        }
    }
}

channels! {
    window => "window", raised => "raised", sunken => "sunken", control => "control",
    hover => "hover", border => "border", rule => "rule", text => "text",
    chrome_text => "chromeText", muted => "mutedText", faint => "faintText",
    accent => "accent", focus => "focus", accent_text => "accentText",
    bubble => "bubble", success => "success", warning => "warning", danger => "danger",
    danger_surface => "dangerSurface", link => "link", selection => "selection",
    selected_text => "selectedText", shadow => "shadow", scrim => "scrim",
}

fn argb(hex: &str) -> [u8; 4] {
    let mut bytes = u32::from_str_radix(&hex[1..], 16)
        .expect("verified hex")
        .to_be_bytes();
    if hex.len() == 7 {
        bytes[0] = 255;
    }
    bytes
}

// Totals are informational even in a strongly tinted theme. Preserve the
// muted ink's lightness and limit the surface lift on the sunken rail. These
// are derived roles, so a document cannot substitute an alert colour.
fn passive_count(rail: Rgb, raised: Rgb, muted: Rgb) -> (Rgb, Rgb) {
    let base = color::oklch(rail).0;
    let lift = (color::oklch(raised).0 - base).clamp(-0.08, 0.08);
    let neutral = |l| [color::to_srgb(l, 0., 0.).expect("neutral OKLab lightness")[1]; 3];
    (neutral(base + lift), neutral(color::oklch(muted).0))
}

/// Built-in presets allow arbitrary personal overrides, including inversions.
/// Retain the actual rail and use the closest readable neutral surface when
/// a hand-picked muted colour would disappear on it. Studio still uses the
/// strict check above, so no invalid document passes through this fallback.
pub fn count_for_overrides(rail: Rgb, raised: Rgb, muted: Rgb) -> (Rgb, Rgb) {
    let (fill, ink) = passive_count(rail, raised, muted);
    if check_count(rail, fill, ink).is_ok() {
        return (fill, ink);
    }
    // Search only on an invalid override. Try subdued ink before pure black
    // or white. Every possible rail luminance has at least one passing pair.
    (0..=255u8)
        .map(|v| [v; 3])
        .filter(|&bg| color::contrast(rail, bg) <= 1.5)
        .filter_map(|bg| {
            [70, 205, 0, 255].into_iter().map(|v| [v; 3])
                .find(|&fg| check_count(rail, bg, fg).is_ok())
                .map(|fg| (bg, fg))
        })
        .min_by_key(|(bg, _)| bg[0].abs_diff(fill[0]))
        .expect("neutral coverage of the sRGB luminance range")
}

fn check_count(rail: color::Rgb, fill: color::Rgb, ink: color::Rgb) -> Result<(), String> {
    let lift = color::contrast(fill, rail);
    let wcag = color::contrast(ink, fill);
    let lc = color::apca(ink, fill).abs();
    if color::oklch(fill).1 != 0. || color::oklch(ink).1 != 0. || lift > 1.5 {
        return Err(format!(
            "passive count needs neutral surface and ink, at most 1.5:1 against sunken (got {lift:.2}:1)"
        ));
    }
    if wcag < 4.5 || lc < 60. {
        return Err(format!(
            "passive count from mutedText on neutral surface needs WCAG 4.5:1 and APCA 60 (got {wcag:.2}:1, Lc {lc:.2})"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{check_count, count_for_overrides};

    #[test]
    fn arbitrary_rail_overrides_keep_opaque_digits_readable() {
        for v in 0..=255 {
            for rail in [[v; 3], [255, v, 0], [0, v, 255]] {
                let (fill, ink) = count_for_overrides(rail, rail, rail);
                check_count(rail, fill, ink).unwrap();
            }
        }
    }

    #[test]
    fn passive_counts_reject_alert_colour_loud_surfaces_and_faint_digits() {
        let rail = [20; 3];
        let surface = [36; 3];
        let ink = [200; 3];
        let peach = [255, 182, 132];
        assert!(check_count(rail, surface, ink).is_ok());
        assert!(check_count(rail, peach, rail).is_err());
        assert!(check_count(rail, surface, peach).is_err());
        assert!(check_count(rail, ink, rail).is_err());
        assert!(check_count(rail, surface, [90; 3]).is_err());
    }
}

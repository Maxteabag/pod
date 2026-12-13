//! Readability budget for fading an already painted, opaque window.
//!
//! The desktop can be white behind one pixel and black behind its neighbour.
//! Under source-over, both WCAG luminance and the APCA response increase in
//! every channel. So for dark ink the adversary puts white under the glyph
//! and black under the background, and vice versa for light ink. The two
//! bounds only move apart as window opacity increases. Check *directed*
//! contrast so a polarity reversal can never look like a passing result.
//!
//! This models full-coverage token colours, encoded-sRGB cursor and
//! selection tints, and both encoded sRGB and linear light for glass fills
//! and the SDR desktop compositor. It does not model glyph edges, animation,
//! overrides, HDR, desktop motion or decorative edges. Keep the stricter
//! opaque compiler gates. These are separate reading targets for an
//! optional user effect.

use crate::{
    Verified,
    color::{self, Rgb},
    grammar::Texture,
    readability::{PAIRS, Surface, Tier},
};

/// Lowest whole percentage in the model. Clamp the effective setting to
/// minimum(theme)..=100. Compute once per verified revision, including edits
/// to the same custom slot. Use 100 for unverified or overridden palettes.
/// Returning 100 disables fading, even if an input already fails at 100.
pub fn minimum(theme: &Verified) -> u8 {
    if !(0.70..=1.).contains(&theme.grammar.surface_opacity) {
        return 100;
    }
    let (mut low, mut high) = (0, 100);
    while high - low > 1 {
        let mid = low + (high - low) / 2;
        if Check::new(theme, mid).passes() == Some(true) {
            high = mid;
        } else {
            low = mid;
        }
    }
    high
}

#[derive(Clone, Copy)]
struct Target {
    ratio: f64,
    lc: f64,
}

const BODY: Target = Target {
    ratio: 4.5,
    lc: 60.,
};
const CONTENT: Target = Target { ratio: 3., lc: 45. };

#[derive(Clone, Copy)]
struct Bounds {
    lo: Rgb,
    hi: Rgb,
}

impl Bounds {
    fn solid(rgb: Rgb) -> Self {
        Self { lo: rgb, hi: rgb }
    }

    fn span(a: Rgb, b: Rgb) -> Self {
        Self {
            lo: std::array::from_fn(|i| a[i].min(b[i])),
            hi: std::array::from_fn(|i| a[i].max(b[i])),
        }
    }

    // Same four-byte maximum veil and direction as surfaces::ramp. Every
    // intermediate level lies between the base and its textured endpoint.
    fn textured(mut self, light: bool) -> Self {
        let edge = if light { &mut self.lo } else { &mut self.hi };
        let neutral = if light { 0 } else { 255 };
        *edge = edge.map(|x| ((251 * u16::from(x) + 4 * neutral + 127) / 255) as u8);
        self
    }

    // Match the surface proof, including independent rounding of each
    // premultiplied term and the alpha bytes bracketing f32 and f64 inputs.
    fn layer(self, fill: Rgb, opacity: f64, glass: bool) -> Self {
        let a = opacity * 255.;
        let b = f64::from(opacity as f32 * 255.);
        let mut lo = [255; 3];
        let mut hi = [0; 3];
        for alpha in a.min(b).floor() as u32..=a.max(b).ceil() as u32 {
            for i in 0..3 {
                let top = u32::from(fill[i]) * alpha;
                let dark = u32::from(self.lo[i]) * (255 - alpha);
                let bright = u32::from(self.hi[i]) * (255 - alpha);
                lo[i] = lo[i].min((top / 255 + dark / 255) as u8);
                hi[i] = hi[i].max((top.div_ceil(255) + bright.div_ceil(255)) as u8);
                if glass {
                    // Linear-light source-over followed by sRGB byte encoding.
                    let blend = |x| {
                        let l = |v| linear(f64::from(v) / 255.);
                        let sum = l(fill[i]) * f64::from(alpha) + l(x) * f64::from(255 - alpha);
                        255. * encoded(sum / 255.)
                    };
                    lo[i] = lo[i].min(blend(self.lo[i]).floor() as u8);
                    hi[i] = hi[i].max(blend(self.hi[i]).ceil() as u8);
                }
            }
        }
        Self { lo, hi }
    }
}

fn linear(x: f64) -> f64 {
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

fn encoded(y: f64) -> f64 {
    if y <= 0.0031308 {
        12.92 * y
    } else {
        1.055 * y.powf(1. / 2.4) - 0.055
    }
}

// Use the lower adjacent window alpha byte. Round the final colour out
// towards the adversarial desktop, covering either adjacent output byte.
fn fade(rgb: Rgb, alpha: u32, white: bool, linear_light: bool) -> Rgb {
    if alpha == 255 {
        return rgb;
    }
    let desktop = if white { 255 - alpha } else { 0 };
    rgb.map(|x| {
        if !linear_light {
            let product = u32::from(x) * alpha;
            let part = if white {
                product.div_ceil(255)
            } else {
                product / 255
            };
            return (part + desktop) as u8;
        }
        let y = (linear(f64::from(x) / 255.) * f64::from(alpha) + f64::from(desktop)) / 255.;
        let byte = 255. * encoded(y);
        (if white { byte.ceil() } else { byte.floor() }) as u8
    })
}

// WCAG contrast against black is (Y + 0.05) / 0.05. Taking the quotient
// in this order checks polarity as well as the ratio.
fn tone(c: Rgb) -> f64 {
    color::contrast(c, [0; 3])
}

fn readable(ink: Rgb, bg: Bounds, alpha: u32, target: Target) -> bool {
    let light = tone(ink) < tone(bg.lo);
    let surface = if light { bg.lo } else { bg.hi };
    [false, true].into_iter().all(|linear_light| {
        let fg = fade(ink, alpha, light, linear_light);
        let bg = fade(surface, alpha, !light, linear_light);
        let (dark, bright, sign) = if light { (fg, bg, 1.) } else { (bg, fg, -1.) };
        tone(bright) >= target.ratio * tone(dark) && sign * color::apca(fg, bg) >= target.lc
    })
}

struct Check<'a> {
    theme: &'a Verified,
    alpha: u32,
}

impl<'a> Check<'a> {
    fn new(theme: &'a Verified, percent: u8) -> Self {
        Self {
            theme,
            alpha: u32::from(percent) * 255 / 100,
        }
    }

    fn rgb(&self, role: &str) -> Option<Rgb> {
        color::parse_rgb(self.theme.spec.get(role)?.as_str()?)
    }

    fn panel(&self, role: &str, bg: Bounds) -> Option<bool> {
        // Includes links, statuses, focus, selection and button labels.
        for (fg, base, _, _) in color::pair_rules() {
            if base == role {
                let target = if matches!(fg, "text" | "chromeText") {
                    BODY
                } else {
                    CONTENT
                };
                if !readable(self.rgb(fg)?, bg, self.alpha, target) {
                    return Some(false);
                }
            }
        }
        // Retain the reading tiers for the cursor and transient field selection.
        for &(fg, surface, tier) in PAIRS {
            if let Surface::Tint(top, opacity, base) = surface
                && base == role
            {
                let target = if matches!(tier, Tier::Body | Tier::Chrome) {
                    BODY
                } else {
                    CONTENT
                };
                let tinted = bg.layer(self.rgb(top)?, opacity, false);
                if !readable(self.rgb(fg)?, tinted, self.alpha, target) {
                    return Some(false);
                }
            }
        }
        // The sidebar cursor can also sit directly on the textured rail.
        if role == "sunken" {
            let cursor = bg.layer(self.rgb("accent")?, 0.16, false);
            for fg in ["chromeText", "mutedText", "faintText", "warning"] {
                let target = if fg == "chromeText" { BODY } else { CONTENT };
                if !readable(self.rgb(fg)?, cursor, self.alpha, target) {
                    return Some(false);
                }
            }
        }
        Some(true)
    }

    fn control(&self, under: Bounds) -> Option<bool> {
        let fill = under.layer(self.rgb("control")?, self.theme.grammar.surface_opacity, true);
        self.panel("control", fill)
    }

    fn backdrop(&self, role: &str, bg: Bounds) -> Option<bool> {
        let g = self.theme.grammar;
        let bg = match g.texture {
            Texture::None => bg,
            _ => bg.textured(self.theme.spec.get("light")?.as_bool()?),
        };
        if !self.panel(role, bg)? {
            return Some(false);
        }
        if g.surface_opacity < 1. {
            if !self.control(bg)? {
                return Some(false);
            }
            for name in ["raised", "bubble"] {
                let layer = bg.layer(self.rgb(name)?, g.surface_opacity, true);
                if !self.panel(name, layer)? || !self.control(layer)? {
                    return Some(false);
                }
            }
        }
        Some(true)
    }

    fn passes(&self) -> Option<bool> {
        let paint = &self.theme.paint;
        let [255, r, g, b] = paint.count_text else {
            return None;
        };
        let [255, x, y, z] = paint.count_surface else {
            return None;
        };
        if !readable([r, g, b], Bounds::solid([x, y, z]), self.alpha, CONTENT) {
            return Some(false);
        }
        for role in [
            "hover", "selection", "accent", "dangerSurface", "raised", "bubble", "control",
        ] {
            let bg = Bounds::solid(self.rgb(role)?);
            if !self.panel(role, bg)? {
                return Some(false);
            }
            if self.theme.grammar.surface_opacity < 1.
                && matches!(role, "raised" | "bubble")
                && !self.control(bg)?
            {
                return Some(false);
            }
        }
        for role in ["window", "sunken"] {
            if !self.backdrop(role, Bounds::solid(self.rgb(role)?))? {
                return Some(false);
            }
        }
        if let Some(gradient) = self.theme.grammar.backdrop_gradient {
            let [a, b, c] = gradient.stops;
            let check = |bounds| self.backdrop("window", bounds);
            return Some(segment(a, b, &check)? && segment(b, c, &check)?);
        }
        Some(true)
    }
}

// Each half of the renderer's ramp is monotone per channel. Usually a
// single box proves it. If that box invents a failing colour, subdivide
// down to actual rounded entries. At most nine splits on any path.
fn segment(a: Rgb, b: Rgb, check: &impl Fn(Bounds) -> Option<bool>) -> Option<bool> {
    let at = |i: u32| {
        std::array::from_fn(|j| {
            ((u32::from(a[j]) * (256 - i) + u32::from(b[j]) * i + 128) / 256) as u8
        })
    };
    fn visit(
        start: u32,
        end: u32,
        at: &impl Fn(u32) -> Rgb,
        check: &impl Fn(Bounds) -> Option<bool>,
    ) -> Option<bool> {
        let (left, right) = (at(start), at(end));
        if check(Bounds::span(left, right))? {
            return Some(true);
        }
        if left == right {
            return Some(false);
        }
        let mid = (start + end) / 2;
        Some(visit(start, mid, at, check)? && visit(mid + 1, end, at, check)?)
    }
    visit(0, 256, &at, check)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: Rgb = [255; 3];
    const BLACK: Rgb = [0; 3];

    #[test]
    fn even_black_and_white_need_independent_desktop_pixels() {
        // At 85% linear over white gives #6e for black. Keeping white
        // unchanged would pass. The adjacent glyph over black falls to #ed.
        assert_eq!(fade(BLACK, 216, true, true), [110; 3]);
        assert_eq!(fade(WHITE, 216, false, true), [237; 3]);
        assert!(color::contrast(WHITE, [110; 3]) > 4.5);
        assert!(color::contrast([237; 3], [110; 3]) < 4.5);
        for (ink, surface) in [(BLACK, WHITE), (WHITE, BLACK)] {
            let bg = Bounds::solid(surface);
            assert!(!readable(ink, bg, 216, BODY));
            assert!(readable(ink, bg, 219, BODY));
            assert!(readable(ink, bg, 216, CONTENT));
            // At zero the adversarial pair reverses completely.
            assert!(!readable(ink, bg, 0, CONTENT));
        }
    }

    #[test]
    fn neither_metric_nor_compositor_can_be_dropped() {
        // Encoded sRGB alone fails this 90% secondary pair.
        assert!(color::contrast([140; 3], [243; 3]) > 3.);
        assert!(color::contrast([132; 3], [229; 3]) < 3.);
        assert!(!readable([117; 3], Bounds::solid(WHITE), 229, CONTENT));

        // At 95% linear, WCAG alone would pass the first pair and
        // APCA alone would pass the second.
        assert!(color::contrast([193; 3], [64; 3]) > 4.5);
        assert!(color::apca([193; 3], [64; 3]).abs() < 60.);
        assert!(!readable([198; 3], Bounds::solid(BLACK), 242, BODY));
        assert!(color::contrast([116; 3], [249; 3]) < 4.5);
        assert!(color::apca([116; 3], [249; 3]) > 60.);
        assert!(!readable([100; 3], Bounds::solid(WHITE), 242, BODY));
    }

    #[test]
    fn gradient_interior_matters_but_unreachable_channel_combinations_do_not() {
        let (a, b) = ([255, 255, 10], [200, 255, 255]);
        let passes = |alpha| move |bg| Some(readable([112; 3], bg, alpha, CONTENT));
        for stop in [a, b] {
            assert_eq!(passes(232)(Bounds::solid(stop)), Some(true));
        }
        assert_eq!(segment(a, b, &passes(232)), Some(false));
        assert_eq!(passes(234)(Bounds::span(a, b)), Some(false));
        assert_eq!(segment(a, b, &passes(234)), Some(true));
    }

    #[test]
    fn texture_and_glass_are_inside_the_window_fade() {
        let white = Bounds::solid(WHITE);
        assert!(readable([131; 3], white, 242, CONTENT));
        assert!(!readable([131; 3], white.textured(true), 242, CONTENT));
        let dark = Bounds::solid([50; 3]);
        assert!(readable([183; 3], dark, 242, CONTENT));
        assert!(!readable([183; 3], dark.textured(false), 242, CONTENT));

        let glass = white.layer(BLACK, 0.70, true);
        assert_eq!(glass.lo, [76; 3]);
        assert_eq!(glass.hi, [150; 3]);
        assert!(readable([200; 3], white.layer(BLACK, 0.70, false), 242, CONTENT));
        assert!(!readable([200; 3], glass, 242, CONTENT));
    }

    #[test]
    fn every_preset_has_a_translucent_interval_and_fails_one_step_below() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../core/src");
        for theme in crate::generate::catalog(&root) {
            let floor = minimum(&theme);
            let id = &theme.spec["id"];
            assert!((86..100).contains(&floor), "{id} at {floor}%");
            assert_eq!(Check::new(&theme, floor - 1).passes(), Some(false), "{id}");
            for percent in floor..=100 {
                assert_eq!(Check::new(&theme, percent).passes(), Some(true), "{id} at {percent}%");
            }
        }
    }

    #[test]
    fn unusable_inputs_disable_fading() {
        let catalog = include_str!("../../core/src/reading_themes.json");
        let themes: Vec<crate::Object> = serde_json::from_str(catalog).unwrap();
        let mut theme = crate::validate(themes.into_iter().next().unwrap()).unwrap();
        assert!(minimum(&theme) < 100);
        let mut invalid = theme.clone();
        invalid.grammar.surface_opacity = f64::NAN;
        assert_eq!(minimum(&invalid), 100);
        invalid = theme.clone();
        invalid.paint.count_text = invalid.paint.count_surface;
        assert_eq!(minimum(&invalid), 100);
        theme.spec.remove("link");
        assert_eq!(minimum(&theme), 100);
    }
}

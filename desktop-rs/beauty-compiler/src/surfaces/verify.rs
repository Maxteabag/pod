use super::{HALF, LAST, Row, VEIL, light, ramp};
use crate::{
    Object,
    color::{self, Rgb},
    grammar::{Grammar, PanelChrome, Stream, Texture},
    readability::{Lab, PAIRS, Surface, delta_e_lab, lab},
};

const MAX_WASH: f64 = 0.10;
const MAX_TEXTURE: f64 = 1.05;
const MIN_STEP: f64 = 0.035;
const MAX_LIFT: f64 = 1.5;

/// Bounds for a complete theme, independent of viewport size or scale.
/// The contrast minima cover ink painted directly on the surfaces. Tinted
/// selections and cursors are checked separately at their own tiers. The
/// step is directed and only mandatory for borderless panels. Span is WCAG Y.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Proof {
    pub min_text_ratio: f64,
    pub min_text_lc: f64,
    pub min_content_ratio: f64,
    pub min_focus_ratio: f64,
    pub gradient_span: f64,
    pub max_texture_ratio: f64,
    pub min_step: f64,
    pub max_lift: f64,
}

fn rgb(spec: &Object, role: &str) -> Result<Rgb, String> {
    spec.get(role)
        .and_then(|value| value.as_str())
        .and_then(color::parse_rgb)
        .ok_or_else(|| format!("{role} requires opaque #RRGGBB for surface proof"))
}

// Contrast with black is (Y + 0.05) / 0.05. Its ratio at two colours
// gives their WCAG contrast, with the same transfer curve as color.rs.
fn tone(rgb: Rgb) -> f64 {
    color::contrast([0; 3], rgb)
}

// Keep each gradient entry separate. Combining all stops into one RGB
// box would invent colours, particularly in washes that change hue.
#[derive(Clone, Copy)]
struct Envelope {
    lo: Rgb,
    hi: Rgb,
    index: Option<usize>,
    under: Option<&'static str>,
}

impl Envelope {
    fn solid(base: Rgb) -> Self {
        Self {
            lo: base,
            hi: base,
            index: None,
            under: None,
        }
    }

    // Source-over in encoded sRGB, enclosing both adjacent alpha bytes.
    // Floor/ceil *each* term to include premultiplied byte renderers as
    // well as a single final rounding. Neither upper term can exceed its
    // alpha weight, so their sum is at most 255 without clipping.
    fn over(self, ink: Rgb, opacity: f64) -> Self {
        let a = opacity * 255.;
        let rendered = f64::from(opacity as f32 * 255.);
        let mut lo = [255; 3];
        let mut hi = [0; 3];
        for alpha in a.min(rendered).floor() as u32..=a.max(rendered).ceil() as u32 {
            for i in 0..3 {
                let source = u32::from(ink[i]) * alpha;
                let dark = u32::from(self.lo[i]) * (255 - alpha);
                let bright = u32::from(self.hi[i]) * (255 - alpha);
                lo[i] = lo[i].min((source / 255 + dark / 255) as u8);
                hi[i] = hi[i].max((source.div_ceil(255) + bright.div_ceil(255)) as u8);
            }
        }
        Self { lo, hi, ..self }
    }

    fn contains(self, bg: Rgb) -> bool {
        (0..3).all(|i| (self.lo[i]..=self.hi[i]).contains(&bg[i]))
    }

    fn describe(self, role: &str) -> String {
        let mut context = role.to_owned();
        if let Some(under) = self.under {
            context.push_str(&format!(" at surfaceOpacity over {under}"));
        }
        if let Some(i) = self.index {
            context.push_str(&if i % HALF == 0 {
                format!(" at backdropGradient.stops[{}]", i / HALF)
            } else {
                format!(" at backdropGradient {i}/{LAST}")
            });
        }
        if self.lo != self.hi {
            context.push_str(" including texture or compositing bounds");
        }
        context
    }
}

struct Panel {
    role: &'static str,
    variants: Vec<Envelope>,
    rows: Vec<Row>,
}

impl Panel {
    fn new(role: &'static str, base: Rgb) -> Self {
        // The opaque token still appears on components outside the wash.
        Self {
            role,
            variants: vec![Envelope::solid(base)],
            rows: Vec::new(),
        }
    }

    fn backdrop(&mut self, rows: Vec<Row>, report: &mut Proof) {
        let mut dark = f64::INFINITY;
        let mut bright = 0_f64;
        // Visit exact stops first for actionable diagnostics, then every
        // distinct intervening byte triplet the renderer can possibly use.
        let stops = (0..rows.len()).step_by(HALF);
        let rest = (1..rows.len()).filter(|&i| i % HALF != 0 && rows[i] != rows[i - 1]);
        for i in stops.chain(rest) {
            let row = rows[i];
            let (base, edge) = (row[0], row[VEIL]);
            let y = tone(base);
            dark = dark.min(y);
            bright = bright.max(y);
            report.max_texture_ratio = report.max_texture_ratio.max(color::contrast(base, edge));
            if rows.len() > 1 || base != edge {
                // All levels mix toward one neutral, so the first and last
                // levels bound each channel, including rounded intermediates.
                self.variants.push(Envelope {
                    lo: std::array::from_fn(|j| base[j].min(edge[j])),
                    hi: std::array::from_fn(|j| base[j].max(edge[j])),
                    index: (rows.len() > 1).then_some(i),
                    under: None,
                });
            }
        }
        report.gradient_span = report.gradient_span.max((bright - dark) * 0.05);
        self.rows = rows;
    }

    fn glass(role: &'static str, base: Rgb, opacity: f64, layers: &[&Panel]) -> Self {
        let mut panel = Self::new(role, base);
        if opacity < 1. {
            for layer in layers {
                for variant in &layer.variants {
                    let mut glass = variant.over(base, opacity);
                    glass.under = Some(layer.role);
                    panel.variants.push(glass);
                }
            }
        }
        panel
    }

    fn bounds(&self, measure: fn(Rgb) -> f64) -> (f64, f64) {
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        for patch in &self.variants {
            lo = lo.min(measure(patch.lo));
            hi = hi.max(measure(patch.hi));
        }
        (lo, hi)
    }
}

// A range must be visible before it covers a glyph, even when selectedText
// equals text. Cache both coordinates of the highlight throughout the proof.
struct Selection {
    lightness: f64,
    lab: Lab,
}

impl Selection {
    fn check(&self, role: &str, patch: Envelope, bg: Rgb) -> Result<(), String> {
        let dl = (self.lightness - color::oklch(bg).0).abs();
        let de = delta_e_lab(self.lab, lab(bg));
        if dl < 0.04 || de < 8. {
            let [r, g, b] = bg;
            return Err(format!(
                "selection against {} (#{r:02x}{g:02x}{b:02x}) gives ΔL {dl:.6} and ΔE00 {de:.5}, needs 0.04 and 8",
                patch.describe(role)
            ));
        }
        Ok(())
    }

    // ΔE00 is not monotone in RGB. Visit every byte triple in this
    // small compositing envelope, including mixed rounding directions.
    // Adjacent ramp entries often yield overlapping or identical boxes.
    fn glass(&self, role: &str, patch: Envelope, previous: Envelope) -> Result<(), String> {
        if previous.contains(patch.lo) && previous.contains(patch.hi) {
            return Ok(());
        }
        for r in patch.lo[0]..=patch.hi[0] {
            for g in patch.lo[1]..=patch.hi[1] {
                for b in patch.lo[2]..=patch.hi[2] {
                    let bg = [r, g, b];
                    if !previous.contains(bg) {
                        self.check(role, patch, bg)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn panel(&self, panel: &Panel, texture: Texture) -> Result<(), String> {
        let base = panel.variants[0];
        self.check(panel.role, base, base.lo)?;
        let mut previous = base;
        for &patch in &panel.variants[1..] {
            if patch.under.is_some() {
                self.glass(panel.role, patch, previous)?;
                previous = patch;
                continue;
            }
            // Read the exact ramp row. Mixing its channel extrema
            // independently would invent colours outside the texture.
            let row = panel.rows[patch.index.unwrap_or(0)];
            let mut last = None;
            for (level, bg) in row.into_iter().enumerate() {
                if texture == Texture::DotGrid && !matches!(level, 0 | 1 | VEIL) {
                    continue;
                }
                if last != Some(bg) {
                    self.check(panel.role, patch, bg)?;
                    last = Some(bg);
                }
            }
        }
        Ok(())
    }
}

fn borderless(g: &Grammar) -> bool {
    g.stroke == 0 || matches!(g.panel_chrome, PanelChrome::Borderless)
}

impl Proof {
    fn adjacent<const N: usize>(
        &mut self,
        stack: [&Panel; N],
        light: bool,
        enforce: bool,
    ) -> Result<(), String> {
        // OKL is increasing in each sRGB channel. In the OKLab matrix,
        // M/S < 2.42 and every M_i/S_i > 0.17. Thus in each partial
        // derivative the positive M term alone outweighs the negative S
        // term (0.793 * 0.17 / 2.42^(2/3) > 0.0041). Black by continuity.
        let levels = stack.map(|p| p.bounds(|c| color::oklch(c).0));
        let luminance = stack.map(|p| p.bounds(tone));
        for i in 0..N.saturating_sub(1) {
            let (a, b) = (stack[i].role, stack[i + 1].role);
            let step = if light {
                levels[i].0 - levels[i + 1].1
            } else {
                levels[i + 1].0 - levels[i].1
            };
            let (y, z) = (luminance[i], luminance[i + 1]);
            let lift = (y.1 / z.0).max(z.1 / y.0);
            self.min_step = self.min_step.min(step);
            self.max_lift = self.max_lift.max(lift);
            if enforce && (step < MIN_STEP || lift > MAX_LIFT) {
                return Err(format!(
                    "borderless {a} → {b} including backdrop and glass gives directed OKL ΔL {step:.6}, lift {lift:.5}:1, needs ΔL >= {MIN_STEP} and lift <= {MAX_LIFT}:1"
                ));
            }
        }
        Ok(())
    }

    fn check_pair(
        &mut self,
        spec: &Object,
        panel: &Panel,
        role: &str,
        (ratio_floor, lc_floor): (f64, f64),
        tint: Option<(&str, f64)>,
    ) -> Result<(), String> {
        let ink = rgb(spec, role)?;
        let fg = tone(ink);
        // The existing readability gate measures tints on the plain token
        // using the v1 rounding convention. Only add new combinations here.
        let overlay = match tint {
            Some((top, alpha)) => Some((rgb(spec, top)?, alpha)),
            None => None,
        };
        let skip = overlay.is_some() as usize;
        for patch in panel.variants.iter().skip(skip) {
            let bg = match overlay {
                Some((top, alpha)) => patch.over(top, alpha),
                None => *patch,
            };
            // Both WCAG Y and the APCA background response increase with
            // every channel. Use each metric's own extrema. If foreground
            // lies inside an interval, the bound must include zero contrast.
            let measure = |c| (tone(c), color::apca(ink, c));
            let (lo, dark) = measure(bg.lo);
            let (hi, bright) = if bg.lo == bg.hi {
                (lo, dark)
            } else {
                measure(bg.hi)
            };
            let ratio = (lo / fg).max(fg / hi).max(1.);
            let lc = dark.max(-bright).max(0.);
            if ratio < ratio_floor || lc < lc_floor {
                let mut context = bg.describe(panel.role);
                if let Some((top, alpha)) = tint {
                    context = format!("{top}@{alpha}/{context}");
                }
                let hex = |[r, g, b]: Rgb| format!("#{r:02x}{g:02x}{b:02x}");
                let mut bytes = hex(bg.lo);
                if bg.lo != bg.hi {
                    bytes.push_str(&format!("..{}", hex(bg.hi)));
                }
                return Err(format!(
                    "{role} ({}) on {context} ({bytes}) gives WCAG {ratio:.5}:1 and APCA |Lc| {lc:.5}, needs {ratio_floor}:1 and |Lc| {lc_floor}",
                    hex(ink)
                ));
            }
            if tint.is_none() {
                match role {
                    "text" | "chromeText" => {
                        self.min_text_ratio = self.min_text_ratio.min(ratio);
                        self.min_text_lc = self.min_text_lc.min(lc);
                    }
                    "focus" => self.min_focus_ratio = self.min_focus_ratio.min(ratio),
                    "border" => {}
                    _ => self.min_content_ratio = self.min_content_ratio.min(ratio),
                }
            }
        }
        Ok(())
    }

    fn foregrounds(&mut self, spec: &Object, panel: &Panel) -> Result<(), String> {
        for (fg, bg, ratio, lc) in color::pair_rules() {
            if bg == panel.role {
                self.check_pair(spec, panel, fg, (ratio, lc), None)?;
            }
        }
        // Include the additional painted pairs from the readability gate.
        // Direct text roles already use the stricter colour proof tiers.
        for &(fg, surface, tier) in PAIRS {
            let tint = match surface {
                Surface::Role(bg) if bg == panel.role && fg == "border" => None,
                Surface::Tint(top, alpha, bg) if bg == panel.role => Some((top, alpha)),
                _ => continue,
            };
            let (lc, ratio) = tier.minimum();
            self.check_pair(spec, panel, fg, (ratio, lc), tint)?;
        }
        Ok(())
    }
}

/// Prove all reachable backdrop colours and the translucent panels above
/// them. Call after token normalization and the base colour proof.
pub fn proof(spec: &Object, g: &Grammar) -> Result<Proof, String> {
    let opacity = g.surface_opacity;
    if !(0.70..=1.).contains(&opacity) {
        return Err(format!(
            "grammar.surfaceOpacity is {opacity}, expected 0.70..=1"
        ));
    }
    let mut report = Proof {
        min_text_ratio: f64::INFINITY,
        min_text_lc: f64::INFINITY,
        min_content_ratio: f64::INFINITY,
        min_focus_ratio: f64::INFINITY,
        gradient_span: 0.,
        max_texture_ratio: 1.,
        min_step: f64::INFINITY,
        max_lift: 1.,
    };
    let canvas = rgb(spec, "window")?;
    let rail = rgb(spec, "sunken")?;
    let mut window = Panel::new("window", canvas);
    let mut sunken = Panel::new("sunken", rail);
    window.backdrop(ramp(g, canvas, rail, false), &mut report);
    sunken.backdrop(ramp(g, canvas, rail, true), &mut report);
    if report.gradient_span > MAX_WASH {
        return Err(format!(
            "backdropGradient luminance span {:.6} across stops and interpolation exceeds {MAX_WASH}",
            report.gradient_span
        ));
    }
    if report.max_texture_ratio > MAX_TEXTURE {
        return Err(format!(
            "texture contrast {:.6}:1 exceeds {MAX_TEXTURE}:1 against its base",
            report.max_texture_ratio
        ));
    }
    let layers = [&window, &sunken];
    let raised = Panel::glass("raised", rgb(spec, "raised")?, opacity, &layers);
    let bubble = Panel::glass("bubble", rgb(spec, "bubble")?, opacity, &layers);
    let control = Panel::glass(
        "control",
        rgb(spec, "control")?,
        opacity,
        &[&window, &sunken, &raised, &bubble],
    );
    report.adjacent(
        [&sunken, &window, &raised, &control],
        light(canvas),
        borderless(g),
    )?;
    // Only log streams use a prompt marker instead of the outgoing fill.
    if borderless(g) && g.stream != Stream::Log {
        report.adjacent([&window, &bubble], light(canvas), true)?;
    }
    let panels = [&window, &sunken, &raised, &control, &bubble];
    for panel in panels {
        report.foregrounds(spec, panel)?;
    }
    let highlight = rgb(spec, "selection")?;
    let selection = Selection {
        lightness: color::oklch(highlight).0,
        lab: lab(highlight),
    };
    for panel in panels {
        selection.panel(panel, g.texture)?;
    }
    let hover = rgb(spec, "hover")?;
    selection.check("hover", Envelope::solid(hover), hover)?;
    Ok(report)
}

pub fn validate(spec: &Object, g: &Grammar) -> Result<(), String> {
    proof(spec, g).map(|_| ())
}

/// Short Studio readout from the exact same checks as the build gate.
pub fn summary(spec: &Object, g: &Grammar) -> Result<String, String> {
    Ok(proof(spec, g)?.summary(g))
}

impl Proof {
    pub fn summary(&self, g: &Grammar) -> String {
        let p = self;
        let mut line = format!(
            "Panel text {:.2}:1 · |Lc| {:.1} · wash ΔY {:.3} · texture {:.3}:1",
            p.min_text_ratio, p.min_text_lc, p.gradient_span, p.max_texture_ratio
        );
        if borderless(g) {
            line.push_str(&format!(" · minimum ΔL {:.3}", p.min_step));
        }
        line
    }
}

#[cfg(feature = "slint-audit")]
mod ownership;
#[cfg(feature = "slint-audit")]
pub(crate) use ownership::SurfaceAudit;

//! Check the actual fill over the wash at the same physical pixel. The
//! headless PNG is opaque even when the surfaces drawn into it were glass.
use std::collections::BTreeSet;

use beauty_compiler::{
    color::Rgb,
    grammar::{ComposerStyle, Grammar, Material, Stream},
    paint::Paint,
};
use image::RgbImage;
use serde_json::{Value, json};
use slint::Model;

use super::{App, Rect, Tree, bounds, within};

pub(super) struct Frame<'a> {
    pub image: &'a RgbImage,
    pub raster: &'a RgbImage,
    pub origin: (u32, u32),
    pub scale: f32,
}

fn byte(opacity: f32) -> u8 {
    (opacity * 255.).round() as u8
}

pub(super) fn applies(g: Grammar) -> bool {
    g.material == Material::Glass
        && byte(g.surface_opacity as f32) < 255
        && (glass_editor(g) || g.stream == Stream::Bubble)
}

// A ruled sheet writes on the page. A tactile editor has an opaque well.
fn glass_editor(g: Grammar) -> bool {
    g.stream != Stream::Tactile && (g.composer_style != ComposerStyle::Sheet || g.stroke == 0)
}

struct Layer {
    rgb: Rgb,
    alpha: u8,
    shadow: Rgb,
    strength: u8,
}

impl Layer {
    // The software renderer premultiplies and truncates each term separately.
    // In the interior the blurred silhouette covers the underlying wash with
    // the fill's alpha. Scale the premultiplied shadow *and* its alpha before
    // compositing the fill. No shadow is cast by the full-width dock.
    fn over(&self, wash: Rgb) -> Rgb {
        let mul = |c: u8, a: u8| (u16::from(c) * u16::from(a) / 255) as u8;
        let mask = |c: u8| ((u16::from(c) * u16::from(self.alpha) + 127) / 255) as u8;
        std::array::from_fn(|i| {
            let shade = mask(mul(self.shadow[i], self.strength));
            let under = shade + mul(wash[i], 255 - mask(self.strength));
            mul(self.rgb[i], self.alpha) + mul(under, 255 - self.alpha)
        })
    }
}

fn rgb([_, r, g, b]: [u8; 4]) -> Rgb {
    [r, g, b]
}

impl Frame<'_> {
    fn patch(&self, name: &str, rect: Rect, layer: &Layer) -> Result<Value, String> {
        let (x, y, w, h) = rect;
        let px = |v: f32| (v * self.scale).round() as u32;
        let [l, t, r, b] = [x, y, x + w, y + h].map(px);
        let (ox, oy) = self.origin;
        if l < ox
            || t < oy
            || r <= l
            || b <= t
            || r > self.image.width()
            || b > self.image.height()
            || r - ox > self.raster.width()
            || b - oy > self.raster.height()
        {
            return Err(format!("glass {name}: empty or off-canvas interior {rect:?}"));
        }

        let mut samples = [0u32; 3];
        let mut matches = [0u32; 3];
        let (mut opaque, mut bare) = (0, 0);
        let mut washes = BTreeSet::new();
        let mut matched_washes = BTreeSet::new();
        let mut colors = BTreeSet::new();
        let mut readings = Vec::new();
        for j in t..b {
            for i in l..r {
                let band = (3 * (i - l) / (r - l)) as usize;
                samples[band] += 1;
                let wash = self.raster.get_pixel(i - ox, j - oy).0;
                washes.insert(wash);
                let expected = layer.over(wash);
                let actual = self.image.get_pixel(i, j).0;
                // Preserve each band's centre even on a failed frame so the
                // reported bytes can be checked in the original PNG.
                if j == t + (b - t) / 2 && i == l + (2 * band as u32 + 1) * (r - l) / 6 {
                    readings.push(json!({
                        "xy":[i,j], "wash":wash, "expected":expected, "actual":actual,
                    }));
                }
                if actual == layer.rgb {
                    opaque += 1;
                } else if actual == wash {
                    bare += 1;
                } else if expected != layer.rgb
                    && expected != wash
                    && actual.iter().zip(expected).all(|(&a, e)| a.abs_diff(e) <= 1)
                {
                    // Allow a byte for coverage near the shadow's falloff
                    // and rounding. Neither endpoint ever counts as a match.
                    matches[band] += 1;
                    matched_washes.insert(wash);
                    colors.insert(actual);
                }
            }
        }
        let evidence = json!({
            "id":name, "xyxy":[l,t,r,b], "fill":layer.rgb, "alpha":layer.alpha,
            "samples":samples, "matches":matches, "opaque":opaque, "bare":bare, "readings":readings,
            "washes":washes.len(), "matchedWashes":matched_washes.len(), "colors":colors.len(),
        });
        // Ink, a stray rim and a small surviving translucent corner cannot
        // supply a majority of the clear pixels in each third of the patch.
        if matches
            .into_iter()
            .zip(samples)
            .any(|(m, n)| m < 32 || m * 2 <= n)
            || matched_washes.len() < washes.len().min(2)
        {
            return Err(format!("glass {name}: missing source-over fill {evidence}"));
        }
        Ok(evidence)
    }

    pub(super) fn inspect(
        &self,
        tree: &Tree,
        app: &App,
        g: Grammar,
        paint: Paint,
        light: bool,
    ) -> Result<Value, String> {
        let pane = app.active_id();
        let item = |key: &str| tree.ids.get(key).map(bounds);
        let alpha = byte(g.surface_opacity as f32);
        let mut result = json!({});
        if glass_editor(g) {
            let id = format!("composer-surface:{pane}");
            let surface = item(&id).ok_or_else(|| format!("glass: missing {id}"))?;
            let editor = item("composer-editor").ok_or("glass: missing editor")?;
            if !within(&editor, &surface) {
                return Err(format!("glass: editor {editor:?} outside {surface:?}"));
            }
            let (shadow, strength) = if g.composer_style == ComposerStyle::Docked {
                (paint.shadow, 0.)
            } else if g.stroke == 0 {
                (paint.accent, 0.13) // focused, borderless composer
            } else {
                (paint.shadow, if light { 0.22 } else { 0.36 })
            };
            // PlainEditor reserves six logical pixels below the text viewport.
            // Stay between the two controls, away from the corners and caret.
            let (x, y, w, h) = editor;
            let patch = (x + 2., y + h - 5., w - 4., 4.);
            let layer = Layer {
                rgb: rgb(paint.raised),
                alpha,
                shadow: rgb(shadow),
                strength: byte(strength),
            };
            result["dock"] = self.patch(&id, patch, &layer)?;
        }

        if g.stream == Stream::Bubble {
            let chat = item(&format!("chat:{pane}")).ok_or("glass: missing transcript")?;
            let rows = app.active_messages().ok_or("glass: missing messages")?;
            // The last visible byline per author selects the itinerary's
            // final question and reply, or the rows reached after scrolling.
            // Choose entirely by geometry, before reading any message ink.
            let mut selected = [None, None];
            let interior = |id: &str| {
                let card = item(&format!("row:{id}"))?;
                let author = item(&format!("author:{id}"))?;
                let stamp = item(&format!("status:{id}"));
                byline(card, author, stamp, chat, g)
            };
            for row in rows.iter() {
                if let Some(patch) = interior(&row.id) {
                    selected[usize::from(row.author == "user")] = Some((row.id, patch));
                } else if matches!(row.id.as_str(), "trip-back" | "trip-end") {
                    return Err(format!("glass: missing itinerary interior for {}", row.id));
                }
            }
            if selected.iter().all(Option::is_none) {
                return Err("glass: missing visible message interior".into());
            }
            let strength = if g.stroke == 0 {
                0
            } else {
                byte(if light { 0.16 } else { 0.32 })
            };
            for ((role, fill), choice) in [("reply", paint.raised), ("outgoing", paint.bubble)]
                .into_iter()
                .zip(selected)
            {
                if let Some((key, patch)) = choice {
                    let layer = Layer {
                        rgb: rgb(fill),
                        alpha,
                        shadow: rgb(paint.shadow),
                        strength,
                    };
                    result[role] = self.patch(&format!("row:{key}"), patch, &layer)?;
                }
            }
        }
        Ok(result)
    }
}

// The open part of the byline is between the label/clock and the far
// corner. The 10px message blur is offset down 4px. Stay three standard
// deviations from its lateral edges and clear of the top rim and body.
fn byline(card: Rect, author: Rect, stamp: Option<Rect>, chat: Rect, g: Grammar) -> Option<Rect> {
    let inset = f32::from(g.inner + g.inset) + 16.;
    let mut left = (card.0 + inset).max(author.0 + author.2 + 2.);
    if let Some(clock) = stamp.filter(|s| s.1 < author.1 + author.3) {
        left = left.max(clock.0 + clock.2 + 2.);
    }
    let top = (author.1 + 1.).max(card.1 + 16.);
    let right = card.0 + card.2 - inset;
    let bottom = (author.1 + author.3 - 1.).min(card.1 + card.3 - 8.);
    let patch = (left, top, right - left, bottom - top);
    (patch.2 >= 36. && patch.3 >= 3. && within(&patch, &chat)).then_some(patch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opaque_fill_fails_even_with_the_correct_gradient() {
        // Three independently calculated plateaus. The first shadowed
        // background is [3,33,47] before the 184/255 tint is applied.
        let wash = [[4, 44, 56], [20, 34, 62], [42, 24, 67]];
        let blended = [[23, 42, 64], [27, 40, 65], [31, 38, 66]];
        let layer = Layer {
            rgb: [33, 47, 72],
            alpha: byte(0.72),
            shadow: [5, 8, 24],
            strength: byte(0.36),
        };
        assert_eq!(wash.map(|pixel| layer.over(pixel)), blended);
        let raster = RgbImage::from_fn(120, 24, |x, _| image::Rgb(wash[x as usize / 40]));
        let probe = |colors: [Rgb; 3]| {
            let image = RgbImage::from_fn(136, 28, |x, y| {
                if (16..136).contains(&x) && (4..28).contains(&y) {
                    let tile = (x - 16) as usize / 40;
                    image::Rgb(if (10..18).contains(&y) {
                        colors[tile]
                    } else {
                        wash[tile]
                    })
                } else {
                    image::Rgb([0; 3])
                }
            });
            let frame = Frame {
                image: &image,
                raster: &raster,
                origin: (16, 4),
                scale: 2.,
            };
            frame.patch("surface", (8., 5., 60., 4.), &layer)
        };
        let valid = probe(blended).unwrap();
        assert_eq!(valid["matches"], json!([320, 320, 320]));
        assert_eq!(valid["readings"][0]["xy"], json!([36, 14]));
        assert_eq!(valid["readings"][2]["actual"], json!(blended[2]));
        assert!(probe([layer.rgb; 3]).is_err());
        assert!(probe(wash).is_err());
        assert!(probe([blended[0], blended[1], layer.rgb]).is_err());
        assert!(probe([blended[1]; 3]).is_err());
    }

    #[test]
    fn rounding_slack_never_admits_either_endpoint() {
        // At 230/255 the two background shades both produce [95; 3].
        // All three alternatives fit a naive one-byte tolerance.
        let layer = Layer {
            rgb: [96; 3],
            alpha: byte(0.90),
            shadow: [0; 3],
            strength: 0,
        };
        let raster = RgbImage::from_fn(96, 6, |x, _| image::Rgb([94, 94 + (x % 2) as u8, 94]));
        let probe = |image: &RgbImage| {
            let frame = Frame {
                image,
                raster: &raster,
                origin: (0, 0),
                scale: 1.5,
            };
            frame.patch("dock", (0., 0., 64., 4.), &layer)
        };
        assert!(probe(&RgbImage::from_pixel(96, 6, image::Rgb([95; 3]))).is_ok());
        assert!(probe(&RgbImage::from_pixel(96, 6, image::Rgb(layer.rgb))).is_err());
        assert!(probe(&raster).is_err());
    }
}

//! Rose Thread, Storm Smoke and Dune Grain. Both renderers receive the same five OKLab
//! stops. The last segment of the ramp returns to the page colour.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Gradient {
    Rose,
    RoseLight,
    Storm,
    StormLight,
    Dune,
    DuneLight,
}

impl Gradient {
    // Keep the idle and reduced-motion fields at the reference phase.
    // Working gives the same gentle phase nudge on both rendering paths.
    pub(crate) fn phase(time: f32, energy: f32) -> f32 {
        time + (energy - super::super::IDLE).max(0.) * 0.1
    }

    pub(crate) fn light(self) -> bool {
        matches!(self, Self::RoseLight | Self::StormLight | Self::DuneLight)
    }

    pub(crate) fn smoke(self) -> bool {
        matches!(self, Self::Storm | Self::StormLight)
    }

    pub(crate) fn arc(self) -> bool {
        matches!(self, Self::Dune | Self::DuneLight)
    }

    /// How much of the arc shows behind words that have no surface of their
    /// own. The light arc runs to navy, the colour of its own ink.
    pub(crate) fn reading(self) -> f32 {
        if self == Self::DuneLight { 0.48 } else { 0.56 }
    }

    pub(crate) fn stops(self, base: Color) -> [Color; 5] {
        let [a, b, c, d] = match self {
            Self::Rose => [0x1E8E5A, 0xF3F0DA, 0xFF9EBB, 0xE0457B],
            Self::RoseLight => [0x1E8E5A, 0x0C140D, 0xE0457B, 0xFF9EBB],
            Self::Storm => [0x2E3478, 0xA98BC4, 0xFFC9AE, 0xE4694F],
            Self::StormLight => [0xFFD3BE, 0xD9A6C0, 0x8E86C8, 0xC9CBEB],
            Self::Dune => [0x7E4A38, 0xC17858, 0x7A7357, 0x283545],
            Self::DuneLight => [0xC17858, 0x7A7357, 0x283545, 0x152233],
        };
        // Text needs a brighter panel than the sand itself. Keep the panels
        // light and let the paper behind them carry most of the sand.
        let page = if self == Self::DuneLight {
            mix(base, rgb(0xE0D3C0), 0.8)
        } else {
            base
        };
        [page, rgb(a), rgb(b), rgb(c), rgb(d)].map(oklab)
    }
}

// Match the reference's rounded matrices in both directions.
fn oklab(rgb: Color) -> Color {
    let [r, g, b] = rgb.map(|c| {
        let c = c / 255.;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    let l = (0.4122 * r + 0.5363 * g + 0.0514 * b).cbrt();
    let m = (0.2119 * r + 0.6807 * g + 0.1074 * b).cbrt();
    let s = (0.0883 * r + 0.2817 * g + 0.63 * b).cbrt();
    [
        0.2105 * l + 0.7936 * m - 0.0041 * s,
        1.978 * l - 2.4286 * m + 0.4506 * s,
        0.0259 * l + 0.7828 * m - 0.8087 * s,
    ]
}

fn srgb([l, a, b]: Color, dither: f32) -> Color {
    let x = (l + 0.3963 * a + 0.2158 * b).powi(3);
    let y = (l - 0.1056 * a - 0.0639 * b).powi(3);
    let z = (l - 0.0895 * a - 1.2915 * b).powi(3);
    [
        4.0767 * x - 3.3077 * y + 0.231 * z,
        -1.2684 * x + 2.6098 * y - 0.3413 * z,
        -0.0042 * x - 0.7034 * y + 1.7076 * z,
    ]
    .map(|c| {
        let c = c.clamp(0., 1.);
        let encoded = if c < 0.0031308 {
            c * 12.92
        } else {
            1.055 * c.powf(1. / 2.4) - 0.055
        };
        encoded * 255. + dither
    })
}

fn ramp(k: &[Color; 5], t: f32) -> Color {
    let t = t.clamp(0., 4.9999);
    let i = t as usize;
    let f = t.fract();
    mix(k[i], k[(i + 1) % 5], 0.4 * f + 0.6 * smooth(f))
}

fn fract(x: f32) -> f32 {
    x - x.floor()
}

fn hash(x: f32, y: f32) -> f32 {
    let a = fract(x * 0.1031);
    let b = fract(y * 0.1031);
    let dot = a * (b + 33.33) + b * (a + 33.33) + a * (a + 33.33);
    let p = a + dot;
    fract((p + (b + dot)) * p)
}

fn noise(x: f32, y: f32) -> f32 {
    let ease = |f: f32| f * f * f * (f * (f * 6. - 15.) + 10.);
    let (u, v) = (ease(fract(x)), ease(fract(y)));
    let (i, j) = (x.floor(), y.floor());
    let row = |y| hash(i, y) * (1. - u) + hash(i + 1., y) * u;
    row(j) * (1. - v) + row(j + 1.) * v
}

fn fbm(mut x: f32, mut y: f32) -> f32 {
    let mut sum = 0.;
    let mut a = 0.55;
    for _ in 0..4 {
        sum += a * noise(x, y);
        (x, y) = (1.6 * x - 1.2 * y + 5.7, 1.2 * x + 1.6 * y + 5.7);
        a *= 0.42;
    }
    sum / 0.92
}

struct Column {
    x: f32,
    line: f32,
    normal: f32,
}

impl Column {
    fn new(x: f32, time: f32) -> Self {
        let line = |u: f32| {
            0.56 - 0.34 * (u - 0.27)
                + 0.10 * (u * 4.4 - time * 0.42 + 0.4).sin()
                + 0.045 * (u * 8.3 - time * 0.27 + 2.).sin()
        };
        let slope = (line(x + 0.004) - line(x - 0.004)) / 0.008;
        Self {
            x,
            line: line(x),
            normal: (1. + 0.6 * slope * slope).sqrt(),
        }
    }

    fn across(&self, y: f32, h: f32) -> f32 {
        ((y - self.line) / h / self.normal + 0.5) * 5.
    }

    fn smoke(&self, y: f32, time: f32, k: &[Color; 5], light: bool) -> Color {
        let u = self.x * 2.7 + time * 0.018;
        let v = y * 2.7 + time * 0.035;
        let wx = fbm(u + 3.1, v + 3.1) - 0.5;
        let wy = fbm(u + 8.3, v + 2.8) - 0.5;
        let a = u * 1.15 + wx * 0.85;
        let b = v * 1.15 + wy * 0.85;
        let n = fbm(a, b);
        let up = fbm(a - 0.04, b - 0.16);
        let fine = fbm(self.x * 8.5 + wx * 1.6, y * 8.5 + wy * 1.6 + time * 0.05);
        let t = self.across(y + (n - 0.5) * 0.62 + (fine - 0.5) * 0.13, 0.72);
        let c = ramp(k, t);
        let lit = (0.62 + (up - n) * 2.6 + (fine - 0.5) * 0.7).clamp(0., 1.);
        let shade = if light {
            mix(k[3], c, 0.80)
        } else {
            mix(k[0], c, 0.52)
        };
        mix(c, shade, (1. - lit) * step(0.15, 1.4, t.min(5. - t)))
    }
}

/// Pigment swept across grained paper in one arc, with a slow glint along
/// it. `(x, y)` is a texel, one point wide in the software field. The band
/// follows an ellipse in page fractions, so it keeps its composition in any
/// window. The grain stays in points.
fn arc(x: f32, y: f32, [w, h]: [f32; 2], time: f32, k: &[Color; 5]) -> Color {
    let (qx, qy) = ((x / w + 0.007) / 0.96, (y / h + 0.036) / 0.694);
    let r = qx.hypot(qy);
    let slope = (qx / 0.96 / w).hypot(qy / 0.694 / h) / r;
    let angle = qy.atan2(qx);
    // Turn the lattice so its axes do not show in the paper.
    let (a, b) = (0.8 * x - 0.6 * y, 0.6 * x + 0.8 * y);
    let fine = hash(x, y) - 0.5;
    let pulp = noise(a / 1.6, b / 1.6) - 0.5;
    let cloud = noise(a / 90., b / 90.) - 0.5;
    let ridge = 1. - (2. * noise(a / 5.2 + 17., b / 5.2 + 9.) - 1.).abs();
    let fibre = step(0.88, 0.99, ridge)
        * step(0.55, 0.75, noise(a / 8. + 3., b / 8. + 31.))
        * (2. * step(0.4, 0.6, noise(a / 15. + 71., b / 15. + 5.)) - 1.);

    // Loose grains at the rims, a smoother blend between the pigments.
    let loose = 0.45 + 0.75 * step(0.10, 0.24, (r - 1.06).abs());
    let e = r + cloud * 0.04 + (pulp * 0.07 + fine * 0.08) * loose;
    let mut color = k[0];
    let rims = [0.74, 0.93, 1.09, 1.20, 1.29, 1.47];
    for i in 0..5 {
        color = mix(color, k[(i + 1) % 5], step(rims[i], rims[i + 1], e));
    }

    let ring = r * 58.;
    let n = ring.floor();
    let seed = hash(n + 3.5, 7.5);
    let off = (fract(ring) - (0.25 + 0.5 * seed)).abs() / 58. / slope;
    let hairline = (1. - step(0.1, 1., off))
        * step(0.56, 0.92, noise(angle * 4. + seed * 97., n * 3.7 + 0.5))
        * (0.35 + 0.65 * hash(n + 0.5, 41.5))
        * step(0.80, 0.92, r)
        * (1. - step(1.30, 1.45, r));
    let bell = |d: f32, width: f32| (-(d / width).powi(2)).exp();
    let glint = bell(angle - 0.86 - 0.25 * (time * 0.24).sin(), 0.36);
    let d = r - 1. + pulp * 0.012;
    let glow = (0.80 * bell(d, 0.016) + 0.34 * bell(d, 0.055)) * glint + 0.55 * hairline;
    // Warm white, #FFF1DA in OKLab.
    color = mix(color, [0.9632, 0.0056, 0.0333], glow.clamp(0., 0.92));
    color[0] += fine * 0.026 + pulp * 0.030 + fibre * 0.030;
    color
}

pub(super) fn render(s: Scene, gradient: Gradient) -> SharedPixelBuffer<Rgba8Pixel> {
    let s = Scene {
        t: Gradient::phase(s.t, s.e),
        ..s
    };
    let k = gradient.stops(s.base);
    let h = s.h as f32;
    if gradient.arc() {
        let size = [s.w as f32, h];
        return s.draw(|u, v| srgb(arc(u * size[0], v * h, size, s.t, &k), 0.));
    }
    let columns: Vec<_> = (0..s.w)
        .map(|i| Column::new((i as f32 + 0.5) / h, s.t))
        .collect();
    // Compute the perturbed contour once per pixel. fwidth uses the other
    // two samples in each 2x2 fragment quad, even on a negative contour.
    let contours: Vec<f32> = if gradient.smoke() {
        Vec::new()
    } else {
        (0..s.w * s.h)
            .into_par_iter()
            .map(|i| {
                let col = &columns[i % s.w];
                let y = ((i / s.w) as f32 + 0.5) / h;
                (y - col.line * 0.9) * h / 9.5 + (fbm(col.x * 3.4, y * 3.4 + s.t * 0.03) - 0.5) * 7.
            })
            .collect()
    };
    s.draw(|u, y| {
        let x = (u * s.w as f32) as usize;
        let col = &columns[x];
        let color = if gradient.smoke() {
            col.smoke(y, s.t, &k, gradient.light())
        } else {
            let i = (y * h) as usize * s.w + x;
            let l = contours[i];
            let neighbor = if (i / s.w).is_multiple_of(2) {
                i + s.w
            } else {
                i - s.w
            };
            let w = ((contours[i ^ 1] - l).abs() + (contours[neighbor] - l).abs()).max(1e-6);
            let t = col.across(y, 0.66);
            let e = step(0.1, 1.5, t.min(5. - t));
            let th = 0.055 + (0.40 - 0.055) * e;
            let ink = mix(mix(k[0], k[1], 0.55), ramp(&k, t), step(0., 0.5, e));
            mix(k[0], ink, step(w, -w, (fract(l) - 0.5).abs() - th))
        };
        srgb(color, hash(x as f32 + 0.5, (1. - y) * h) - 0.5)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn faint_words_stay_readable_over_the_arc() {
        let luminance = |c: Color| {
            let [r, g, b] = c.map(|v| {
                let v = v / 255.;
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            });
            0.2126 * r + 0.7152 * g + 0.0722 * b
        };
        for (id, g) in [
            ("dune-grain", Gradient::Dune),
            ("dune-grain-light", Gradient::DuneLight),
        ] {
            let theme = clarp_core::reading_theme::effective(id);
            let token = |key: &str| {
                let c = crate::view::color(theme[key].as_str().unwrap()).unwrap();
                [c.red(), c.green(), c.blue()].map(f32::from)
            };
            let window = token("window");
            let [page, stops @ ..] = g.stops(window);
            for stop in stops {
                for grain in [-0.03, 0.03] {
                    let mut c = mix(page, stop, g.reading());
                    c[0] += grain;
                    // A chat pane lays half of the window colour over the page.
                    let behind = luminance(mix(srgb(c, 0.), window, 0.5)) + 0.05;
                    for ink in ["mutedText", "faintText", "secondary"] {
                        let ink = luminance(token(ink)) + 0.05;
                        let ratio = ink.max(behind) / ink.min(behind);
                        assert!(ratio >= 4.5, "{id} {ratio}");
                    }
                }
            }
        }
    }
}

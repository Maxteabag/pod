use super::{LAST, Row, VEIL, ramp};
use crate::{
    grammar::{GradientKind, Grammar, Texture},
    paint::Paint,
};
use std::sync::LazyLock;

// The only input to the hash is a local position in a tile. It must stay
// stable across resize, different processes and different CPU word sizes.
fn grain(x: usize, y: usize) -> u8 {
    let mut n = (x as u32).wrapping_mul(0x9e37_79b1) ^ (y as u32).wrapping_mul(0x85eb_ca77);
    n = (n ^ (n >> 16)).wrapping_mul(0x7feb_352d);
    n = (n ^ (n >> 15)).wrapping_mul(0x846c_a68b);
    (n ^ (n >> 16)) as u8
}

struct Tile {
    width: usize,
    height: usize,
    data: Vec<u8>,
}

impl Tile {
    fn new(texture: Texture, w: usize, h: usize, dpi: f64) -> Self {
        let period = match texture {
            Texture::None => 0., // One constant mask entry at every DPI.
            Texture::DotGrid => 20.,
            _ => 64.,
        };
        let size = ((period * dpi).round() as usize).max(1);
        let width = size.min(w);
        let height = size.min(h);
        let logical = |i: usize| (i as f64 * period / size as f64) as usize;
        let offset = |i: usize| i.abs_diff(size / 2) as f64 / dpi;
        let mut data = Vec::with_capacity(width * height);
        for y in 0..height {
            let v = logical(y);
            for x in 0..width {
                let u = logical(x);
                let speck = grain(x, y);
                let level = match texture {
                    Texture::DotGrid => {
                        let d2 = offset(x).powi(2) + offset(y).powi(2);
                        if d2 <= 0.5 {
                            4
                        } else if d2 <= 1.25 {
                            1
                        } else {
                            0
                        }
                    }
                    Texture::PaperGrain => {
                        // Pulp, thin fibres and individual flecks.
                        (grain(u / 2, v / 2) & 1)
                            + 2 * u8::from(grain(u / 4, v) & 7 == 0)
                            + (speck >> 7)
                    }
                    Texture::Linen => {
                        let warp = (u % 4 == 0) as u8;
                        let weft = (v % 4 == 0) as u8;
                        warp + weft + (grain(u, 0) & 1) + (grain(0, v) & 1)
                    }
                    Texture::FineNoise => (speck & 3) + (speck >> 7),
                    Texture::AmbientGlow => speck, // sub-level dithering threshold
                    Texture::None => 0,
                };
                data.push(level);
            }
        }
        Self {
            width,
            height,
            data,
        }
    }

    fn line(&self, y: usize) -> &[u8] {
        let start = (y % self.height) * self.width;
        &self.data[start..start + self.width]
    }
}

// Axis coordinates add up to LAST for a linear wash and SQUARED for
// a radial one. Radius indices are independent of the theme, DPI and
// viewport, so all resizes share this fixed 8 KiB table.
const SQUARED: usize = 4096;
static RADII: LazyLock<[u16; SQUARED + 1]> = LazyLock::new(|| {
    std::array::from_fn(|i| ((i as f64 / SQUARED as f64).sqrt() * LAST as f64).round() as u16)
});

struct Axis {
    wash: usize,
    near: u32,
    far: u32,
}

impl Axis {
    fn at(i: usize, len: usize, dims: usize, kind: Option<GradientKind>, horizontal: bool) -> Self {
        let last = (len - 1) as f64;
        let t = if len == 1 { 0. } else { i as f64 / last };
        let wash = match kind {
            None | Some(GradientKind::Reeded | GradientKind::Frosted | GradientKind::Faceted) => 0,
            Some(GradientKind::Linear) => (t * (LAST / dims) as f64).round() as usize,
            Some(GradientKind::Radial) => {
                let centre = (last * if horizontal { 0.20 } else { 0.16 }).round();
                let d = (i as f64 - centre) / (last - centre).max(1.);
                (d * d * (SQUARED / dims) as f64).round() as usize
            }
        };
        // Separable, compact light pools. The squared falloff has a soft
        // edge, with value and first derivative both zero outside the pool.
        let pool = |centre: f64| {
            let d = (t - centre) / 0.54;
            (256. * (1. - d * d).max(0.).powi(2)).round() as u32
        };
        let near = pool(if horizontal { 0.22 } else { 0.18 });
        let far = pool(if horizontal { 0.81 } else { 0.63 });
        Self { wash, near, far }
    }

    fn glow(&self, other: &Self, dither: u8) -> usize {
        let intensity = (self.near * other.near).max(self.far * other.far);
        // Intensity is 0..=65536. Offset less than one level before
        // quantizing to break up contours without exceeding the proof.
        (intensity as usize * VEIL + usize::from(dither) * 256) >> 16
    }
}

// The glass changes the point sampled on the certified ramp. Neither the
// highlights nor the shadows add any colours outside its contrast proof.
fn glass_index(kind: GradientKind, u: f32, v: f32, count: f32) -> usize {
    let x = u - 0.5;
    let y = v - 0.5;
    let (band, phase) = match kind {
        GradientKind::Reeded => (y + 0.62 * x - 0.65 * x * x + 0.08, count * u),
        GradientKind::Frosted => {
            let arc = (x + 0.37).powi(2) + (y - 0.49).powi(2);
            (0.62 - arc, arc * 4.5)
        }
        GradientKind::Faceted => (
            x - 0.56 * y + 0.52 * y * y - 0.06,
            (u + 0.38 * v) * count * 0.54,
        ),
        _ => unreachable!(),
    };
    let lens = phase.fract() * 2. - 1.;
    let rim = lens.powi(8);
    let bend = match kind {
        GradientKind::Reeded => 0.052 * lens * (1. + lens * lens),
        GradientKind::Frosted => 0.024 * lens * (1. - lens * lens),
        _ => 0.14 * lens,
    };
    // A soft-focus light on either side of the fold. Leave a quieter
    // centre and catch a thin reflection on the polished edge.
    let d = band + bend;
    let pool = |t: f32| (1. - (t * 2.6).powi(2)).max(0.).powi(2);
    let light = pool(d - 0.34) - pool(d + 0.34);
    let reflection = if kind == GradientKind::Frosted {
        0.12
    } else {
        0.38
    };
    let field = light * (1. - reflection * rim) + 0.07 * lens * rim;
    ((0.5 + field * 0.5).clamp(0., 1.) * LAST as f32).round() as usize
}

// For a flat background, expand the painted tile with bulk copies.
fn repeat_tile(dst: &mut [u8], stride: usize, tile: &Tile, colors: &Row) {
    let period = tile.width * 3;
    for (y, row) in dst.chunks_exact_mut(stride).take(tile.height).enumerate() {
        for (pixel, &level) in row.as_chunks_mut::<3>().0.iter_mut().zip(tile.line(y)) {
            *pixel = colors[usize::from(level)];
        }
        for offset in (period..stride).step_by(period) {
            row.copy_within(..period.min(stride - offset), offset);
        }
    }
    let band = stride * tile.height;
    for offset in (band..dst.len()).step_by(band) {
        dst.copy_within(..band.min(dst.len() - offset), offset);
    }
}

/// Opaque packed RGB in physical pixels, top to bottom. DPI is the scale
/// factor (1.0 at normal density). Zero size, invalid scale and impossible
/// output allocations return an empty buffer. The caller caches the result.
pub fn raster(g: &Grammar, p: &Paint, width: u32, height: u32, dpi: f32, sidebar: bool) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || !dpi.is_finite() || dpi <= 0. {
        return Vec::new();
    }
    let Some(len) = w.checked_mul(h).and_then(|n| n.checked_mul(3)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if out.try_reserve_exact(len).is_err() {
        return out;
    }
    out.resize(len, 0);
    raster_into(g, p, width, height, dpi, sidebar, &mut out);
    out
}

/// Write directly into a renderer-owned packed RGB buffer, without a second
/// frame-sized allocation. Reject invalid dimensions before touching it.
pub fn raster_into(
    g: &Grammar,
    p: &Paint,
    width: u32,
    height: u32,
    dpi: f32,
    sidebar: bool,
    out: &mut [u8],
) -> bool {
    let (w, h) = (width as usize, height as usize);
    if w == 0
        || h == 0
        || !dpi.is_finite()
        || dpi <= 0.
        || w.checked_mul(h).and_then(|n| n.checked_mul(3)) != Some(out.len())
    {
        return false;
    }
    let stride = w * 3;
    let rgb = |[_, r, g, b]: [u8; 4]| [r, g, b];
    let mut colors = ramp(g, rgb(p.window), rgb(p.sunken), sidebar);
    let kind = if sidebar {
        None
    } else {
        g.backdrop_gradient.map(|g| g.kind)
    };
    let tile = Tile::new(g.texture, w, h, f64::from(dpi));
    if kind.is_none() && !matches!(g.texture, Texture::AmbientGlow) {
        repeat_tile(out, stride, &tile, &colors[0]);
        return true;
    }
    if matches!(kind, Some(GradientKind::Radial)) {
        colors = RADII.iter().map(|&r| colors[usize::from(r)]).collect();
    }
    let dims = ((w > 1) as usize + (h > 1) as usize).max(1);
    let count = (width as f32 / dpi / 36.).clamp(12., 48.);
    let xs: Vec<_> = (0..w).map(|x| Axis::at(x, w, dims, kind, true)).collect();
    for (y, row) in out.chunks_exact_mut(stride).enumerate() {
        let dy = Axis::at(y, h, dims, kind, false);
        let pixels = row.as_chunks_mut::<3>().0.iter_mut().zip(&xs);
        let mask = tile.line(y).iter().cycle();
        if let Some(
            glass @ (GradientKind::Reeded | GradientKind::Frosted | GradientKind::Faceted),
        ) = kind
        {
            let v = (y as f32 + 0.5) / height as f32;
            for (x, ((pixel, dx), &level)) in pixels.zip(mask).enumerate() {
                let u = (x as f32 + 0.5) / width as f32;
                let index = glass_index(glass, u, v, count);
                let veil = if g.texture == Texture::AmbientGlow {
                    dx.glow(&dy, level)
                } else {
                    usize::from(level)
                };
                *pixel = colors[index][veil];
            }
            continue;
        }
        match g.texture {
            Texture::None => {
                for (pixel, dx) in pixels {
                    *pixel = colors[dx.wash + dy.wash][0];
                }
            }
            Texture::AmbientGlow => {
                for ((pixel, dx), &dither) in pixels.zip(mask) {
                    *pixel = colors[dx.wash + dy.wash][dx.glow(&dy, dither)];
                }
            }
            _ => {
                for ((pixel, dx), &level) in pixels.zip(mask) {
                    *pixel = colors[dx.wash + dy.wash][usize::from(level)];
                }
            }
        }
    }
    true
}

//! The compiler and renderer use the same finite set of encoded sRGB bytes.
//! Viewport size, shape and DPI only choose indices in this table.

use crate::{
    color::Rgb,
    grammar::{Grammar, Texture},
};

mod backdrop;
mod verify;
#[cfg(feature = "slint-audit")]
pub(crate) use verify::SurfaceAudit;
pub use backdrop::{raster, raster_into};
pub use verify::{Proof, proof, summary, validate};

// Each half of the ramp can represent every byte transition. In particular
// the midpoint is an actual entry, even when the viewport has even width.
const HALF: usize = 256;
const LAST: usize = 2 * HALF;
const VEIL: usize = 4;
type Row = [Rgb; VEIL + 1];

// Same HSL lightness rule as the base palette gate. Paint stores the window
// bytes, so proof and rendering can both infer the direction from that role.
fn light([r, g, b]: Rgb) -> bool {
    u16::from(r.max(g).max(b)) + u16::from(r.min(g).min(b)) > 255
}

fn mix(a: Rgb, b: Rgb, t: usize, scale: usize) -> Rgb {
    std::array::from_fn(|i| {
        let sum = usize::from(a[i]) * (scale - t) + usize::from(b[i]) * t;
        ((sum + scale / 2) / scale) as u8
    })
}

fn ramp(g: &Grammar, window: Rgb, sunken: Rgb, sidebar: bool) -> Vec<Row> {
    // Mix *towards* the opposite neutral. This is a convex combination
    // even on sRGB cube faces, so there are no out-of-gamut intermediates.
    let neutral = if light(window) { [0; 3] } else { [255; 3] };
    let row = |base| match g.texture {
        Texture::None => [base; VEIL + 1],
        _ => std::array::from_fn(|i| mix(base, neutral, i, 255)),
    };
    if sidebar {
        return vec![row(sunken)];
    }
    let Some(gradient) = g.backdrop_gradient else {
        return vec![row(window)];
    };
    let [a, b, c] = gradient.stops;
    (0..=LAST)
        .map(|i| {
            row(if i <= HALF {
                mix(a, b, i, HALF)
            } else {
                mix(b, c, i - HALF, HALF)
            })
        })
        .collect()
}

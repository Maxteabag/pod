//! The welcome horizon uses the unoccluded light field. The composer
//! applies its own opacity. Fade into the actual window at the top seam.
use super::{Rgba8Pixel, SharedPixelBuffer, mix, smooth};
use rayon::prelude::*;

mod atmosphere;
mod glass;
mod organic;
mod print;
mod sky;
mod textured;
mod thermal;
pub(super) use textured::Gradient;

type Color = [f32; 3];
const fn rgb(hex: u32) -> Color {
    [
        (hex >> 16) as f32,
        ((hex >> 8) & 255) as f32,
        (hex & 255) as f32,
    ]
}
fn step(lo: f32, hi: f32, x: f32) -> f32 {
    smooth((x - lo) / (hi - lo))
}
fn bell(x: f32) -> f32 {
    (-x * x).exp2()
}
fn add(a: Color, b: Color, k: f32) -> Color {
    std::array::from_fn(|i| a[i] + b[i] * k)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Field {
    Glass(usize),
    Silk,
    Mesh,
    Rings,
    Stars,
    Ember,
    Night,
    Riso,
    Compass,
    Pool,
    Muscat,
    Lava,
    Fireplace,
    Aurora,
    Tokyo,
    Arctic,
    Jazz,
    Studio,
    Terminal,
    Textured(Gradient),
}
pub(super) const THEMES: [(&str, Field); 28] = [
    ("aurora-prism", Field::Glass(0)),
    ("solar-prism", Field::Glass(1)),
    ("crimson-prism", Field::Glass(2)),
    ("arctic-prism", Field::Glass(3)),
    ("silk-aurora", Field::Silk),
    ("liquid-mesh", Field::Mesh),
    ("orbital-rings", Field::Rings),
    ("starfield-horizon", Field::Stars),
    ("ember-halftone", Field::Ember),
    ("night-halftone", Field::Night),
    ("riso-halftone", Field::Riso),
    ("compass-field", Field::Compass),
    ("cobalt-pool", Field::Pool),
    ("sunlit-muscat", Field::Muscat),
    ("lava-lamp", Field::Lava),
    ("fireplace", Field::Fireplace),
    ("obsidian-aurora", Field::Aurora),
    ("tokyo-neon", Field::Tokyo),
    ("arctic-glass", Field::Arctic),
    ("midnight-jazz-noir", Field::Jazz),
    ("nocturne-studio", Field::Studio),
    ("cyber-terminal", Field::Terminal),
    ("rose-thread", Field::Textured(Gradient::Rose)),
    ("rose-thread-light", Field::Textured(Gradient::RoseLight)),
    ("storm-smoke", Field::Textured(Gradient::Storm)),
    ("storm-smoke-light", Field::Textured(Gradient::StormLight)),
    ("dune-grain", Field::Textured(Gradient::Dune)),
    ("dune-grain-light", Field::Textured(Gradient::DuneLight)),
];

#[derive(Clone, Copy)]
struct Scene {
    w: usize,
    h: usize,
    base: Color,
    t: f32,
    e: f32,
}
impl Scene {
    fn aspect(self) -> f32 {
        self.w as f32 / self.h as f32
    }
    fn lit(self, u: f32, v: f32, light: Color) -> Color {
        let edge = step(
            0.08,
            0.49,
            (((u - 0.5) * 0.65).powi(2) + (v - 0.5).powi(2)).sqrt(),
        );
        let exposure = (0.32 + 0.59 * edge) * (1. + self.e * 0.2);
        add(self.base, light.map(|c| c.clamp(0., 255.)), exposure)
    }
    fn draw(self, shader: impl Fn(f32, f32) -> Color + Sync) -> SharedPixelBuffer<Rgba8Pixel> {
        let mut image = SharedPixelBuffer::new(self.w as u32, self.h as u32);
        image
            .make_mut_slice()
            .par_chunks_mut(self.w)
            .enumerate()
            .for_each(|(y, row)| {
                let v = (y as f32 + 0.5) / self.h as f32;
                let fade = step(0., 0.22, v);
                for (x, pixel) in row.iter_mut().enumerate() {
                    let u = (x as f32 + 0.5) / self.w as f32;
                    let [r, g, b] = mix(self.base, shader(u, v), fade).map(|c| (c + 0.5) as u8);
                    *pixel = Rgba8Pixel { r, g, b, a: 255 };
                }
            });
        image
    }
}
impl Field {
    pub(super) fn render(
        self,
        base: Color,
        t: f32,
        e: f32,
        ribs: f32,
    ) -> SharedPixelBuffer<Rgba8Pixel> {
        let (w, h) = match self {
            // Align every rim with the same subpixel phase, even on wide screens.
            Self::Glass(_) => (16 * ribs as usize, super::HEIGHT),
            Self::Silk | Self::Mesh | Self::Pool | Self::Muscat | Self::Fireplace | Self::Lava => {
                (super::WIDTH, super::HEIGHT)
            }
            // Match the 640x320 presentation. Smoke takes the existing
            // bilinear path from a half-width, half-height source.
            Self::Textured(g) if g.smoke() => (super::WIDTH, super::HEIGHT),
            Self::Textured(_) => (2 * super::WIDTH, 2 * super::HEIGHT),
            _ => (512, 288),
        };
        let s = Scene { w, h, base, t, e };
        let frame = match self {
            Self::Glass(i) => glass::prism(s, i, ribs),
            Self::Silk => organic::silk(s),
            Self::Mesh => organic::mesh(s),
            Self::Pool => organic::pool(s),
            Self::Muscat => organic::muscat(s),
            Self::Lava => thermal::lava(s),
            Self::Fireplace => thermal::fireplace(s),
            Self::Aurora
            | Self::Tokyo
            | Self::Arctic
            | Self::Jazz
            | Self::Studio
            | Self::Terminal => atmosphere::render(s, self),
            Self::Textured(g) => textured::render(s, g),
            Self::Rings => sky::rings(s),
            Self::Stars => sky::stars(s),
            Self::Compass => print::compass(s),
            Self::Ember | Self::Night | Self::Riso => print::screen(s, self),
        };
        if w == super::WIDTH {
            super::bilinear(&frame, 0)
        } else {
            frame
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_fields_move_and_settle_on_their_own_canvas() {
        let mut hashes = std::collections::HashSet::new();
        let hasher = std::collections::hash_map::RandomState::new();
        use std::hash::BuildHasher;
        for (id, field) in THEMES {
            let theme = clarp_core::reading_theme::effective(id);
            assert_eq!(theme["id"], id);
            assert_eq!(
                theme["light"],
                matches!(
                    field,
                    Field::Riso
                        | Field::Compass
                        | Field::Muscat
                        | Field::Arctic
                        | Field::Textured(
                            Gradient::RoseLight | Gradient::StormLight | Gradient::DuneLight
                        )
                )
            );
            let c = crate::view::color(theme["window"].as_str().unwrap()).unwrap();
            let base = [c.red(), c.green(), c.blue()];
            let frame = |t| field.render(base.map(f32::from), t, 0.25, 49.);
            let still = frame(1.8);
            assert_eq!(still.as_bytes(), frame(1.8).as_bytes());
            assert_ne!(still.as_bytes(), frame(2.4).as_bytes());
            assert!(
                still.as_slice()[..still.width() as usize]
                    .iter()
                    .all(|p| [p.r, p.g, p.b] == base)
            );
            assert!(hashes.insert(hasher.hash_one(still.as_bytes())));
        }
    }
    #[test]
    #[cfg(not(debug_assertions))]
    fn release_timings() {
        for (id, field) in THEMES {
            let mut times = std::array::from_fn::<_, 31, _>(|i| {
                let start = std::time::Instant::now();
                std::hint::black_box(field.render([6.; 3], 1.8 + i as f32 * 0.033, 0.85, 49.));
                start.elapsed()
            });
            times.sort_unstable();
            println!("{id} median {:?} p90 {:?}", times[15], times[27]);
        }
    }
}

//! A liquid light field seen through a sheet of cylindrical glass reeds.
//! The field and the optics are separable by scanline. Wave phases are
//! calculated once per column and wavelength samples share one field row.

mod fields;
mod gpu;

use crate::control::bindings::*;
use std::cell::Cell;
use std::time::Instant;

use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer};

use crate::{AppWindow, LiquidPrism};

const WIDTH: usize = 320;
const HEIGHT: usize = 160;

// Use points for both the window shader and the smaller software texture.
fn rib_count(width: f32) -> f32 {
    (width / 26.).round().clamp(22., 96.)
}

const OBSIDIAN: [u8; 3] = [6, 6, 10];
const FADE_START: f32 = 0.15;
const DARK_ROWS: usize = (FADE_START * (HEIGHT - 1) as f32) as usize + 1;
const DARK_PIXEL: Rgba8Pixel = Rgba8Pixel {
    r: OBSIDIAN[0],
    g: OBSIDIAN[1],
    b: OBSIDIAN[2],
    a: 255,
};
const IDLE: f32 = 0.25;
const WORKING: f32 = 0.85;
const STILL_PHASE: f32 = 1.8;
// All temporal frequencies are multiples of 0.01. Wrapping at their
// common period keeps the clock precise on a long-running desktop.
const PERIOD: f32 = std::f32::consts::TAU * 100.;

const INDIGO: [f32; 3] = [59., 75., 255.];
const VIOLET: [f32; 3] = [155., 107., 255.];
const ICE: [f32; 3] = [110., 231., 255.];
const SILVER: [f32; 3] = [238., 242., 255.];
const GOLD: [f32; 3] = [245., 201., 139.];

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

#[derive(Clone, Copy)]
struct Wave {
    crest: f32,
    undertow: f32,
    hue: [f32; 3],
    glint: [f32; 3],
    light: f32,
}

impl Wave {
    fn at(x: f32, t: f32, energy: f32) -> Self {
        // The second octave warps the domain of the two main waves. The
        // short octave puts a fine liquid fold on the leading caustic.
        let warped = x + 0.094 * (8.1 * x + 0.92 * t).sin() + 0.025 * (21. * x - 0.64 * t).sin();
        let crest = 0.69
            + 0.104 * (9.5 * warped - 0.91 * t).sin()
            + 0.054 * (16.2 * warped + 0.53 * t).sin();
        let undertow = 0.825
            + 0.073 * (11.1 * warped + 0.65 * t + 1.7).sin()
            + 0.034 * (28. * x - 1.17 * t).sin();
        let spectrum = (0.5 + 0.5 * (10. * warped + 0.96 * t).sin()) * 4.;
        let colors = [INDIGO, VIOLET, ICE, SILVER, GOLD];
        let band = (spectrum as usize).min(3);
        let hue = mix(
            colors[band],
            colors[band + 1],
            smooth(spectrum - band as f32),
        );
        Self {
            crest,
            undertow,
            hue: mix(INDIGO, hue, 0.81 + 0.19 * energy),
            glint: mix(hue, SILVER, 0.38),
            light: (0.75 + 0.25 * (17. * warped - t).cos())
                * smooth(x / 0.15)
                * smooth((1. - x) / 0.15),
        }
    }

    #[inline]
    fn sample(self, y: f32, energy: f32) -> [f32; 3] {
        let d = (y - self.crest).abs();
        let body = smooth(1. - d * 4.5);
        let edge = smooth(1. - d * 20.);
        let below = smooth(1. - (y - self.undertow).abs() * 10.5);
        let veil = smooth(1. - (y - self.crest - 0.08).abs() * 3.2);
        let field = self.light * (0.57 + energy * 0.42);
        std::array::from_fn(|i| {
            field
                * (self.hue[i] * (0.44 * body + 0.25 * below)
                    + self.glint[i] * 0.49 * edge
                    + INDIGO[i] * 0.17 * veil)
        })
    }
}

struct Ray {
    left: usize,
    fraction: f32,
}

impl Ray {
    fn at(x: f32) -> Self {
        let x = x.clamp(0., (WIDTH - 1) as f32);
        let left = (x as usize).min(WIDTH - 2);
        Self {
            left,
            fraction: x - left as f32,
        }
    }

    #[inline]
    fn sample(&self, row: &[[f32; 3]; WIDTH], channel: usize) -> f32 {
        let a = row[self.left][channel];
        a + (row[self.left + 1][channel] - a) * self.fraction
    }
}

struct Reed {
    rays: [Ray; 3],
    transmission: f32,
    reflection: f32,
}

impl Reed {
    fn at(column: usize, ribs: f32) -> Self {
        let x = column as f32 + 0.5;
        let normal_x = 2. * (x * ribs / WIDTH as f32).fract() - 1.;
        let normal_z = (1. - normal_x * normal_x).sqrt();
        // The cylindrical normal grows steep near grazing incidence. Bend
        // the transmitted ray towards the axis, with blue bending most.
        let pitch = WIDTH as f32 / ribs;
        let bend = -normal_x * pitch * (0.13125 + 0.30 * (1. - normal_z));
        let grazing = 1. - normal_z;
        let fresnel = 0.04 + 0.96 * grazing.powi(5);
        let key_light = smooth((normal_x + 0.72) / 1.7);
        let rim = smooth(1. - (normal_x - 0.86).abs() * 7.);
        Self {
            rays: [0.84, 1., 1.17].map(|dispersion| Ray::at(column as f32 + bend * dispersion)),
            transmission: (0.76 + 0.24 * normal_z) * (1. - 0.72 * fresnel),
            reflection: 0.52 * fresnel * key_light + 0.13 * rim,
        }
    }
}

fn render(t: f32, energy: f32, ribs: f32) -> SharedPixelBuffer<Rgba8Pixel> {
    let energy = energy.clamp(0., 1.);
    let waves: [Wave; WIDTH] =
        std::array::from_fn(|x| Wave::at((x as f32 + 0.5) / WIDTH as f32, t, energy));
    let reeds: [Reed; WIDTH] = std::array::from_fn(|x| Reed::at(x, ribs));
    let mut image = SharedPixelBuffer::new(WIDTH as u32, HEIGHT as u32);
    let mut field = [[0.; 3]; WIDTH];
    let (rows, _) = image.make_mut_slice().as_chunks_mut::<WIDTH>();
    for (row, pixels) in rows.iter_mut().enumerate() {
        let y = row as f32 / (HEIGHT - 1) as f32;
        if row < DARK_ROWS {
            pixels.fill(DARK_PIXEL);
            continue;
        }
        let reveal = smooth((y - FADE_START) / 0.46);
        let veil = reveal * (1. - 0.47 * smooth((y - 0.88) / 0.12));
        for (sample, wave) in field.iter_mut().zip(&waves) {
            *sample = wave.sample(y, energy);
        }
        for (pixel, (reed, lamp)) in pixels.iter_mut().zip(reeds.iter().zip(&field)) {
            // The rim lights up only where it catches light from the field.
            let reflection = reed.reflection * (0.46 * lamp[2] + 0.29 * lamp[1]);
            let [r, g, b] = std::array::from_fn(|i| {
                let light = reed.rays[i].sample(&field, i) * reed.transmission
                    + reflection * [0.83, 0.91, 1.][i];
                (f32::from(OBSIDIAN[i]) + light * veil + 0.5) as u8
            });
            *pixel = Rgba8Pixel { r, g, b, a: 255 };
        }
    }
    image
}

// The software renderer samples images on a nearest-neighbour grid. Give
// both backends a bilinear-prefiltered texture so the ribs stay smooth even
// when each source pixel spans several window pixels. Quarter-pixel taps
// preserve the centers of the original texels and clamp at the edge.
fn presentation(frame: &SharedPixelBuffer<Rgba8Pixel>) -> SharedPixelBuffer<Rgba8Pixel> {
    bilinear(frame, DARK_ROWS)
}

fn bilinear(
    frame: &SharedPixelBuffer<Rgba8Pixel>,
    dark_rows: usize,
) -> SharedPixelBuffer<Rgba8Pixel> {
    let mut image = SharedPixelBuffer::new(2 * WIDTH as u32, 2 * HEIGHT as u32);
    let src = frame.as_slice();
    // Space the channels so the integer weights cannot carry into a
    // neighbouring channel. One weighted sum filters all three channels.
    let pack = |p: Rgba8Pixel| u64::from(p.r) | (u64::from(p.g) << 16) | (u64::from(p.b) << 32);
    let source_row = |y: usize| &src[y * WIDTH..(y + 1) * WIDTH];
    let (rows, _) = image.make_mut_slice().as_chunks_mut::<{ 2 * WIDTH }>();
    for (y, row) in rows.iter_mut().enumerate() {
        let center_y = y / 2;
        let other_y = if y.is_multiple_of(2) {
            center_y.saturating_sub(1)
        } else {
            (center_y + 1).min(HEIGHT - 1)
        };
        if center_y.max(other_y) < dark_rows {
            row.fill(DARK_PIXEL);
            continue;
        }
        let center_row = source_row(center_y);
        let other_row = source_row(other_y);
        let (pairs, _) = row.as_chunks_mut::<2>();
        for (x, pair) in pairs.iter_mut().enumerate() {
            let base = 9 * pack(center_row[x]) + 3 * pack(other_row[x]) + 0x0008_0008_0008;
            for (pixel, neighbor) in pair
                .iter_mut()
                .zip([x.saturating_sub(1), (x + 1).min(WIDTH - 1)])
            {
                let rgb = (base + 3 * pack(center_row[neighbor]) + pack(other_row[neighbor])) >> 4;
                *pixel = Rgba8Pixel {
                    r: rgb as u8,
                    g: (rgb >> 16) as u8,
                    b: (rgb >> 32) as u8,
                    a: 255,
                };
            }
        }
    }
    image
}

pub(crate) fn show_frame(window: &AppWindow, phase: f32, energy: f32) {
    let prism = window.global::<LiquidPrism>();
    let id = prism.get_theme();
    let width = window.window().size().width as f32 / window.window().scale_factor();
    let ribs = rib_count(width);
    let image = if id == "liquid-prism" {
        presentation(&render(phase, energy, ribs))
    } else if let Some((_, field)) = fields::THEMES.iter().find(|(name, _)| *name == id.as_str()) {
        let color = window.global::<crate::Palette>().get_window();
        field.render(
            [color.red(), color.green(), color.blue()].map(f32::from),
            phase,
            energy,
            ribs,
        )
    } else {
        return;
    };
    prism.set_frame(Image::from_rgba8(image));
}

pub(crate) fn apply(window: &AppWindow, id: &str, previous_base: slint::Color) {
    let prism = window.global::<LiquidPrism>();
    let original = id == "liquid-prism";
    let active = original || fields::THEMES.iter().any(|(name, _)| *name == id);
    let theme = if active { id } else { "" };
    if prism.get_theme() == theme {
        return;
    }
    gpu::install(window, &prism.get_theme(), theme, previous_base);
    prism.set_theme(theme.into());
    prism.set_textured(fields::THEMES.iter().any(|(name, field)| {
        *name == id && matches!(field, fields::Field::Textured(_))
    }));
    prism.set_enabled(active);
    if !active {
        prism.set_frame(Image::default());
        return;
    }

    let phase = Cell::new(f64::from(STILL_PHASE));
    let level = Cell::new(IDLE);
    let last = Cell::new(Instant::now());
    let weak = window.as_weak();
    prism.bind_advance(move || {
        let Some(window) = weak.upgrade() else { return };
        if window.global::<LiquidPrism>().get_gpu() {
            window.window().request_redraw();
            return;
        }
        let target = if window.global::<LiquidPrism>().get_working() {
            WORKING
        } else {
            IDLE
        };
        let now = Instant::now();
        let dt = now
            .duration_since(last.replace(now))
            .as_secs_f32()
            .min(0.067);
        let energy = level.get() + (target - level.get()) * (dt * 3.6).min(1.);
        // Only the original reeds have a common short period.
        let t = if original {
            f64::from((phase.get() as f32 + dt) % PERIOD)
        } else {
            phase.get() + f64::from(dt)
        };
        level.set(energy);
        phase.set(t);
        show_frame(&window, t as f32, energy);
    });
    let weak = window.as_weak();
    prism.bind_settle(move || {
        if let Some(window) = weak.upgrade() {
            if window.global::<LiquidPrism>().get_gpu() {
                window.window().request_redraw();
                return;
            }
            let still = window.global::<crate::ChatLook>().get_reduced_motion();
            show_frame(&window, STILL_PHASE, if still { 0. } else { IDLE });
        }
    });
    prism.invoke_settle();
}

#[cfg(feature = "e2e")]
pub(crate) fn theme_ids() -> impl Iterator<Item = &'static str> {
    fields::THEMES.into_iter().map(|(id, _)| id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_reed_pitch_stays_near_26_points() {
        for (width, expected) in [(1280., 49.), (1440., 55.), (1920., 74.), (2560., 96.)] {
            assert_eq!(rib_count(width), expected);
        }
    }

    #[test]
    fn phase_is_deterministic_and_the_wave_moves() {
        let a = render(0.5, IDLE, rib_count(1280.));
        assert_eq!(a.as_bytes(), render(0.5, IDLE, rib_count(1280.)).as_bytes());
        assert_ne!(a.as_bytes(), render(2.4, IDLE, rib_count(1280.)).as_bytes());
    }

    #[test]
    fn the_surface_fades_to_exact_obsidian_above_the_light() {
        let frame = render(STILL_PHASE, IDLE, rib_count(1280.));
        assert!(
            frame.as_slice()[..WIDTH * 24]
                .iter()
                .all(|p| [p.r, p.g, p.b, p.a] == [6, 6, 10, 255])
        );
        let peaks = frame
            .as_slice()
            .as_chunks::<WIDTH>()
            .0
            .iter()
            .map(|row| row.iter().map(|p| p.b).max().unwrap())
            .collect::<Vec<_>>();
        assert!(peaks.iter().copied().max().unwrap() > 95);
        assert!(peaks.windows(2).take(66).all(|p| p[1].abs_diff(p[0]) <= 5));
    }

    #[test]
    fn reeds_bend_light_with_periodic_normals_and_dispersive_edges() {
        let left = Reed::at(1, 15.);
        let center = Reed::at(10, 15.);
        let right = Reed::at(19, 15.);
        let offset = |ray: &Ray, x: usize| ray.left as f32 + ray.fraction - x as f32;
        assert!(offset(&left.rays[1], 1) > 3.);
        assert!(offset(&center.rays[1], 10).abs() < 0.1);
        assert!(offset(&right.rays[1], 19) < -3.);
        assert!(offset(&right.rays[2], 19) < offset(&right.rays[0], 19) - 1.);
        assert!(right.reflection > 3. * center.reflection);
    }

    #[test]
    fn a_working_agent_lights_the_field() {
        let light = |energy| {
            render(STILL_PHASE, energy, rib_count(1280.))
                .as_slice()
                .iter()
                .map(|p| u64::from(p.r) + u64::from(p.g) + u64::from(p.b))
                .sum::<u64>()
        };
        assert!(light(WORKING) > light(IDLE) * 6 / 5);
    }

    #[test]
    fn bilinear_presentation_weights_each_channel_independently() {
        let mut frame = SharedPixelBuffer::<Rgba8Pixel>::new(WIDTH as u32, HEIGHT as u32);
        let p = frame.make_mut_slice();
        let center = WIDTH * 60 + 20;
        p[center].r = 255;
        p[center + 1].g = 255;
        p[center + WIDTH].b = 255;
        p[center + WIDTH + 1] = Rgba8Pixel {
            r: 16,
            g: 16,
            b: 16,
            a: 255,
        };
        let shown = presentation(&frame);
        let pixel = shown.as_slice()[121 * 2 * WIDTH + 41];
        assert_eq!([pixel.r, pixel.g, pixel.b, pixel.a], [144, 49, 49, 255]);
    }

    // The production shader's frame budget applies to an optimized build.
    #[test]
    #[cfg(not(debug_assertions))]
    fn optimized_frame_budget() {
        let mut durations = std::array::from_fn::<_, 31, _>(|i| {
            let now = Instant::now();
            std::hint::black_box(presentation(&render(
                i as f32 * 0.033,
                WORKING,
                rib_count(1280.),
            )));
            now.elapsed()
        });
        durations.sort_unstable();
        let median = durations[durations.len() / 2];
        println!(
            "320×160 shader plus 2× bilinear presentation median {median:?}, p90 {:?}",
            durations[27]
        );
        assert!(median < std::time::Duration::from_micros(1500));
    }
}

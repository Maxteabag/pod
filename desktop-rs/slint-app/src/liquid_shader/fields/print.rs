use super::*;
use std::f32::consts::FRAC_1_SQRT_2 as ROT;

fn fold(u: f32, v: f32, t: f32) -> f32 {
    let warp = (u * 6. + t).sin() + 0.6 * (v * 10. - t).cos();
    let phase = u * 9. + v * 12. + warp * 2.2 - t;
    (0.48 + 0.33 * phase.sin() + 0.2 * (phase * 1.6 + t + v * 6.).cos()).clamp(0., 1.)
}

pub(super) fn screen(s: Scene, field: Field) -> SharedPixelBuffer<Rgba8Pixel> {
    let paper = field == Field::Riso;
    let night = field == Field::Night;
    let shade = rgb(if paper {
        0xF1E9DA
    } else if night {
        0x0F1218
    } else {
        0x1A0B07
    });
    let [low, mid, peak] = if night {
        [0x1F3FFF, 0x47C6FF, 0xD9FBFF]
    } else {
        [0xFF5A1F, 0xFF9B3D, 0xFFE1B8]
    }
    .map(rgb);
    // The wave is sampled at the dot center, once per ink and grid cell.
    let stride = ((s.w + s.h) as f32 * ROT / 5.6).ceil() as usize + 3;
    let origin = (s.w as f32 * ROT / 5.6).ceil() as usize + 1;
    let layers: Vec<_> = [0x3A5BFF, 0xFF4F7B, 0xFFB800]
        .into_iter()
        .take(if paper { 3 } else { 1 })
        .enumerate()
        .map(|(i, ink)| {
            let dx = 0.32 * i as f32;
            let dy = 0.21 * i as f32;
            let t = s.t * 0.21 + i as f32 * 1.4 + if night { 1.8 } else { 0. };
            let dots: Vec<_> = (0..stride * stride)
                .map(|j| {
                    let a = j % stride;
                    let b = j / stride;
                    let x = a as f32 + dx;
                    let y = b as f32 - origin as f32 + dy;
                    let f = fold(
                        (x - y) * 5.6 * ROT / s.w as f32,
                        (x + y) * 5.6 * ROT / s.h as f32,
                        t,
                    );
                    let radius = 0.18 + if paper { 1.94 } else { 2.32 } * f + 0.18 * s.e;
                    let color = if paper {
                        rgb(ink)
                    } else {
                        mix(mix(low, mid, step(0.38, 0.78, f)), peak, step(0.78, 1., f))
                    };
                    (radius, color, 0.24 + 0.76 * f)
                })
                .collect();
            (dx, dy, dots)
        })
        .collect();
    s.draw(|u, v| {
        let x = u * s.w as f32;
        let y = v * s.h as f32;
        let mut color = mix(s.base, shade, v);
        for (dx, dy, dots) in &layers {
            let a = (x + y) * ROT / 5.6 - dx;
            let b = (y - x) * ROT / 5.6 - dy;
            let i = (a + 0.5).floor();
            let j = (b + 0.5).floor();
            let (radius, ink, gain) = dots[(j + origin as f32) as usize * stride + i as usize];
            let d = ((a - i).powi(2) + (b - j).powi(2)).sqrt() * 5.6;
            color = mix(
                color,
                ink,
                (1. - step(radius - 0.65, radius + 0.65, d)) * gain,
            );
        }
        color
    })
}

pub(super) fn compass(s: Scene) -> SharedPixelBuffer<Rgba8Pixel> {
    let t = s.t * 0.18;
    let px = 0.48 + 0.31 * t.cos();
    let py = 0.48 + 0.29 * (t * 1.3).sin();
    let cols = s.w / 16;
    let needles: Vec<_> = (0..cols * s.h / 16)
        .map(|i| {
            let u = ((i % cols) as f32 + 0.5) * 16. / s.w as f32;
            let v = ((i / cols) as f32 + 0.5) * 16. / s.h as f32;
            let (x, y) = ((u - px) * s.aspect(), v - py);
            let (a, b) = ((u + px - 1.) * s.aspect(), v + py - 1.);
            let pull = (-3.6 * (x * x + y * y)).exp();
            let k = 0.22 / (0.16 + a * a + b * b);
            let (fx, fy) = (-y + 0.32 * x + k * a, x + 0.32 * y + k * b);
            let len = (fx * fx + fy * fy).max(0.000001).sqrt();
            let span = 2.6 + 2.7 * pull + 0.55 * s.e;
            let ink = mix(
                mix(rgb(0xD8CFC4), rgb(0xC1A294), (2. * pull).min(1.)),
                rgb(0xC9715A),
                step(0.45, 0.94, pull),
            );
            (fx / len, fy / len, span, ink)
        })
        .collect();
    s.draw(|u, v| {
        let x = u * s.w as f32;
        let y = v * s.h as f32;
        let (ax, ay, span, ink) = needles[y as usize / 16 * cols + x as usize / 16];
        let (x, y) = (x % 16. - 8., y % 16. - 8.);
        let d = (x * ax + y * ay).clamp(-span, span);
        let dist = ((x - ax * d).powi(2) + (y - ay * d).powi(2)).sqrt();
        mix(
            mix(s.base, rgb(0xF5F1EC), v),
            ink,
            1. - step(0.03, 1.33, dist),
        )
    })
}

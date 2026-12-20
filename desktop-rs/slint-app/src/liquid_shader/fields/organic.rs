use super::*;

pub(super) fn silk(s: Scene) -> SharedPixelBuffer<Rgba8Pixel> {
    let t = s.t * 0.24;
    s.draw(|u, v| {
        let x = u * (5.2 + s.aspect() * 0.7);
        let warp = (x + t + 1.6 * v).sin() + 0.32 * (2.1 * x - t + 3. * v).sin();
        let mut light = rgb(0x072F38).map(|c| c * (0.6 + 0.4 * warp));
        for i in 0..3 {
            let layer = i as f32;
            let phase = x + 0.74 * warp + layer * 1.4 - t;
            let center = if i == 0 {
                0.18 + 0.31 * (u - 0.5)
            } else {
                0.69 + layer * 0.056 - 0.38 * (u - 0.5)
            } + 0.095 * phase.sin()
                + 0.042 * warp;
            let d = (v - center) * if i == 0 { -1. } else { 1. };
            let hue = mix(
                rgb(0x10B981),
                rgb(0x38BDF8),
                step(-0.8, 0.5, (phase * 0.51).cos()),
            );
            let hue = mix(
                hue,
                rgb(0x7C3AED),
                step(0.12, 0.94, (x * 0.63 + layer + t).sin()),
            );
            let fold = bell(d / if d < 0. { 0.022 } else { 0.105 });
            let crest = bell(d / (0.002 + 0.45 / s.h as f32));
            light = add(light, hue, 0.54 * fold + 0.17 * bell(d * 6.));
            light = add(
                light,
                hue.map(|c| c + 61.2),
                crest * (0.42 + 0.19 * phase.cos()),
            );
        }
        s.lit(u, v, light)
    })
}

pub(super) fn mesh(s: Scene) -> SharedPixelBuffer<Rgba8Pixel> {
    let anchors = [
        (0.06, 0.13, 0xF43F5E),
        (0.75, 0.21, 0x3B82F6),
        (0.97, 0.72, 0x8B5CF6),
        (0.45, 0.92, 0xF59E0B),
        (0.16, 0.61, 0x8B5CF6),
    ];
    let centers = std::array::from_fn::<_, 5, _>(|i| {
        let (x, y, c) = anchors[i];
        let phase = s.t * (0.14 + i as f32 * 0.019) + i as f32 * 2.4;
        let radius = (0.35 + 0.06 * phase.sin() + s.e * 0.025) * (1. + 0.17 * (s.aspect() - 1.));
        (
            x * s.aspect() + 0.14 * phase.cos(),
            y + 0.14 * phase.sin(),
            -1. / (radius * radius),
            rgb(c),
        )
    });
    s.draw(|u, v| {
        let (mut field, mut overlap, mut light) = (0., 0., [0.; 3]);
        for (x, y, k, c) in centers {
            let weight = (((u * s.aspect() - x).powi(2) + (v - y).powi(2)) * k).exp2();
            overlap += field * weight;
            field += weight;
            light = add(light, c, weight);
        }
        let caustic = bell((field - 0.65) * 24.) + 0.34 * bell((field - 0.59) * 48.);
        let gain = (0.55 + 0.44 * step(0.41, 0.85, field)) / field.max(1.);
        s.lit(
            u,
            v,
            add(
                light.map(|c| c * gain),
                [242.25, 183.6, 255.],
                caustic * (0.06 + 1.6 * overlap),
            ),
        )
    })
}

// Both warped grids fit in [-1,12.2] including the horizontal aspect.
// Share the moving foci across all samples and take only two square roots.
fn grid(t: f32) -> impl Fn(f32, f32) -> f32 {
    let points = std::array::from_fn::<_, 256, _>(|i| {
        let x = (i % 16) as f32 - 2.;
        let y = (i / 16) as f32 - 2.;
        let seed = x * 9.13 + y * 3.71 + x * y * 1.43;
        (
            x + 0.5 + 0.31 * (seed + t).sin(),
            y + 0.5 + 0.31 * (seed * 2.31 + t).sin(),
        )
    });
    move |x, y| {
        let (x, y) = (
            x + 0.21 * (2.7 * y + t).sin() + 0.065 * (5.3 * x + y - t).cos(),
            y + 0.21 * (2.7 * x + t).sin() + 0.065 * (5.3 * y + x - t).cos(),
        );
        let start = (y.floor() + 1.) as usize * 16 + (x.floor() + 1.) as usize;
        let (mut a, mut b) = (16_f32, 16_f32);
        for j in [start, start + 16, start + 32] {
            for &(cx, cy) in &points[j..j + 3] {
                let d = (cx - x).powi(2) + (cy - y).powi(2);
                b = b.min(a.max(d));
                a = a.min(d);
            }
        }
        let gap = b.sqrt() - a.sqrt();
        0.66 * (-34. * gap).exp() + 0.34 * (-7. * gap).exp()
    }
}

pub(super) fn pool(s: Scene) -> SharedPixelBuffer<Rgba8Pixel> {
    let t = s.t * 0.24;
    let a = grid(t);
    let b = grid(-0.72 * t);
    s.draw(|u, v| {
        let x = u * s.aspect();
        let depth = 0.5
            + 0.25 * (5.1 * x + 3.7 * v + t).sin()
            + 0.25 * (6.3 * v - t + (x * 4.1).sin()).cos();
        let crest = a(x * 3.65, v * 3.65) + 0.56 * b(v * 5.1 + 1.7, x * 5.1 + 1.7);
        let water = mix(rgb(0x001447), rgb(0x002B91), 0.36 + depth * 0.64);
        let water = mix(water, rgb(0x0C44C4), depth * depth * 0.72);
        let water = mix(water, rgb(0x226BF5), (crest * 0.85).min(1.));
        let water = mix(water, rgb(0xB8F3FF), step(0.38, 1.25, crest) * 0.69);
        let water = mix(water, rgb(0xDFEC94), step(0.91, 1.36, crest + depth * 0.17));
        let title = (1. - step(0.10, 0.21, v)) * (1. - step(0.22, 0.48, (u - 0.5).abs()));
        mix(
            rgb(0x001447),
            water,
            (1. - 0.55 * title * step(100., 250., s.h as f32) + 0.08 * s.e).min(1.),
        )
    })
}

fn palm(x: f32, y: f32, t: f32) -> f32 {
    let y = y - 0.21 * x * x - 0.035 * (t + x * 3.).sin();
    let a = y.abs();
    let reach = x - (0.31 + 0.52 * x) * a - 0.86 * a * a;
    let length = 0.52 - 0.32 * reach + 0.085 * (reach * 23. + t).sin();
    let phase = reach * 52. + 1.65 * (reach * 11.).sin() + 0.8 * (8. * y + t).sin();
    let blade = step(-0.68, 0.83, phase.cos() - a * 1.2) * (1. - step(length - 0.17, length, a));
    blade.max(1. - step(0., 0.036, a)) * (1. - step(0.72, 1.04, reach))
}

pub(super) fn muscat(s: Scene) -> SharedPixelBuffer<Rgba8Pixel> {
    let t = s.t * 0.29;
    s.draw(|u, v| {
        let x = u * s.aspect();
        let shade =
            palm(x + 0.12, v - 0.075, t) + 0.72 * palm(s.aspect() - x - 0.08, 0.92 - v, t + 2.4);
        let arch = step(0.26, 0.58, u + v * 0.54 + 0.045 * t.sin());
        let sun = 0.5 + 0.5 * (x * 3.3 + v * 5.1 + 0.58 * t.sin()).sin();
        let plaster = mix(rgb(0xDFEC94), rgb(0xF5F9DE), 0.55 * arch + 0.32 * sun);
        mix(
            plaster,
            rgb(0xB4C85F),
            (shade * (0.46 + s.e * 0.06)).min(1.),
        )
    })
}

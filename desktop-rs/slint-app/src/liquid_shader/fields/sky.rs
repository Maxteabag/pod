use super::*;

pub(super) fn rings(s: Scene) -> SharedPixelBuffer<Rgba8Pixel> {
    let zoom = 1. + (s.aspect() - 1.) * 0.24;
    let width = 0.0013 + 0.82 / (s.h as f32 * zoom);
    let t = s.t * 0.24;
    let gold = rgb(0xFDE68A);
    let amber = rgb(0xF59E0B);
    let blue = rgb(0x3B82F6);
    let lenses = [
        (0.19, t, gold, 1.),
        (0.35, 2.8 - t, amber, 1.),
        (0.39, 2.1 + t, gold, 1.),
        (0.63, 3.3 + t * 0.6, blue, 1.),
        (0.82, 1.4 + t, gold, 1.),
        (0.30, -t, blue, 1.),
        (0.49, -1.2 + t, gold, 0.73),
        (0.55, -t, amber, 0.52),
    ]
    .map(|(radius, angle, hue, gain)| (radius, angle.sin_cos(), hue, gain));
    s.draw(|u, v| {
        let mut light = [0.; 3];
        for (cx, cy, glow, falloff, group) in [
            (0.76, 0.24, amber.map(|c| c * 0.27), 2.5, &lenses[..5]),
            (0.22, 0.82, blue.map(|c| c * 0.34), 2.1, &lenses[5..]),
        ] {
            let x = (u - cx) * s.aspect() / zoom;
            let y = (v - cy) / zoom;
            let r = (x * x + y * y).sqrt();
            light = add(light, glow, bell(r * falloff));
            let dx = x / r.max(0.001);
            let dy = y / r.max(0.001);
            // Triple-angle identity avoids atan2 and per-lens cosines.
            let cos3 = dx * (4. * dx * dx - 3.);
            let sin3 = dy * (3. - 4. * dy * dy);
            for &(radius, (sn, cs), hue, gain) in group {
                let d = r - radius;
                if d.abs() > 0.27 {
                    continue;
                }
                let rim = 1. - step(width * 0.35, width, d.abs());
                let bevel = (1. + d / 0.065).clamp(0., 1.);
                let glass = bevel * bevel * (1. - step(-width, width, d));
                let reflection = 0.48 + 0.43 * (cos3 * cs - sin3 * sn);
                let mut strength = (0.35 * glass + 0.86 * rim + 0.14 * bell(d * 12.)) * reflection;
                let along = dx * cs + dy * sn;
                if along > 0.3 && d.abs() < 0.14 {
                    let side = dy * cs - dx * sn;
                    let tail = (-side.abs() * if side > 0. { 48. } else { 3.6 }).exp2()
                        * step(0.3, 0.95, along);
                    strength += tail * (1.4 * rim + 0.8 * bell(d * 25.));
                    let dist = (x - radius * cs).powi(2) + (y - radius * sn).powi(2);
                    light = add(light, [242.25, 239.7, 209.1], gain * (-dist * 5184.).exp2());
                }
                light = add(light, hue, strength * gain);
            }
        }
        s.lit(u, v, light)
    })
}

pub(super) fn hash(x: f32, y: f32) -> Color {
    let fract = |x: f32| x - x.floor();
    let [a, b, c] = [x * 0.1031, y * 0.103, x * 0.0973].map(fract);
    let h = a * (b + 33.33) + b * (c + 33.33) + c * (a + 33.33);
    let (a, b, c) = (a + h, b + h, c + h);
    [(a + b) * c, (a + c) * b, (b + c) * a].map(fract)
}

pub(super) fn stars(s: Scene) -> SharedPixelBuffer<Rgba8Pixel> {
    let t = s.t * 0.045;
    // Cache the seed and pulse for each cell, shared by all covered pixels.
    let layers = [
        (22., 0.65, 1., 0.65),
        (41., 1.04, 1.9, 1.),
        (86., 1.52, 3.1, 1.),
    ]
    .map(|(spacing, radius, rate, gain)| {
        let x0 = (s.t * 0.46 * rate - s.aspect() * 205.) / spacing;
        let y0 = (-s.t * 0.19 * rate - 205.) / spacing;
        let stride = (410. * s.aspect() / spacing).ceil() as usize + 2;
        let cells: Vec<_> = (0..stride * stride)
            .map(|i| {
                let [a, b, c] = hash(
                    x0.floor() + (i % stride) as f32,
                    y0.floor() + (i / stride) as f32,
                );
                let pulse = 0.8 + 0.2 * (s.t * (0.4 + b) + a * std::f32::consts::TAU).sin();
                (0.12 + 0.76 * a, 0.12 + 0.76 * b, pulse * (0.25 + c) * gain)
            })
            .collect();
        (
            spacing,
            radius,
            x0 - x0.floor(),
            y0 - y0.floor(),
            stride,
            cells,
        )
    });
    s.draw(|u, v| {
        let x = (u - 0.5) * s.aspect();
        let y = v - 0.5;
        let haze = (x * 4.1 + (y * 6. + t).sin()).sin() + 0.36 * (y * 13. + x * 9. - t).cos();
        let d = v + 0.49 * u - 0.57 + 0.063 * haze;
        let cloud = mix(rgb(0x1E3A8A), rgb(0x4C1D95), step(-0.16, 0.20, d));
        let light = cloud.map(|c| c * (0.94 * bell(d * 4.8) + 0.26 * bell(d * 14.)));
        let light = add(
            light,
            rgb(0x9D174D),
            0.69 * bell((v - 1.05 + 0.04 * haze) * 6.),
        );
        let mut sparkle = 0.;
        for &(spacing, radius, x0, y0, stride, ref cells) in &layers {
            let a = x0 + u * s.aspect() * 410. / spacing;
            let b = y0 + v * 410. / spacing;
            let (cx, cy, gain) = cells[b as usize * stride + a as usize];
            let dist = ((a.fract() - cx).powi(2) + (b.fract() - cy).powi(2)).sqrt() * spacing;
            if dist < radius * 7. {
                sparkle += gain
                    * (1. - step(radius * 0.34, radius + 0.35, dist)
                        + 0.22 * bell(dist / (radius * 2.2)));
            }
        }
        s.lit(
            u,
            v,
            add(
                light,
                mix(rgb(0xDBEAFE), rgb(0xFDE6FF), 0.5 + 0.45 * (x * 7.).sin()),
                sparkle,
            ),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lower_blue_ring_has_a_warm_head_and_a_one_sided_tail() {
        let s = Scene {
            w: 512,
            h: 288,
            base: [0.; 3],
            t: 0.,
            e: 0.,
        };
        let image = rings(s);
        let radius = 0.30 * (1. + (s.aspect() - 1.) * 0.24) * s.h as f32;
        let sample = |angle: f32, offset: f32| {
            let x = 0.22 * s.w as f32 + (radius + offset) * angle.cos();
            let y = 0.82 * s.h as f32 + (radius + offset) * angle.sin();
            image.as_slice()[y as usize * s.w + x as usize]
        };
        assert!(sample(0., 0.).r > 150);
        // Just outside the bright rim the trail is strongest behind the head.
        assert!(sample(-0.24, 4.).b > sample(0.24, 4.).b + 20);
    }
}

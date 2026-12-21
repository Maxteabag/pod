use super::*;

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

// The software horizon is landscape, with no chat overlay. Scene::draw
// also feathers the top seam into the window.
fn thermal(s: Scene, u: f32, v: f32, light: Color) -> Color {
    let panorama = step(2., 3.5, s.aspect());
    let shade = lerp(0.46, 1., step(0.045, 0.18, v)) * lerp(0.40, 1., step(0.075, 0.20, 1. - v));
    let edge = step(
        0.08,
        0.49,
        ((u - 0.5) * 1.58 * 0.65).hypot((v - 0.5) * 1.46),
    );
    let exposure = lerp(lerp(0.32, 0.91, edge) - 0.032, 0.92, panorama) * (1. + s.e * 0.2);
    add(
        s.base,
        light.map(|c| (c * lerp(shade, 1., panorama)).clamp(0., 255.)),
        exposure,
    )
}

pub(super) fn lava(s: Scene) -> SharedPixelBuffer<Rgba8Pixel> {
    let wide = step(1.2, 3.6, s.aspect());
    // Compute the eight moving ellipses once per frame.
    let drops = std::array::from_fn::<_, 8, _>(|i| {
        let n = i as f32;
        let phase = n * 2.41 + s.t * (0.148 + 0.049 * (n * 4.3).sin());
        let (rise, travel) = phase.sin_cos();
        let drift = (phase * 0.71 + n).sin();
        let lane = lerp(0.5 + 0.369 * (n * 3.47).cos(), (n + 0.5) * 0.125, wide);
        let x = lane + (0.12 * drift + 0.085 * travel) / s.aspect();
        let y = 0.5 + (0.46 - wide * 0.14) * rise;
        let radius = (0.155 + 0.063 * (n * 2.55).cos()) * (1. + 0.39 * wide + 0.04 * s.e);
        let stretch = 0.89 + (0.54 + s.e * 0.09) * travel * travel;
        (x, y, radius, stretch.sqrt(), 1. / stretch)
    });
    s.draw(|u, v| {
        let mut wax = [8., 0., 0.];
        for (cx, cy, radius, sx, sy) in drops {
            let x = (u - cx) * s.aspect() * sx;
            let y = (v - cy) * sy;
            let r = (x * x + y * y).sqrt();
            let d = r - radius;
            let h = (0.5 + 0.5 * (d - wax[0]) / 0.117).clamp(0., 1.);
            let norm = r.max(0.0001);
            wax = mix([d, x * sx / norm, y * sy / norm], wax, h);
            wax[0] -= 0.117 * h * (1. - h);
        }
        let [d, dx, dy] = wax;
        let depth = (-d).max(0.) * (0.90 + 0.25 * v + 0.15 * s.e);
        let mut body = mix(rgb(0xB50356), rgb(0xFF3725), step(0., 0.053, depth));
        body = mix(body, rgb(0xFFBE34), 1. - (-83. * depth * depth).exp());
        let facing = (-0.64 * dx - 0.77 * dy).clamp(0., 1.);
        body = add(
            body,
            rgb(0xFFCAA8),
            0.082 * facing + 0.61 * bell((d + 0.019) * 113.) * step(0.75, 1., facing),
        );
        let mut light = add(
            rgb(0x400B49).map(|c| c * (0.5 + 0.5 * v)),
            rgb(0xC41145),
            0.62 * (-d.max(0.) * 10.5).exp(),
        );
        light = mix(light, body, 1. - step(-0.004, 0.004, d));
        thermal(
            s,
            u,
            v,
            add(light, rgb(0xFF6439), (0.09 + 0.08 * s.e) * bell(d * 12.)),
        )
    })
}

fn noise(x: f32, y: f32) -> f32 {
    let fade = |u: f32| u * u * u * (u * (6. * u - 15.) + 10.);
    let (a, b) = (x.floor(), y.floor());
    let u = fade(x - a);
    let row = |j| lerp(sky::hash(a, j)[0], sky::hash(a + 1., j)[0], u);
    lerp(row(b), row(b + 1.), fade(y - b))
}

fn fbm(mut x: f32, mut y: f32) -> f32 {
    let mut sum = 0.;
    let mut gain = 0.57;
    for _ in 0..3 {
        sum += gain * noise(x, y);
        (x, y) = (1.64 * x - 1.23 * y + 8.2, 1.23 * x + 1.64 * y + 8.2);
        gain *= 0.5;
    }
    sum
}

fn sparks(x: f32, y: f32, t: f32, radius: f32) -> f32 {
    let x = x + 0.21 * (y * 1.9 + t).sin();
    let y = y - t;
    let [a, b, c] = sky::hash(x.floor(), y.floor());
    let dx = x - x.floor() - (0.18 + 0.64 * a);
    let dy = (y - y.floor() - (0.18 + 0.64 * b)) * 0.67;
    let d = (dx * dx + dy * dy).sqrt() / radius;
    let pulse = 0.76 + 0.24 * (t * 5. + c * 32.).sin();
    step(0.32, 0.95, c) * pulse * (bell(d) + 0.19 * bell(d * 0.30))
}

pub(super) fn fireplace(s: Scene) -> SharedPixelBuffer<Rgba8Pixel> {
    let t = s.t * 0.84;
    let flicker = 0.92 + 0.055 * (t * 4.7).sin() + 0.025 * (t * 9.2 + 1.1).sin();
    let radius = (5.6 / s.h as f32).clamp(0.011, 0.038);
    s.draw(|u, v| {
        let h = 1. - v;
        let x = u * s.aspect().max(1.58);
        let mut light = rgb(0x8B1C06).map(|c| c * (flicker + 0.17 * s.e) * (-2.55 * h).exp());
        let y = h / (1. + 0.075 * s.e);
        if y < 0.77 {
            let (mut a, mut b) = (4.7 * x, 3.4 * y - t);
            let curl = fbm(a * 0.87, b * 0.87 + t * 0.42) - 0.5;
            a += (1.05 + 3.4 * y) * curl + 0.22 * (8. * y - t * 1.7).sin();
            b += 0.57 * curl;
            let veil = fbm(a + 17., b + 17.);
            let tongue = fbm(a * 1.67 + veil * 1.8, b * 0.91 - t * 0.34);
            let heat = 0.73 * tongue + 0.39 * veil - 0.89 * y;
            let flame = step(0.11, 0.34, heat);
            let tip = step(0.33, 0.61, y) * step(0.18, 0.28, heat);
            let fire = mix(rgb(0xC32604), rgb(0xFF9721), step(0.17, 0.46, heat));
            let fire = mix(fire, rgb(0xFFDA89), tip.max(step(0.51, 0.79, heat)));
            let wisps = rgb(0xDE3805).map(|c| c * 0.75 * step(0.30, 0.67, veil - 0.53 * y));
            light = add(light, add(wisps, fire, flame), 1. - step(0.55, 0.77, y));
            if y < 0.16 {
                let coal = fbm(x * 19., y * 38.);
                let cracks = bell((coal - 0.47) * 16.);
                let bed = add(rgb(0x420904), rgb(0xF43204), step(0.32, 0.64, coal));
                let bed = add(
                    bed,
                    rgb(0xFF8B19),
                    cracks * (0.55 + 0.55 * tongue + 0.14 * s.e),
                );
                light = mix(
                    bed.map(|c| c * flicker),
                    light,
                    step(0.035, 0.15, y + 0.05 * (coal - 0.5)),
                );
            }
        }
        let px = u * s.aspect();
        let glow = sparks(px * 5.3, h * 5.3, t * 0.82, radius)
            + sparks(px * 8.3 + 4.1, h * 8.3 + 4.1, t * 1.77, radius * 1.2);
        thermal(
            s,
            u,
            v,
            add(
                light,
                rgb(0xFFCA65),
                glow * (1.45 + 0.38 * s.e) * (1. - step(0.39, 0.96, h)),
            ),
        )
    })
}

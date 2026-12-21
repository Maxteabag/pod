use super::*;

pub(super) fn render(s: Scene, field: Field) -> SharedPixelBuffer<Rgba8Pixel> {
    let t = s.t * 0.1;
    s.draw(|u, v| {
        let light = match field {
            Field::Aurora => {
                let x = 8. * u + v + t;
                let fold = x + 0.38 * (2.1 * x - 1.7 * t).sin();
                let d = v - 0.35 - 0.14 * fold.sin() - 0.035 * (3. * x - t).sin();
                let rays = 0.78 + 0.13 * (13. * x).sin() + 0.09 * (29. * x + fold).sin();
                let tint = mix(rgb(0x004E3B), rgb(0x442866), step(-0.6, 0.8, fold.cos()));
                let glow = bell(d * if d < 0. { 4. } else { 22. }) + 0.23 * bell(d * 2.);
                tint.map(|c| c * rays * glow)
            }
            Field::Tokyo => reflections(u, v, s.aspect(), t),
            Field::Arctic => {
                let x = 11. * u + 4. * v + t;
                let y = 13. * v - 3. * u - t;
                let ice = (x + y.sin()).sin() + (y + 0.7 * (x - t).sin()).cos();
                add(
                    [36., 18., 7.].map(|c| c * (ice * 0.35 - 0.74)),
                    [28., 23., 17.],
                    bell(ice * 8.),
                )
            }
            Field::Jazz => {
                let smoke = (9. * v + t + (7. * u - t).sin()).sin();
                let beam = u - 0.82 + 0.46 * v + 0.05 * t.sin();
                let haze = bell(beam / (0.12 + 0.36 * v)) * (1. - v) * (0.86 + 0.14 * smoke);
                add(
                    [84., 53., 17.].map(|c| c * haze),
                    [44., 20., 19.],
                    bell((u - 0.06 * smoke) * 4.),
                )
            }
            Field::Studio => {
                let lamp = bell(((u - 0.13) * 2.3).hypot((v - 0.08) * 1.8));
                [69., 39., 10.].map(|c| c * lamp * (0.86 + 0.11 * t.sin()))
            }
            Field::Terminal => {
                let scan = (2.094395 * v * s.h as f32 + t).sin();
                let glow = bell((u - 0.04 * t.sin()) * 4.) + bell((1. - u) * 4.);
                [3., 39., 23.].map(|c| c * (glow * (0.74 + 0.10 * scan) + 0.07 * scan))
            }
            _ => unreachable!("only atmospheric themes use this pass"),
        };
        let edge = step(0.09, 0.52, ((u - 0.5) * 1.1).hypot(v - 0.5));
        let exposure = (0.08 + 0.78 * edge) * (0.88 + 0.26 * s.e);
        add(
            s.base,
            light.map(|c| c.clamp(-0.19 * 255., 0.22 * 255.)),
            exposure,
        )
    })
}

fn reflections(u: f32, v: f32, aspect: f32, t: f32) -> Color {
    let edge = step(0.14, 0.5, (u - 0.5).abs());
    if edge == 0. {
        return [0.; 3];
    }
    let wet = (95. * v - 2. * t + (53. * v + t).sin()).sin();
    let reflection = (0.36 + 0.14 * wet) * step(0.58, 0.94, v);
    let mut light = [0.; 3];
    for (scale, offset) in [(3.6, 0.), (6.3, 4.3)] {
        let a = u * aspect * scale + offset;
        let b = v * scale + offset;
        let [i, j, k] = sky::hash(a.floor(), b.floor());
        let dx = a - a.floor() - 0.32 - 0.36 * i;
        let dy = b - b.floor() - 0.32 - 0.36 * j;
        // Keep the glow inside the 0.32 margin around each centre.
        let distance = dx.hypot(dy);
        if distance >= 0.315 {
            continue;
        }
        let fade = 1. - step(0.24, 0.315, distance);
        let r = distance / (0.09 + 0.15 * k);
        let pulse = 0.7 + 0.23 * (32. * i + t * 2.).sin();
        let halo = 0.37 * bell(r) + 0.27 * bell((r - 0.85) * 4.);
        let streak = bell(dx * 13.) * bell(dy * 4.) * reflection;
        let tint = if j < 0.5 {
            rgb(0xEE087B)
        } else {
            rgb(0x009FCD)
        };
        light = add(light, tint, pulse * fade * (halo + streak));
    }
    light.map(|c| c * edge)
}

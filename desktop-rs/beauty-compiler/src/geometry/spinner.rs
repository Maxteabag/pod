//! Check the working arc against the frame, including its clear center.
//! A fading arc may have no pixel exactly equal to the accent.
use super::Box2;

#[derive(Clone, Copy, Debug)]
pub struct SpinnerInk {
    pub lit: usize,
    pub center: usize,
    pub sectors: u32,
}

impl Box2 {
    pub fn spinner_ink(
        self,
        scale: f32,
        accent: [u8; 3],
        pixel: impl Fn(u32, u32) -> Option<[u8; 3]>,
    ) -> Option<SpinnerInk> {
        if ![self.0, self.1, self.2, self.3, scale]
            .iter()
            .all(|v| v.is_finite())
            || self.0 < 0.
            || self.1 < 0.
            || self.2 < 14.
            || self.2 > 24.
            || (self.2 - self.3).abs() > 0.1
            || scale <= 0.
        {
            return None;
        }
        let start = |x: f32| (x * scale).round() as u32;
        let (x, y, n) = (start(self.0), start(self.1), start(self.2));
        if !(7..=256).contains(&n) {
            return None;
        }
        let last = n - 1;
        let at = |i: u32, j: u32| pixel(x.checked_add(i)?, y.checked_add(j)?);
        let corners = [at(0, 0)?, at(last, 0)?, at(0, last)?, at(last, last)?];
        let background: [f32; 3] = std::array::from_fn(|channel| {
            let mut values = corners.map(|p| p[channel]);
            values.sort_unstable();
            (f32::from(values[1]) + f32::from(values[2])) / 2.
        });
        let delta =
            |p: [u8; 3]| -> [f32; 3] { std::array::from_fn(|c| f32::from(p[c]) - background[c]) };
        let target = delta(accent);
        let dot = |a: [f32; 3]| a.iter().zip(target).map(|(x, y)| x * y).sum::<f32>();
        let power = dot(target);
        if power < 48. * 48. {
            return None;
        }
        let unit = |i: u32| (i as f32 + 0.5) / n as f32 - 0.5;
        let (mut lit, mut center, mut sectors) = (0, 0, 0u8);
        for j in 0..n {
            for i in 0..n {
                let offset = delta(at(i, j)?);
                let (dx, dy) = (unit(i), unit(j));
                if dx.hypot(dy) <= 0.15 && offset.iter().any(|v| v.abs() > 26.) {
                    center += 1;
                }
                let alpha = dot(offset) / power;
                if alpha >= 0.32
                    && dx.hypot(dy) >= 0.22
                    && offset
                        .iter()
                        .zip(target)
                        .all(|(v, t)| (v - alpha * t).abs() <= 10.)
                {
                    lit += 1;
                    let angle = dy.atan2(dx) / std::f32::consts::TAU;
                    sectors |= 1 << ((8. * angle.rem_euclid(1.)) as u32 % 8);
                }
            }
        }
        Some(SpinnerInk {
            lit,
            center,
            sectors: sectors.count_ones(),
        })
    }
}

impl SpinnerInk {
    pub fn is_arc(self) -> bool {
        self.center == 0 && self.lit >= 5 && self.sectors >= 4
    }
}

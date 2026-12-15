//! Geometry contracts shared by the negative fixtures and the live Slint probes.
//! All lengths are logical pixels. Only raster rounding depends on the display.
use super::Box2;

#[derive(Clone, Copy, Debug)]
pub struct Surface {
    pub bounds: Box2,
    pub radius: f32,
}

fn valid(b: Box2) -> bool {
    [b.0, b.1, b.right(), b.bottom()]
        .iter()
        .all(|v| v.is_finite())
        && b.2 > 0.
        && b.3 > 0.
}

fn tolerance(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0. {
        0.51 / scale
    } else {
        f32::NAN
    }
}

impl Surface {
    pub fn arc(self) -> f32 {
        if !valid(self.bounds) || !self.radius.is_finite() || self.radius < 0. {
            return f32::NAN;
        }
        self.radius.min(self.bounds.2 / 2.).min(self.bounds.3 / 2.)
    }

    /// Minimum signed distance from the child's rounded contour to the
    /// outer edge. The child is its inset rectangle expanded by its arc.
    /// Distance to a convex rounded rectangle is worst at an inset vertex.
    pub fn clearance(self, child: Self) -> f32 {
        let (frame, target) = (self.bounds, child.bounds);
        let (r, inner) = (self.arc(), child.arc());
        if !r.is_finite() || !inner.is_finite() {
            return f32::NAN;
        }
        let dx = r - inner - (target.0 - frame.0).min(frame.right() - target.right());
        let dy = r - inner - (target.1 - frame.1).min(frame.bottom() - target.bottom());
        r - inner - dx.max(0.).hypot(dy.max(0.)) - dx.max(dy).min(0.)
    }
}

/// Use the full shaped string, even for text that Slint can elide.
/// Neighbouring hit targets must have a real gap along at least one axis.
pub fn effort_grid(choices: &[(Box2, (f32, f32))]) -> bool {
    !choices.is_empty()
        && choices.iter().enumerate().all(|(i, &(pill, text))| {
            valid(pill)
                && pill.fits_choice(text)
                && choices[..i]
                    .iter()
                    .all(|&(other, _)| pill.separates(other, 3.9))
        })
}

/// The outer corners of each end tab share a center with the track.
/// A square track and a radius smaller than the inset both yield square tabs.
pub fn scope_tabs(track: Surface, tabs: [Surface; 2], scale: f32) -> bool {
    let frame = track.bounds;
    let [left, right] = tabs.map(|tab| tab.bounds);
    let eps = tolerance(scale);
    let inset = left.0 - frame.0;
    inset >= 2. - eps
        && right.0 - left.right() >= 2. - eps
        && (frame.right() - right.right() - inset).abs() <= eps
        && tabs.into_iter().all(|tab| {
            let b = tab.bounds;
            frame.shows(Some(b), scale)
                && track.clearance(tab) * scale > 0.
                && (b.1 - frame.1 - inset).abs() <= eps
                && (frame.bottom() - b.bottom() - inset).abs() <= eps
                && track.arc().is_finite()
                && (tab.arc() - (track.arc() - inset).max(0.)).abs() <= eps
        })
}

/// The live probe also checks that each button is a descendant of this
/// specific pill. A wrench merely aligned to the Copy button is insufficient.
pub fn reply_actions(reply: Box2, pill: Surface, buttons: &[Surface], scale: f32) -> bool {
    let eps = tolerance(scale);
    let frame = pill.bounds;
    let Some((first, rest)) = buttons.split_first() else {
        return false;
    };
    let Some(last) = rest.last() else {
        return false;
    };
    valid(reply)
        && reply.shows(Some(frame), scale)
        && buttons.iter().all(|&button| {
            let b = button.bounds;
            frame.inset(b) >= 2. - eps
                && pill.clearance(button) * scale > 0.
                && (b.center_y() - frame.center_y()).abs() <= eps
                && (b.2 - b.3).abs() <= eps
                && (b.3 - first.bounds.3).abs() <= eps
        })
        && buttons
            .windows(2)
            .all(|pair| pair[1].bounds.0 - pair[0].bounds.right() >= 2. - eps)
        && (first.bounds.0 - frame.0 - (frame.right() - last.bounds.right())).abs() <= eps
}

/// A clipped band extends its paint through the open ends. Only the
/// outside corners may turn. Measure the inset from the actual child row.
#[derive(Clone, Copy, Debug)]
pub struct WorkBand {
    pub clip: Box2,
    pub paint: Surface,
    pub row: Box2,
}

pub fn expanded_work(bands: &[WorkBand], card_radius: f32, scale: f32) -> bool {
    let eps = tolerance(scale);
    !bands.is_empty()
        && card_radius.is_finite()
        && card_radius > 0.
        && bands.iter().enumerate().all(|(i, band)| {
            let WorkBand { clip, paint, row } = *band;
            let top = i == 0;
            let bottom = i + 1 == bands.len();
            let pad = row.0 - clip.0;
            let bounds = paint.bounds;
            let expected = if top || bottom { pad + card_radius } else { 0. };
            let seam = expected.max(1.);
            valid(clip)
                && valid(row)
                && clip.shows(Some(row), scale)
                && pad >= -eps
                && (clip.right() - row.right() - pad).abs() <= eps
                && (row.1 - clip.1 - pad).abs() <= eps
                && (clip.bottom() - row.bottom() - pad).abs() <= eps
                && (bounds.0 - clip.0).abs() <= eps
                && (bounds.right() - clip.right()).abs() <= eps
                && (paint.arc() - expected.min(bounds.2 / 2.).min(bounds.3 / 2.)).abs() <= eps
                && (if top {
                    (bounds.1 - clip.1).abs() <= eps
                } else {
                    clip.1 - bounds.1 >= seam - eps
                })
                && (if bottom {
                    (bounds.bottom() - clip.bottom()).abs() <= eps
                } else {
                    bounds.bottom() - clip.bottom() >= seam - eps
                })
                && (clip.0 - bands[0].clip.0).abs() <= eps
                && (clip.right() - bands[0].clip.right()).abs() <= eps
                && (top || (clip.1 - bands[i - 1].clip.bottom()).abs() <= eps)
        })
}

/// Number of missed samples at each corner and along each straight edge.
/// Measure beyond the diagonal so a flat top, clipped quadrant or missing
/// section between the midpoint and tangent cannot pass. Search only
/// across each straight edge, never along it, to preserve a one-pixel gap.
#[derive(Debug, PartialEq, Eq)]
pub struct Breaks {
    pub corners: [usize; 4],
    pub edges: [usize; 4],
}

impl Surface {
    pub fn breaks(self, scale: f32, lit: impl Fn(i32, i32) -> bool) -> Option<Breaks> {
        if !scale.is_finite() || scale <= 0. || !self.arc().is_finite() {
            return None;
        }
        let b = self.bounds;
        let pixel = |v: f32| (v * scale).round() as i32;
        let (l, t, w, h) = (pixel(b.0), pixel(b.1), pixel(b.2), pixel(b.3));
        if !(2..=65536).contains(&w)
            || !(2..=65536).contains(&h)
            || l < 0
            || t < 0
            || l > 65536
            || t > 65536
        {
            return None;
        }
        let (r, b) = (l + w - 1, t + h - 1);
        let radius = self.arc() * scale;
        let skip = radius.ceil() as i32;
        let vertical = |x| {
            (t + skip..=b - skip)
                .filter(|&y| !(-1..=1).any(|dx| lit(x + dx, y)))
                .count()
        };
        let horizontal = |y| {
            (l + skip..=r - skip)
                .filter(|&x| !(-1..=1).any(|dy| lit(x, y + dy)))
                .count()
        };
        let edges = [horizontal(t), horizontal(b), vertical(l), vertical(r)];
        let centerline = (radius - scale / 2.).max(0.);
        let steps = (centerline * std::f32::consts::FRAC_PI_2).ceil().max(1.) as usize;
        let corners =
            [(l, t, 1, 1), (r, t, -1, 1), (l, b, 1, -1), (r, b, -1, -1)].map(|(x, y, sx, sy)| {
                (0..=steps)
                    .filter(|&i| {
                        let angle = std::f32::consts::FRAC_PI_2 * (i as f32 / steps as f32);
                        let offset =
                            |m: f32| (radius - centerline * m - 0.5).max(0.).round() as i32;
                        let u = x + sx * offset(angle.cos());
                        let v = y + sy * offset(angle.sin());
                        !(-1..=1).any(|dx| (-1..=1).any(|dy| lit(u + dx, v + dy)))
                    })
                    .count()
            });
        Some(Breaks { corners, edges })
    }
}

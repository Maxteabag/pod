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

/// Classify a rim pixel against the surface underneath. A nearby outer
/// stroke can be within the same brightness threshold. In that case compare
/// the two possible antialiased colour ramps, including intermediate shades.
pub fn stroke_pixel(pixel: [u8; 3], ink: [u8; 3], paper: [u8; 3], outer: Option<[u8; 3]>) -> bool {
    let difference = |p: [u8; 3]| {
        p.into_iter()
            .zip(ink)
            .map(|(a, b)| f32::from(a.abs_diff(b)))
            .fold(0., f32::max)
    };
    if difference(pixel) > (difference(paper) * 0.55).max(4.) {
        return false;
    }
    let Some(outer) = outer else {
        return true;
    };
    let delta =
        |p: [u8; 3]| -> [f32; 3] { std::array::from_fn(|i| f32::from(p[i]) - f32::from(paper[i])) };
    let dot = |a: [f32; 3], b: [f32; 3]| a.into_iter().zip(b).map(|(a, b)| a * b).sum::<f32>();
    let sample = delta(pixel);
    let error = |color| {
        let ramp = delta(color);
        let alpha = (dot(sample, ramp) / dot(ramp, ramp).max(1.)).clamp(0., 1.);
        let residual = std::array::from_fn(|i| sample[i] - alpha * ramp[i]);
        dot(residual, residual)
    };
    // A tie within one byte of rounding per channel is inconclusive.
    error(ink) <= error(outer) + 3.
}

/// The outermost pixel of a filled corner. At two device pixels of
/// radius the arc already runs beyond the pixel center on the diagonal.
/// A partly covered pixel can still pass the normal fill threshold, so
/// also require the card underneath to contribute at least half its
/// color, allowing one byte of rounding per channel.
pub fn corner_tip(radius_px: f32, pixel: [u8; 3], fill: [u8; 3], paper: [u8; 3]) -> bool {
    if !radius_px.is_finite() || radius_px < 0. {
        return false;
    }
    // The software renderer truncates the physical radius. A one-pixel
    // quarter circle covers about 79% of its pixel. Give it room for
    // antialiasing, but require a visible contribution from the paper.
    let (min_fill, max_fill) = if radius_px < 1. {
        (1., 1.)
    } else if radius_px < 2. {
        (0.5, 0.875)
    } else {
        (0., 0.5)
    };
    (0..3).all(|i| {
        let delta = f32::from(fill[i]) - f32::from(paper[i]);
        let observed = (f32::from(pixel[i]) - f32::from(paper[i])) * delta.signum();
        (min_fill * delta.abs() - 1.0..=max_fill * delta.abs() + 1.0).contains(&observed)
    })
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

/// A Settings result has a name and scope badge, then a full value beside
/// or below the name. A visible ellipsis is not proof that the name fits.
pub fn setting_result(
    viewport: Box2,
    name: Box2,
    natural: (f32, f32),
    scope: Box2,
    value: Box2,
    require_inline: bool,
    scale: f32,
) -> bool {
    let eps = tolerance(scale);
    let inline =
        scope.right() + 4. <= value.0 && value.1 < name.bottom() && name.1 < value.bottom();
    let below =
        name.bottom().max(scope.bottom()) + 2. <= value.1 + eps && (name.0 - value.0).abs() <= eps;
    valid(viewport)
        && [name, scope, value]
            .into_iter()
            .all(|b| valid(b) && viewport.shows(Some(b), scale))
        && natural.0 > 0.
        && natural.1 > 0.
        && name.2 + eps >= natural.0
        && name.3 + eps >= natural.1
        && name.right() + 4. <= scope.0
        && name.1 < scope.bottom()
        && scope.1 < name.bottom()
        && (inline || (!require_inline && below))
}

/// Descriptions may elide, but their line and the trailing action
/// chevron must still fit inside the result that owns them.
pub fn setting_annotations(
    row: Box2,
    [title, scope, value]: [Box2; 3],
    description: Option<Box2>,
    chevron: Option<Box2>,
    scale: f32,
) -> bool {
    let eps = tolerance(scale);
    let below = value.1 >= title.bottom();
    let text = [Some(title), Some(scope), Some(value), description];
    valid(row)
        && text
            .into_iter()
            .flatten()
            .all(|b| valid(b) && row.shows(Some(b), scale))
        && description.is_none_or(|note| {
            title.bottom().max(scope.bottom()) + 1. <= note.1 + eps
                && if below {
                    note.bottom() + 1. <= value.1 + eps
                } else {
                    note.right() + 1. <= value.0 + eps
                }
        })
        && chevron.is_none_or(|arrow| {
            valid(arrow)
                && row.shows(Some(arrow), scale)
                && text
                    .into_iter()
                    .flatten()
                    .all(|b| b.right() + 2. <= arrow.0 + eps)
        })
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
    let Some(first) = buttons.first() else {
        return false;
    };
    let size = first.bounds.2;
    let outside = frame.0 >= reply.right();
    let area = if outside {
        Box2(frame.0, reply.1, frame.2, reply.3)
    } else {
        reply
    };
    if !(2..=4).contains(&buttons.len())
        || !valid(reply)
        || !valid(frame)
        || !area.shows(Some(frame), scale)
        || !buttons.iter().all(|&button| {
            let b = button.bounds;
            valid(b)
                && frame.inset(b) >= 2. - eps
                && pill.clearance(button) * scale > 0.
                && (b.2 - size).abs() <= eps
                && (b.3 - size).abs() <= eps
        })
    {
        return false;
    }

    // The full strip and each row of a wrapped group share the same
    // centered, equally spaced cells. A two-by-two group keeps the
    // wrench beside Copy and moves Panel and Save below them.
    let packed = |cols: usize| {
        let rows = buttons.len().div_ceil(cols);
        let step = size + 2.;
        let top = frame.1 + (frame.3 - (rows as f32 * step - 2.)) / 2.;
        buttons.iter().enumerate().all(|(i, b)| {
            let index = if buttons.len() == 4 && cols == 2 {
                [0, 2, 3, 1][i]
            } else {
                i
            };
            let row = index / cols;
            let count = cols.min(buttons.len() - row * cols);
            let left = frame.0 + (frame.2 - (count as f32 * step - 2.)) / 2.;
            (b.bounds.0 - left - (index % cols) as f32 * step).abs() <= eps
                && (b.bounds.1 - top - row as f32 * step).abs() <= eps
        })
    };
    packed(1) || (!outside && (packed(buttons.len()) || packed(2)))
}

/// The expanded box needs two clear logical pixels on each side, even
/// beside the full scrollbar hit area. The thumb widens on hover.
pub fn work_clearance(chat: Box2, panel: Box2, track: f32, scale: f32) -> bool {
    let gap = 2. - tolerance(scale);
    valid(chat)
        && valid(panel)
        && track.is_finite()
        && track >= 0.
        && panel.0 - chat.0 >= gap
        && chat.right() - panel.right() - track >= gap
}

/// A clipped band extends its paint through the open ends. Only the
/// outside corners may turn. Measure the inset from the actual child row.
/// A card radius of zero describes the square bands of a log.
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
        && card_radius >= 0.
        && bands.iter().enumerate().all(|(i, band)| {
            let WorkBand { clip, paint, row } = *band;
            let top = i == 0;
            let bottom = i + 1 == bands.len();
            let pad = row.0 - clip.0;
            let bounds = paint.bounds;
            let expected = if card_radius > 0. && (top || bottom) {
                pad + card_radius
            } else {
                0.
            };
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

/// Broken corners and missing samples along each straight edge.
/// Measure beyond the diagonal so a flat top, clipped quadrant or missing
/// section between the midpoint and tangent cannot pass. Search only
/// across each straight edge, never along it, to preserve a one-pixel gap.
#[derive(Debug, PartialEq, Eq)]
pub struct Breaks {
    pub disconnected: [bool; 4],
    pub edges: [usize; 4],
}

// Follow 8-connected ink between the two tangent points. Search within
// one device pixel of the predicted stroke to account for the rasterized
// origin. A neighbour along the arc cannot bridge a missing pixel.
fn connected_arc(radius: f32, stroke: f32, lit: impl Fn(i32, i32) -> bool) -> bool {
    let end = radius.ceil() as i32;
    let mut stack: Vec<_> = (-1..=1).map(|y| (end, y)).collect();
    let mut seen = std::collections::HashSet::new();
    while let Some((x, y)) = stack.pop() {
        if !(-1..=end).contains(&x) || !(-1..=end).contains(&y) || !seen.insert((x, y)) {
            continue;
        }
        let dx = radius - (x as f32 + 0.5);
        let dy = radius - (y as f32 + 0.5);
        let inset = radius - dx.hypot(dy);
        if !(-1.0..=stroke + 1.).contains(&inset) || !lit(x, y) {
            continue;
        }
        if y == end && x <= 1 {
            return true;
        }
        for i in -1..=1 {
            for j in -1..=1 {
                stack.push((x + i, y + j));
            }
        }
    }
    false
}

impl Surface {
    pub fn breaks(self, scale: f32, lit: impl Fn(i32, i32) -> bool) -> Option<Breaks> {
        if !scale.is_finite() || scale <= 0. || !self.arc().is_finite() {
            return None;
        }
        let b = self.bounds;
        let pixel = |v: f32| (v * scale).round() as i32;
        // Slint rounds the two absolute edges independently. At 1.25x
        // round(50px) + round(30px) would invent a 101st pixel.
        let (l, t, right, bottom) = (pixel(b.0), pixel(b.1), pixel(b.right()), pixel(b.bottom()));
        if l < 0 || t < 0 || right > 65536 || bottom > 65536 || right - l < 2 || bottom - t < 2 {
            return None;
        }
        let (r, b) = (right - 1, bottom - 1);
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
        let disconnected =
            [(l, t, 1, 1), (r, t, -1, 1), (l, b, 1, -1), (r, b, -1, -1)].map(|(x, y, sx, sy)| {
                radius >= 1. && !connected_arc(radius, scale, |u, v| lit(x + sx * u, y + sy * v))
            });
        Some(Breaks {
            disconnected,
            edges,
        })
    }
}

/// Percentage of the middle half of each horizontal edge that matches the
/// expected outline. Sample clear padding on the same column, so a tint or
/// textured canvas does not count as a stroke. None means no outline.
pub fn live_edges(
    panel: Box2,
    scale: f32,
    outline: Option<[u8; 4]>,
    pixel: impl Fn(i32, i32) -> Option<[u8; 3]>,
) -> Option<[u8; 2]> {
    if !valid(panel) || !scale.is_finite() || scale <= 0. {
        return None;
    }
    let px = |v: f32| (v * scale).round() as i32;
    let left = px(panel.0 + panel.2 * 0.25);
    let right = px(panel.0 + panel.2 * 0.75);
    let top = px(panel.1);
    let bottom = px(panel.bottom()) - 1;
    let inset = px(3.).max(2);
    if right <= left || bottom - top <= 2 * inset {
        return None;
    }
    let edge = |y, step| {
        let mut matched = 0;
        for x in left..right {
            let paper = pixel(x, y + step * inset)?;
            let matches = |sample: [u8; 3]| {
                let contrast = sample
                    .into_iter()
                    .zip(paper)
                    .map(|(a, b)| a.abs_diff(b))
                    .max()
                    .unwrap();
                let Some(rgba) = outline else {
                    return contrast <= 6;
                };
                let alpha = f32::from(rgba[3]) / 255.;
                let over = std::array::from_fn(|i| {
                    (f32::from(paper[i]) * (1. - alpha) + f32::from(rgba[i]) * alpha).round() as u8
                });
                contrast > 6 && stroke_pixel(sample, over, paper, None)
            };
            // A fractional origin may round the last painted pixel inward.
            let at_edge = matches(pixel(x, y)?);
            let inside = matches(pixel(x, y + step)?);
            let painted = if outline.is_some() {
                at_edge || inside
            } else {
                at_edge && inside
            };
            matched += i32::from(painted);
        }
        Some((100 * matched / (right - left)) as u8)
    };
    Some([edge(top, 1)?, edge(bottom, -1)?])
}

/// The real second line must contain glyphs, even if the string elides
/// in a split. A reserved empty line or a surviving title is not evidence.
pub fn live_subtitle(
    panel: Box2,
    line: Box2,
    scale: f32,
    ink: [u8; 3],
    pixel: impl Fn(i32, i32) -> Option<[u8; 3]>,
) -> bool {
    let paper_y = ((line.bottom() + panel.bottom()) * 0.5 * scale).round() as i32;
    live_subtitle_over(panel, line, scale, ink, &pixel, |x, _| pixel(x, paper_y))
}

/// Compare each visible stroke with the same pixel under the subtitle.
/// An unchanged decoration can look like text against the paper below
/// the line, but contributes no new ink when the label is restored.
pub fn live_subtitle_over(
    panel: Box2,
    line: Box2,
    scale: f32,
    ink: [u8; 3],
    pixel: impl Fn(i32, i32) -> Option<[u8; 3]>,
    underlay: impl Fn(i32, i32) -> Option<[u8; 3]>,
) -> bool {
    if !panel.shows(Some(line), scale) || line.1 <= panel.center_y() {
        return false;
    }
    let px = |v: f32| (v * scale).round() as i32;
    let (left, right) = (px(line.0), px(line.right()));
    // A rule with tapered ends, or one stray pixel, is still not a line
    // of text. Require separated strokes across several different scans.
    let mut rows = 0;
    let mut widest = 0;
    let mut first = None;
    let mut varied = false;
    for y in px(line.1)..px(line.bottom()) {
        let (mut runs, mut count) = (0, 0);
        let mut previous = false;
        for x in left..right {
            let Some((paper, sample)) = underlay(x, y).zip(pixel(x, y)) else {
                return false;
            };
            let hit = super::status_ink(sample, paper, ink);
            runs += i32::from(hit && !previous);
            count += i32::from(hit);
            previous = hit;
        }
        if runs >= 3 {
            rows += 1;
            widest = widest.max(count);
            varied |= *first.get_or_insert((runs, count)) != (runs, count);
        }
    }
    rows >= 3 && varied && widest >= ((right - left) / 16).clamp(3, 16)
}

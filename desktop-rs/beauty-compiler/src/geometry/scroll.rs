//! Measured corners of the hovered scrollbar. Its end caps belong to
//! the same rounded groove whether scrolling with a pointer or a key.
use super::desktop::Surface;

impl Surface {
    /// The expanded thumb comes to rest one inset inside the groove.
    /// Use its true radius, including the renderer's half-width cap.
    pub fn scroll_end(self, thumb: Surface, first: bool, scale: f32) -> bool {
        let frame = self.bounds;
        let b = thumb.bounds;
        let pad = frame.right() - b.right();
        let cap = if first {
            b.1 - frame.1
        } else {
            frame.bottom() - b.bottom()
        };
        scale.is_finite()
            && scale > 0.
            && self.clearance(thumb) > 0.
            && [
                pad - 4.,
                b.0 - frame.0 - pad,
                cap - pad,
                thumb.arc() - (self.arc() - pad).max(0.),
            ]
            .iter()
            .all(|d| d.abs() * scale <= 0.51)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Box2;

    #[test]
    fn both_caps_follow_the_same_inset_even_at_fractional_scale() {
        for scale in [1., 1.25, 2.] {
            for width in 1..=16 {
                let size = width as f32 * 2.;
                let track = Surface {
                    bounds: Box2(12., 20., size + 8., 360.),
                    radius: 24.,
                };
                for (first, y) in [(true, 24.), (false, 326.)] {
                    let thumb = Surface {
                        bounds: Box2(16., y, size, 50.),
                        radius: size / 2.,
                    };
                    assert!(track.scroll_end(thumb, first, scale));
                    let flush = Box2(16., if first { 20. } else { 330. }, size, 50.);
                    assert!(!track.scroll_end(
                        Surface {
                            bounds: flush,
                            ..thumb
                        },
                        first,
                        scale
                    ));
                    assert!(!track.scroll_end(
                        Surface {
                            radius: 0.,
                            ..thumb
                        },
                        first,
                        scale
                    ));
                    assert!(!track.scroll_end(thumb, !first, scale));
                    let square = Surface {
                        radius: 0.,
                        ..track
                    };
                    assert!(square.scroll_end(
                        Surface {
                            radius: 0.,
                            ..thumb
                        },
                        first,
                        scale
                    ));
                }
            }
        }
    }
}

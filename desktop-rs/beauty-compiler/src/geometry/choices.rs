//! Dynamic option groups must fit their actual shaped labels. A clipped
//! string has a small bounding box too, so the caller supplies the size of
//! the full string without a width constraint.
use super::Box2;

impl Box2 {
    pub fn fits_choice(self, text: (f32, f32)) -> bool {
        let (w, h) = text;
        w > 0. && h > 0. && self.2 >= w + 16. && self.3 >= h + 6.
    }

    /// A full-width terminal row shares the lower two arcs of its menu.
    /// Compare the rendered radii after the renderer clamps each to half
    /// the shortest side. Square corners stay square at any inset.
    pub fn bottom_row_fits(self, row: Self, outer: f32, inner: f32, scale: f32) -> bool {
        let eps = 0.51 / scale;
        let pad = self.bottom() - row.bottom();
        let arc = |radius: f32, b: Self| radius.min(b.2 / 2.).min(b.3 / 2.);
        self.shows(Some(row), scale)
            && [outer, inner, pad]
                .iter()
                .all(|v| v.is_finite() && *v >= 0.)
            && pad >= 4. - eps
            && (row.0 - self.0 - pad).abs() <= eps
            && (self.right() - row.right() - pad).abs() <= eps
            && (arc(inner, row) - (arc(outer, self) - pad).max(0.)).abs() <= eps
    }

    pub fn separates(self, other: Self, gap: f32) -> bool {
        self.right() + gap <= other.0
            || other.right() + gap <= self.0
            || self.bottom() + gap <= other.1
            || other.bottom() + gap <= self.1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fitted_menu_arcs_are_concentric_at_fractional_scale() {
        let menu = Box2(10., 6., 160., 80.);
        let row = Box2(16., 48., 148., 32.);
        for scale in [1., 1.25, 2.] {
            assert!(menu.bottom_row_fits(row, 16., 10., scale));
            assert!(menu.bottom_row_fits(row, 2., 0., scale));
            assert!(!menu.bottom_row_fits(row, 16., 0., scale));
            assert!(!menu.bottom_row_fits(row, 16., 16., scale));
            assert!(!menu.bottom_row_fits(row.pad(4.), 16., 14., scale));
            assert!(!menu.bottom_row_fits(row, f32::NAN, 10., scale));
        }
    }

    #[test]
    fn full_labels_need_two_insets_and_sibling_clearance() {
        let pill = Box2(6., 8., 80., 32.);
        assert!(pill.fits_choice((64., 26.)));
        for bad in [(65., 12.), (64., 27.), (0., 10.), (f32::NAN, 10.)] {
            assert!(!pill.fits_choice(bad));
        }
        assert!(pill.separates(Box2(90., 8., 80., 32.), 4.));
        assert!(!pill.separates(Box2(89., 8., 80., 32.), 4.));
        assert!(pill.separates(Box2(6., 44., 80., 32.), 4.));
        assert!(!pill.separates(Box2(6., 39., 80., 32.), 4.));
    }
}

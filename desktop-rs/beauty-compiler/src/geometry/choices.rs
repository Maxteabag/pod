//! Dynamic option groups must fit their actual shaped labels. A clipped
//! string has a small bounding box too, so the caller supplies the size of
//! the full string without a width constraint.
use super::Box2;

impl Box2 {
    pub fn fits_choice(self, text: (f32, f32)) -> bool {
        let (w, h) = text;
        w > 0. && h > 0. && self.2 >= w + 16. && self.3 >= h + 6.
    }

    /// A focused option must be on screen as a whole, even when the
    /// scroller is moving. Keep the requested breathing room on both ends.
    pub fn shows_choice(self, option: Self, margin: f32, scale: f32) -> bool {
        margin.is_finite()
            && margin >= 0.
            && self.shows(Some(option), scale)
            && (option.0 - self.0).min(self.right() - option.right()) >= margin - 0.51 / scale
    }

    /// The profile is measured against the actual inset frame, not the
    /// pane behind it. Check the first painted column as well as its box.
    pub fn header_insets(
        self,
        title: Self,
        library: Self,
        menu: Self,
        stroke: f32,
        first_ink: Option<f32>,
        scale: f32,
    ) -> bool {
        let left = self.0 + stroke;
        [title, library, menu]
            .into_iter()
            .all(|b| self.shows(Some(b), scale))
            && stroke.is_finite()
            && stroke >= 0.
            && title.0 - left >= 7. - 0.51 / scale
            && first_ink.is_some_and(|x| x - left >= 7. - 1. / scale && x < title.right())
            && self.right() - stroke - menu.right() >= 3. - 0.51 / scale
            && title.right() <= library.0
            && library.right() + 2. <= menu.0
            && menu.2 >= 24.
            && library.2 >= 24.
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
    fn a_focused_choice_cannot_lose_its_first_letters_or_touch_the_dialog_edge() {
        let strip = Box2(539., 133., 293., 60.);
        let panel = Box2(20., 72., 620., 71.);
        for scale in [1., 1.25, 2.] {
            assert!(!strip.shows_choice(Box2(451., 133., 271., 41.), 0., scale));
            assert!(strip.shows_choice(Box2(561., 133., 271., 41.), 0., scale));
            assert!(!panel.shows_choice(Box2(543., 72., 97., 43.), 8., scale));
            assert!(!panel.shows_choice(Box2(20., 72., 73., 43.), 8., scale));
            assert!(panel.shows_choice(Box2(529., 72., 97., 43.), 8., scale));
        }
        assert!(!Box2(0., 0., 183., 22.).fits_choice((166., 25.74)));
    }

    #[test]
    fn the_first_letter_and_both_controls_stay_inside_the_glass() {
        let rim = Box2(272., 6., 129., 38.);
        let title = Box2(280., 9., 43., 32.);
        let open = Box2(330., 11., 29., 28.);
        let menu = Box2(365., 9., 32., 32.);
        for scale in [1., 1.25, 2.] {
            assert!(rim.header_insets(title, open, menu, 1., Some(281.), scale));
            for x in [268., 272., 279.] {
                assert!(!rim.header_insets(
                    Box2(x, 9., 43., 32.),
                    open,
                    menu,
                    1.,
                    Some(x + 1.),
                    scale
                ));
            }
            for x in [None, Some(273.), Some(f32::NAN)] {
                assert!(!rim.header_insets(title, open, menu, 1., x, scale));
            }
            assert!(!rim.header_insets(
                title,
                open,
                Box2(369., 9., 32., 32.),
                1.,
                Some(281.),
                scale
            ));
            assert!(!rim.header_insets(title, open, menu, 2., Some(281.), scale));
        }
    }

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

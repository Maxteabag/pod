//! Dynamic option groups must fit their actual shaped labels. A clipped
//! string has a small bounding box too, so the caller supplies the size of
//! the full string without a width constraint.
use super::Box2;

impl Box2 {
    pub fn fits_choice(self, text: (f32, f32)) -> bool {
        let (w, h) = text;
        w > 0. && h > 0. && self.2 >= w + 16. && self.3 >= h + 6.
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

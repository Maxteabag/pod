//! Inspect a visible run of input text independently of its caret.
use beauty_compiler::geometry::status_ink;
use std::ops::Range;

// Sample four shaped letter cells of a single-line field in device
// pixels. Ignore the caret and require ink on two scanlines per cell.
pub(super) fn painted(
    image: &image::RgbImage,
    edges: [u32; 5],
    lines: Range<u32>,
    cursor: Range<u32>,
    paper: [u8; 3],
    ink: [u8; 3],
) -> bool {
    edges.windows(2).all(|cell| {
        lines
            .clone()
            .filter(|&y| {
                (cell[0]..cell[1]).any(|x| {
                    !cursor.contains(&x)
                        && image
                            .get_pixel_checked(x, y)
                            .is_some_and(|p| status_ink(p.0, paper, ink))
                })
            })
            .nth(1)
            .is_some()
    })
}

#[cfg(test)]
mod tests {
    use super::painted;
    use image::{Rgb, RgbImage};

    #[test]
    fn the_caret_and_a_single_scanline_cannot_supply_missing_letters() {
        let paper = [245, 245, 240];
        let ink = [20, 20, 25];
        let mut frame = RgbImage::from_pixel(24, 10, Rgb(paper));
        let visible =
            |image: &RgbImage| painted(image, [0, 6, 12, 18, 24], 0..10, 0..2, paper, ink);
        for y in 0..10 {
            frame.put_pixel(0, y, Rgb(ink));
        }
        assert!(!visible(&frame));
        for x in 0..24 {
            frame.put_pixel(x, 4, Rgb(ink));
        }
        assert!(!visible(&frame));
        for x in [9, 15, 21] {
            frame.put_pixel(x, 5, Rgb(ink));
        }
        assert!(
            !visible(&frame),
            "the first cell has only the caret and a rule"
        );
        frame.put_pixel(3, 5, Rgb(ink));
        assert!(visible(&frame));
    }
}

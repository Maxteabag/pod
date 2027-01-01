//! Pictures on their way between the library, which keeps brightness and
//! colour apart, and the window, which wants the three colours of each point.

use super::Picture;

/// A picture as the library has it: the brightness of each point, and the two
/// parts of its colour for every second one in every second row.
pub(crate) struct Planes<'a> {
    pub y: &'a [u8],
    pub u: &'a [u8],
    pub v: &'a [u8],
    /// How far apart two rows are in each.
    pub rows: (usize, usize, usize),
    pub width: usize,
    pub height: usize,
}

/// How large a picture of this size is drawn that may be `most` wide. It is
/// never made larger than it is.
fn fitted(width: usize, height: usize, most: usize) -> (usize, usize) {
    if width <= most {
        return (width, height);
    }
    (most, (height * most / width).max(1))
}

fn colours(y: u8, u: u8, v: u8) -> [u8; 3] {
    let (y, u, v) = (1_164 * (i32::from(y) - 16), i32::from(u) - 128, i32::from(v) - 128);
    [y + 1_596 * v, y - 391 * u - 813 * v, y + 2_018 * u].map(|part| (part / 1_000).clamp(0, 255) as u8)
}

/// For the window. None for something that is no picture.
pub(crate) fn shown(from: &Planes<'_>, most: usize) -> Option<Picture> {
    let (half_wide, half_high) = (from.width.div_ceil(2), from.height.div_ceil(2));
    let fits = |part: &[u8], row: usize, wide: usize, high: usize| row >= wide && part.len() >= row * high.saturating_sub(1) + wide;
    let whole = fits(from.y, from.rows.0, from.width, from.height)
        && fits(from.u, from.rows.1, half_wide, half_high)
        && fits(from.v, from.rows.2, half_wide, half_high);
    if from.width == 0 || from.height == 0 || !whole {
        return None;
    }
    let (width, height) = fitted(from.width, from.height, most);
    let mut points = Vec::with_capacity(width * height * 3);
    for row in 0..height {
        let down = row * from.height / height;
        let (y, u, v) = (down * from.rows.0, down / 2 * from.rows.1, down / 2 * from.rows.2);
        for column in 0..width {
            let across = column * from.width / width;
            points.extend(colours(from.y[y + across], from.u[u + across / 2], from.v[v + across / 2]));
        }
    }
    Some(Picture { width: width as u32, height: height as u32, points })
}

/// For the library: writes what the camera gave into its three parts.
pub(crate) fn sent(picture: &Picture, y: &mut [u8], u: &mut [u8], v: &mut [u8], rows: (usize, usize, usize)) {
    let (width, height) = (picture.width as usize, picture.height as usize);
    let point = |column: usize, row: usize| {
        let at = (row * width + column) * 3;
        [picture.points[at], picture.points[at + 1], picture.points[at + 2]].map(i32::from)
    };
    for row in 0..height {
        for column in 0..width {
            let [r, g, b] = point(column, row);
            y[row * rows.0 + column] = (16 + (257 * r + 504 * g + 98 * b) / 1_000) as u8;
            if row % 2 == 0 && column % 2 == 0 {
                u[row / 2 * rows.1 + column / 2] = (128 + (-148 * r - 291 * g + 439 * b) / 1_000) as u8;
                v[row / 2 * rows.2 + column / 2] = (128 + (439 * r - 368 * g - 71 * b) / 1_000) as u8;
            }
        }
    }
}

/// The same picture, no wider than `most`.
pub(crate) fn smaller(picture: &Picture, most: usize) -> Picture {
    let (from_width, from_height) = (picture.width as usize, picture.height as usize);
    let (width, height) = fitted(from_width, from_height, most);
    let mut points = Vec::with_capacity(width * height * 3);
    for row in 0..height {
        let down = row * from_height / height * from_width;
        for column in 0..width {
            let at = (down + column * from_width / width) * 3;
            points.extend_from_slice(&picture.points[at..at + 3]);
        }
    }
    Picture { width: width as u32, height: height as u32, points }
}

/// A phone that is held upright films lying down, and says by how many degrees
/// its picture has to be turned to the right.
pub(crate) fn upright(picture: Picture, degrees: u32) -> Picture {
    let (wide, high) = (picture.width as usize, picture.height as usize);
    let (width, height) = match degrees {
        90 | 270 => (high, wide),
        180 => (wide, high),
        _ => return picture,
    };
    let mut points = Vec::with_capacity(picture.points.len());
    for row in 0..height {
        for column in 0..width {
            let (across, down) = match degrees {
                90 => (row, high - 1 - column),
                180 => (wide - 1 - column, high - 1 - row),
                _ => (wide - 1 - row, column),
            };
            let at = (down * wide + across) * 3;
            points.extend_from_slice(&picture.points[at..at + 3]);
        }
    }
    Picture { width: width as u32, height: height as u32, points }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Four fields of one colour each. They meet between two pairs of points,
    /// because the library keeps one colour for both of a pair.
    fn flag(width: u32, height: u32) -> Picture {
        let of = |column: u32, row: u32| match (column / 2 * 4 / width, row / 2 * 4 / height) {
            (0, 0) => [220, 30, 30],
            (1, 0) => [30, 200, 40],
            (0, 1) => [40, 50, 210],
            _ => [235, 235, 235],
        };
        let points = (0..height).flat_map(|row| (0..width).flat_map(move |column| of(column, row))).collect();
        Picture { width, height, points }
    }

    fn there_and_back(picture: &Picture, most: usize, spare: usize) -> Picture {
        let (width, height) = (picture.width as usize, picture.height as usize);
        let rows = (width + spare, width.div_ceil(2) + spare, width.div_ceil(2) + spare);
        let (mut y, mut u, mut v) = (vec![0; rows.0 * height], vec![0; rows.1 * height.div_ceil(2)], vec![0; rows.2 * height.div_ceil(2)]);
        sent(picture, &mut y, &mut u, &mut v, rows);
        shown(&Planes { y: &y, u: &u, v: &v, rows, width, height }, most).unwrap()
    }

    fn near(a: &Picture, b: &Picture) -> bool {
        (a.width, a.height) == (b.width, b.height) && a.points.iter().zip(&b.points).all(|(a, b)| a.abs_diff(*b) <= 4)
    }

    #[test]
    fn colours_come_through_as_they_were() {
        for (width, height, spare) in [(64, 48, 0), (64, 48, 16), (62, 34, 3), (63, 35, 0)] {
            let picture = flag(width, height);
            assert!(near(&there_and_back(&picture, 4_000, spare), &picture), "{width} x {height}, {spare}");
        }
    }

    #[test]
    fn a_picture_is_only_ever_made_smaller() {
        let small = there_and_back(&flag(640, 480), 320, 0);
        assert!(near(&small, &flag(320, 240)), "{} x {}", small.width, small.height);
        assert_eq!(smaller(&flag(640, 480), 320), flag(320, 240));
        assert_eq!(smaller(&flag(64, 48), 320), flag(64, 48));
    }

    /// Three points wide and two high, by their numbers.
    #[test]
    fn a_picture_that_lies_is_put_upright() {
        let of = |width, height, numbers: &[u8]| Picture { width, height, points: numbers.iter().flat_map(|number| [*number; 3]).collect() };
        let lies = of(3, 2, &[1, 2, 3, 4, 5, 6]);
        let turned = [0, 90, 180, 270].map(|degrees| upright(lies.clone(), degrees));
        let stands = [of(3, 2, &[1, 2, 3, 4, 5, 6]), of(2, 3, &[4, 1, 5, 2, 6, 3]), of(3, 2, &[6, 5, 4, 3, 2, 1]), of(2, 3, &[3, 6, 2, 5, 1, 4])];
        assert!(turned == stands, "{:?}", turned.map(|picture| (picture.width, picture.points.into_iter().step_by(3).collect::<Vec<_>>())));
    }

    #[test]
    fn what_is_cut_short_is_no_picture() {
        let parts = |y: usize, u: usize, v: usize| {
            let (y, u, v) = (vec![0; y], vec![0; u], vec![0; v]);
            shown(&Planes { y: &y, u: &u, v: &v, rows: (8, 4, 4), width: 8, height: 4 }, 100).is_some()
        };
        assert!(parts(32, 8, 8));
        assert!(!parts(31, 8, 8) && !parts(32, 7, 8) && !parts(32, 8, 7));
        assert!(shown(&Planes { y: &[], u: &[], v: &[], rows: (0, 0, 0), width: 0, height: 0 }, 100).is_none());
    }
}

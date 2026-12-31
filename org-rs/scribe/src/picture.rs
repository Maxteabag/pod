//! Pictures that say whose they are and which one they are, in black and white blocks that are
//! large enough to outlast being made small on the way.

/// How large they are, and how many come in a second.
pub const WIDTH: usize = 640;
pub const HEIGHT: usize = 360;
pub const A_SECOND: u64 = 15;
const COLUMNS: usize = 16;
const ROWS: usize = 9;
/// Who and which one.
const BITS: usize = 32;
const BLACK: u8 = 16;
const WHITE: u8 = 235;
/// How much lighter a white block has to be than its black one.
const CONTRAST: i32 = 60;

/// Whether this block is white. Each bit has a block, and another that is its opposite.
fn is_white(said: u32, block: usize) -> bool {
    let place = block % (2 * BITS);
    let bit = said >> (place % BITS) & 1 == 1;
    bit == (place < BITS)
}

/// The brightness of each point, row by row, for the picture `number` of the person `whose`.
pub fn draw(whose: u8, number: u32) -> Vec<u8> {
    let said = u32::from(whose) << 24 | (number & 0x00ff_ffff);
    let mut points = Vec::with_capacity(WIDTH * HEIGHT);
    for row in 0..HEIGHT {
        for column in 0..WIDTH {
            let block = row * ROWS / HEIGHT * COLUMNS + column * COLUMNS / WIDTH;
            points.push(if is_white(said, block) { WHITE } else { BLACK });
        }
    }
    points
}

/// How bright the middle of a block is.
fn brightness(points: &[u8], stride: usize, (width, height): (usize, usize), block: usize) -> i32 {
    let (row, column) = (block / COLUMNS, block % COLUMNS);
    let (tall, wide) = (height / ROWS, width / COLUMNS);
    let (mut sum, mut count) = (0, 0);
    for y in row * height / ROWS + tall / 4..row * height / ROWS + tall * 3 / 4 {
        for x in column * width / COLUMNS + wide / 4..column * width / COLUMNS + wide * 3 / 4 {
            sum += i32::from(points[y * stride + x]);
            count += 1;
        }
    }
    sum / count.max(1)
}

/// Whose picture this is, and which one. `None`: nobody can tell.
pub fn read(points: &[u8], stride: usize, size: (usize, usize)) -> Option<(u8, u32)> {
    if size.0 < COLUMNS * 4 || size.1 < ROWS * 4 {
        return None;
    }
    let mut said = 0_u32;
    for bit in 0..BITS {
        let white = brightness(points, stride, size, bit);
        let black = brightness(points, stride, size, bit + BITS);
        if (white - black).abs() < CONTRAST {
            return None;
        }
        said |= u32::from(white > black) << bit;
    }
    Some(((said >> 24) as u8, said & 0x00ff_ffff))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_says_whose_it_is_and_which_one() {
        for (whose, number) in [(1, 0), (2, 1), (255, 0x00ff_ffff), (7, 123_456)] {
            let points = draw(whose, number);
            assert_eq!(read(&points, WIDTH, (WIDTH, HEIGHT)), Some((whose, number)));
        }
    }

    #[test]
    fn it_still_does_when_it_was_made_smaller_and_grey() {
        let points = draw(2, 77);
        let (width, height) = (WIDTH / 2, HEIGHT / 2);
        let stride = width + 24;
        let mut small = vec![0; stride * height];
        for y in 0..height {
            for x in 0..width {
                let point = i32::from(points[2 * y * WIDTH + 2 * x]);
                small[y * stride + x] = (128 + (point - 128) / 2 + (x as i32 % 7)) as u8;
            }
        }
        assert_eq!(read(&small, stride, (width, height)), Some((2, 77)));
    }

    #[test]
    fn a_grey_picture_says_nothing() {
        let grey = vec![128; WIDTH * HEIGHT];
        assert_eq!(read(&grey, WIDTH, (WIDTH, HEIGHT)), None);
        assert_eq!(read(&grey, 8, (8, 8)), None);
    }
}

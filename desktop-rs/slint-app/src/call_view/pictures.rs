//! The pictures of a call as the window draws them.

use clarp_engine::people::CallPicture;
use slint::{Image, Rgb8Pixel, SharedPixelBuffer};

const POINT: usize = 3;

/// One's own picture is shown as in a mirror.
pub(super) fn image(picture: &CallPicture, mirrored: bool) -> Image {
    let mut buffer = SharedPixelBuffer::<Rgb8Pixel>::new(picture.width, picture.height);
    let row = picture.width as usize * POINT;
    if row == 0 || picture.points.len() != row * picture.height as usize {
        return Image::default();
    }
    for (to, from) in buffer.make_mut_bytes().chunks_exact_mut(row).zip(picture.points.chunks_exact(row)) {
        if mirrored {
            for (to, from) in to.as_chunks_mut::<POINT>().0.iter_mut().zip(from.as_chunks::<POINT>().0.iter().rev()) {
                *to = *from;
            }
        } else {
            to.copy_from_slice(from);
        }
    }
    Image::from_rgb8(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn points(image: &Image) -> Vec<u8> {
        image.to_rgb8().map(|buffer| buffer.as_bytes().to_vec()).unwrap_or_default()
    }

    #[test]
    fn ones_own_picture_is_a_mirror() {
        let picture = CallPicture { width: 2, height: 2, points: vec![1, 1, 1, 2, 2, 2, 3, 3, 3, 4, 4, 4] };
        assert_eq!(points(&image(&picture, false)), picture.points);
        assert_eq!(points(&image(&picture, true)), [2, 2, 2, 1, 1, 1, 4, 4, 4, 3, 3, 3]);
    }

    #[test]
    fn what_is_no_picture_is_none() {
        for (width, height, length) in [(2, 2, 11), (0, 0, 0), (0, 4, 0), (4, 4, 47)] {
            assert_eq!(image(&CallPicture { width, height, points: vec![0; length] }, true).size().width, 0);
        }
    }
}

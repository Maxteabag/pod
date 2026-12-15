use super::*;

#[test]
fn a_requested_picture_survives_filtering_and_a_size_change() {
    for evict in [false, true] {
        resize_after_filter(evict);
    }
}

fn resize_after_filter(evict: bool) {
    let mut state = State::default();
    let key = "host-a+host-b@44.png";
    state.wanted.insert(key.to_owned());
    assert!(state.accept(key.to_owned(), Decoded::Ready(slint::SharedPixelBuffer::new(44, 44)), true));
    let mut rows = Rows::default();
    assert_eq!(state.lookup(key, Some(&mut rows)).unwrap().size().width, 44);
    state.displayed.replace(List::Chats, rows);
    state.displayed.refreshed();
    if evict {
        // Finish a sweep larger than the history. The only good handle
        // for this source is now the image in the displayed row.
        let other = slint::Image::from_rgba8(slint::SharedPixelBuffer::new(3, 3));
        for i in 0..IMAGES_CAP {
            let name = format!("other-{i}");
            state.images.insert(format!("{name}@3.png"), other.clone());
            state.remember(&name, &other);
        }
        assert!(!state.images.contains_key(key));
        assert_eq!(state.latest.len(), IMAGES_CAP);
        assert!(state.latest.get(rows::source(key)).is_none());
    }
    // Occlude, return, filter down to the pictured row, then hide it.
    state.latest.clear();
    let mut filtered = Rows::default();
    assert_eq!(state.lookup(key, Some(&mut filtered)).unwrap().size().width, 44);
    assert!(!state.wanted.contains(key));
    assert!(!state.decoding.contains(key));
    assert_eq!(state.latest.get(rows::source(key)).unwrap().size().width, 44);
    state.displayed.replace(List::Chats, filtered);
    state.displayed.replace(List::Chats, Rows::default());
    assert!(state.displayed.exact(key).is_none());
    let different = state.lookup("host-b+host-a@32.png", None).unwrap_err();
    assert_eq!(different.size().width, 0);
    // The compact row gets the 44 px fallback while the new size loads.
    let compact = "host-a+host-b@32.png";
    let mut restored = Rows::default();
    let fallback = state.lookup(compact, Some(&mut restored)).unwrap_err();
    assert_eq!(fallback.size().width, 44);
    assert!(state.wanted.contains(compact));
    assert!(state.displayed.exact(compact).is_none());
}

#[test]
fn a_preload_or_file_shortage_cannot_turn_a_pending_picture_into_a_permanent_blank() {
    let mut state = State::default();
    let key = "source@32.png";
    state.wanted.insert(key.to_owned());
    state.decoding.insert(key.to_owned());
    assert!(!state.accept(key.to_owned(), Decoded::Failed, false));
    assert!(state.wanted.contains(key) && state.decoding.contains(key));
    assert!(!state.accept(key.to_owned(), Decoded::Unavailable, true));
    assert!(state.displayed.exact(key).is_none());
    assert!(!state.images.contains_key(key));
    assert!(!state.wanted.contains(key));
    assert!(state.decoding.insert(key.to_owned()));
    state.wanted.insert(key.to_owned());
    assert!(state.accept(key.to_owned(), Decoded::Ready(slint::SharedPixelBuffer::new(32, 32)), true));
    assert_eq!(state.displayed.exact(key).unwrap().size().width, 32);
    assert!(!state.decoding.contains(key));
}

#[test]
fn the_decoder_retries_a_wrapped_descriptor_failure_but_not_a_missing_file() {
    let mut files = PortraitFiles::default();
    #[cfg(unix)]
    let errors = [libc::EMFILE, libc::ENFILE];
    #[cfg(windows)]
    let errors = [windows_sys::Win32::Foundation::ERROR_TOO_MANY_OPEN_FILES as i32; 2];
    let mut calls = 0;
    let decoded = read_image(&mut files, || {
        calls += 1;
        match calls {
            1 | 2 => Err(image::ImageError::IoError(std::io::Error::from_raw_os_error(errors[calls - 1]))),
            3 => Ok(42),
            _ => unreachable!(),
        }
    });
    assert_eq!(decoded.unwrap(), 42);
    assert_eq!(calls, 3);
    let missing = read_image(&mut files, || {
        calls += 1;
        Err::<(), _>(image::ImageError::IoError(std::io::Error::from(std::io::ErrorKind::NotFound)))
    });
    assert_eq!(missing.unwrap_err().kind(), std::io::ErrorKind::NotFound);
    assert_eq!(calls, 4);
}

#[test]
fn prewarmed_portraits_only_follow_size_changes_within_the_same_shape() {
    // Prewarming gets the shape from the filename, even for a pair.
    let key = |file: &str| Job {
        path: PathBuf::from("user@host").join(file),
        sources: Vec::new(),
        side: 0,
        shape: Avatar::Round,
    }.key();
    let mut state = State::default();
    let soft = key("left+right@44.soft.png");
    assert!(!state.accept(soft.clone(), Decoded::Ready(slint::SharedPixelBuffer::new(44, 44)), false));
    let mut rows = Rows::default();
    assert_eq!(state.lookup(&soft, Some(&mut rows)).unwrap().size().width, 44);
    state.displayed.replace(List::Chats, rows);
    assert_eq!(state.lookup(&key("left+right@32.soft.png"), None).unwrap_err().size().width, 44);
    for other in ["left+right@32.png", "left+right@32.tile.png", "right+left@32.soft.png"] {
        assert_eq!(state.lookup(&key(other), None).unwrap_err().size().width, 0);
    }
}

#[test]
fn sidebar_sizes_match_the_preference_labels_and_preserve_card_sizes() {
    use clarp_core::prefs::{Kind, find};
    let Kind::Choice { default, options, .. } = find("avatarsize").unwrap().kind else {
        panic!("avatar sizes must remain selectable");
    };
    assert_eq!(default, CHOICES[DEFAULT].0);
    assert_eq!(options.len(), CHOICES.len());
    let expected = [(36., 28., 34.), (52., 40., 40.), (60., 48., 48.)];
    assert_eq!(CHOICES.len(), expected.len());
    for ((&(id, name, size), &(key, label)), dims) in CHOICES.iter().zip(options).zip(expected) {
        assert_eq!(key, id);
        assert_eq!(label, format!("{name} · {} px", size.row));
        assert_eq!((size.row, size.compact, size.card), dims);
    }
}

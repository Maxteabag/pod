//! Give the selection to exactly one owner. Never republish a paste.
//! Checks use only a private file, even when a real display is available.

#[cfg(target_os = "linux")]
mod backend;
#[cfg(target_os = "linux")]
pub use backend::install;
#[cfg(all(test, target_os = "linux"))]
mod display_test;
#[cfg(target_os = "linux")]
mod linux;

fn test_file() -> Option<std::path::PathBuf> {
    #[cfg(any(debug_assertions, feature = "e2e"))]
    {
        std::env::var_os("CLARP_TEST_CLIPBOARD").map(Into::into)
    }
    #[cfg(not(any(debug_assertions, feature = "e2e")))]
    None
}

pub fn copy(text: &str) -> Result<(), String> {
    use slint::ComponentHandle;
    let window = crate::window();
    copy_in(window.as_ref().map(|w| w.window()), text)
}

pub(super) fn copy_in(window: Option<&slint::Window>, text: &str) -> Result<(), String> {
    if let Some(path) = test_file() {
        return std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()));
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = window;
        arboard::Clipboard::new()
            .and_then(|mut clipboard| clipboard.set_text(text))
            .map_err(|e| e.to_string())
    }
    #[cfg(target_os = "linux")]
    {
        // i18n: error: this computer has no clipboard to copy to or paste from
        let window = window.ok_or_else(|| clarp_core::tr!("No clipboard is available"))?;
        // The backend owns the display connection. Native Wayland queues a
        // store on its existing clipboard thread. On XWayland the compositor
        // bridges the X selection. Never race the bridge with a second owner.
        i_slint_core::window::WindowInner::from_pub(window)
            .context()
            .platform()
            .set_clipboard_text(text, i_slint_core::platform::Clipboard::DefaultClipboard);
        Ok(())
    }
}

#[cfg(feature = "e2e")]
pub fn text() -> Option<String> {
    std::fs::read_to_string(test_file()?).ok()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Request {
    Text,
    #[cfg(target_os = "linux")]
    Primary,
    Image,
    ImageOrText,
}

pub enum Contents {
    Text(String),
    Image(Vec<u8>),
    Empty,
}

fn system_contents(request: Request) -> Contents {
    let Ok(mut clipboard) = arboard::Clipboard::new() else {
        return Contents::Empty;
    };
    #[cfg(target_os = "linux")]
    if request == Request::Primary {
        use arboard::{GetExtLinux, LinuxClipboardKind};
        return clipboard
            .get()
            .clipboard(LinuxClipboardKind::Primary)
            .text()
            .map_or(Contents::Empty, Contents::Text);
    }
    if request != Request::Text
        && let Ok(image) = clipboard.get_image()
        && let Some(png) =
            clarp_core::media::png_from_rgba(image.width as u32, image.height as u32, image.bytes.into_owned())
    {
        return Contents::Image(png);
    }
    if request != Request::Image
        && let Ok(text) = clipboard.get_text()
    {
        return Contents::Text(text);
    }
    Contents::Empty
}

/// Deliver on the Slint thread, so the caller can retain a weak item.
pub fn read(request: Request, deliver: impl FnOnce(Contents) + 'static) {
    if let Some(path) = test_file() {
        #[cfg(target_os = "linux")]
        if request == Request::Primary {
            return;
        }
        deliver(match std::fs::read(path) {
            Ok(bytes) if request != Request::Text && clarp_core::media::is_png(&bytes) => Contents::Image(bytes),
            Ok(bytes) if request != Request::Image => String::from_utf8(bytes).map_or(Contents::Empty, Contents::Text),
            _ => Contents::Empty,
        });
        return;
    }
    #[cfg(target_os = "linux")]
    linux::read(request, deliver);
    #[cfg(not(target_os = "linux"))]
    deliver(system_contents(request));
}

/// Attach to the original conversation without sending or changing the draft.
pub fn attach_image(engine: &mut clarp_engine::Engine, session: &str, png: Vec<u8>) {
    const MAX_IMAGE_BYTES: usize = 256 * 1024 * 1024;
    if session.is_empty() {
        // i18n: composer, error banner: an image was pasted with no chat open
        engine.report_error(&clarp_core::tr!("Select a conversation before pasting an image"));
        return;
    }
    if png.is_empty() || png.len() > MAX_IMAGE_BYTES {
        // i18n: composer, error banner: the pasted image is empty or too big
        engine.report_error(&clarp_core::tr!("Clipboard image is empty or too large"));
        return;
    }
    if png.len() as u64 > clarp_core::attachments::MAX_UPLOAD_BYTES {
        // i18n: composer, error banner: the pasted image could not be kept; images up to 50 MB
        engine.report_error(&clarp_core::tr!("Could not store the pasted image (maximum 50 MB)"));
        return;
    }
    let Some(folder) = clarp_core::media::cache_dir().map(|dir| dir.join("clipboard-images")) else {
        // i18n: composer, error banner: the pasted image could not be kept
        engine.report_error(&clarp_core::tr!("Could not store the pasted image"));
        return;
    };
    let path = folder.join(format!("{}.png", uuid::Uuid::new_v4()));
    let stored = std::fs::create_dir_all(&folder).and_then(|_| {
        use std::io::Write;
        clarp_core::dirs::private_options()
            .create_new(true)
            .open(&path)?
            .write_all(&png)
    });
    if let Err(error) = stored {
        eprintln!(
            "clarp-slint: could not store a pasted image at {}: {error}",
            path.display()
        );
        // i18n: composer, error banner: the pasted image could not be kept
        engine.report_error(&clarp_core::tr!("Could not store the pasted image"));
        return;
    }
    engine.attach_file(session, &path);
}

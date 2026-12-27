//! What a first start on a fresh Linux is told when the window cannot open: the library the
//! X11 keyboard needs is loaded only while the window opens, and is not on every system.

/// What to say, and to end with, where this process is about to open an X11 window without
/// `libxkbcommon-x11`, or has no display at all. `None` where the window can be tried.
pub(crate) fn cannot_open() -> Option<String> {
    let set = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    let wayland = set("WAYLAND_DISPLAY") || set("WAYLAND_SOCKET");
    why(wayland, set("DISPLAY"), x11_keyboard)
}

/// Whether the library the X11 keyboard needs can be loaded, by the names it is looked for by.
fn x11_keyboard() -> bool {
    ["libxkbcommon-x11.so.0", "libxkbcommon-x11.so"]
        .iter()
        // SAFETY: a system library without initialisers of its own; the window loads it next.
        .any(|name| unsafe { libloading::Library::new(name) }.is_ok())
}

fn why(wayland: bool, x11: bool, x11_keyboard: impl Fn() -> bool) -> Option<String> {
    if wayland {
        return None;
    }
    if !x11 {
        return Some(
            "Pod Desktop needs a graphical session, and this terminal has none (neither \
             WAYLAND_DISPLAY nor DISPLAY is set). Open it from your desktop. For a Host on a \
             server, run Pod Desktop on your own computer and pair it: pod-admin pair create"
                .to_owned(),
        );
    }
    (!x11_keyboard()).then(|| {
        "Pod Desktop needs the system library libxkbcommon-x11, which is not installed. \
         Install it, then open Pod Desktop again:\n  \
         Ubuntu, Debian: sudo apt install libxkbcommon-x11-0\n  \
         Fedora:         sudo dnf install libxkbcommon-x11\n  \
         Arch:           sudo pacman -S libxkbcommon-x11"
            .to_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::why;

    #[test]
    fn a_missing_library_is_named_with_its_install_command() {
        let said = why(false, true, || false).unwrap_or_default();
        assert!(said.contains("sudo apt install libxkbcommon-x11-0"), "{said}");
        assert_eq!(why(false, true, || true), None);
    }

    #[test]
    fn a_wayland_session_needs_no_x11_library_and_no_session_is_said() {
        assert_eq!(why(true, true, || false), None);
        let said = why(false, false, || true).unwrap_or_default();
        assert!(said.contains("graphical session"), "{said}");
    }
}

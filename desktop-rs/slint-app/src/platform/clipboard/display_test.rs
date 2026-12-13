//! Run alone on a disposable compositor with a keyboard. This deliberately
//! tests the real backend and must never run against a personal clipboard.
use super::{Contents, Request, read};
use i_slint_core::platform::Clipboard;
use slint::{ComponentHandle, Timer};
use std::time::{Duration, Instant};

slint::slint! {
    #[edition = "1.19"]
    export component Selection inherits Window {
        width: 320px;
        height: 100px;
        public function select() {
            field.focus();
            field.select-all();
        }
        public function select-masked() {
            masked.focus();
            masked.select-all();
        }
        VerticalLayout {
            field := TextInput { text: "copy å日"; read-only: true; }
            masked := TextInput { text: "masked"; input-type: password; }
        }
    }
}

fn counts() -> (usize, usize, usize) {
    let count = |path| std::fs::read_dir(path).unwrap().count();
    let pipes = std::fs::read_dir("/proc/self/fd")
        .unwrap()
        .flatten()
        .filter_map(|entry| std::fs::read_link(entry.path()).ok())
        .filter(|link| link.to_string_lossy().starts_with("pipe:"))
        .count();
    (count("/proc/self/fd"), pipes, count("/proc/self/task"))
}

fn verify_reads(left: usize, before: Option<(usize, usize, usize)>, passed: std::rc::Rc<std::cell::Cell<bool>>) {
    read(Request::Text, move |result| {
        if !matches!(result, Contents::Text(text) if text == "copy å日") {
            slint::quit_event_loop().unwrap();
            return;
        }
        let before = before.unwrap_or_else(counts);
        if left > 0 {
            verify_reads(left - 1, Some(before), passed);
        } else {
            let after = counts();
            eprintln!("64 reads, (fd, pipe, thread) {before:?} -> {after:?}");
            passed.set(after.0 <= before.0 && after.1 <= before.1 && after.2 <= before.2);
            slint::quit_event_loop().unwrap();
        }
    });
}

#[test]
#[ignore = "requires an isolated Wayland compositor"]
fn rapid_focused_copies_on_a_private_display() {
    use crate::platform::keyboard::copy_focused_selection;

    assert_eq!(std::env::var("CLARP_ISOLATED_DISPLAY").as_deref(), Ok("1"));
    assert!(super::test_file().is_none());
    if std::env::var_os("CLARP_TEST_XWAYLAND").is_some() {
        use slint::winit_030::winit::{event_loop::EventLoop, platform::x11::EventLoopBuilderExtX11};
        let mut builder = EventLoop::with_user_event();
        builder.with_x11();
        slint::BackendSelector::new()
            .backend_name("winit-software".into())
            .with_winit_event_loop_builder(builder)
            .select()
            .unwrap();
    }
    let ui = Selection::new().unwrap();
    let weak = ui.as_weak();
    let passed = std::rc::Rc::new(std::cell::Cell::new(false));
    let done = passed.clone();
    Timer::single_shot(Duration::from_millis(800), move || {
        let ui = weak.unwrap();
        let inner = i_slint_core::window::WindowInner::from_pub(ui.window());
        inner
            .context()
            .platform()
            .set_clipboard_text("primary", Clipboard::SelectionClipboard);
        ui.invoke_select();
        assert!(copy_focused_selection(ui.window()));
        Timer::single_shot(Duration::from_millis(500), move || {
            let before = counts();
            let mut slowest = Duration::ZERO;
            for _ in 0..64 {
                let now = Instant::now();
                assert!(copy_focused_selection(ui.window()));
                slowest = slowest.max(now.elapsed());
            }
            Timer::single_shot(Duration::from_millis(800), move || {
                let after = counts();
                eprintln!("64 copies, max {slowest:?}, (fd, pipe, thread) {before:?} -> {after:?}");
                assert!(slowest < Duration::from_millis(5));
                assert!(after.0 <= before.0 && after.1 <= before.1 && after.2 <= before.2);
                // A selection in a masked field must still consume the
                // chord without replacing the previous clipboard contents.
                ui.invoke_select_masked();
                assert!(copy_focused_selection(ui.window()));
                read(Request::Primary, move |contents| {
                    assert!(matches!(contents, Contents::Text(text) if text == "primary"));
                    verify_reads(64, None, done);
                });
            });
        });
    });
    Timer::single_shot(Duration::from_secs(10), || slint::quit_event_loop().unwrap());
    ui.run().unwrap();
    assert!(passed.get(), "the system returned the exact selection");
}

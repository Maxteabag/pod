use super::*;
use beauty_compiler::geometry::Box2;
use i_slint_core::{
    item_tree::ItemRc,
    items::{StyledTextItem, TextInput},
    window::WindowInner,
};

/// The prompt and the clock have independent columns at minimum width.
/// Both split panes contain the same message ID. Scope every measurement
/// to the small one, including the Copy target revealed on hover.
pub(super) fn compact_log(window: &crate::AppWindow, chat: Box2, one_line: bool) {
    if !window.global::<crate::Design>().get_log() {
        return;
    }
    let scale = window.window().scale_factor();
    let bounds = |item: &ItemRc| {
        let (x, y, width, height) = row_overlap_checks::rect(item);
        Box2(x, y, width, height)
    };
    let tree = ItemRc::new_root(WindowInner::from_pub(window.window()).component());
    let mut question = None;
    row_overlap_checks::visit(&tree, &mut |item| {
        if item.is_visible()
            && row_overlap_checks::id_of(item).as_deref() == Some("row:r1")
            && chat.shows(Some(bounds(item)), scale)
        {
            question = Some(item.clone());
        }
        question.is_some()
    });
    let Some(question) = question else {
        return check(false, "first prompt is visible in the narrow pane");
    };
    let row = bounds(&question);
    let find = |id: &str| {
        chrome_layout_checks::descendant(&question, id)
            .as_ref()
            .map(bounds)
    };
    let copy = find("msg-copy:r1");
    let stamp = find("status:r1");
    let mut prose = None;
    row_overlap_checks::visit(&question, &mut |item| {
        if item.is_visible()
            && (item.downcast::<TextInput>().is_some()
                || item.downcast::<StyledTextItem>().is_some())
            && bounds(item).2 > 0.
        {
            prose = Some(bounds(item));
        }
        prose.is_some()
    });
    let body = window.global::<crate::Palette>().get_body_size()
        * window.global::<crate::Look>().get_zoom();
    check(
        row.shows(prose, scale)
            && row.shows(stamp, scale)
            && row.shows(copy, scale)
            && stamp.is_some_and(|time| {
                time.fits_mono_ascii(8, body * 11. / 15.)
                    && copy.is_some_and(|button| time.separates(button, 0.))
                    && prose.is_some_and(|text| text.bottom() <= time.1 + 0.51 / scale)
            })
            && (!one_line
                || (row.3 <= 4. * body && prose.is_some_and(|text| text.fits_mono_ascii(5, body)))),
        &format!(
            "narrow log greeting and complete 12-hour clock in {row:?}: text {prose:?} clock {stamp:?} Copy {copy:?}"
        ),
    );
}

// Exercise the warning at the threshold where the gap between targets
// must shrink. Resize the window, keeping a real 15% split throughout.
pub(super) fn minimum_split(width: f32, frame: &'static str, out: String) -> Stage {
    let mut resized = None;
    (
        "fit the smallest header",
        Box::new(move |app, w, elapsed| {
            let area = |role: &str| {
                let (x, y, width, h) = rect(&element(&format!("{role}:{}", app.active_id())));
                beauty_compiler::geometry::Box2(x, y, width, h)
            };
            let chat = area("chat");
            let Some(start) = resized else {
                let current = w.window().size().to_logical(w.window().scale_factor());
                let target = current.width + (width - chat.2) / view().width;
                w.window()
                    .set_size(slint::LogicalSize::new(target.round(), current.height));
                resized = Some(elapsed);
                return false;
            };
            if elapsed - start < Duration::from_millis(350) {
                return false;
            }
            let title = area("pane-name");
            let warning = area("composer-meter");
            let library = area("pane-artifacts");
            let menu = area("chat-menu");
            check(
                (chat.2 - width).abs() <= 0.51
                    && view().meter_warn
                    && title.2 >= 10.
                    && title.right() <= warning.0
                    && warning.2 >= 10.
                    && warning.right() + 1.99 <= library.0
                    && library.2 >= 24.
                    && library.right() + 1.99 <= menu.0
                    && menu.2 >= 24.
                    && menu.right() <= chat.right(),
                &format!(
                    "{frame} {chat:?}: initial {title:?}, warning {warning:?}, library {library:?}, menu {menu:?}"
                ),
            );
            compact_log(w, chat, false);
            warning_ink(warning, w);
            gallery::edges::header(w);
            shot(&out, frame);
            true
        }),
    )
}

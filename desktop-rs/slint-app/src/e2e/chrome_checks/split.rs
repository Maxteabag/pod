use super::*;
use beauty_compiler::geometry::Box2;
use i_slint_core::{
    accessibility::AccessibleStringProperty,
    item_rendering::{PlainOrStyledText, RenderString},
    item_tree::ItemRc,
    items::{StyledTextItem, TextInput, TextWrap},
    window::WindowInner,
};

pub(super) enum Clock {
    Keyboard,
    Twelve,
    TwentyFour,
}

// A log can use a proportional reading face. Ask the renderer how much
// space the actual five letters need before wrapping.
fn greeting_width(item: &ItemRc) -> Option<f32> {
    let adapter = item.window_adapter()?;
    let measure = |label: std::pin::Pin<&dyn RenderString>| {
        let greeting = match label.text() {
            PlainOrStyledText::Plain(s) => s == "Hello",
            PlainOrStyledText::Styled(s) => i_slint_core::styled_text::get_raw_text(&s) == "Hello",
        };
        greeting.then(|| {
            adapter
                .renderer()
                .text_size(label, item, None, TextWrap::NoWrap)
                .width
        })
    };
    if let Some(input) = item.downcast::<TextInput>() {
        measure(input.as_pin_ref())
    } else {
        measure(item.downcast::<StyledTextItem>()?.as_pin_ref())
    }
}

/// The shortest split must still fit a full greeting and timestamp.
/// Both split panes contain the same message ID. Scope every measurement
/// to the small one, including the Copy target revealed on hover.
pub(super) fn compact_prompt(window: &crate::AppWindow, chat: Box2, clock: Clock) {
    let keyboard = matches!(clock, Clock::Keyboard);
    let design = window.global::<crate::Design>();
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
    let mut greeting = None;
    row_overlap_checks::visit(&question, &mut |item| {
        if item.is_visible()
            && bounds(item).2 > 0.
            && let Some(width) = greeting_width(item)
        {
            greeting = Some((bounds(item), width));
        }
        greeting.is_some()
    });
    let (prose, required) = greeting.unzip();
    let body = window.global::<crate::Palette>().get_body_size()
        * window.global::<crate::Look>().get_zoom();
    // A stock short word should not split off its final letter when an
    // oversized gutter can give way. Measure the rendered line, not its model.
    check(
        row.shows(prose, scale)
            && chat.shows(copy, scale)
            && greeting.is_some_and(|(text, width)| {
                text.3 <= body * 1.65 + 0.51 / scale
                    && copy.is_some_and(|target| text.separates(target, -0.01))
                    && width > 0.
                    && width <= text.2 + 0.51 / scale
            }),
        &format!(
            "one-line greeting in {row:?}: prose {prose:?} needs {required:?} with Copy {copy:?}"
        ),
    );
    let expected = match clock {
        Clock::TwentyFour => "10:00",
        Clock::Keyboard | Clock::Twelve => "10:00 AM",
    };
    let Some(label) = chrome_layout_checks::descendant(&question, "status:r1") else {
        return check(false, "missing timestamp below the prompt");
    };
    let time = bounds(&label);
    let value = label
        .accessible_string_property(AccessibleStringProperty::Label)
        .unwrap_or_default();
    let natural = gallery::options::text_size(&label, &value);
    // A bubble can put the time underneath the Copy slot. It still
    // belongs to this row and cannot extend into the other split.
    check(
        row.shows(Some(time), scale)
            && chat.shows(Some(time), scale)
            && label.is_visible()
            && value.replace(['\u{202f}', '\u{a0}'], " ") == expected
            && time.fits_mono_ascii(expected.len(), body * 11. / 15.)
            && natural
                .is_some_and(|(w, h)| w <= time.2 + 0.51 / scale && h <= time.3 + 0.51 / scale)
            && (!design.get_log() || row.shows(copy, scale))
            && copy.is_some_and(|button| time.separates(button, 0.))
            && prose.is_some_and(|text| text.bottom() <= time.1 + 0.51 / scale)
            && (!keyboard || !design.get_log() || row.3 <= 4. * body),
        &format!(
            "complete {value:?} clock needs {natural:?} in {time:?} below prompt {prose:?} clear of Copy {copy:?}"
        ),
    );
}

fn compact_tools(w: &crate::AppWindow) {
    use chrome_layout_checks::{descendant, placeholders::border_width};
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let id = format!("composer-surface:{}", app_now().active_id());
    let Some(surface) = descendant(&tree, &id) else {
        return check(false, "missing composer in minimum split");
    };
    let bounds = |item: &ItemRc| {
        let (x, y, width, height) = row_overlap_checks::rect(item);
        Box2(x, y, width, height)
    };
    let frame = bounds(&surface);
    let stroke = border_width(&surface);
    let find = |name| descendant(&surface, name).as_ref().map(bounds);
    let left = find("composer-attach");
    let right = find("composer-voice");
    let scale = w.window().scale_factor();
    let clear = frame.pad(-stroke - 4.);
    check(
        clear.shows(left, scale)
            && clear.shows(right, scale)
            && left.zip(right).is_some_and(|(l, r)| {
                l.2.min(l.3).min(r.2).min(r.3) >= 24.
                    && l.right() + 3.99 <= r.0
                    && ((l.1 + l.3 / 2.) - (r.1 + r.3 / 2.)).abs() * scale <= 1.
            }),
        &format!(
            "stacked actions {left:?} and {right:?} clear the inner edge {clear:?} of {frame:?}"
        ),
    );
}

// Workspace rounds the pane's share before subtracting the gap. Target the
// middle of that rounded interval so a fractional display scale can't turn
// a requested 92px pane into 91px on the second resize.
fn resize_split(w: &crate::AppWindow, current: f32, wanted: f32) {
    let size = w.window().size().to_logical(w.window().scale_factor());
    let canvas = rect(&element("workspace-canvas")).2;
    let share = view().width;
    let inset = (canvas * share).round() - current;
    let target = size.width - canvas + (wanted + inset) / share;
    w.window()
        .set_size(slint::LogicalSize::new(target.round(), size.height));
}

// The Keyboard frame takes extra space inside the pane. Resize using the
// outer composer box so a change to the transcript inset can't move the test.
pub(super) fn keyboard_split(width: f32, frame: &'static str, out: String) -> Stage {
    let mut resized = None;
    (
        "read both turns inside the Keyboard frame",
        Box::new(move |app, w, elapsed| {
            let outer = rect(&element(&format!("composer-box:{}", app.active_id())));
            let Some(start) = resized else {
                resize_split(w, outer.2, width);
                resized = Some(elapsed);
                return false;
            };
            if elapsed - start < Duration::from_millis(450) {
                return false;
            }
            let (x, y, span, height) = rect(&element(&format!("chat:{}", app.active_id())));
            let chat = Box2(x, y, span, height);
            check(
                w.global::<crate::Look>().get_keyboard_focus()
                    && (view().width - 0.15).abs() < 0.001
                    && (outer.2 - width).abs() <= 0.51,
                &format!("{frame} pane {outer:?} contains transcript {chat:?}"),
            );
            compact_prompt(w, chat, Clock::Keyboard);
            reply_clock(w, chat);
            frame_edges(w, chat, outer.0, outer.0 + outer.2);
            let title = rect(&element(&format!("pane-name:{}", app.active_id())));
            let warning = rect(&element(&format!("composer-meter:{}", app.active_id())));
            check(
                view().meter_warn
                    && title.0 >= chat.0
                    && title.2 >= 14.
                    && title.0 + title.2 + 1.99 <= warning.0,
                &format!("the agent initial {title:?} keeps a gap before the warning {warning:?}"),
            );
            shot(&out, frame);
            true
        }),
    )
}

// The inset and the surrounding split can both draw focus. Measure the
// painted edges halfway down the empty part of the two-message fixture.
fn frame_edges(w: &crate::AppWindow, chat: Box2, left: f32, right: f32) {
    let image = headless::frame_rgb();
    let scale = w.window().scale_factor();
    let px = |v: f32| (v * scale).round() as u32;
    let y = px(chat.1 + chat.3 / 2.);
    let focus = w.global::<crate::Palette>().get_focus();
    let rgb = [focus.red(), focus.green(), focus.blue()];
    let ink = |edge: f32| {
        (px(edge - 2.)..px(edge + 2.))
            .filter(|&x| {
                image.get_pixel_checked(x, y).is_some_and(|pixel| {
                    pixel
                        .0
                        .into_iter()
                        .zip(rgb)
                        .all(|(a, b)| a.abs_diff(b) <= 8)
                })
            })
            .count()
    };
    let (a, b) = (ink(left), ink(right));
    let tolerance = usize::from(scale.fract() != 0.);
    check(
        a.min(b) > 0 && a.abs_diff(b) <= tolerance,
        &format!("matching Keyboard frame edges at {left} and {right}: {a} and {b} focus pixels"),
    );
}

fn reply_clock(w: &crate::AppWindow, chat: Box2) {
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let scale = w.window().scale_factor();
    let mut measured = None;
    row_overlap_checks::visit(&tree, &mut |item| {
        if measured.is_none()
            && item.is_visible()
            && row_overlap_checks::id_of(item).as_deref() == Some("status:r2")
        {
            let (x, y, width, h) = row_overlap_checks::rect(item);
            let area = Box2(x, y, width, h);
            if chat.shows(Some(area), scale) {
                let text = item
                    .accessible_string_property(AccessibleStringProperty::Label)
                    .unwrap_or_default();
                measured = Some((area, gallery::options::text_size(item, &text), text));
            }
        }
        measured.is_some()
    });
    check(
        measured.as_ref().is_some_and(|(area, natural, text)| {
            text.replace(['\u{202f}', '\u{a0}'], " ") == "10:00 AM"
                && natural.is_some_and(|(width, height)| {
                    width <= area.2 + 0.51 / scale && height <= area.3 + 0.51 / scale
                })
        }),
        &format!("complete reply clock in the narrow pane {measured:?}"),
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
                resize_split(w, chat.2, width);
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
            compact_prompt(w, chat, Clock::Twelve);
            compact_tools(w);
            warning_ink(warning, w);
            gallery::edges::header(w);
            shot(&out, frame);
            true
        }),
    )
}

// Hover from the bubble into the transparent bridge, then actually copy
// the prompt. A box that merely fits need not be reachable under a clip.
pub(super) fn use_copy(frame: &'static str, out: String) -> Stage {
    let mut pointed = None;
    (
        "use the compact copy button",
        Box::new(move |app, w, elapsed| {
            let chat = rect(&element(&format!("chat:{}", app.active_id())));
            let copy = ElementQuery::from_root(w)
                .match_predicate(move |item| {
                    item.accessible_id().as_deref() == Some("msg-copy:r1")
                        && within(&rect(item), &chat)
                })
                .find_first();
            let Some(copy) = copy else { return false };
            let (x, y, width, height) = rect(&copy);
            let center = y + height / 2.;
            let outside = w.global::<crate::Design>().get_bubbles();
            let aim = if outside {
                x + width + 1.
            } else {
                x + width / 2.
            };
            let Some(since) = pointed else {
                headless::pointer_move(if outside { x + width + 8. } else { x - 8. }, center);
                headless::pointer_move(aim, center);
                pointed = Some(elapsed);
                return false;
            };
            if elapsed - since < Duration::from_millis(200) {
                return false;
            }
            check(
                copy.computed_opacity() > 0.,
                "hover reaches Copy without dropping the active target",
            );
            shot(&out, frame);
            crate::platform::clipboard::copy("prior").unwrap();
            headless::click(aim, center);
            check(
                crate::platform::clipboard::text().as_deref() == Some("Hello"),
                "the narrow Copy action writes the message and excludes the timestamp",
            );
            headless::pointer_exit();
            true
        }),
    )
}

// Take one snapshot before the first Keyboard clock. In particular, an
// absent theme setting must still inherit the Standard preset on return.
pub(super) fn clock_stages() -> [Stage; 4] {
    use clarp_core::{prefs, reading_theme};
    let saved = Rc::new(std::cell::OnceCell::new());
    let snapshot = saved.clone();
    let prepare: Stage = (
        "use the full AM/PM clock",
        Box::new(move |app, window, _| {
            let settings = [
                "readingtheme",
                "fontsize",
                "paragraphspacing",
                "timeformat",
                "timestamps",
                "bubblewidth",
            ]
            .map(|name| {
                let key = prefs::find(name).expect("clock preference").key;
                (key, app.engine.borrow().settings().get(key).cloned())
            });
            snapshot
                .set(settings)
                .expect("clock preferences captured once");
            let handle = app_now();
            crate::look::set_pref(&handle, window, "timestamps", "on");
            crate::look::set_pref(&handle, window, "timeformat", "12h");
            true
        }),
    );

    // Start each pair from the original settings. Borrow a known preset
    // only if the selected theme cannot demonstrate the requested layout.
    let select = |fallback: Option<&'static str>| -> Stage {
        let inputs = saved.clone();
        let name = if fallback.is_some() {
            "clock fixture"
        } else {
            "restored workspace"
        };
        (
            name,
            Box::new(move |app, _, _| {
                let settings = inputs.get().expect("clock preferences");
                let mut engine = app.engine.borrow_mut();
                for (key, value) in settings {
                    if engine.settings().get(key) != value.as_ref() {
                        match value {
                            Some(v) => engine.settings_mut().set(key, v.clone()),
                            None => engine.settings_mut().remove(key),
                        }
                    }
                }
                check(
                    settings
                        .iter()
                        .all(|(key, value)| engine.settings().get(key) == value.as_ref()),
                    "restored the clock, font, spacing, width and theme overrides",
                );
                let mut expected = engine.reading_theme();
                if let Some(theme) = fallback
                    && reading_theme::grammar(&expected).stream
                        != reading_theme::grammar(theme).stream
                {
                    engine.set_reading_theme(theme);
                    expected = theme.to_owned();
                }
                engine.reload_preferences();
                drop(engine);
                crate::pump();
                gallery::verify_theme(name, &expected);
                true
            }),
        )
    };
    [
        prepare,
        select(Some("hacker")),
        select(Some("lemon-pop")),
        select(None),
    ]
}

// At low paragraph spacing, the end of one line can be above the
// bottom of a 24px hit target. The stamp still needs its full width.
pub(super) fn tight_lines(font: u8, gap: u8, out: String) -> Stage {
    let mut changed = None;
    (
        "tight line spacing",
        Box::new(move |app, w, elapsed| {
            let Some(start) = changed else {
                let handle = app_now();
                crate::look::set_pref(&handle, w, "timestamps", "on");
                crate::look::set_pref(&handle, w, "timeformat", "12h");
                crate::look::set_pref(&handle, w, "fontsize", &font.to_string());
                crate::look::set_pref(&handle, w, "paragraphspacing", &gap.to_string());
                changed = Some(elapsed);
                return false;
            };
            if elapsed - start < Duration::from_millis(520) {
                return false;
            }
            let (x, y, width, height) = rect(&element(&format!("chat:{}", app.active_id())));
            check(
                w.global::<crate::Design>().get_log()
                    && (width - 92.).abs() <= 0.51
                    && (w.global::<crate::Palette>().get_body_size() - f32::from(font)).abs()
                        < 0.01
                    && (w.global::<crate::Look>().get_paragraph_spacing() - f32::from(gap)).abs()
                        < 0.01,
                &format!("log uses {font}px body and {gap}px spacing"),
            );
            compact_prompt(w, Box2(x, y, width, height), Clock::Twelve);
            shot(&out, &format!("compact-lines-{font}-{gap}"));
            true
        }),
    )
}

// The configured share can be smaller than one word on a split.
// Keep the preference intact while fitting a short message and its time.
pub(super) fn share(percent: u8, out: String) -> Stage {
    let mut changed = None;
    (
        "compact bubble width",
        Box::new(move |app, w, elapsed| {
            let Some(start) = changed else {
                let handle = app_now();
                crate::look::set_pref(&handle, w, "timestamps", "on");
                crate::look::set_pref(&handle, w, "timeformat", "24h");
                crate::look::set_pref(&handle, w, "bubblewidth", &percent.to_string());
                changed = Some(elapsed);
                return false;
            };
            if elapsed - start < Duration::from_millis(480) {
                return false;
            }
            let (x, y, width, height) = rect(&element(&format!("chat:{}", app.active_id())));
            let share = w.global::<crate::Look>().get_bubble_share();
            check(
                w.global::<crate::Design>().get_bubbles()
                    && (width - 92.).abs() <= 0.51
                    && (share * 100. - f32::from(percent)).abs() < 0.01,
                &format!("stored {percent}% remains active in {width}px"),
            );
            compact_prompt(w, Box2(x, y, width, height), Clock::TwentyFour);
            shot(&out, &format!("compact-clock-{percent}"));
            true
        }),
    )
}

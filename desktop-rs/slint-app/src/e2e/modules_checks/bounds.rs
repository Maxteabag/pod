//! Probe the visible module cards, including their overlaid scroll thumb.
use crate::AppWindow;
use crate::e2e::{
    check,
    chrome_layout_checks::{ancestors, descendant},
    gallery::{
        edges,
        errorbar::{label_bounds, label_item},
        options::text_size,
    },
    row_overlap_checks::{rect, visit},
};
use beauty_compiler::geometry::Box2;
use i_slint_core::{
    item_tree::ItemRc,
    items::{BasicBorderRectangle, BorderRectangle, Flickable},
    window::WindowInner,
};
use slint::{ComponentHandle, Model};

fn find(window: &AppWindow, id: &str) -> Option<ItemRc> {
    let tree = ItemRc::new_root(WindowInner::from_pub(window.window()).component());
    descendant(&tree, id)
}

// The accessibility query may omit a fully clipped item. Locate it in
// the layout, then use a real wheel before trying its visible center.
pub(super) fn reveal(window: &AppWindow, id: &str) -> bool {
    let Some(item) = find(window, id) else {
        return false;
    };
    let Some(view) = ancestors(item.clone()).find(|a| a.downcast::<Flickable>().is_some()) else {
        return true;
    };
    let (_, y, _, height) = rect(&item);
    let (x, top, width, span) = rect(&view);
    if y >= top - 0.5 && y + height <= top + span + 0.5 {
        return true;
    }
    let distance = if y < top {
        top - y + 8.
    } else {
        top + span - y - height - 8.
    };
    crate::headless::wheel(x + width - 4., top + span / 2., distance);
    false
}

fn radius(item: &ItemRc) -> Option<f32> {
    item.downcast::<BasicBorderRectangle>()
        .map(|r| r.as_pin_ref().border_radius())
        .or_else(|| {
            item.downcast::<BorderRectangle>()
                .map(|r| r.as_pin_ref().border_radius())
        })
        .map(|r| r.get())
}

// The policy and cost badges can both fit while reducing a title to
// a few pixels or zero. Inspect the visible text separately for all
// four roles, including rows below the initial fold.
pub(super) fn summary(window: &AppWindow, id: &str) {
    let Some(row) = find(window, &format!("module:{id}")) else {
        return check(false, "module summary is drawn");
    };
    let catalog = window.global::<crate::ModulesBridge>().get_catalogue();
    let data = catalog
        .iter()
        .find(|entry| entry.id.as_str() == id)
        .expect("fixture module");
    let (x, y, w, h) = rect(&row);
    let outer = Box2(x, y, w, h);
    let mut prior = Vec::new();
    edges::gutter(&row);
    let mut sizes = [0_f32; 4];
    for (size, label) in sizes
        .iter_mut()
        .zip([&data.title, &data.status, &data.policy, &data.cost])
    {
        if label.is_empty() {
            check(false, &format!("missing fixture label on {id}"));
            continue;
        }
        let full = text_size(&row, label);
        *size = full.map_or(0., |(width, _)| width.ceil());
        let shown = label_bounds(&row, label).map(|(x, y, w, h)| Box2(x, y, w, h));
        check(
            outer.pad(-5.).shows(shown, window.window().scale_factor())
                && shown.zip(full).is_some_and(|(box_, (natural, line))| {
                    // The fixture labels should stay whole when the
                    // card is wide enough for them, even in a split.
                    (natural > w - 24. || (box_.2 + 1. >= natural && box_.3 <= line + 2.))
                        && prior.iter().all(|&other| box_.separates(other, 1.))
                }),
            &format!("module {id} {label:?} needs {full:?}, visible {shown:?} in {outer:?}"),
        );
        if let Some(shown) = shown {
            prior.push(shown);
        }
    }
    let [title, status, policy, cost] = sizes;
    // Two card insets, a gap before each tag and two insets per tag.
    let inline = 2. * 12. + title.max(status) + policy + cost + 6. * 8.;
    placement(&row, &prior, inline);
}

pub(super) fn required_visible(window: &AppWindow) -> bool {
    let Some(row) = find(window, "module:goals") else {
        return false;
    };
    if let Some(view) = ancestors(row.clone()).find(|a| a.downcast::<Flickable>().is_some())
        && rect(&row).3 > rect(&view).3
    {
        check(
            false,
            &format!(
                "module:goals is taller than the whole viewport {:?} vs {:?}",
                rect(&row),
                rect(&view)
            ),
        );
        return true;
    }
    reveal(window, "module:goals")
}

fn placement(row: &ItemRc, lines: &[Box2], inline: f32) {
    let (left, top, width, height) = rect(row);
    let mut last = None;
    visit(row, &mut |it| {
        if let Some(r) = radius(it) {
            let (x, y, w, h) = rect(it);
            if x > left && w > 0. && h > 0. && last.is_none_or(|(end, _, _, _)| x + w > end) {
                last = Some((x + w, y + h / 2., r.min(h / 2.), h));
            }
        }
        false
    });
    // Compact rows deliberately show two full-width lines in place of
    // badges. Require them both below the name and status. A wide row
    // must still pass the original badge corner and centering checks.
    if last.is_none() {
        check(
            inline > width - 0.51
                && lines.len() == 4
                && lines.windows(2).all(|pair| {
                    pair[0].bottom() <= pair[1].1 && (pair[0].0 - pair[1].0).abs() < 1.
                }),
            &format!("all four labels stack when {inline}px cannot fit in {width}px: {lines:?}"),
        );
        return;
    }
    let outer = radius(row);
    check(
        last.zip(outer)
            .is_some_and(|((end, center, r, h), outside)| {
                let inset = left + width - end;
                inset >= 8.
                    && (center - top - height / 2.).abs() <= 1.
                    && (r - (outside.min(height / 2.) - inset).max(0.).min(h / 2.)).abs() <= 0.51
            }),
        &format!(
            "trailing cost badge shares module corners, radius {outer:?}, right edge {}, badge {last:?}",
            left + width
        ),
    );
}

pub(super) fn card(window: &AppWindow) {
    let Some(card) = find(window, "module-edit:capture")
        .and_then(|button| ancestors(button).find(|p| radius(p).is_some() && rect(p).3 > 64.))
    else {
        return check(false, "the editor has a containing card");
    };
    edges::gutter(&card);
    detail_metrics(window, &card);
}

// Shape just the final count, unit and period in the label's actual font.
// A row ending with "in 24 h" can be several characters wide and still
// have stranded the count on the previous line.
fn group_width(item: &ItemRc, words: &str) -> Option<f32> {
    use i_slint_core::{
        graphics::FontRequest,
        item_rendering::{HasFont, PlainOrStyledText, RenderString},
        items::{ComplexText, SimpleText, TextWrap},
    };
    use std::pin::Pin;

    struct Group(FontRequest, slint::SharedString);
    impl HasFont for Group {
        fn font_request(self: Pin<&Self>, _: &ItemRc) -> FontRequest {
            self.0.clone()
        }
    }
    impl RenderString for Group {
        fn text(self: Pin<&Self>) -> PlainOrStyledText {
            PlainOrStyledText::Plain(self.1.clone())
        }
    }

    let font = if let Some(t) = item.downcast::<SimpleText>() {
        t.as_pin_ref().font_request(item)
    } else {
        item.downcast::<ComplexText>()?
            .as_pin_ref()
            .font_request(item)
    };
    let group = Group(font, words.into());
    let pinned = Pin::new(&group);
    Some(
        item.window_adapter()?
            .renderer()
            .text_size(pinned, item, None, TextWrap::NoWrap)
            .width,
    )
}

fn detail_metrics(window: &AppWindow, card: &ItemRc) {
    let data = window
        .global::<crate::ModulesBridge>()
        .get_detail()
        .janitors
        .row_data(0)
        .unwrap();
    let frame = crate::headless::frame_rgb();
    let colors = window.global::<crate::Palette>();
    let rgb = |c: slint::Color| [c.red(), c.green(), c.blue()];
    let paper = rgb(colors.get_control());
    let scale = window.window().scale_factor();
    let px = |v: f32| (v * scale).round() as u32;
    let hook: slint::SharedString = format!("Hook · {}", data.hook).into();
    for (kind, text, tone) in [
        ("hook timing", &hook, colors.get_muted()),
        ("estimated cost", &data.estimate, colors.get_chrome_text()),
        ("observed cost", &data.observed, colors.get_muted()),
    ] {
        let ink = rgb(tone);
        let Some((_, line)) = text_size(card, text) else {
            check(false, &format!("missing {kind} text"));
            continue;
        };
        let Some(label) = label_item(card, text) else {
            check(false, &format!("the {kind} fits the module card"));
            continue;
        };
        let (x, y, w, h) = rect(&label);
        let Some(group) = text
            .rsplit_once('·')
            .and_then(|(_, tail)| group_width(&label, tail.trim()))
        else {
            check(false, &format!("missing final {kind} group"));
            continue;
        };
        let start = px(x);
        let last = (start..px(x + w)).rev().find(|column| {
            (px(y + h - line)..px(y + h)).any(|row| {
                frame
                    .get_pixel_checked(*column, row)
                    .is_some_and(|p| beauty_compiler::geometry::status_ink(p.0, paper, ink))
            })
        });
        // Allow the last glyph's side bearing and device-pixel rounding.
        let span = last.map_or(0., |pos| (pos + 1 - start) as f32 / scale);
        check(
            group > 0. && span >= 2. * line && span + 2. >= group,
            &format!(
                "{kind} ends in a complete group, last-line ink reaches {span}px for a {group}px group"
            ),
        );
    }
}

pub(super) fn form(window: &AppWindow) {
    let Some(hook) = find(window, "module-editor-hook") else {
        return check(false, "the editor has a Hook selector");
    };
    edges::gutter(&hook);
    let frame = find(window, "module-editor-model")
        .and_then(|input| ancestors(input).find(|it| radius(it).is_some()));
    let tree = ItemRc::new_root(WindowInner::from_pub(window.window()).component());
    let label = label_bounds(&tree, "Model override · locked by policy");
    check(
        label
            .zip(frame.as_ref().map(rect))
            .is_some_and(|(caption, field)| field.1 - caption.1 - caption.3 >= 3.9),
        &format!(
            "model caption {label:?} clears the field {:?}",
            frame.as_ref().map(rect)
        ),
    );
}

// Resize the real settings page without changing the saved explorer state.
// A clipped Install action can remain in the accessibility tree while a
// long title wraps one letter at a time beside Edit and Reset.
pub(super) fn compact(out: String) -> super::Stage {
    use std::time::Duration;
    let mut original: Option<(slint::PhysicalSize, bool, Option<f32>)> = None;
    let mut next = [580., 520.].into_iter();
    let mut width: Option<f32> = None;
    let mut changed = Duration::ZERO;
    (
        "keep module actions and names readable with a narrow window",
        Box::new(move |_, w, elapsed| {
            let window = w.window();
            let sidebar = || {
                find(w, "sidebar-row:rachel")
                    .filter(ItemRc::is_visible)
                    .map(|item| rect(&item).2)
            };
            let state = || (window.size(), w.get_sidebar_visible(), sidebar());
            if let Some(saved) = original {
                if elapsed - changed < Duration::from_millis(380) {
                    return false;
                }
                let Some(target) = width else {
                    check(
                        saved == state(),
                        "returning to the wider settings page restores the sidebar and window size",
                    );
                    return true;
                };
                compact_controls(w, target, saved.1);
                crate::e2e::shot(&out, &format!("modules-compact-{target}"));
            } else {
                original = Some(state());
            }
            changed = elapsed;
            width = next.next();
            if let Some(target) = width {
                window.set_size(slint::LogicalSize::new(target, 940.));
            } else if let Some((size, _, _)) = original {
                window.set_size(size);
            }
            false
        }),
    )
}

fn compact_controls(w: &AppWindow, target: f32, sidebar: bool) {
    card(w);
    let scale = w.window().scale_factor();
    let size = w.window().size().to_logical(scale);
    let frame = Box2(0., 0., size.width, size.height);
    check(
        (size.width - target).abs() <= 0.51 && w.get_sidebar_visible() == sidebar,
        &format!("settings use {target}px without changing the sidebar preference"),
    );
    for id in [
        "settings-connected-host",
        "modules-refresh",
        "module-installation",
    ] {
        let area = find(w, id).filter(ItemRc::is_visible).map(|item| {
            let (x, y, w, h) = rect(&item);
            Box2(x, y, w, h)
        });
        check(
            frame.pad(-3.).shows(area, scale),
            &format!("{id} inside the {target}px window at {area:?}"),
        );
    }
    for (id, title) in [
        ("capture", "Intention capture"),
        ("idle", "Idle intention check"),
    ] {
        let heading = find(w, &format!("module-edit:{id}")).and_then(|button| {
            let card =
                ancestors(button.clone()).find(|p| radius(p).is_some() && rect(p).3 > 64.)?;
            let (x, y, width, height) = label_bounds(&card, title)?;
            let (_, line) = text_size(&card, title)?;
            Some((Box2(x, y, width, height), line, rect(&button).0))
        });
        check(
            heading.is_some_and(|(b, line, button)| {
                frame.shows(Some(b), scale) && b.3 <= 2. * line + 2. && b.0 + b.2 + 4. <= button
            }),
            &format!("{title} stays within two lines and clears Edit at {target}px: {heading:?}"),
        );
    }
}

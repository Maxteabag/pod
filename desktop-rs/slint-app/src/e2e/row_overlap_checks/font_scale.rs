use i_slint_core::items::TextInput;

use super::*;

/// The texts drawn at one reading size: in the chat's rows by row, and in
/// the chrome around it, each with its font size.
#[derive(Default, Clone)]
pub(super) struct Survey {
    pub(super) body: f32,
    /// (row, kind of text, its words, which of those words in the row) → size.
    chat: std::collections::HashMap<(String, String, String, usize), f32>,
    /// A row's drawn height.
    heights: std::collections::HashMap<String, f32>,
    /// (its words, which of them) → size, outside the chat.
    pub(super) chrome: std::collections::HashMap<(String, usize), f32>,
}

/// What a chat row is, as the font-size survey names it.
fn kind_of(row: &crate::MessageRow) -> String {
    if !row.receipt.key.is_empty() {
        "receipt".into()
    } else if !row.prompt.key.is_empty() {
        "prompt".into()
    } else if row.author == "live" {
        format!("live {}", row.live.kind)
    } else {
        row.author.to_string()
    }
}

/// A text's words and font size.
fn sized(item: &ItemRc) -> Option<(String, f32)> {
    let (what, size) = if let Some(text) = item.downcast::<StyledTextItem>() {
        let text = text.as_pin_ref();
        (styled_words(&format!("{:?}", text.text())), text.default_font_size().get())
    } else if let Some(text) = item.downcast::<SimpleText>() {
        let text = text.as_pin_ref();
        (words(&text.text()), text.font_size().get())
    } else if let Some(text) = item.downcast::<ComplexText>() {
        let text = text.as_pin_ref();
        (words(&text.text()), text.font_size().get())
    } else {
        let text = item.downcast::<TextInput>()?;
        let text = text.as_pin_ref();
        (words(&text.text()), text.font_size().get())
    };
    (!what.is_empty()).then_some((what, size))
}

/// Adds what is drawn now to `survey`: the active chat's rows (with their
/// heights) and the surrounding chrome. The composer uses the reading
/// size and is checked separately, including its empty draft hint.
fn survey_now(survey: &mut Survey) {
    let app = app_now();
    let Some(window) = crate::window() else { return };
    let models = crate::e2e::rows(&window);
    let inner = WindowInner::from_pub(window.window());
    let root = ItemRc::new_root(inner.component());
    let wanted = format!("chat:{}", app.active_id());
    let mut chrome_seen = std::collections::HashMap::<String, usize>::new();
    visit(&root, &mut |item| {
        if !item.is_visible() {
            return true;
        }
        let item_id = id_of(item);
        if item_id.as_deref() == Some("composer-editor") {
            return true;
        }
        if item_id.as_deref() == Some(wanted.as_str()) {
            let (_, top, _, height) = rect(item);
            let bottom = top + height;
            visit(item, &mut |inside| {
                let Some(id) = id_of(inside).and_then(|id| id.strip_prefix("row:").map(str::to_owned)) else { return !inside.is_visible() };
                let (_, row_top, _, row_height) = rect(inside);
                if row_height <= 0.0 || row_top + row_height <= top || row_top >= bottom {
                    return true;
                }
                let Some(model) = models.iter().find(|m| m.id.as_str() == id) else { return true };
                let kind = kind_of(model);
                let stamp = words(&model.stamp);
                let meta = words(&model.live.meta);
                let secondary = words(&model.live.secondary);
                survey.heights.insert(id.clone(), row_height);
                let mut seen = std::collections::HashMap::<String, usize>::new();
                visit(inside, &mut |text| {
                    if !text.is_visible() {
                        return true;
                    }
                    if let Some((what, size)) = sized(text) {
                        let part = if !stamp.is_empty() && what == stamp {
                            "stamp".to_owned()
                        } else if !meta.is_empty() && what == meta {
                            format!("{kind} meta")
                        } else if !secondary.is_empty() && what == secondary {
                            format!("{kind} explanation")
                        } else {
                            kind.clone()
                        };
                        let n = seen.entry(what.clone()).or_default();
                        survey.chat.insert((id.clone(), part, what, *n), size);
                        *n += 1;
                    }
                    false
                });
                true
            });
            return true;
        }
        if let Some((what, size)) = sized(item) {
            let n = chrome_seen.entry(what.clone()).or_default();
            survey.chrome.insert((what, *n), size);
            *n += 1;
        }
        false
    });
}

/// A stage that surveys the chat's last pages at the reading size it is
/// at: the end, then up a page at a time until the agent's prompt (above
/// the settled turn, its tools, the live turn's thinking and plan) has been
/// drawn, asserting the rows tile on every page. Ends back at the end.
pub(super) fn survey_stage(label: &'static str, into: std::rc::Rc<std::cell::RefCell<Survey>>) -> crate::e2e::Stage {
    use slint::platform::Key;
    let step = std::cell::Cell::new(0usize);
    let since = std::cell::Cell::new(std::time::Instant::now());
    (label, Box::new(move |_, window, _| {
        let n = step.get();
        if n == 0 {
            *into.borrow_mut() = Survey {
                body: window.global::<crate::Palette>().get_body_size() * window.global::<crate::Look>().get_zoom(),
                ..Survey::default()
            };
            app_now().focus_transcript();
        } else if n == 1 {
            if !crate::e2e::report().transcript_focused {
                return false;
            }
            crate::headless::press(Key::End);
        } else if since.get().elapsed() < std::time::Duration::from_millis(450) {
            return false;
        } else {
            assert_tiled(&format!("{label}, page {}", n - 1));
            survey_now(&mut into.borrow_mut());
            let top = rows_from_top().first().is_some_and(|(id, _)| id == "early-u0");
            if into.borrow().heights.contains_key("b-prompt") || top || n > 12 {
                crate::headless::press(Key::End);
                step.set(0);
                return true;
            }
            crate::headless::press(Key::PageUp);
        }
        step.set(n + 1);
        since.set(std::time::Instant::now());
        false
    }))
}

/// Every chat text drawn at both sizes is `ratio` times its size at the
/// first (within rounding), and the kinds of row `wanted` were among them.
pub(super) fn scaled_by(small: &Survey, large: &Survey, ratio: f32, wanted: &[&str], when: &str) {
    let mut faults = Vec::new();
    let mut kinds = std::collections::BTreeMap::<String, usize>::new();
    for (key, before) in &small.chat {
        let Some(after) = large.chat.get(key) else { continue };
        *kinds.entry(key.1.clone()).or_default() += 1;
        if (after - before * ratio).abs() > 0.05 + before * ratio * 0.01 {
            faults.push(format!("{} {} \"{}\": {before:.2}px → {after:.2}px, want {:.2}px", key.0, key.1, key.2, before * ratio));
        }
    }
    check(faults.is_empty(), &format!("{when}: every chat text drawn at both sizes is {ratio:.3}× ({} texts; {kinds:?}){}", kinds.values().sum::<usize>(), if faults.is_empty() { String::new() } else { format!(": {}", faults.join("; ")) }));
    for want in wanted {
        let found = want.split('|').any(|w| kinds.keys().any(|k| k == w));
        check(found, &format!("{when}: {want} rows were compared"));
    }
}

/// The rows drawn at both sizes: a one-line live row (a tool, the fold,
/// folded thinking) and a folded prompt are as tall as their line, so they
/// grow by `ratio` too; every other row grows.
pub(super) fn heights_scaled(small: &Survey, large: &Survey, ratio: f32, when: &str) {
    use slint::Model;
    let mut faults = Vec::new();
    let (mut lines, mut others) = (0, 0);
    for (id, before) in &small.heights {
        let (Some(after), Some(model)) = (large.heights.get(id), row(id)) else { continue };
        let one_line = (model.author == "live" && model.live.lines.row_count() == 0 && model.live.more.is_empty())
            || (!model.prompt.key.is_empty() && !model.prompt.expanded);
        if one_line {
            lines += 1;
            if (after - before * ratio).abs() > 1.5 + before * ratio * 0.02 {
                faults.push(format!("{} ({}) {before:.1}px → {after:.1}px, want {:.1}px", id, kind_of(&model), before * ratio));
            }
        } else {
            others += 1;
            if *after <= *before {
                faults.push(format!("{} ({}) {before:.1}px → {after:.1}px, want taller", id, kind_of(&model)));
            }
        }
    }
    check(faults.is_empty() && lines > 0, &format!("{when}: {lines} one-line rows grow {ratio:.3}× and {others} others grow{}", if faults.is_empty() { String::new() } else { format!(": {}", faults.join("; ")) }));
}

/// The chrome's texts drawn in both surveys are `ratio` times their size in
/// the first, and texts with each of `named`'s words were among them.
pub(super) fn chrome_scaled(a: &Survey, b: &Survey, ratio: f32, named: &[&str], when: &str) {
    texts_scaled(&a.chrome, &b.chrome, ratio, named, when);
}

/// Every text in both `a` and `b` (by its words) is `ratio` times its size
/// in `a`; texts holding each of `named`'s words were compared.
fn texts_scaled(a: &Texts, b: &Texts, ratio: f32, named: &[&str], when: &str) {
    let mut faults = Vec::new();
    let mut compared = 0;
    let mut missing: Vec<&str> = named.to_vec();
    for (key, before) in a {
        let Some(after) = b.get(key) else { continue };
        compared += 1;
        missing.retain(|name| !key.0.contains(name));
        if (after - before * ratio).abs() > 0.05 + before * ratio * 0.01 {
            faults.push(format!("\"{}\": {before:.2}px → {after:.2}px, want {:.2}px", key.0, before * ratio));
        }
    }
    check(
        faults.is_empty() && compared >= 5 && missing.is_empty(),
        &format!(
            "{when}: {compared} chrome texts are {ratio:.3}× their size{}{}",
            if missing.is_empty() { String::new() } else { format!(", but none reads {missing:?}") },
            if faults.is_empty() { String::new() } else { format!(": {}", faults.join("; ")) }
        ),
    );
}

/// The chrome's texts drawn now, outside the chat: (its words, which of
/// them) → size.
type Texts = std::collections::HashMap<(String, usize), f32>;

fn chrome_now() -> Texts {
    let mut survey = Survey::default();
    survey_now(&mut survey);
    survey.chrome
}

#[derive(Debug, Default)]
struct Composer {
    frame: crate::e2e::Rect,
    editor: crate::e2e::Rect,
    input_font: f32,
    hint_font: f32,
}

// Padding and the adjacent controls set a minimum editor height. Measure
// both fonts directly, independently of how tall the controls need to be.
fn composer_now() -> Option<Composer> {
    use crate::e2e::chrome_layout_checks::descendant;

    let window = crate::window()?;
    let inner = WindowInner::from_pub(window.window());
    let root = ItemRc::new_root(inner.component());
    let pane = descendant(&root, &format!("composer-box:{}", app_now().active_id()))?;
    let editor = descendant(&pane, "composer-editor")?;
    let mut result = Composer {
        frame: rect(&pane),
        editor: rect(&editor),
        ..Composer::default()
    };
    visit(&editor, &mut |item| {
        if !item.is_visible() {
            return true;
        }
        let (_, _, width, height) = rect(item);
        if width <= 0. || height <= 0. {
            return false;
        }
        if let Some(input) = item.downcast::<TextInput>() {
            result.input_font = input.as_pin_ref().font_size().get();
        } else if let Some((words, size)) = sized(item)
            && words == "Message Overlap…"
            && crate::e2e::within(&rect(item), &result.editor)
        {
            result.hint_font = size;
        }
        false
    });
    Some(result)
}

#[derive(Default)]
pub(super) struct Views {
    size: f32,
    reading: Composer,
    typing: Composer,
    switcher: Texts,
    settings: Texts,
}

/// Stages that focus the composer and open Ctrl+K and Settings at the Font size the
/// window is at and keep what they draw in `into`; the keyboard ends back
/// in the chat.
pub(super) fn view_stages(size: &'static str, into: std::rc::Rc<std::cell::RefCell<Views>>, shot: impl Fn() + 'static) -> Vec<crate::e2e::Stage> {
    use std::time::Duration;
    let (a, b, c, d) = (into.clone(), into.clone(), into.clone(), into);
    vec![
        (size, Box::new(move |app, _, _| {
            if !crate::e2e::report().transcript_focused {
                return false;
            }
            let Some(reading) = composer_now() else { return false };
            let mut views = a.borrow_mut();
            views.size = body_size();
            views.reading = reading;
            app.focus_composer();
            true
        })),
        ("the composer has the keyboard", Box::new(move |app, window, elapsed| {
            if !crate::e2e::report().composer_focused || elapsed < Duration::from_millis(600) {
                return false;
            }
            let Some(composer) = composer_now() else { return false };
            b.borrow_mut().typing = composer;
            shot();
            let _ = app;
            check(crate::commands::run(&app_now(), window, "switcher"), "Ctrl+K opens");
            true
        })),
        ("Ctrl+K is open", Box::new(move |app, window, elapsed| {
            if !window.get_switcher_open() || elapsed < Duration::from_millis(500) {
                return false;
            }
            c.borrow_mut().switcher = chrome_now();
            crate::commands::close_switcher(app, window, Some(false));
            crate::settings_view::open(app, window);
            true
        })),
        ("Settings are open", Box::new(move |app, window, elapsed| {
            if window.get_switcher_open() || window.get_surface() != "settings" || elapsed < Duration::from_millis(600) {
                return false;
            }
            d.borrow_mut().settings = chrome_now();
            window.set_surface("chats".into());
            app.focus_transcript();
            true
        })),
        ("back in the chat", Box::new(|_, window, elapsed| {
            window.get_surface() == "chats" && crate::e2e::report().transcript_focused && elapsed >= Duration::from_millis(500)
        })),
    ]
}

/// Moving focus between the transcript and the editor keeps the same
/// reading size and space for one line. Chrome stays at interface size.
pub(super) fn views_compared(small: &Views, large: &Views) {
    use crate::e2e::within;
    let stable = |a: &crate::e2e::Rect, b: &crate::e2e::Rect| within(a, b) && within(b, a);
    for views in [small, large] {
        let size = views.size;
        let (reading, typing) = (&views.reading, &views.typing);
        check(
            stable(&reading.frame, &typing.frame) && stable(&reading.editor, &typing.editor),
            &format!("at {size}px focus keeps composer geometry: {reading:?} → {typing:?}"),
        );
        for (focus, layout) in [("transcript", reading), ("composer", typing)] {
            check(
                (layout.input_font - size).abs() < 0.05
                    && (layout.hint_font - size).abs() < 0.05
                    && layout.editor.3 >= size * 1.2
                    && within(&layout.editor, &layout.frame),
                &format!("at {size}px with {focus} focused the input and hint fit at reading size: {layout:?}"),
            );
        }
    }
    let when = format!("Font size {}px to {}px", small.size, large.size);
    texts_scaled(
        &small.switcher,
        &large.switcher,
        1.0,
        &["Search commands, settings and computers"],
        &format!("{when} leaves Ctrl+K"),
    );
    texts_scaled(
        &small.settings,
        &large.settings,
        1.0,
        &["Settings", "Search settings"],
        &format!("{when} leaves Settings"),
    );
}

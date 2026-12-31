//! `--check themes --out DIR`: every reading theme (or those named in
//! `CLARP_CHECK_THEMES`, comma-separated) over a long reply with prose, lists,
//! code, a table, a quote and tool calls, with the explorer and an error
//! banner showing, shot as `DIR/theme-ID-end.png` and, scrolled up,
//! `-top.png`, to read by eye. Needs the fake Host.
//!
//! The first theme is applied before the sample loads. For a fresh process
//! per theme use `tools/theme-shots.sh`. Wrapped quotes and tables also
//! have their own geometry pass in `row-overlap`.

use clarp_core::chat_key::Session;
use std::time::Duration;

use serde_json::json;
use slint::{ComponentHandle, Model};

use super::{Stage, check, control, run_stages, shot};
use crate::headless;

const REPLY: &str = "## What the reader needs\n\n\
Long replies are read for hours, so the body text gets the most contrast and the calmest colours. \
Secondary text, like **quotes** and tool summaries, steps down one level; timestamps step down again. \
The [APCA guide](https://example.com/apca) asks for Lc 75 at least for body text, and `cargo test -p clarp-core` \
fails when a theme drops below that.\n\n\
Line length matters as much as colour: about sixty to eighty characters per line keeps the eye on the right line \
when it sweeps back, and wide screens tempt us into much longer lines than that.\n\n\
- Body text: Lc 75 and 7:1 on every surface it sits on.\n\
- Muted text: Lc 60 and 4.5:1, including the keyboard cursor.\n\
- Status colours stay apart for protan, deutan and tritan eyes.\n\n\
1. Run the audit.\n2. Read the failures.\n3. Fix the palette, not the rule.\n\n\
```rust\nfn contrast(text: &str, background: &str) -> f64 {\n    let (a, b) = (luminance(text), luminance(background));\n    (a.max(b) + 0.05) / (a.min(b) + 0.05) // WCAG 2\n}\n```\n\n\
| role | needs | state |\n|---|---|---|\n| body | Lc 75 | passes |\n| muted | Lc 60 | passes |\n| faint | Lc 45 | check |\n\n\
> Fix the palette, not the rule.\n\n\
Il1 O0 rn m — the letters that a hyperlegible face keeps apart.";

pub fn themes_check(out: String) {
    let ids: Vec<String> = match std::env::var("CLARP_CHECK_THEMES") {
        Ok(list) if !list.is_empty() => list.split(',').map(str::to_owned).collect(),
        _ => clarp_core::reading_theme::themes().iter().filter_map(|t| t["id"].as_str().map(str::to_owned)).collect(),
    };
    let turns = json!({"session": "rachel", "turns": [
        {"id": "q1", "role": "user", "text": "Which colours keep the transcript readable all day?"},
        {"id": "a1", "role": "assistant", "text": REPLY},
        {"id": "a2", "role": "assistant", "text": "Ran the checks.",
         "tools": [
            {"name": "Bash", "command": "cargo test -p clarp-core", "status": "completed", "result": "test result: ok"},
            {"name": "Bash", "command": "tools/theme-audit.sh paper", "status": "error", "result": "17 failures"},
            {"name": "Read", "file_path": "core/src/reading_themes.json", "status": "running", "result": ""}]},
        {"id": "q2", "role": "user", "text": "Good. Ship the sepia one first."},
        {"id": "a3", "role": "assistant", "text": "Done."},
    ]});
    let first = ids.first().cloned();
    let mut stages: Vec<Stage> = vec![
        ("live", Box::new(move |app, _, _| {
            // Wait for the seeded turns. Otherwise they can arrive after
            // the sample and shift the visible rows during the capture.
            let seeded = app.engine.borrow().conversation("rachel")
                .is_some_and(|c| !c.loading() && !c.rows().is_empty());
            if !seeded || app.engine.borrow().connection_state() != "live" {
                return false;
            }
            // The first theme is applied before the sample loads, so its
            // rows are laid out in its own font (see below).
            if let Some(first) = first.as_deref() {
                app.engine.borrow_mut().set_reading_theme(first);
            }
            check(control("/__control/turns", &turns).is_ok(), "the Host takes the reading sample");
            app.engine.borrow_mut().select(&Session::new("rachel"));
            crate::pump();
            true
        })),
        ("loaded", Box::new(|app, _, _| {
            app.engine.borrow().conversation("rachel").is_some_and(|c| !c.loading() && c.rows().last().is_some_and(|r| r.id.as_str() == "a3"))
        })),
        // The tool calls open, so their status colours show.
        ("tools open", Box::new(|app, window, _| {
            let Some(messages) = app.active_messages() else { return false };
            let Some(row) = messages.iter().find(|r| r.id == "a2") else { return false };
            window.invoke_toggle_activity(app.active_id(), row.id, row.group_id);
            true
        })),
    ];
    // Both shots share the stage's 15 s deadline. check.sh budgets one
    // such stage per selected theme, including both bundled catalogs.
    for id in ids {
        let out = out.clone();
        let mut applied = None;
        let notice = format!("Lost the Host at 10:42 — retrying ({id})");
        let mut scrolls = 0;
        let mut frame = 0;
        stages.push(("theme", Box::new(move |app, window, elapsed| {
            let Some(since) = applied else {
                app.engine.borrow_mut().set_reading_theme(&id);
                crate::pump();
                check(app.engine.borrow().reading_theme() == id, &format!("selected theme {id}"));
                let theme = clarp_core::reading_theme::effective(&id);
                let light = theme["light"].as_bool().expect("verified theme polarity");
                let scheme = if light { slint::language::ColorScheme::Light } else { slint::language::ColorScheme::Dark };
                let palette = window.global::<crate::Palette>();
                check(
                    palette.get_light() == light
                        && window.global::<crate::WidgetPalette>().get_color_scheme() == scheme
                        && Some(palette.get_window()) == theme["window"].as_str().and_then(crate::view::color)
                        && Some(palette.get_accent()) == theme["accent"].as_str().and_then(crate::view::color),
                    &format!("applied {id} colors and widget scheme"),
                );
                app.to_latest();
                window.set_error(notice.as_str().into());
                applied = Some(elapsed);
                frame = headless::frames_drawn();
                return false;
            };
            // Allow the asynchronous font lookup once per theme. Each
            // capture also needs fresh frames and a settled transcript.
            if elapsed - since < Duration::from_millis(1200)
                || headless::frames_drawn() < frame + 2
                || window.global::<crate::Motion>().get_held()
            {
                return false;
            }
            // A live status refresh can clear the synthetic error while
            // this theme settles. Give the fixture a fresh paint before
            // measuring its edge. Real error delivery is tested in banner.
            if window.get_error().is_empty() {
                window.set_error(notice.as_str().into());
                frame = headless::frames_drawn();
                headless::full_frame();
                return false;
            }
            check(window.get_error() == notice.as_str(), &format!("{id} displays the requested notice"));
            let chat = app.active_report();
            if scrolls > 0 {
                if chat.offset.abs() > 1.0 || chat.top != 0 {
                    // A changing row estimate can shorten a single wheel
                    // jump. Recheck the actual endpoint after each gesture.
                    if scrolls < 3 {
                        headless::wheel(300.0, 400.0, 20000.0);
                        scrolls += 1;
                        frame = headless::frames_drawn();
                    }
                    return false;
                }
                shot(&out, &format!("theme-{id}-top"));
                return true;
            }
            if !chat.at_end {
                return false;
            }
            // The transient notice floats over the header. It must hide the
            // full portrait without covering even the first line of chat.
            let label = clarp_core::i18n::translate("", "Error banner", "", None, &[]);
            let banner = super::labelled(&label);
            let chat = super::native_ui_checks::element(&format!("chat:{}", app.active_id()))
                .map(|e| super::rect(&e));
            check(
                banner.zip(chat).is_some_and(|((_, y, _, h), (_, top, _, _))|
                    (y + h - top).abs() <= 0.5 && (h - window.global::<crate::Look>().get_header_height()).abs() <= 0.5),
                &format!("{id} notice covers one header, banner {banner:?}, chat {chat:?}"),
            );
            shot(&out, &format!("theme-{id}-end"));
            frame = headless::frames_drawn();
            headless::wheel(300.0, 400.0, 20000.0);
            scrolls = 1;
            false
        })));
    }
    run_stages(stages);
}

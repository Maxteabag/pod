//! A real catalog and keyboard path through the last wrapped effort row.
use super::*;
use crate::{AppWindow, MentionBridge};
use beauty_compiler::geometry::Box2;
use chrome_layout_checks::{ancestors, descendant};
use i_slint_core::{
    item_tree::ItemRc,
    items::{ComplexText, Flickable, SimpleText, TextWrap},
    window::{PopupWindowLocation, WindowInner},
};
use serde_json::json;
use slint::platform::Key;

const LEVELS: [&str; 7] = [
    "low",
    "medium",
    "high",
    "xhigh",
    "max",
    "ultra",
    "persistent",
];

pub(in crate::e2e) fn text_size(row: &ItemRc, expected: &str) -> Option<(f32, f32)> {
    let adapter = row.window_adapter()?;
    let mut size = None;
    row_overlap_checks::visit(row, &mut |item| {
        let measure = |s: std::pin::Pin<&dyn i_slint_core::item_rendering::RenderString>| {
            adapter
                .renderer()
                .text_size(s, item, None, TextWrap::NoWrap)
        };
        let value = if let Some(t) = item.downcast::<SimpleText>() {
            let t = t.as_pin_ref();
            (t.text() == expected).then(|| measure(t))
        } else if let Some(t) = item.downcast::<ComplexText>() {
            let t = t.as_pin_ref();
            (t.text() == expected).then(|| measure(t))
        } else {
            None
        };
        if let Some(s) = value {
            size = Some((s.width, s.height));
        }
        size.is_some()
    });
    size
}

fn inspect(w: &AppWindow) -> bool {
    let inner = WindowInner::from_pub(w.window());
    for popup in inner.active_popups().iter() {
        let PopupWindowLocation::ChildWindow(origin) = &popup.location else {
            continue;
        };
        let tree = ItemRc::new_root(popup.component.clone());
        let Some(menu) = descendant(&tree, "model-picker") else {
            continue;
        };
        let bounds = |item: &ItemRc| {
            let g = item.geometry();
            let p = item.map_to_item_tree(g.origin, &popup.component);
            Box2(p.x + origin.x, p.y + origin.y, g.size.width, g.size.height)
        };
        for (index, label) in w.global::<MentionBridge>().get_model_labels().iter().enumerate() {
            let id = format!("composer-model-choice:{index}");
            let Some(row) = descendant(&menu, &id) else {
                check(false, &format!("missing {id}"));
                continue;
            };
            let area = errorbar::label_bounds(&row, label.as_str());
            check(
                area.is_some(),
                &format!("{id} {label} fits its text area {area:?}"),
            );
        }
        let mut choices = Vec::new();
        let labels = w.global::<MentionBridge>().get_effort_labels();
        check(
            labels.row_count() == LEVELS.len() + 1,
            "all effort labels including Default",
        );
        eprintln!("model picker {:?}", bounds(&menu));
        for (index, label) in labels.iter().enumerate() {
            let id = format!("composer-effort-choice:{index}");
            let Some(item) = descendant(&menu, &id) else {
                check(false, &format!("missing {id}"));
                continue;
            };
            let option = bounds(&item);
            let needed = text_size(&item, label.as_str());
            check(
                needed.is_some_and(|size| option.fits_choice(size)),
                &format!("{id} {label} requires {needed:?} plus padding in {option:?}"),
            );
            let viewport = ancestors(item)
                .find(|it| it.downcast::<Flickable>().is_some())
                .unwrap();
            let clip = bounds(&viewport);
            check(
                option.0 >= clip.0 - 0.5
                    && option.right() <= clip.right() + 0.5
                    && (index != LEVELS.len()
                        || (option.1 >= clip.1 - 0.5 && option.bottom() <= clip.bottom() + 0.5)),
                &format!("{id} horizontal fit and final key reveal in {clip:?}"),
            );
            if let Some(size) = needed {
                choices.push((option, size));
            }
        }
        let fits = beauty_compiler::geometry::desktop::effort_grid;
        check(
            choices.len() == LEVELS.len() + 1 && fits(&choices),
            "all eight effort pills fit their shaped labels and leave separate targets",
        );
        // Replay a single collapsing strip with this font and menu width.
        let width = (bounds(&menu).2 - 7. * 6.) / 8.;
        for (index, (b, _)) in choices.iter_mut().enumerate() {
            *b = Box2(index as f32 * (width + 6.), 0., width, b.3);
        }
        check(
            !fits(&choices),
            "one shrinking row would overflow at the measured label sizes",
        );
        return true;
    }
    false
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("full effort catalog", Box::new(|app,_,_| {
        // i18n: Model picker, use the provider default
        let same_name = clarp_core::tr!("model" => "Default");
        let catalog = json!({"providers":{"claude":{"label":"Claude","models":[
            {"id":"luna","label":same_name},{"id":"atlas","label":"Atlas","supported_efforts":LEVELS}
        ]}}});
        let agent=json!({"session":"rachel","set":{"model":"atlas","effort":"high","backend":"claude"}});
        check(control("/__control/catalog",&catalog).is_ok() && control("/__control/agent",&agent).is_ok(),"fixture offers seven effort levels");
        app.engine.borrow_mut().reconnect();
        crate::pump();
        true
    })));
    stages.push((
        "open the model picker",
        Box::new(|app, _, _| {
            let engine = app.engine.borrow();
            if engine.connection_state() != "live"
                || !engine.model_catalog_loaded()
                || engine.efforts_for_model("claude", "atlas").len() != 8
                || !engine
                    .roster()
                    .find("rachel")
                    .is_some_and(|a| a.model == "atlas")
            {
                return false;
            }
            drop(engine);
            let Some(pill) =
                native_ui_checks::element(&format!("composer-model:{}", app.active_id()))
            else {
                return false;
            };
            // i18n: Composer model picker, high reasoning effort option
            let high = clarp_core::tr!("High");
            let label = pill.accessible_label().unwrap_or_default();
            let pane = view();
            check(
                pane.effort.as_str() == high.as_str() && label.contains(high.as_str())
                    && app.engine.borrow().roster().find("rachel").is_some_and(|a| a.effort == "high"),
                &format!("header effort {high:?} keeps the high ID in the roster: {label:?}"),
            );
            pill.invoke_accessible_default_action();
            true
        }),
    ));
    stages.push((
        "navigate through all effort options",
        Box::new(|_, w, elapsed| {
            if elapsed < Duration::from_millis(300)
                || w.global::<MentionBridge>().get_effort_labels().row_count() != 8
            {
                return false;
            }
            let bridge = w.global::<MentionBridge>();
            let labels = bridge.get_model_labels();
            // i18n: Model picker, use the provider default
            let default = clarp_core::tr!("model" => "Default");
            let qualified = format!("{default} (Claude)");
            check(
                labels.row_data(0).as_deref() == Some(qualified.as_str())
                    && labels.row_data(1).as_deref() == Some(default.as_str())
                    && bridge.get_model_index() == 2,
                "the picker distinguishes the provider default from the matching model name",
            );
            headless::press(Key::End);
            for _ in 0..=LEVELS.len() {
                headless::press(Key::Tab);
            }
            true
        }),
    ));
    let out = out.to_owned();
    stages.push((
        "inspect the last choice",
        Box::new(move |_, w, elapsed| {
            if elapsed < Duration::from_millis(400) {
                return false;
            }
            shot(&out, "effort");
            check(inspect(w), "mounted effort popup");
            headless::press(Key::Return);
            true
        }),
    ));
    stages.push((
        "last choice reached the Host",
        Box::new(|_, _, elapsed| {
            let posted = posts("/agent-llm");
            if posted.is_empty() && elapsed < Duration::from_secs(2) {
                return false;
            }
            check(
                posted.len() == 1
                    && posted[0]["body"]
                        == json!({"session":"rachel","model":"atlas","effort":"persistent"}),
                "Enter applied exactly the last visible choice",
            );
            headless::press(Key::Escape);
            true
        }),
    ));
}

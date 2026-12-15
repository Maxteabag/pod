//! Measure the live item tree in logical pixels, then inspect the exact PNG
//! written by the headless software renderer in physical pixels.
mod glass;

use std::{collections::BTreeMap, fs};

use i_slint_core::{
    accessibility::AccessibleStringProperty,
    item_tree::{ItemRc, ParentItemTraversalMode},
    items::{Clip, ComplexText, SimpleText},
    window::WindowInner,
};
use image::RgbImage;
use serde_json::{Value, json};
use slint::ComponentHandle;

use super::{Case, DRAFT};
use crate::e2e::{Rect, check, explorer_row, labelled, row_overlap_checks, within};
use crate::{App, AppWindow, Palette, headless};

fn bounds(item: &ItemRc) -> Rect {
    let g = item.geometry();
    let p = item.map_to_window(g.origin);
    (p.x, p.y, g.size.width, g.size.height)
}

// Reading the containing clip also works without Slint debug element names.
fn enclosing_clip(item: &ItemRc) -> Option<Rect> {
    let mut parent = item.parent_item(ParentItemTraversalMode::StopAtPopups);
    while let Some(p) = parent {
        if p.downcast::<Clip>()
            .is_some_and(|clip| clip.as_pin_ref().clip())
        {
            return Some(bounds(&p));
        }
        parent = p.parent_item(ParentItemTraversalMode::StopAtPopups);
    }
    None
}

#[derive(Default)]
struct Tree {
    ids: BTreeMap<String, ItemRc>,
    text: BTreeMap<String, ItemRc>,
}

impl Tree {
    fn visit(&mut self, item: ItemRc) {
        if !item.is_visible() {
            return;
        }
        if let Some(id) = item.accessible_string_property(AccessibleStringProperty::Id)
            && !id.is_empty()
        {
            self.ids.insert(id.to_string(), item.clone());
        }
        let words = if let Some(t) = item.downcast::<SimpleText>() {
            Some(t.as_pin_ref().text().to_string())
        } else {
            item.downcast::<ComplexText>()
                .map(|t| t.as_pin_ref().text().to_string())
        };
        if let Some(text) = words {
            self.text.insert(text, item.clone());
        }
        let mut child = item.first_child();
        while let Some(current) = child {
            child = current.next_sibling();
            self.visit(current);
        }
    }
}

struct Audit {
    screen: Rect,
    boxes: BTreeMap<String, Rect>,
    errors: Vec<String>,
    pixels: BTreeMap<String, Value>,
}

impl Audit {
    fn require(&mut self, ok: bool, reason: impl Into<String>) {
        if !ok {
            self.errors.push(reason.into());
        }
    }

    fn add(&mut self, name: &str, r: Option<Rect>) -> Rect {
        let Some(r) = r else {
            self.errors.push(format!("missing {name}"));
            return Rect::default();
        };
        self.require(
            r.2 > 1. && r.3 > 1. && within(&r, &self.screen),
            format!("{name} {r:?} empty or outside window {:?}", self.screen),
        );
        self.boxes.insert(name.into(), r);
        r
    }

    fn inside(&mut self, name: &str, r: Rect, outer: Rect) {
        self.require(
            within(&r, &outer),
            format!("{name} {r:?} escapes {outer:?}"),
        );
    }

    fn above(&mut self, a: Rect, b: Rect, what: &str) {
        self.require(
            a.1 + a.3 <= b.1 + 1.,
            format!("{what} overlap vertically {a:?} {b:?}"),
        );
    }

    fn left(&mut self, a: Rect, b: Rect, what: &str) {
        self.require(
            a.0 + a.2 <= b.0 + 1.,
            format!("{what} overlap horizontally {a:?} {b:?}"),
        );
    }

    fn geometry(&mut self, case: &Case, scene: &str, app: &App, w: &AppWindow, tree: &Tree) {
        let id = |key: &str| tree.ids.get(key).map(bounds);
        let text = |key: &str| tree.text.get(key).map(bounds);
        let surface = w.get_surface();
        let overlay = w.get_overlay();
        let expected = match scene {
            "settings" => "settings",
            "members" | "budgets" => "organization",
            _ => "chats",
        };
        let modal = matches!(scene, "keymap" | "connection");
        self.require(
            surface == expected && overlay.as_str() == (if modal { scene } else { "" }),
            format!("unexpected surface {surface} or overlay {overlay}"),
        );
        if modal {
            // The connection dialog scrolls and each saved Host has its own
            // Connect action. Measure the card and its primary submit button.
            let (heading, action) = if scene == "keymap" {
                ("keymap-heading", "keymap-reset")
            } else {
                ("connection-heading", "connection-submit")
            };
            let title = self.add("title", id(heading));
            let button = self.add("action", id(action));
            let card = self.add("dialog", id(&format!("{scene}-card")));
            self.inside("title", title, card);
            self.inside("action", button, card);
            self.above(title, button, "dialog title and action");
            self.require(
                (card.0 * 2. + card.2 - self.screen.2).abs() <= 2.
                    && (card.1 * 2. + card.3 - self.screen.3).abs() <= 2.,
                "off-centre dialog",
            );
            return;
        }

        let sidebar = self.add(
            "sidebar",
            tree.ids.get("sidebar-new-chat").and_then(enclosing_clip),
        );
        let new_chat = self.add("new-chat", id("sidebar-new-chat"));
        let target = w.global::<crate::Look>().get_header_target();
        self.require(
            new_chat.2 >= target - 1. && new_chat.3 >= target - 1.,
            format!("New chat target {new_chat:?} below {target}px"),
        );
        self.require(id("rail-new-chat").is_none(), "duplicate rail New chat");
        let search = self.add("sidebar-search", id("sidebar-search-box"));
        self.inside("search", search, sidebar);
        let gap = new_chat.0 - (search.0 + search.2);
        self.require(
            (new_chat.2 - new_chat.3).abs() <= 0.5
                && gap >= 6. - 0.01
                && (search.1 - new_chat.1).abs() <= 0.5
                && (search.3 - new_chat.3).abs() <= 0.5,
            format!("square New chat {new_chat:?} beside search {search:?}, gap {gap}"),
        );
        self.require(
            search.2 >= target - 1. && search.3 >= target - 1.,
            "undersized search target",
        );
        if id("explorer-scopes").is_some() {
            let mut previous = None;
            for key in [
                "scope-all",
                "scope-working",
                "scope-needs-you",
                "scope-snoozed",
            ] {
                let scope = self.add(key, id(key));
                self.inside(key, scope, sidebar);
                self.require(
                    scope.2 >= 24. && scope.3 >= target - 1.,
                    format!("{key} undersized {scope:?}"),
                );
                if let Some(last) = previous {
                    self.left(last, scope, "filters");
                }
                previous = Some(scope);
            }
        }
        let rachel = self.add("rachel", explorer_row("Rachel"));
        let mike = self.add("mike", explorer_row("Mike"));
        let expected_width = case
            .width
            .map_or_else(|| w.get_explorer_compact_width(), |n| n as f32);
        self.require(
            w.get_sidebar_visible()
                && w.get_explorer_compact() == case.width.is_none()
                && (sidebar.2 - expected_width).abs() <= 1.,
            format!(
                "{} sidebar {:?}, expected {expected_width}px",
                case.layout, sidebar
            ),
        );
        for child in [new_chat, rachel, mike] {
            self.inside("sidebar child", child, sidebar);
        }
        self.require(
            rachel.1 + rachel.3 <= mike.1 + 1. || mike.1 + mike.3 <= rachel.1 + 1.,
            "sidebar rows overlap",
        );
        self.above(new_chat, rachel, "new chat and agent");
        self.above(new_chat, mike, "new chat and agent");

        match scene {
            "workspace" | "composer" => {
                let pane = app.active_id();
                let chat = self.add("transcript", id(&format!("chat:{pane}")));
                let composer = self.add("composer", id(&format!("composer-box:{pane}")));
                let editor = self.add("editor", id("composer-editor"));
                self.left(sidebar, chat, "sidebar and transcript");
                self.left(sidebar, composer, "sidebar and composer");
                self.above(chat, composer, "transcript and composer");
                self.inside("editor", editor, composer);
                self.require(
                    app.active_draft() == if scene == "composer" { DRAFT } else { "" },
                    "wrong draft",
                );
                if scene == "composer" {
                    self.require(id("composer-send").is_none(), "unexpected Send button");
                    let mic = self.add("mic", id("composer-voice"));
                    self.inside("mic", mic, composer);
                    self.require(
                        mic.2 >= 32. && mic.3 >= 32.,
                        format!("mic target {mic:?} below 32px"),
                    );
                    self.left(editor, mic, "editor and mic");
                }
                if let Err(details) = row_overlap_checks::tiling() {
                    self.errors.push(details);
                }
                // The last question and answer must both fit, even if earlier
                // history is clipped at the top of the scroll viewport.
                let q = self.add("question", id("row:trip-back"));
                let a = self.add("answer", id("row:trip-end"));
                self.inside("question", q, chat);
                self.inside("answer", a, chat);
                self.above(q, a, "question and answer");
                let dock = self.add("surface", id(&format!("composer-surface:{pane}")));
                self.require(
                    (a.0 - dock.0).abs() <= 1.25 && (a.0 + a.2 - dock.0 - dock.2).abs() <= 1.25,
                    format!("reading column {a:?} and dock {dock:?} disagree"),
                );
                if w.global::<crate::Design>().get_bubbles() {
                    self.require(
                        q.0 >= a.0 + a.2 * 0.24 && (q.0 + q.2 - a.0 - a.2).abs() <= 2.,
                        format!("outgoing alignment {q:?} vs {a:?}"),
                    );
                } else {
                    self.require(
                        (q.0 - a.0).abs() <= 1. && (q.0 + q.2 - a.0 - a.2).abs() <= 1.,
                        format!("the two full-width rows must share both edges: {q:?} vs {a:?}"),
                    );
                }
            }
            "settings" => {
                let local = self.add("local", labelled("This Computer"));
                let host = self.add("host", labelled("Connected Host"));
                let search = self.add("search", labelled("Search settings"));
                let setting = self.add("setting", text("Timestamps"));
                self.left(sidebar, local, "sidebar and settings");
                self.left(local, host, "settings tabs");
                self.above(local, search, "tabs and search");
                self.above(search, setting, "search and first setting");
                // Search is the inner text input, inset past its icon.
                // Tab cells align with the list and the outer viewport.
                let categories = self.add("categories", id("settings-categories"));
                let list = self.add("settings-list", id("settings-list"));
                self.above(search, categories, "search and categories");
                self.above(categories, list, "categories and settings list");
                self.require(
                    (categories.0 - list.0).abs() <= 1. && (categories.2 - list.2).abs() <= 1.,
                    "categories share the list column",
                );
                let mut placed = vec![];
                for tab in [
                    "all",
                    "chats",
                    "appearance",
                    "reading",
                    "audio",
                    "keyboard",
                    "client",
                ] {
                    use beauty_compiler::geometry::Box2;
                    let key = format!("settings-category:{tab}");
                    let Some(item) = tree.ids.get(&key) else {
                        self.errors.push(format!("missing {key}"));
                        continue;
                    };
                    let (x, y, w, h) = bounds(item);
                    let box_ = Box2(x, y, w, h);
                    let words = item
                        .accessible_string_property(AccessibleStringProperty::Label)
                        .unwrap_or_default();
                    let text_size = super::super::gallery::options::text_size(item, &words);
                    self.require(
                        text_size.is_some_and(|size| box_.fits_choice(size))
                            && x >= categories.0 - 1.
                            && x + w <= categories.0 + categories.2 + 1.
                            && y >= categories.1 - 1.
                            && (y + h <= categories.1 + categories.3 + 1.
                                || super::super::chrome_layout_checks::ancestors(item.clone())
                                    .filter_map(|a| a.downcast::<i_slint_core::items::Flickable>())
                                    .any(|f| {
                                        f.as_pin_ref().content_height().get()
                                            >= y + h - categories.1 - 1.
                                    }))
                            && placed.iter().all(|other| box_.separates(*other, 4.)),
                        format!("{key} {box_:?} must fit {text_size:?} and both insets"),
                    );
                    placed.push(box_);
                }
            }
            "members" | "budgets" => {
                self.require(
                    w.global::<crate::OrgConsole>().get_allowed()
                        && w.global::<crate::OrgBridge>().get_active_tab() == scene,
                    "wrong organization tab",
                );
                let members = self.add("members", id("org-members"));
                let budgets = self.add("budgets", id("org-budgets"));
                self.left(sidebar, members, "sidebar and organization");
                self.left(members, budgets, "organization tabs");
                let (field, button) = if scene == "members" {
                    let email = self.add("email", id("invite-email"));
                    let name = self.add("name", id("invite-name"));
                    self.left(email, name, "invite fields");
                    (email, self.add("invite", id("invite-create")))
                } else {
                    (
                        self.add("target", id("budget-target")),
                        self.add("save", id("budget-save")),
                    )
                };
                self.above(budgets, field, "tabs and form");
                self.above(field, button, "form and submit");
                self.left(sidebar, field, "sidebar and form");
            }
            _ => unreachable!(),
        }
    }

    // Test the actual backdrop rather than looking for the flat base token.
    // Only exposed canvas pixels can match. Row content, header and dock are
    // allowed to occlude the surface, but a flat fill cannot stand in for it.
    fn backdrop(&mut self, image: &RgbImage, scale: f32, id: &str, tree: &Tree, app: &App) {
        let Some(item) = tree.ids.get("workspace-canvas") else {
            self.errors.push("missing canvas".into());
            return;
        };
        let (left, top, width, height) = bounds(item);
        let px = |v: f32| (v * scale).round() as u32;
        let (x, y, w, h) = (px(left), px(top), px(width), px(height));
        let paint = clarp_core::reading_theme::paint(id);
        let grammar = clarp_core::reading_theme::grammar(id);
        let raster = beauty_compiler::surfaces::raster(&grammar, &paint, w, h, scale, false);
        let Some(raster) = RgbImage::from_raw(w, h, raster) else {
            self.errors.push("invalid canvas raster".into());
            return;
        };
        let mut matches = 0;
        let mut changed = 0;
        let mut observed = 0;
        for j in (0..h.min(image.height().saturating_sub(y))).step_by(3) {
            for i in (0..w.min(image.width().saturating_sub(x))).step_by(3) {
                let expected = &raster.get_pixel(i, j).0[..];
                let actual = image.get_pixel(x + i, y + j);
                if expected != &paint.window[1..] {
                    changed += 1;
                    if actual.0 == expected {
                        observed += 1;
                    }
                }
                matches += usize::from(actual.0 == expected);
            }
        }
        self.require(
            matches >= 100 && observed >= changed.min(30),
            format!(
                "backdrop: {matches} exact pixels, {observed}/{changed} distinguishing samples"
            ),
        );
        self.boxes
            .insert("backdrop".into(), (left, top, width, height));
        let mut probe = json!({
            "xyxy":[x,y,x+w,y+h], "exact":matches, "distinct":observed, "nonFlat":changed,
        });
        if glass::applies(grammar) {
            let frame = glass::Frame {
                image,
                raster: &raster,
                origin: (x, y),
                scale,
            };
            let light = clarp_core::reading_theme::effective(id)["light"] == true;
            match frame.inspect(tree, app, grammar, paint, light) {
                Ok(result) => probe["glass"] = result,
                Err(error) => self.errors.push(error),
            }
        }
        self.pixels.insert("backdrop".into(), probe);
    }

    fn paint(&mut self, image: &RgbImage, scale: f32, palette: &Palette<'_>, textured: bool) {
        let accent = palette.get_accent();
        let paper = palette.get_window();
        let ink = palette.get_text();
        let control = palette.get_control();
        for (name, &(x, y, width, height)) in &self.boxes {
            let px = |n: f32| (n * scale).round() as u32;
            let (l, t) = (px(x), px(y));
            let (r, b) = (
                px(x + width).min(image.width()),
                px(y + height).min(image.height()),
            );
            // Trim the outermost pixel so a border alone cannot supply ink.
            let mut histogram = [0u32; 256];
            let (mut accent_pixels, mut paper_pixels) = (0, 0);
            let mut search_fill = 0u32;
            // Check both halves of the draft for glyphs in the theme's text
            // colour, allowing for antialiasing. The runner also checks growth.
            let check_ink =
                name == "answer" || (name == "editor" && self.boxes.contains_key("mic"));
            let mut text_halves = [0u32; 2];
            for row in t.saturating_add(1)..b.saturating_sub(1) {
                for col in l.saturating_add(1)..r.saturating_sub(1) {
                    let [red, green, blue] = image.get_pixel(col, row).0;
                    histogram
                        [(54 * red as usize + 183 * green as usize + 19 * blue as usize) / 256] +=
                        1;
                    let near = |c: slint::Color| {
                        red.abs_diff(c.red()) <= 3
                            && green.abs_diff(c.green()) <= 3
                            && blue.abs_diff(c.blue()) <= 3
                    };
                    if check_ink
                        && red.abs_diff(ink.red()) <= 24
                        && green.abs_diff(ink.green()) <= 24
                        && blue.abs_diff(ink.blue()) <= 24
                    {
                        text_halves[usize::from(row >= t + (b - t) / 2)] += 1;
                    }
                    if name == "sidebar-search" && near(control) {
                        search_fill += 1;
                    }
                    if near(accent) {
                        accent_pixels += 1;
                    }
                    if near(paper) {
                        paper_pixels += 1;
                    }
                }
            }
            // Require at least twelve pixels at either end of the range.
            // A lone cursor pixel or a corrupt speck cannot pass the check.
            let mut n = 0u32;
            let low = histogram
                .iter()
                .position(|count| {
                    n += *count;
                    n >= 12
                })
                .unwrap_or(255);
            n = 0;
            let high = histogram
                .iter()
                .rposition(|count| {
                    n += *count;
                    n >= 12
                })
                .unwrap_or(0);
            let range = high.saturating_sub(low);
            let mut stats = json!({"xyxy":[l,t,r,b], "lumaRange":range, "accent":accent_pixels, "window":paper_pixels});
            if check_ink {
                stats["textHalves"] = json!(text_halves);
                if (name == "editor" && text_halves.iter().any(|&n| n < 24))
                    || text_halves.iter().sum::<u32>() < 48
                {
                    self.errors
                        .push(format!("{name} lacks body text pixels {text_halves:?}"));
                }
            }
            // The magnifier alone has high contrast on bare paper. Require a
            // real idle field surface behind it, excluding the outer stroke.
            if name == "sidebar-search" {
                let area = r.saturating_sub(l + 2) * b.saturating_sub(t + 2);
                stats["control"] = json!(search_fill);
                if area == 0 || search_fill * 2 < area {
                    self.errors.push(format!(
                        "unframed sidebar Search: {search_fill}/{area} control pixels"
                    ));
                }
            }
            self.pixels.insert(name.clone(), stats);
            if range < 24 {
                self.errors
                    .push(format!("{name} lacks visible ink (luma range {range})"));
            }
            if name == "transcript" && !textured && paper_pixels < 100 {
                self.errors.push(format!(
                    "transcript lacks theme window colour ({paper_pixels} pixels)"
                ));
            }
        }
    }
}

/// Audit the window's bound values in both capture modes. A preset ID
/// alone is insufficient when a layer or font has silently fallen back.
fn live_design(
    audit: &mut Audit,
    case: &Case,
    app: &App,
    w: &AppWindow,
    expected_dpi: f32,
) -> (Value, bool) {
    let look = w.global::<crate::Look>();
    let scale = w.window().scale_factor();
    let (unit, zoom) = (look.get_unit(), look.get_zoom());
    let screen = audit.screen;
    let size = w.window().size();
    let design = w.global::<crate::Design>();
    let grammar = clarp_core::reading_theme::grammar(&case.theme);
    let mut live = json!({
        "material":design.get_material().to_string(), "rhythm":design.get_rhythm().to_string(),
        "stream":design.get_stream().to_string(), "chrome":design.get_chrome().to_string(),
        "weight":design.get_weight(), "stroke":design.get_stroke(), "inner":design.get_inner(),
        "inset":design.get_inset(), "radius":design.get_radius(), "target":design.get_target(),
        "tracking":design.get_tracking(), "damping":design.get_damping(), "duration":design.get_duration_ms(),
        "ratio":design.get_ratio(), "leading":design.get_leading(), "uiLeading":design.get_ui_leading(),
        "measure":look.get_measure()
    });
    let palette = w.global::<Palette>();
    let theme = clarp_core::reading_theme::theme(&case.theme);
    for (axis, actual, expected) in [
        (
            "panelChrome",
            design.get_panel_chrome(),
            grammar.panel_chrome.token(),
        ),
        ("texture", design.get_texture(), grammar.texture.token()),
        (
            "composerStyle",
            design.get_composer_style(),
            grammar.composer_style.token(),
        ),
        (
            "sidebarStyle",
            design.get_sidebar_style(),
            grammar.sidebar_style.token(),
        ),
        (
            "displayFace",
            design.get_display_face(),
            grammar.display_face.token(),
        ),
        (
            "display family",
            palette.get_display_family(),
            grammar.display_face.family(),
        ),
    ] {
        audit.require(
            actual == expected,
            format!("live {axis}: expected {expected}, got {actual}"),
        );
    }
    audit.require(
        (design.get_surface_opacity() - grammar.surface_opacity as f32).abs() <= 0.0001,
        "surface opacity drift",
    );
    let textured = grammar.backdrop_gradient.is_some() || grammar.texture.token() != "none";
    audit.require(
        textured != design.get_backdrop_key().is_empty(),
        "wrong backdrop binding",
    );
    for (key, value) in live.as_object().unwrap() {
        let expected = if matches!(key.as_str(), "radius" | "measure") {
            &theme[key]
        } else {
            &theme["grammar"][key]
        };
        let same = match (value.as_f64(), expected.as_f64()) {
            (Some(a), Some(b)) => (a - b).abs() < 0.0001,
            _ => value == expected,
        };
        audit.require(same, format!("live {key} {value} differs from {expected}"));
    }
    audit.require(
        design.get_log() == (grammar.stream == beauty_compiler::grammar::Stream::Log),
        "wrong stream mode",
    );
    audit.require(
        app.engine.borrow().reading_theme() == case.theme,
        "theme selection mismatch",
    );
    for (role, color) in [
        ("window", palette.get_window()),
        ("accent", palette.get_accent()),
        ("text", palette.get_text()),
    ] {
        audit.require(
            theme[role].as_str().and_then(crate::view::color) == Some(color),
            format!("wrong palette {role}"),
        );
    }
    for (role, actual, expected) in [
        (
            "reading",
            palette.get_body_family(),
            crate::view::theme_font(theme),
        ),
        (
            "code",
            palette.get_code_family(),
            crate::view::mono_family().to_string(),
        ),
        (
            "chrome",
            palette.get_chrome_family(),
            crate::view::chrome_family(&case.theme, false),
        ),
    ] {
        audit.require(
            actual.as_str() == expected,
            format!("{role} family {actual} differs from {expected}"),
        );
    }
    audit.require(
        (unit - case.scale).abs() < 0.001
            && (zoom - case.scale).abs() < 0.001
            && (scale - expected_dpi).abs() < 0.001
            && (screen.2 * scale - size.width as f32).abs() <= 1.
            && (screen.3 * scale - size.height as f32).abs() <= 1.,
        format!(
            "window {screen:?} at {scale} with unit {unit}, zoom {zoom} does not match {:?} at {}",
            size, case.scale
        ),
    );
    live["displayFace"] = json!(design.get_display_face().to_string());
    live["panelChrome"] = json!(design.get_panel_chrome().to_string());
    live["texture"] = json!(design.get_texture().to_string());
    live["surfaceOpacity"] = json!(design.get_surface_opacity());
    live["composerStyle"] = json!(design.get_composer_style().to_string());
    live["sidebarStyle"] = json!(design.get_sidebar_style().to_string());
    (live, textured)
}

pub(super) fn capture(case: &Case, scene: &str, app: &App, w: &AppWindow) {
    let scale = w.window().scale_factor();
    let look = w.global::<crate::Look>();
    let unit = look.get_unit();
    let zoom = look.get_zoom();
    let size = w.window().size();
    let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let screen = bounds(&root);
    let mut tree = Tree::default();
    tree.visit(root);
    let mut audit = Audit {
        screen,
        boxes: BTreeMap::new(),
        errors: vec![],
        pixels: BTreeMap::new(),
    };
    let (live, textured) = live_design(&mut audit, case, app, w, 1.);
    let palette = w.global::<Palette>();
    audit.geometry(case, scene, app, w, &tree);
    let file = format!("{scene}.png");
    let path = format!("{}/{file}", case.out);
    match headless::save_frame(&path).and_then(|_| image::open(&path).map_err(|e| e.to_string())) {
        Ok(frame) => {
            audit.require(
                (frame.width(), frame.height()) == (size.width, size.height),
                "PNG size differs from window",
            );
            let pixels = frame.to_rgb8();
            audit.paint(&pixels, scale, &palette, textured);
            if textured && matches!(scene, "workspace" | "composer") {
                audit.backdrop(&pixels, scale, &case.theme, &tree, app);
            }
        }
        Err(error) => audit.errors.push(error),
    }
    let report = json!({
        "scene":scene, "file":file, "surface":w.get_surface().to_string(), "overlay":w.get_overlay().to_string(),
        "theme":case.theme, "layout":case.layout, "scale":unit, "chatZoom":zoom, "deviceScale":scale, "screen":screen, "physical":[size.width,size.height],
        "grammar":live, "displayFamily":palette.get_display_family().to_string(),
        "bodyFamily":palette.get_body_family().to_string(), "codeFamily":palette.get_code_family().to_string(),
        "frame":headless::frames_drawn(), "logicalXYWH":audit.boxes, "pixels":audit.pixels, "errors":audit.errors,
    });
    if let Err(e) = fs::write(format!("{}/{scene}.json", case.out), report.to_string()) {
        audit.errors.push(e.to_string());
    }
    check(
        audit.errors.is_empty(),
        &format!(
            "{} {} @{} {scene} {}",
            case.theme,
            case.layout,
            case.scale,
            audit.errors.join(", ")
        ),
    );
}

/// Record raw geometry separately from the gate so rejected frames survive.
pub(super) fn dense(case: &Case, scene: &str, app: &App, w: &AppWindow) {
    let mut tree = Tree::default();
    tree.visit(ItemRc::new_root(
        WindowInner::from_pub(w.window()).component(),
    ));
    let mut items: BTreeMap<String, Rect> = tree
        .ids
        .iter()
        .map(|(name, item)| (name.clone(), bounds(item)))
        .collect();
    for name in ["Rachel", "Mike"] {
        if let Some(rect) = explorer_row(name) {
            items.insert(format!("row-{name}"), rect);
        }
    }
    // Embedded popup items live in a different item tree. Translate their
    // local coordinates once, using the actual popup location from Slint.
    let inner = WindowInner::from_pub(w.window());
    for popup in inner.active_popups().iter() {
        let i_slint_core::window::PopupWindowLocation::ChildWindow(origin) = &popup.location else {
            continue;
        };
        let mut popup_tree = Tree::default();
        popup_tree.visit(ItemRc::new_root(popup.component.clone()));
        for (name, item) in &popup_tree.ids {
            let g = item.geometry();
            let position = item.map_to_item_tree(g.origin, &popup.component);
            items.insert(
                name.clone(),
                (
                    position.x + origin.x,
                    position.y + origin.y,
                    g.size.width,
                    g.size.height,
                ),
            );
        }
    }
    let look = w.global::<crate::Look>();
    let path = format!("{}/{scene}.png", case.out);
    let size = w.window().size();
    let scale = w.window().scale_factor();
    let mut audit = Audit {
        screen: bounds(&ItemRc::new_root(inner.component())),
        boxes: BTreeMap::new(),
        errors: vec![],
        pixels: BTreeMap::new(),
    };
    let (live, textured) = live_design(&mut audit, case, app, w, 2.);
    if let Err(error) = headless::save_frame(&path) {
        audit.errors.push(error);
    } else if textured
        && (scene == "workspace"
            || (scene == "composer"
                && glass::applies(clarp_core::reading_theme::grammar(&case.theme))))
    {
        match image::open(&path) {
            Ok(frame) => audit.backdrop(&frame.into_rgb8(), scale, &case.theme, &tree, app),
            Err(error) => audit.errors.push(error.to_string()),
        }
    }
    let palette = w.global::<Palette>();
    let mut report = json!({
        "grammar":live,"displayFamily":palette.get_display_family().to_string(),
        "bodyFamily":palette.get_body_family().to_string(), "codeFamily":palette.get_code_family().to_string(),
        "pixels":audit.pixels, "physical":[size.width, size.height],
        "scene":scene, "theme":case.theme, "layout":case.layout, "scale":case.scale,
        "deviceScale":w.window().scale_factor(), "items":items, "pane":app.active_id().to_string(),
        "stroke":w.global::<crate::Design>().get_stroke(), "header":look.get_header_height(),
        "frame":headless::frames_drawn(),
    });
    let measured: beauty_compiler::geometry::Frame =
        serde_json::from_value(report.clone()).unwrap();
    audit
        .errors
        .extend(measured.faults(size.width as f32 / scale, size.height as f32 / scale));
    report["errors"] = json!(audit.errors);
    fs::write(format!("{}/{scene}.json", case.out), report.to_string()).unwrap();
    check(
        audit.errors.is_empty(),
        &format!("{scene} {}", audit.errors.join(", ")),
    );
}

/// This probe runs after timing has stopped. A frame rendered with missing
/// artwork must not qualify as a performance sample for a textured theme.
#[cfg(target_os = "linux")]
pub(in crate::e2e) fn budget_backdrop(
    app: &App,
    w: &AppWindow,
    id: &str,
    path: &str,
) -> Result<Value, String> {
    let g = clarp_core::reading_theme::grammar(id);
    if g.backdrop_gradient.is_none() && g.texture.token() == "none" {
        return Ok(Value::Null);
    }
    let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let mut audit = Audit {
        screen: bounds(&root),
        boxes: BTreeMap::new(),
        errors: vec![],
        pixels: BTreeMap::new(),
    };
    let mut tree = Tree::default();
    tree.visit(root);
    let image = image::open(path).map_err(|e| e.to_string())?.into_rgb8();
    audit.backdrop(&image, w.window().scale_factor(), id, &tree, app);
    if !audit.errors.is_empty() {
        return Err(audit.errors.join(", "));
    }
    audit
        .pixels
        .remove("backdrop")
        .ok_or_else(|| "missing backdrop counts".into())
}
/// In a split, pixels inside each transcript must be sampled at that
/// transcript's offset on the single canvas. The divider is excluded.
pub(super) fn split(case: &Case, w: &AppWindow) -> Result<Value, String> {
    let scale = w.window().scale_factor();
    let mut tree = Tree::default();
    tree.visit(ItemRc::new_root(
        WindowInner::from_pub(w.window()).component(),
    ));
    let rect = |id: &str| {
        tree.ids
            .get(id)
            .map(bounds)
            .ok_or_else(|| format!("missing {id}"))
    };
    let canvas = rect("workspace-canvas")?;
    let physical = |n: f32| (n * scale).round() as u32;
    let (x, y, width, height) = (
        physical(canvas.0),
        physical(canvas.1),
        physical(canvas.2),
        physical(canvas.3),
    );
    let path = format!("{}/split.png", case.out);
    headless::save_frame(&path)?;
    let image = image::open(&path).map_err(|e| e.to_string())?.into_rgb8();
    let grammar = clarp_core::reading_theme::grammar(&case.theme);
    let paint = clarp_core::reading_theme::paint(&case.theme);
    let expected = beauty_compiler::surfaces::raster(&grammar, &paint, width, height, scale, false);
    let mut probes = vec![];
    let mut last = None;
    let mut chats: Vec<_> = tree
        .ids
        .iter()
        .filter_map(|(name, item)| name.strip_prefix("chat:").map(|pane| (pane, bounds(item))))
        .collect();
    chats.sort_by(|a, b| a.1.0.total_cmp(&b.1.0));
    for (pane, chat) in chats {
        let dock = rect(&format!("composer-surface:{pane}"))?;
        if !within(&chat, &canvas)
            || !within(&dock, &canvas)
            || chat.2 < 120.
            || chat.3 < 150.
            || last.is_some_and(|edge: f32| edge > chat.0 + 0.5)
            || (chat.0 + chat.2 / 2. - dock.0 - dock.2 / 2.).abs() > 1.
            || dock.2 > chat.2 + 1.
            || chat.1 + chat.3 > dock.1 + 1.
        {
            return Err(format!(
                "invalid split {pane} chat {chat:?}, composer {dock:?} in {canvas:?}"
            ));
        }
        last = Some(chat.0 + chat.2);
        let mut exact = 0usize;
        let mut distinct = 0usize;
        let mut nonflat = 0usize;
        for j in (physical(chat.1 + 6.)..physical(chat.1 + chat.3 - 6.)).step_by(3) {
            for i in (physical(chat.0 + 6.)..physical(chat.0 + chat.2 - 6.)).step_by(3) {
                let pos = ((j - y) as usize * width as usize + (i - x) as usize) * 3;
                let rgb = &expected[pos..pos + 3];
                let changed = rgb != &paint.window[1..];
                nonflat += usize::from(changed);
                if image.get_pixel(i, j).0 == rgb {
                    exact += 1;
                    distinct += usize::from(changed);
                }
            }
        }
        if exact < 100 || distinct < nonflat.min(30) {
            return Err(format!(
                "split {pane} has {exact} matching and {distinct}/{nonflat} distinctive pixels"
            ));
        }
        probes.push(json!({"pane":pane,"transcript":chat,"composer":dock,
            "exact":exact,"distinct":distinct,"nonFlat":nonflat}));
    }
    if probes.len() != 2 {
        return Err(format!("expected two visible splits, saw {}", probes.len()));
    }
    Ok(json!({"canvas":canvas,"probes":probes,"frame":headless::frames_drawn()}))
}

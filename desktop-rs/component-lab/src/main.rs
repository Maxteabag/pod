//! Headless isolated UX component lab + pixel-symmetry auditor for Pod Desktop.
//!
//! Renders the exact production `.slint` components from `../slint-app/ui` via
//! Slint's software renderer at 2× HiDPI, saves clean + annotated guide PNGs,
//! and measures real ink-pixel vertical/horizontal symmetry inside each card/pill.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use image::{Rgba, RgbaImage};
use serde::Serialize;
use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter};
use slint::{ComponentHandle, ModelRc, PhysicalSize, PlatformError, SharedString, VecModel};

#[path = "../../label_ink.rs"]
mod label_ink;
#[path = "../../slint_theme.rs"]
mod slint_theme;
mod optical;
use optical::{Area, Band, Measure};

slint::include_modules!();

#[cfg(test)]
mod optical_tests;
#[cfg(test)]
mod rail_counts;
#[cfg(test)]
mod rail_fit;

struct LabPlatform {
    window: Rc<MinimalSoftwareWindow>,
}

impl Platform for LabPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.window.clone())
    }
}

fn apply_theme(window: &LabWindow, theme_id: &str) {
    let theme = clarp_core::reading_theme::theme(theme_id);
    let palette = window.global::<Palette>();
    let design = window.global::<Design>();
    slint_theme::apply(&palette, &design, theme_id, || {});
    window.global::<Look>().set_radius(design.get_radius());
    let light = theme["light"].as_bool().unwrap();
    palette.set_light(light);
    // Keep the lab's fixed font fixtures for pixel symmetry comparisons.
    let body_size = theme.get("fontPixelSize").and_then(|v| v.as_f64()).unwrap_or(15.0) as f32;
    palette.set_body_size(body_size);
    palette.set_body_family("DejaVu Sans".into());
    palette.set_code_family("DejaVu Sans Mono".into());
    window.global::<WidgetPalette>().set_color_scheme(if light {
        slint::language::ColorScheme::Light
    } else {
        slint::language::ColorScheme::Dark
    });
    window.global::<ChatLook>().set_window_shown(true);
    window.global::<ChatLook>().set_reduced_motion(false);
}

fn render_image(sw: &Rc<MinimalSoftwareWindow>, width: u32, height: u32, scale: f32) -> RgbaImage {
    let pw = (width as f32 * scale).round() as u32;
    let ph = (height as f32 * scale).round() as u32;
    sw.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: scale });
    sw.set_size(PhysicalSize::new(pw, ph));
    sw.request_redraw();
    slint::platform::update_timers_and_animations();
    let mut buf = vec![PremultipliedRgbaColor { red: 0, green: 0, blue: 0, alpha: 0 }; (pw * ph) as usize];
    sw.draw_if_needed(|renderer| {
        renderer.render(&mut buf, pw as usize);
    });
    let mut img = RgbaImage::new(pw, ph);
    for (idx, px) in buf.iter().enumerate() {
        let x = (idx as u32) % pw;
        let y = (idx as u32) / pw;
        let a = px.alpha;
        let (r, g, b) = if a == 0 {
            (0, 0, 0)
        } else if a == 255 {
            (px.red, px.green, px.blue)
        } else {
            let af = a as f32 / 255.0;
            (
                ((px.red as f32 / af).round().min(255.0)) as u8,
                ((px.green as f32 / af).round().min(255.0)) as u8,
                ((px.blue as f32 / af).round().min(255.0)) as u8,
            )
        };
        img.put_pixel(x, y, Rgba([r, g, b, a]));
    }
    img
}

#[derive(Debug, Serialize)]
struct SymmetryReport {
    story: String,
    theme: String,
    scale: f32,
    box_rect_px: [u32; 4],
    box_height_dp: f32,
    ink_top_margin_dp: f32,
    ink_bottom_margin_dp: f32,
    vertical_asymmetry_dp: f32,
    ink_left_margin_dp: f32,
    ink_right_margin_dp: f32,
    horizontal_asymmetry_dp: f32,
    bands: Vec<Band>,
    calibration_fonts: Option<CalibrationFonts>,
    // Keep the original fixed-width samples for direct comparison.
    raw_slices: Vec<Band>,
    missing_layout: Option<&'static str>,
    symmetric: bool,
}

#[derive(Debug, Serialize)]
struct CalibrationFonts {
    body: String,
    chrome: String,
    code: String,
}

fn color_dist(a: Rgba<u8>, b: Rgba<u8>) -> u32 {
    let dr = (a[0] as i32 - b[0] as i32).unsigned_abs();
    let dg = (a[1] as i32 - b[1] as i32).unsigned_abs();
    let db = (a[2] as i32 - b[2] as i32).unsigned_abs();
    dr + dg + db
}

/// Measures actual rendered card/pill bounds vs inner glyph/icon ink bounds,
/// and draws crisp symmetry guides (green = outer bounds, cyan = vertical center,
/// magenta = ink bounds, orange = per-band optical center markers).
fn analyze_and_annotate(
    story: &str,
    theme: &str,
    scale: f32,
    img: &RgbaImage,
) -> (SymmetryReport, RgbaImage) {
    let bg = *img.get_pixel(0, 0);
    let (w, h) = img.dimensions();

    // 1. Find outer silhouette (any pixel differing from window background).
    let (mut min_x, mut max_x, mut min_y, mut max_y) = (w, 0u32, h, 0u32);
    for y in 0..h {
        for x in 0..w {
            if color_dist(*img.get_pixel(x, y), bg) > 4 {
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
    }
    if min_x > max_x || min_y > max_y {
        min_x = 0; max_x = w.saturating_sub(1);
        min_y = 0; max_y = h.saturating_sub(1);
    }

    // 2. Vote along the inset perimeter. A raised letter at the top
    // center must not turn its own foreground into the sampled fill.
    let inset = (3.0 * scale).round() as u32;
    let ix0 = (min_x + inset).min(max_x);
    let ix1 = max_x.saturating_sub(inset).max(ix0);
    let iy0 = (min_y + inset).min(max_y);
    let iy1 = max_y.saturating_sub(inset).max(iy0);
    let mut perimeter = std::collections::BTreeMap::new();
    let mut sample = |x, y| *perimeter.entry(img.get_pixel(x, y).0).or_insert(0u32) += 1;
    for x in ix0..=ix1 {
        sample(x, iy0);
        sample(x, iy1);
    }
    for y in iy0 + 1..iy1 {
        sample(ix0, y);
        sample(ix1, y);
    }
    let fill = perimeter.into_iter().max_by_key(|(_, n)| *n).map_or(bg, |(c, _)| Rgba(c));

    // 3. Measure the complete foreground inside the rim.
    let (mut ink_x0, mut ink_x1, mut ink_y0, mut ink_y1) = (w, 0u32, h, 0u32);
    for y in iy0..=iy1 {
        for x in ix0..=ix1 {
            let p = *img.get_pixel(x, y);
            if color_dist(p, fill) > 28 && color_dist(p, bg) > 28 {
                ink_x0 = ink_x0.min(x);
                ink_x1 = ink_x1.max(x);
                ink_y0 = ink_y0.min(y);
                ink_y1 = ink_y1.max(y);
            }
        }
    }
    let ink_found = ink_x0 <= ink_x1 && ink_y0 <= ink_y1;
    if !ink_found {
        ink_x0 = ix0; ink_x1 = ix1; ink_y0 = iy0; ink_y1 = iy1;
    }

    // 4. Measure optical vertical center across left/label/right horizontal bands
    //    (specifically catches icon vs label vs trailing meta/chevron vertical drift!).
    let box_cy = (min_y as f32 + max_y as f32) / 2.0;
    let box_w = max_x.saturating_sub(min_x) + 1;
    let band_specs: [(&str, u32, u32); 3] = [
        ("leading_icon", ix0, (ix0 + (26.0 * scale) as u32).min(ix1)),
        ("main_label", (ix0 + (26.0 * scale) as u32).min(ix1), (min_x + (box_w * 3) / 4).min(ix1)),
        ("trailing_meta", (min_x + (box_w * 3) / 4).min(ix1), ix1),
    ];
    let measure = Measure {
        frame: Area { l: min_x, r: max_x, t: min_y, b: max_y },
        scale,
        ink: |x,y| {
            let p = *img.get_pixel(x, y);
            color_dist(p, fill) > 28 && color_dist(p, bg) > 28
        },
    };
    let mut raw_slices = Vec::new();
    for (name, bx0, bx1) in band_specs {
        let (mut by0, mut by1) = (h, 0u32);
        for y in iy0..=iy1 {
            for x in bx0..=bx1 {
                let p = *img.get_pixel(x, y);
                if color_dist(p, fill) > 28 && color_dist(p, bg) > 28 {
                    by0 = by0.min(y);
                    by1 = by1.max(y);
                }
            }
        }
        if by0 <= by1 {
            let area = Area { l: bx0, r: bx1, t: by0, b: by1 };
            raw_slices.push(measure.band(name, area, box_cy));
        }
    }

    let content = Area { l: ink_x0, r: ink_x1, t: ink_y0, b: ink_y1 };
    let result = if ink_found {
        measure.roles(story, content, &raw_slices)
    } else {
        Err("no visible foreground ink")
    };
    let (bands, missing_layout) = match result {
        Ok(bands) => (bands, None),
        Err(reason) => (Vec::new(), Some(reason)),
    };

    // An outlined row's margins are those of its marks, not of its corners or descenders.
    if story.starts_with("working-pill") && let Some(top) = bands.iter().map(|b| b.top_px).min() {
        ink_y0 = top;
        ink_y1 = bands.iter().map(|b| b.bottom_px).max().unwrap_or(ink_y1);
    }
    let top_m = (ink_y0.saturating_sub(min_y)) as f32 / scale;
    let bot_m = (max_y.saturating_sub(ink_y1)) as f32 / scale;
    let left_m = (ink_x0.saturating_sub(min_x)) as f32 / scale;
    let right_m = (max_x.saturating_sub(ink_x1)) as f32 / scale;
    let v_asym = (top_m - bot_m).abs();
    let h_asym = (left_m - right_m).abs();
    let max_band_drift = bands.iter().map(|b| b.offset_from_reference_dp.abs()).fold(0.0f32, f32::max);
    // Concentric icon/dot/key + text pills intentionally pair a smaller icon-side inset
    // `(H - icon)/2` with a larger curve-compensated text-side inset `base + 0.2146 * r`.
    let concentric_leading_mark = matches!(
        story,
        "status-pill" | "kit-badge" | "kit-icon-text-button" | "kit-chip" | "launch-check-pill"
    );
    let horizontal_ok = if concentric_leading_mark {
        left_m >= 3.0 && right_m + 1.5 >= left_m && (right_m - left_m) <= 8.0
    } else {
        h_asym <= 2.5
    };
    let symmetric = missing_layout.is_none() && !bands.is_empty()
        && v_asym <= 1.25 && horizontal_ok && max_band_drift <= 1.25;

    // 5. Draw annotated guide overlay PNG.
    let mut guide = img.clone();
    let green = Rgba([0, 230, 118, 255]);
    let cyan = Rgba([0, 229, 255, 255]);
    let magenta = Rgba([255, 64, 129, 255]);
    let orange = Rgba([255, 171, 0, 255]);
    // Outer box rect
    for x in min_x..=max_x {
        guide.put_pixel(x, min_y, green);
        guide.put_pixel(x, max_y, green);
    }
    for y in min_y..=max_y {
        guide.put_pixel(min_x, y, green);
        guide.put_pixel(max_x, y, green);
    }
    // Horizontal centerline across whole image
    let cy_u = box_cy.round() as u32;
    if cy_u < h {
        for x in 0..w {
            if x % 4 < 2 {
                guide.put_pixel(x, cy_u, cyan);
            }
        }
    }
    // Ink bounds rect
    for x in ink_x0..=ink_x1 {
        if ink_y0 < h { guide.put_pixel(x, ink_y0, magenta); }
        if ink_y1 < h { guide.put_pixel(x, ink_y1, magenta); }
    }
    // Band optical centers
    for b in &bands {
        let by = (b.center_y_px.round() as u32).min(h.saturating_sub(1));
        for x in b.left_px..=b.right_px {
            guide.put_pixel(x, by, orange);
        }
    }

    let report = SymmetryReport {
        story: story.to_string(),
        theme: theme.to_string(),
        scale,
        box_rect_px: [min_x, min_y, max_x - min_x + 1, max_y - min_y + 1],
        box_height_dp: (max_y - min_y + 1) as f32 / scale,
        ink_top_margin_dp: (top_m * 100.0).round() / 100.0,
        ink_bottom_margin_dp: (bot_m * 100.0).round() / 100.0,
        vertical_asymmetry_dp: (v_asym * 100.0).round() / 100.0,
        ink_left_margin_dp: (left_m * 100.0).round() / 100.0,
        ink_right_margin_dp: (right_m * 100.0).round() / 100.0,
        horizontal_asymmetry_dp: (h_asym * 100.0).round() / 100.0,
        bands,
        raw_slices,
        calibration_fonts: None,
        missing_layout,
        symmetric,
    };
    (report, guide)
}

fn default_live_row() -> LiveRow {
    LiveRow {
        work_child: false,
        kind: "thinking_group".into(),
        key: "live:lab".into(),
        status: "running".into(),
        title: "Working, 1 tool".into(),
        meta: "15s".into(),
        secondary: "".into(),
        reserve: false,
        explaining: false,
        lines: ModelRc::new(VecModel::from(Vec::<SharedString>::new())),
        more: "".into(),
        text: "".into(),
        expandable: true,
        expanded: false,
        shimmer: "".into(),
        letters: ModelRc::new(VecModel::from(Vec::<SharedString>::new())),
        stop: "".into(),
    }
}

fn render_story(
    window: &LabWindow,
    sw: &Rc<MinimalSoftwareWindow>,
    story: &str,
    theme: &str,
    scale: f32,
    out_dir: &Path,
) -> SymmetryReport {
    // Draw nothing in between: a row kept from the story before would still
    // be fading from that story's colours.
    window.set_story("".into());
    render_image(sw, 8, 8, scale);
    window.set_story(story.into());
    window.set_stage_width(640.0);
    let (cw, ch) = match story {
        "working-pill" => {
            window.set_live_row(default_live_row());
            (700, 88)
        }
        "working-pill-shimmer" => {
            let mut row = default_live_row();
            row.shimmer = "accent".into();
            let letters: Vec<SharedString> = "Working, 1 tool".chars().map(|c| c.to_string().into()).collect();
            row.letters = ModelRc::new(VecModel::from(letters));
            window.set_live_row(row);
            (700, 88)
        }
        "working-pill-expanded" => {
            let mut row = default_live_row();
            row.expanded = true;
            row.lines = ModelRc::new(VecModel::from(vec![
                SharedString::from("Reading transcript.slint"),
                SharedString::from("Checking icon optical centers"),
            ]));
            window.set_live_row(row);
            (700, 140)
        }
        "live-tool-step" => {
            let mut row = default_live_row();
            row.kind = "tool".into();
            row.title = "Running tests".into();
            row.meta = "4s".into();
            window.set_live_row(row);
            (700, 80)
        }
        "tool-card" => {
            window.set_tool_row(ToolRow {
                name: "Bash".into(),
                summary: "cargo test -p clarp-core".into(),
                status: "done".into(),
                detail: "".into(),
                narrated: false,
                explanation: "".into(),
            });
            (700, 88)
        }
        "turn-error-card" => {
            window.set_error_card(ErrorCard {
                id: "err-1".into(),
                sentence: "The provider closed the connection before the reply finished.".into(),
                severity: "error".into(),
                count: 1,
                count_label: "".into(),
                actions: ModelRc::new(VecModel::from(vec![ErrorAction {
                    id: "retry".into(),
                    label: "Try again".into(),
                    key: "retry:err-1".into(),
                    primary: true,
                    busy: false,
                    done: false,
                }])),
                detail: "HTTP 502 Bad Gateway".into(),
                meta: "claude, opus, tr_lab".into(),
                details_key: "details:err-1".into(),
                details_open: false,
                note: "".into(),
                note_failed: false,
            });
            (700, 150)
        }
        "status-pill" => {
            window.set_pill_status("thinking".into());
            (240, 72)
        }
        "typing-indicator" => (260, 72),
        "key-hint" => (220, 72),
        "text-button" => {
            window.set_button_text("Save Changes".into());
            window.set_button_primary(true);
            (260, 80)
        }
        "compact-work" => (200, 64),
        "kit-icon-button" => (120, 72),
        "kit-icon-text-button" => (240, 80),
        "kit-chip" => (220, 72),
        "kit-chip-solid" => (220, 72),
        "kit-badge" => (220, 72),
        "kit-card" => (380, 140),
        "nav-rail" => {
            let item = |id: &str, icon: &str, tip: &str, badge: i32, selected: bool| RailItem {
                id: id.into(),
                action: icon.into(),
                action_kind: "surface".into(),
                icon_key: icon.into(),
                tip: tip.into(),
                accessible_id: format!("rail-{icon}").into(),
                badge_kind: match icon {
                    "artifacts" => "artifacts",
                    "updates" => "attention",
                    "intentions" => "intentions",
                    _ => "",
                }.into(),
                badge,
                selected,
            };
            window.set_rail_primary(ModelRc::new(VecModel::from(vec![
                item("nav.chats", "chats", "Chats", 0, true),
                item("nav.search", "search", "Search", 0, false),
                item("nav.artifacts", "artifacts", "Artifacts", 0, false),
                item("nav.updates", "updates", "Updates", 0, false),
                item("nav.dashboards", "dashboards", "Dashboards", 0, false),
            ])));
            window.set_rail_footer(ModelRc::new(VecModel::from(vec![
                item("nav.voice", "voice", "Voice", 0, false),
                item("nav.settings", "settings", "Settings", 0, false),
            ])));
            (140, 440)
        }
        "quick-summon" => {
            let qs = window.global::<QuickSummonBridge>();
            qs.set_prompt("Summarize the latest build metrics".into());
            qs.set_target_name("Rachel".into());
            qs.set_target_is_new(false);
            qs.set_picker_open(false);
            qs.set_active_window_label("Editor, desktop-rs/Cargo.toml".into());
            qs.set_include_window_context(true);
            qs.set_can_send(true);
            qs.set_targets(ModelRc::new(VecModel::from(vec![QuickSummonTarget {
                session: "rachel".into(),
                name: "Rachel".into(),
                detail: "Claude, active".into(),
                is_new: false,
                busy: false,
            }])));
            (740, 320)
        }
        "dashboard-metric-card" => {
            window.set_metric_tile(DashMetricTile {
                label: "p95 Latency".into(),
                value: "82 ms".into(),
                delta: "-31% vs last week".into(),
                tone: "good".into(),
            });
            (320, 148)
        }
        "intention-card" => {
            window.set_intention_item(IntentionRow {
                id: "int-1".into(),
                title: "Ship Wave 3 desktop modularization".into(),
                detail: "Rachel, 3 of 4 steps. All desktop tests pass".into(),
                tone: "accent".into(),
                owner_session: "rachel".into(),
                progress: 0.75,
                updated_label: "2 minutes ago".into(),
                tracked: true,
                selected: true,
                ..Default::default()
            });
            (620, 180)
        }
        "launch-check-pill" => (220, 72),
        _ => (700, 100),
    };

    let img = render_image(sw, cw, ch, scale);
    let (mut report, guide) = analyze_and_annotate(story, theme, scale, &img);
    let palette = window.global::<Palette>();
    report.calibration_fonts = Some(CalibrationFonts {
        chrome: palette.get_chrome_family().into(),
        body: palette.get_body_family().into(),
        code: palette.get_code_family().into(),
    });
    img.save(out_dir.join(format!("{story}.png"))).expect("save clean png");
    guide.save(out_dir.join(format!("{story}.guides.png"))).expect("save guide png");
    report
}

fn probe_links(window: &LabWindow, sw: &Rc<MinimalSoftwareWindow>) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let clicked = Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let c = clicked.clone();
    window.on_link_clicked(move |url| {
        c.borrow_mut().push(url.to_string());
    });

    let cases = [
        ("md-link-block", "link-block", "assistant", "Click [OpenAI](https://openai.com) now"),
        ("autolink-row", "link-row", "assistant", "Visit <https://x.com/NousResearch/status/2130395444509323555?s=20>"),
        ("user-link-transcript", "link-transcript", "user", "<https://x.com/langchain/status/2130360468778999901?s=46>"),
        ("asst-link-transcript", "link-transcript", "assistant", "Click [OpenAI](https://openai.com) now"),
        ("wrapped-link-transcript", "link-transcript", "assistant", "Read this long wrapped link <https://x.com/NousResearch/status/2130395444509323555?s=20>"),
    ];

    for scale in [1.5f32] {
        println!("=== Link click probe @ scale={scale} ===");
        for (name, story, author, md) in cases {
            let styled = slint::StyledText::from_markdown(md).expect("markdown");
            let block = MessageBlock {
                kind: "prose".into(),
                styled,
                text: md.into(),
                plain: false,
                ..MessageBlock::default()
            };
            window.set_story(story.into());
            window.set_stage_width(320.0);
            if story == "link-block" {
                window.set_link_block(block);
            } else {
                let msg = MessageRow {
                    id: "m1".into(),
                    author: author.into(),
                    blocks: ModelRc::new(VecModel::from(vec![block])),
                    ..Default::default()
                };
                if story == "link-row" {
                    window.set_link_message(msg);
                } else {
                    window.set_link_rows(ModelRc::new(VecModel::from(vec![msg])));
                }
            }
            let _ = render_image(sw, 520, 160, scale);
            clicked.borrow_mut().clear();

            // Sweep a grid of click points across the rendered area to see WHICH pixels fire link-clicked
            let mut hit_ys = Vec::new();
            let mut hit_xs = Vec::new();
            for y in (4..150).step_by(6) {
                for x in (10..500).step_by(12) {
                    let before = clicked.borrow().len();
                    let pos = slint::LogicalPosition::new(x as f32, y as f32);
                    sw.dispatch_event(WindowEvent::PointerMoved { position: pos });
                    sw.dispatch_event(WindowEvent::PointerPressed { position: pos, button: PointerEventButton::Left });
                    sw.dispatch_event(WindowEvent::PointerReleased { position: pos, button: PointerEventButton::Left });
                    slint::platform::update_timers_and_animations();
                    if clicked.borrow().len() > before {
                        hit_xs.push(x);
                        hit_ys.push(y);
                    }
                }
            }
            let count = clicked.borrow().len();
            let first = clicked.borrow().first().cloned().unwrap_or_default();
            let y_range = if hit_ys.is_empty() {
                "NONE".to_string()
            } else {
                format!("x={}..{} y={}..{}", hit_xs.iter().min().unwrap(), hit_xs.iter().max().unwrap(), hit_ys.iter().min().unwrap(), hit_ys.iter().max().unwrap())
            };
            println!("  {name:24} hits={count:3}  box=[{y_range}]  url={first}");
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut out_dir = if cfg!(windows) {
        std::env::temp_dir().join("component-lab")
    } else {
        PathBuf::from("/var/tmp/component-lab")
    };
    let mut theme = "night".to_string();
    let mut scale = 2.0f32;
    let mut filter: Option<String> = None;
    let mut do_probe_links = false;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--out" if i + 1 < args.len() => { out_dir = PathBuf::from(&args[i + 1]); i += 2; }
            "--theme" if i + 1 < args.len() => { theme = args[i + 1].clone(); i += 2; }
            "--scale" if i + 1 < args.len() => { scale = args[i + 1].parse().unwrap_or(2.0); i += 2; }
            "--story" if i + 1 < args.len() => { filter = Some(args[i + 1].clone()); i += 2; }
            "--probe-links" => { do_probe_links = true; i += 1; }
            _ => { i += 1; }
        }
    }
    std::fs::create_dir_all(&out_dir).expect("create out dir");

    let sw = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(LabPlatform { window: sw.clone() })).expect("set platform");
    let window = LabWindow::new().expect("LabWindow::new");
    apply_theme(&window, &theme);

    if do_probe_links {
        probe_links(&window, &sw);
        return;
    }

    let all_stories = [
        "working-pill",
        "working-pill-shimmer",
        "working-pill-expanded",
        "live-tool-step",
        "tool-card",
        "turn-error-card",
        "status-pill",
        "typing-indicator",
        "key-hint",
        "text-button",
        "compact-work",
        "kit-icon-button",
        "kit-icon-text-button",
        "kit-chip",
        "kit-chip-solid",
        "kit-badge",
        "kit-card",
        "nav-rail",
        "quick-summon",
        "dashboard-metric-card",
        "intention-card",
        "launch-check-pill",
    ];
    let stories: Vec<&str> = match filter.as_deref() {
        Some(f) => all_stories.into_iter().filter(|s| *s == f).collect(),
        None => all_stories.to_vec(),
    };

    let mut reports = Vec::new();
    for story in stories {
        let rep = render_story(&window, &sw, story, &theme, scale, &out_dir);
        let bands_str: Vec<String> = rep
            .bands
            .iter()
            .map(|b| format!("{}={:+.1}dp", b.name, b.offset_from_reference_dp))
            .collect();
        println!(
            "{:22} h={:5.1}dp  T/B={:4.1}/{:4.1} (Δ{:4.1})  L/R={:4.1}/{:4.1} (Δ{:4.1})  [{}]  {}",
            rep.story,
            rep.box_height_dp,
            rep.ink_top_margin_dp,
            rep.ink_bottom_margin_dp,
            rep.vertical_asymmetry_dp,
            rep.ink_left_margin_dp,
            rep.ink_right_margin_dp,
            rep.horizontal_asymmetry_dp,
            bands_str.join(", "),
            if rep.symmetric { "OK" } else { "ASYMMETRIC" }
        );
        reports.push(rep);
    }
    let json = serde_json::to_string_pretty(&reports).expect("json");
    std::fs::write(out_dir.join("symmetry-report.json"), json).expect("write report");
}

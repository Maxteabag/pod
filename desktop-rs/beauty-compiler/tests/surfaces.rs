use beauty_compiler::{
    Object, Verified,
    color::{Rgb, apca, contrast, oklch},
    grammar::{Gradient, GradientKind, Grammar, PanelChrome, Texture},
    surfaces::{self, proof, raster, summary},
    validate,
};
use serde_json::{Value, json};

fn fixture() -> Verified {
    let themes: Vec<Object> =
        serde_json::from_str(include_str!("../../core/src/reading_themes.json")).unwrap();
    validate(themes.into_iter().next().unwrap()).unwrap()
}

fn at(image: &[u8], stride: usize, x: usize, y: usize) -> Rgb {
    let start = (x + y * stride) * 3;
    image[start..start + 3].try_into().unwrap()
}

const STOPS: [Rgb; 3] = [[2, 4, 6], [22, 14, 36], [11, 31, 23]];
const TEXTURES: [Texture; 5] = [
    Texture::PaperGrain,
    Texture::DotGrid,
    Texture::Linen,
    Texture::FineNoise,
    Texture::AmbientGlow,
];

#[test]
fn plain_opaque_themes_use_the_actual_window_and_sunken_bytes() {
    let t = fixture();
    let (g, p) = (&t.grammar, &t.paint);
    for (sidebar, color) in [(false, p.window), (true, p.sunken)] {
        assert_eq!(raster(g, p, 3, 2, 1.5, sidebar), color[1..].repeat(6));
        assert!(raster(g, p, 0, 1, 1., sidebar).is_empty());
        assert!(raster(g, p, 1, 0, 1., sidebar).is_empty());
        assert!(raster(g, p, u32::MAX, u32::MAX, 1., sidebar).is_empty());
        for bad in [0., -1., f32::NAN, f32::INFINITY] {
            assert!(raster(g, p, 2, 2, bad, sidebar).is_empty());
        }
    }
}

#[test]
fn both_projections_visit_all_stops_and_only_the_window_gets_the_wash() {
    let t = fixture();
    let (mut g, p) = (t.grammar, &t.paint);
    for kind in [GradientKind::Linear, GradientKind::Radial] {
        g.backdrop_gradient = Some(Gradient { kind, stops: STOPS });
        let image = raster(&g, p, 101, 51, 1., false);
        let points = match kind {
            GradientKind::Linear => [(0, 0), (50, 25), (100, 50)],
            GradientKind::Radial => [(20, 8), (60, 29), (100, 50)],
        };
        for ((x, y), expected) in points.into_iter().zip(STOPS) {
            assert_eq!(at(&image, 101, x, y), expected);
        }
        assert_eq!(raster(&g, p, 1, 1, 1., false), STOPS[0]);
        assert_eq!(raster(&g, p, 23, 4, 2., true), p.sunken[1..].repeat(92));
    }
    // Straight sRGB interpolation, including channels exactly half a code
    // value from either byte. A one-dimensional viewport spans the ramp.
    g.backdrop_gradient = Some(Gradient {
        kind: GradientKind::Linear,
        stops: STOPS,
    });
    let expected = [2u8, 4, 6, 12, 9, 21, 22, 14, 36, 17, 23, 30, 11, 31, 23];
    assert_eq!(raster(&g, p, 5, 1, 1., false), expected);
    assert_eq!(raster(&g, p, 1, 5, 1., false), expected);
}

#[test]
fn dots_repeat_at_physical_scale_and_partial_tiles_do_not_leave_stripes() {
    let t = fixture();
    let mut g = t.grammar;
    g.texture = Texture::DotGrid;
    let base = &t.paint.window[1..];
    for (scale, period) in [(1., 20usize), (1.5, 30), (2., 40)] {
        let image = raster(&g, &t.paint, 103, 101, scale, false);
        for y in 0..101 {
            for x in 0..103 {
                let dx = (x % period).abs_diff(period / 2);
                let dy = (y % period).abs_diff(period / 2);
                let pixel = at(&image, 103, x, y);
                assert_eq!(pixel, at(&image, 103, x % period, y % period));
                let is_dot = (dx * dx + dy * dy) as f32 <= 1.25 * scale * scale;
                assert_eq!(pixel.as_slice() != base, is_dot);
            }
        }
    }
}

#[test]
fn textures_are_reproducible_distinct_and_bounded_even_at_cube_faces() {
    let t = fixture();
    let (mut g, mut p) = (t.grammar, t.paint);
    for light in [false, true] {
        p.window = if light {
            [255, 255, 243, 223]
        } else {
            [255, 20, 37, 0]
        };
        p.sunken = if light { [255; 4] } else { [255, 0, 0, 0] };
        for sidebar in [false, true] {
            let base: Rgb = (if sidebar { p.sunken } else { p.window })[1..]
                .try_into()
                .unwrap();
            let mut seen = std::collections::HashSet::new();
            for texture in TEXTURES {
                g.texture = texture;
                let image = raster(&g, &p, 95, 83, 1.25, sidebar);
                assert_eq!(image.len(), 95 * 83 * 3);
                assert_eq!(image, raster(&g, &p, 95, 83, 1.25, sidebar));
                let mut colors = std::collections::HashSet::new();
                for pixel in image.chunks_exact(3) {
                    colors.insert(Rgb::try_from(pixel).unwrap());
                }
                assert!(colors.len() >= 2, "{texture:?}");
                for color in colors {
                    assert!(contrast(base, color) <= 1.05);
                    for i in 0..3 {
                        assert!(color[i].abs_diff(base[i]) <= 4);
                        assert!(if light {
                            color[i] <= base[i]
                        } else {
                            color[i] >= base[i]
                        });
                    }
                }
                assert!(seen.insert(image), "duplicate texture {texture:?}");
            }
        }
    }
}

const INKS: [&str; 11] = [
    "text",
    "chromeText",
    "mutedText",
    "faintText",
    "secondary",
    "link",
    "danger",
    "success",
    "warning",
    "accent",
    "focus",
];

fn hex([r, g, b]: Rgb) -> Value {
    json!(format!("#{r:02x}{g:02x}{b:02x}"))
}

// Isolate the surface gate from unrelated harmony and document checks.
fn neutral(light: bool) -> (Object, Grammar) {
    let t = fixture();
    let mut spec = t.spec;
    spec.insert("light".into(), json!(light));
    for role in INKS.into_iter().chain(["border"]) {
        spec.insert(role.into(), hex(if light { [0; 3] } else { [255; 3] }));
    }
    spec.insert("accent".into(), hex(if light { [64; 3] } else { [225; 3] }));
    let steps = if light {
        [255, 242, 229, 216]
    } else {
        [12, 24, 36, 48]
    };
    for (name, value) in ["sunken", "window", "raised", "control"]
        .into_iter()
        .zip(steps)
    {
        spec.insert(name.into(), hex([value; 3]));
    }
    spec.insert("bubble".into(), spec["raised"].clone());
    (spec, t.grammar)
}

fn rejects(spec: &Object, g: &Grammar, parts: &[&str]) {
    let message = surfaces::validate(spec, g).unwrap_err();
    for part in parts {
        assert!(message.contains(part), "missing {part} in {message}");
    }
    assert_eq!(summary(spec, g).unwrap_err(), message);
}

#[test]
fn every_stop_and_every_foreground_participates_in_the_proof() {
    for (index, stop) in [0, 1, 2].into_iter().enumerate() {
        let mut stops = [[24; 3]; 3];
        stops[index] = [86; 3];
        let diagnostic = format!("backdropGradient.stops[{stop}]");
        for role in INKS {
            let (mut spec, mut g) = neutral(false);
            let ink = match role {
                "text" | "chromeText" => 225,
                "focus" => 160,
                _ => 192,
            };
            spec.insert(role.into(), hex([ink; 3]));
            surfaces::validate(&spec, &g).unwrap();
            g.backdrop_gradient = Some(Gradient {
                kind: GradientKind::Radial,
                stops,
            });
            rejects(&spec, &g, &[role, "window", &diagnostic, "WCAG", "APCA"]);
        }
    }
}

#[test]
fn the_import_gate_rejects_excessive_total_luminance_travel() {
    // Both adjacent distances are below 0.10, but the full span is 0.10224.
    let mut spec = fixture().spec;
    spec.get_mut("grammar").unwrap()["backdropGradient"] =
        json!({"kind":"linear", "stops":["#000000", "#404040", "#5a5a5a"]});
    let error = validate(spec).unwrap_err();
    assert!(
        error.contains("backdropGradient") && error.contains("luminance"),
        "{error}"
    );
}

#[test]
fn one_custom_document_can_combine_borderless_glass_wash_and_glow() {
    let mut spec = fixture().spec;
    for (role, byte) in [
        ("sunken", 2),
        ("window", 15),
        ("raised", 34),
        ("bubble", 34),
        ("control", 48),
        ("text", 247),
    ] {
        spec.insert(role.into(), hex([byte; 3]));
    }
    spec.insert("selection".into(), json!("#745242"));
    let grammar = spec.get_mut("grammar").unwrap();
    grammar["material"] = json!("glass");
    grammar["stroke"] = json!(0);
    grammar["surfaceOpacity"] = json!(0.9);
    grammar["texture"] = json!("ambient-glow");
    grammar["backdropGradient"] =
        json!({"kind":"radial", "stops":["#0f0f0f", "#111111", "#101010"]});
    let imported = beauty_compiler::parse(&serde_json::to_string(&spec).unwrap()).unwrap();
    assert_eq!(imported.grammar.panel_chrome, PanelChrome::Borderless);
    let p = proof(&imported.spec, &imported.grammar).unwrap();
    assert!((0.035..0.04).contains(&p.min_step));
    assert!(p.max_texture_ratio > 1. && p.gradient_span > 0.);

    // At 4 the rail's brightest glow reaches 8. Against 15 the gap is
    // 0.03401, although both opaque tokens and the gradient still pass.
    spec.insert("sunken".into(), hex([4; 3]));
    let error = validate(spec).unwrap_err();
    assert!(
        error.contains("borderless") && error.contains("sunken"),
        "{error}"
    );
}

const GOLD: Rgb = [255, 255, 10];
const ICE: Rgb = [200, 255, 255];
const LINK: Rgb = [112; 3];

fn bright() -> (Object, Grammar) {
    let (mut spec, g) = neutral(true);
    for role in ["sunken", "window", "raised", "control", "bubble"] {
        spec.insert(role.into(), hex([255; 3]));
    }
    spec.insert("link".into(), hex(LINK));
    (spec, g)
}

#[test]
fn passing_stops_do_not_excuse_an_unreadable_interpolated_byte() {
    let (spec, mut g) = bright();
    for stop in [GOLD, ICE] {
        assert!(contrast(LINK, stop) > 4.5 && apca(LINK, stop) > 60.);
        g.backdrop_gradient = Some(Gradient {
            kind: GradientKind::Linear,
            stops: [stop; 3],
        });
        surfaces::validate(&spec, &g).unwrap();
    }
    // A substantial hue change can darken the interior in encoded sRGB.
    let middle = [228, 255, 133];
    assert!(contrast(LINK, middle) < 4.5 && apca(LINK, middle) > 60.);
    g.backdrop_gradient = Some(Gradient {
        kind: GradientKind::Linear,
        stops: [GOLD, ICE, GOLD],
    });
    rejects(&spec, &g, &["link", "backdropGradient", "/512", "4.5:1"]);
}

#[test]
fn textured_window_and_sunken_both_include_the_farthest_veil_byte() {
    assert!(contrast(LINK, ICE) > 4.5);
    assert!(contrast(LINK, [197, 251, 251]) < 4.5);
    for role in ["window", "sunken"] {
        let (mut spec, mut g) = bright();
        spec.insert(role.into(), hex(ICE));
        surfaces::validate(&spec, &g).unwrap();
        for texture in TEXTURES {
            g.texture = texture;
            rejects(&spec, &g, &["link", role, "texture", "4.5:1"]);
        }
    }
}

#[test]
fn translucent_surfaces_must_pass_over_both_actual_backdrops() {
    // Both flat colours work. Even an ideal single rounding of the 70%
    // composite puts the link below 4.5, independently of premultiplication.
    assert!(contrast(LINK, [217, 255, 182]) < 4.5);
    for panel in ["raised", "control", "bubble"] {
        for layer in ["window", "sunken"] {
            let (mut spec, mut g) = bright();
            spec.insert(panel.into(), hex(ICE));
            if layer == "window" {
                g.backdrop_gradient = Some(Gradient {
                    kind: GradientKind::Radial,
                    stops: [GOLD; 3],
                });
            } else {
                spec.insert(layer.into(), hex(GOLD));
            }
            surfaces::validate(&spec, &g).unwrap();
            g.surface_opacity = 0.70;
            rejects(
                &spec,
                &g,
                &["link", panel, "surfaceOpacity", layer, "4.5:1"],
            );
        }
    }
}

#[test]
fn nested_controls_include_separately_rounded_premultiplied_terms() {
    // At 70% the ideal single rounding passes by 0.00356. With alpha
    // byte 178, independently flooring the two terms fails by 0.00586.
    assert!(contrast(LINK, [217, 255, 201]) > 4.5);
    assert!(contrast(LINK, [216, 255, 200]) < 4.5);
    for layer in ["raised", "bubble"] {
        let (mut spec, mut g) = bright();
        spec.insert("control".into(), hex(ICE));
        g.surface_opacity = 0.70;
        surfaces::validate(&spec, &g).unwrap();
        spec.insert(layer.into(), hex([255, 255, 75]));
        rejects(&spec, &g, &["link", "control", layer, "#d8ffc8", "4.5:1"]);
    }
}

#[test]
fn malformed_alpha_or_ink_never_turns_into_a_fallback() {
    let (mut spec, g) = neutral(false);
    for opacity in [0.6999, 1.0001, f64::INFINITY, f64::NAN] {
        let mut bad = g;
        bad.surface_opacity = opacity;
        rejects(&spec, &bad, &["surfaceOpacity"]);
    }
    spec.insert("chromeText".into(), json!("#00ffffff"));
    rejects(&spec, &g, &["chromeText", "#RRGGBB"]);
}

#[test]
fn apca_and_tinted_cursor_must_also_hold_on_the_new_canvas() {
    let (mut spec, mut g) = neutral(false);
    g.backdrop_gradient = Some(Gradient {
        kind: GradientKind::Linear,
        stops: [[65; 3]; 3],
    });
    rejects(&spec, &g, &["text", "accent@0.16/window", "7:1"]);
    spec.insert("secondary".into(), hex([192; 3]));
    assert!(contrast([192; 3], [65; 3]) > 4.5 && apca([192; 3], [65; 3]).abs() < 60.);
    rejects(&spec, &g, &["secondary", "APCA", "60"]);
}

#[test]
fn borderless_steps_are_directed_and_stricter_on_every_edge_in_both_modes() {
    for light in [false, true] {
        let (spec, mut g) = neutral(light);
        g.panel_chrome = PanelChrome::Borderless;
        g.stroke = 0;
        let p = proof(&spec, &g).unwrap();
        assert!(p.min_step >= 0.035 && p.max_lift <= 1.5);
        assert_eq!(json!(p)["minStep"], json!(p.min_step));
        assert!(summary(&spec, &g).unwrap().contains("ΔL"));
        let lower = if light { [255, 242, 229] } else { [12, 24, 36] };
        for (i, [a, b]) in [
            ["sunken", "window"],
            ["window", "raised"],
            ["raised", "control"],
        ]
        .into_iter()
        .enumerate()
        {
            let before = lower[i];
            let after = if light { before - 8 } else { before + 6 };
            let gap = (oklch([after; 3]).0 - oklch([before; 3]).0).abs();
            assert!((0.018..0.035).contains(&gap));
            let mut changed = spec.clone();
            changed.insert(b.into(), hex([after; 3]));
            rejects(&changed, &g, &[a, b, "0.035"]);
        }
        let mut reversed = spec;
        reversed.insert("control".into(), reversed["window"].clone());
        rejects(&reversed, &g, &["raised", "control", "directed"]);
    }
}

#[test]
fn borderless_limits_apply_after_the_wash_the_texture_and_the_glass() {
    let (mut spec, mut g) = neutral(false);
    g.panel_chrome = PanelChrome::Borderless;
    g.stroke = 0;
    surfaces::validate(&spec, &g).unwrap();
    g.backdrop_gradient = Some(Gradient {
        kind: GradientKind::Linear,
        stops: [[24; 3], [17; 3], [24; 3]],
    });
    rejects(&spec, &g, &["sunken", "window", "0.035"]);
    g.backdrop_gradient = None;
    g.texture = Texture::DotGrid;
    rejects(&spec, &g, &["window", "raised", "0.035"]);
    g.texture = Texture::None;
    g.surface_opacity = 0.70;
    rejects(&spec, &g, &["window", "raised", "0.035"]);
    g.surface_opacity = 1.;
    spec.insert("control".into(), hex([75; 3]));
    rejects(&spec, &g, &["raised", "control", "lift", "1.5:1"]);
}

#[test]
fn real_rasters_and_composites_stay_inside_the_reported_bounds() {
    let t = fixture();
    let mut g = t.grammar;
    g.surface_opacity = 0.8;
    let [_, r, green, b] = t.paint.text;
    let ink = [r, green, b];
    let blend = |top: [u8; 4], bg: Rgb| -> Rgb {
        std::array::from_fn(|i| ((4 * u16::from(top[i + 1]) + u16::from(bg[i]) + 2) / 5) as u8)
    };
    for kind in [GradientKind::Linear, GradientKind::Radial] {
        g.backdrop_gradient = Some(Gradient { kind, stops: STOPS });
        for texture in TEXTURES {
            g.texture = texture;
            let p = proof(&t.spec, &g).unwrap();
            assert!(p.min_text_ratio >= 7. && p.min_text_lc >= 75.);
            assert!(p.min_content_ratio >= 4.5 && p.min_focus_ratio >= 3.);
            assert!((1.0..=1.05).contains(&p.max_texture_ratio));
            assert!(p.gradient_span > 0. && p.gradient_span <= 0.1);
            for sidebar in [false, true] {
                let image = raster(&g, &t.paint, 43, 29, 1.5, sidebar);
                let mut clean = g;
                clean.texture = Texture::None;
                let flat = raster(&clean, &t.paint, 43, 29, 1.5, sidebar);
                assert_eq!(image.len(), 43 * 29 * 3);
                assert_eq!(flat.len(), image.len());
                for (pixel, base) in image.chunks_exact(3).zip(flat.chunks_exact(3)) {
                    let pixel = Rgb::try_from(pixel).unwrap();
                    let base = Rgb::try_from(base).unwrap();
                    assert!(contrast(pixel, base) <= p.max_texture_ratio + 1e-12);
                    let raised = blend(t.paint.raised, pixel);
                    let bubble = blend(t.paint.bubble, pixel);
                    for bg in [
                        pixel,
                        raised,
                        bubble,
                        blend(t.paint.control, pixel),
                        blend(t.paint.control, raised),
                        blend(t.paint.control, bubble),
                    ] {
                        assert!(contrast(ink, bg) + 1e-12 >= p.min_text_ratio);
                        assert!(apca(ink, bg).abs() + 1e-12 >= p.min_text_lc);
                    }
                }
            }
        }
    }
}

#[test]
fn renderer_owned_pixels_match_the_validated_ramp_without_writing_past_the_frame() {
    let t = fixture();
    let mut g = t.grammar;
    g.backdrop_gradient = Some(Gradient {
        kind: GradientKind::Radial,
        stops: STOPS,
    });
    for texture in TEXTURES {
        g.texture = texture;
        for sidebar in [false, true] {
            let mut frame = vec![0x88; 42 * 39 * 3];
            let size = frame.len();
            assert!(!surfaces::raster_into(
                &g,
                &t.paint,
                42,
                39,
                2.,
                sidebar,
                &mut frame[..size - 1]
            ));
            assert!(!surfaces::raster_into(
                &g,
                &t.paint,
                42,
                39,
                f32::NAN,
                sidebar,
                &mut frame
            ));
            assert!(frame.iter().all(|&v| v == 0x88));
            assert!(surfaces::raster_into(
                &g, &t.paint, 42, 39, 2., sidebar, &mut frame
            ));
            assert_eq!(frame, raster(&g, &t.paint, 42, 39, 2., sidebar));
        }
    }
}

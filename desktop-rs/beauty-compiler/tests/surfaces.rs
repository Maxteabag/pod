use beauty_compiler::{
    Object, Verified,
    color::{Rgb, contrast},
    grammar::{Gradient, GradientKind, Texture},
    surfaces::raster,
    validate,
};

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

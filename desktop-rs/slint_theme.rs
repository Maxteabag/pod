//! Shared adapter between generated Slint globals and the verified Rust catalog.
//! The desktop and the component lab have separate Slint entry points. Each
//! compiles this adapter against its own generated Palette and Design types.

#[path = "label_ink.rs"]
mod label_ink;

pub(crate) fn apply(
    palette: &crate::Palette<'_>,
    design: &crate::Design<'_>,
    id: &str,
    overrides: impl FnOnce(),
) {
    let g = clarp_core::reading_theme::grammar(id);
    design.on_label_offset(|text, family, weight, em, baseline| {
        label_ink::offset(text.as_str(), family.as_str(), weight, em, baseline)
    });
    design.set_playful(matches!(id, "lemon-pop" | "botanical-clay"));
    design.set_material(g.material.token().into());
    design.set_rhythm(g.rhythm.token().into());
    design.set_stream(g.stream.token().into());
    design.set_chrome(g.chrome.token().into());
    design.set_panel_chrome(g.panel_chrome.token().into());
    design.set_composer_style(g.composer_style.token().into());
    design.set_sidebar_style(g.sidebar_style.token().into());
    design.set_texture(g.texture.token().into());
    design.set_display_face(g.display_face.token().into());
    design.set_clearance(g.clearance().into());
    palette.set_display_family(g.display_face.family().into());
    design.set_weight(g.weight.into());
    design.set_tracking(g.tracking as f32);
    design.set_stroke(g.stroke.into());
    design.set_inset(g.inset.into());
    design.set_inner(g.inner.into());
    design.set_duration_ms(g.duration.into());
    design.set_damping(g.damping as f32);
    design.set_ratio(g.ratio as f32);
    design.set_leading(g.leading as f32);
    design.set_ui_leading(g.ui_leading as f32);
    design.set_target(g.target.into());
    let paint = clarp_core::reading_theme::paint(id);
    let tint = |[a, r, g, b]: [u8; 4]| slint::Color::from_argb_u8(a, r, g, b);
    palette.set_window(tint(paint.window));
    palette.set_raised(tint(paint.raised));
    palette.set_sunken(tint(paint.sunken));
    palette.set_control(tint(paint.control));
    palette.set_hover(tint(paint.hover));
    palette.set_border(tint(paint.border));
    palette.set_rule(tint(paint.rule));
    palette.set_text(tint(paint.text));
    palette.set_chrome_text(tint(paint.chrome_text));
    palette.set_muted(tint(paint.muted));
    palette.set_count_surface(tint(paint.count_surface));
    palette.set_count_text(tint(paint.count_text));
    palette.set_faint(tint(paint.faint));
    palette.set_accent(tint(paint.accent));
    palette.set_focus(tint(paint.focus));
    palette.set_accent_text(tint(paint.accent_text));
    palette.set_bubble(tint(paint.bubble));
    palette.set_success(tint(paint.success));
    palette.set_warning(tint(paint.warning));
    palette.set_danger(tint(paint.danger));
    palette.set_danger_surface(tint(paint.danger_surface));
    palette.set_link(tint(paint.link));
    palette.set_selection(tint(paint.selection));
    palette.set_selected_text(tint(paint.selected_text));
    palette.set_shadow(tint(paint.shadow));
    palette.set_scrim(tint(paint.scrim));
    overrides();
    // A personal colour override should remain visible even if it changes
    // a surface that would otherwise be covered by the theme's artwork.
    let original = palette.get_window() == tint(paint.window)
        && palette.get_sunken() == tint(paint.sunken)
        && palette.get_raised() == tint(paint.raised)
        && palette.get_bubble() == tint(paint.bubble)
        && palette.get_control() == tint(paint.control)
        && palette.get_text() == tint(paint.text)
        && palette.get_chrome_text() == tint(paint.chrome_text)
        && palette.get_muted() == tint(paint.muted)
        && palette.get_faint() == tint(paint.faint)
        && palette.get_accent() == tint(paint.accent)
        && palette.get_link() == tint(paint.link)
        && palette.get_danger() == tint(paint.danger)
        && palette.get_warning() == tint(paint.warning)
        && palette.get_success() == tint(paint.success)
        && palette.get_focus() == tint(paint.focus);
    design.set_surface_opacity(if original {
        g.surface_opacity as f32
    } else {
        1.
    });
    let key = if original && (g.texture.token() != "none" || g.backdrop_gradient.is_some()) {
        format!(
            "{:?}/{:?}/{:?}/{:?}",
            g.texture, g.backdrop_gradient, paint.window, paint.sunken
        )
    } else {
        String::new()
    };
    if design.get_backdrop_key().as_str() != key {
        // This callback belongs to one window. Capturing the validated bytes
        // also handles same-id edits to the replaceable Studio slot.
        let cache = std::cell::RefCell::new(BackdropCache::default());
        design.on_backdrop(move |width, height, scale, sidebar, _| {
            cache
                .borrow_mut()
                .lookup(width, height, scale, sidebar, |w, h, out| {
                    clarp_core::reading_theme::raster_into(&g, &paint, w, h, scale, sidebar, out)
                })
        });
        design.set_backdrop_key(key.into());
    }
    let rail = palette.get_sunken();
    let raised = palette.get_raised();
    let muted = palette.get_muted();
    if rail != tint(paint.sunken) || raised != tint(paint.raised) || muted != tint(paint.muted) {
        // The rail is painted directly over the window. An override may be translucent.
        let rgb = |c: slint::Color| [c.red(), c.green(), c.blue()];
        let alpha = u32::from(rail.alpha());
        let background = rgb(palette.get_window());
        let surface = std::array::from_fn(|i| {
            ((u32::from(rgb(rail)[i]) * alpha + u32::from(background[i]) * (255 - alpha) + 127)
                / 255) as u8
        });
        let (fill, ink) =
            clarp_core::reading_theme::count_for_overrides(surface, rgb(raised), rgb(muted));
        let opaque = |[r, g, b]: [u8; 3]| slint::Color::from_rgb_u8(r, g, b);
        palette.set_count_surface(opaque(fill));
        palette.set_count_text(opaque(ink));
    }
}

#[derive(Default)]
struct BackdropCache {
    layers: [Option<Layer>; 2],
}

struct Layer {
    size: (u32, u32, u32),
    image: slint::Image,
}

impl BackdropCache {
    fn lookup(
        &mut self,
        width: i32,
        height: i32,
        scale: f32,
        sidebar: bool,
        render: impl FnOnce(u32, u32, &mut [u8]) -> bool,
    ) -> slint::Image {
        if width <= 0 || height <= 0 || !scale.is_finite() || scale <= 0. {
            return slint::Image::default();
        }
        let (w, h) = (width as u32, height as u32);
        let size = (w, h, scale.to_bits());
        let slot = &mut self.layers[usize::from(sidebar)];
        if let Some(layer) = slot
            && layer.size == size
        {
            return layer.image.clone();
        }
        // Never allocate an unbounded surface during a transient layout.
        // Above 8K, the flat compiled paint remains the safe fallback.
        if u64::from(w) * u64::from(h) > 8192 * 4320 {
            return slint::Image::default();
        }
        let mut pixels = slint::SharedPixelBuffer::<slint::Rgb8Pixel>::new(w, h);
        if !render(w, h, pixels.make_mut_bytes()) {
            return slint::Image::default();
        }
        let image = slint::Image::from_rgb8(pixels);
        *slot = Some(Layer {
            size,
            image: image.clone(),
        });
        image
    }
}

#[cfg(test)]
mod tests {
    use super::BackdropCache;

    #[test]
    fn backdrops_reuse_scroll_frames_and_invalidate_by_surface_size_and_dpi() {
        let mut cache = BackdropCache::default();
        let mut renders = 0;
        for (width, scale, sidebar) in [
            (40, 1., false),
            (30, 1., true),
            (40, 1., false),
            (40, 2., false),
            (41, 2., false),
            (30, 1., true),
        ] {
            let image = cache.lookup(width, 20, scale, sidebar, |w, h, bytes| {
                assert_eq!(bytes.len(), (w * h * 3) as usize);
                renders += 1;
                true
            });
            assert_eq!(image.size().width, width as u32);
        }
        assert_eq!(renders, 4);
    }
}

//! Device-independent coordinates from the live Slint item tree. The same
//! assertions run in the app harness and on the archived 2x captures.
mod choices;
mod scroll;
pub mod desktop;
mod spinner;
pub use spinner::SpinnerInk;
use serde::Deserialize;
use std::collections::BTreeMap;

/// Default sidebar face diameters in logical pixels. Used for both the
/// Slint defaults and the Rust decoder's medium size.
pub const PORTRAIT_ROW: f32 = 52.;
pub const PORTRAIT_COMPACT: f32 = 40.;

/// Match Look.popup-limit, including the hard ceiling in a tall window.
pub fn picker_limit(viewport_height: f32) -> f32 {
    (0.55 * viewport_height).min(340.)
}

/// Use the half-coverage contour for the bounds of an antialiased
/// shape. Project onto the paper-to-ink segment in the renderer's byte
/// space and reject pixels of a different colour, allowing for rounding.
pub fn status_ink(pixel: [u8; 3], paper: [u8; 3], ink: [u8; 3]) -> bool {
    let difference = |v: [u8; 3]| v.into_iter().zip(paper).map(|(a, b)| f32::from(a) - f32::from(b));
    let strength: f32 = difference(ink).map(|d| d * d).sum();
    if strength == 0. {
        return false;
    }
    let dot: f32 = difference(pixel).zip(difference(ink)).map(|(p, d)| p * d).sum();
    let alpha = (dot / strength).min(1.);
    alpha >= 0.5 && difference(pixel).zip(difference(ink)).all(|(p, d)| (p - alpha * d).abs() <= 3.)
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub struct Box2(pub f32, pub f32, pub f32, pub f32);

impl Box2 {
    pub fn right(self) -> f32 {
        self.0 + self.2
    }
    pub fn bottom(self) -> f32 {
        self.1 + self.3
    }
    fn center_y(self) -> f32 {
        self.1 + self.3 / 2.
    }
    pub fn pad(self, gap: f32) -> Self {
        Self(
            self.0 - gap,
            self.1 - gap,
            self.2 + gap * 2.,
            self.3 + gap * 2.,
        )
    }
    /// A cursor index alone is insufficient in a virtual list. Its label
    /// must exist and fit inside the visible area after mapping to the window.
    pub fn shows(self, label: Option<Self>, scale: f32) -> bool {
        scale.is_finite()
            && scale > 0.
            && label.is_some_and(|b| b.2 > 0. && b.3 > 0. && self.inset(b) >= -0.51 / scale)
    }

    /// A filled status dot has a square ink box centered inside its lane
    /// with clear space on both sides, independent of font metrics.
    pub fn status_dot(self, ink: Self, pixels: usize, scale: f32) -> bool {
        let pixel = 1. / scale;
        let area = ink.2 * ink.3 * scale * scale;
        self.shows(Some(ink), scale)
            && ink.2.min(ink.3) >= 6. - pixel * 0.5
            && (ink.2 - ink.3).abs() <= pixel
            && ink.0 >= self.0 + pixel
            && ink.right() <= self.right() - pixel
            && ((ink.0 + ink.2 / 2.) - (self.0 + self.2 / 2.)).abs() <= pixel
            && (ink.center_y() - self.center_y()).abs() <= pixel
            && (0.5..0.95).contains(&(pixels as f32 / area))
    }

    /// Reserve the full Story silhouette even before the first Story arrives.
    /// A separate disclosure needs its own target inside the same row.
    pub fn portrait_disclosure(self, face: Self, fold: Self, outset: f32, scale: f32) -> bool {
        let ring = face.pad(outset);
        let slack = 0.51 / scale;
        outset.is_finite()
            && outset >= 0.
            && face.2 > 0.
            && face.3 > 0.
            && self.shows(Some(ring), scale)
            && self.shows(Some(fold), scale)
            && fold.2 >= 20. - slack
            && fold.3 >= 20. - slack
            && (fold.right() + 2. <= ring.0 + slack
                || ring.right() + 2. <= fold.0 + slack
                || fold.bottom() + 2. <= ring.1 + slack
                || ring.bottom() + 2. <= fold.1 + slack)
    }

    /// A meter moved out of a folded keyboard composer shares the
    /// title's line and leaves a visible gap before the header actions.
    pub fn beside_title(self, title: Self, actions: Self, scale: f32) -> bool {
        let epsilon = 0.51 / scale;
        scale.is_finite()
            && scale > 0.
            && self.2 > 0.
            && self.3 > 0.
            && (self.center_y() - title.center_y()).abs() <= epsilon
            && self.0 - title.right() >= 8. - epsilon
            && actions.0 - self.right() >= 8. - epsilon
    }

    /// A compressed split still needs a visible status and two distinct
    /// pointer targets. Exclude any part hidden outside the pane clip.
    pub fn split_header(self, warning: Self, library: Self, menu: Self) -> bool {
        warning.2 >= 10.
            && warning.3 >= 10.
            && [warning, library, menu]
                .iter()
                .all(|b| b.0 >= self.0 - 0.5 && b.right() <= self.right() + 0.5)
            && [library, menu].iter().all(|b| b.2 >= 24. && b.3 >= 24.)
            && warning.right() + 2. <= library.0 + 0.5
            && library.right() + 2. <= menu.0 + 0.5
    }

    /// The bundled mono face advances six tenths of an em per
    /// unshaped ASCII glyph. A readout needs its entire advance.
    pub fn fits_mono_ascii(self, glyphs: usize, em: f32) -> bool {
        self.3 > 0.
            && glyphs > 0
            && em.is_finite()
            && em > 0.
            && self.2 + 0.5 >= glyphs as f32 * em * 0.6
    }

    fn inset(self, child: Self) -> f32 {
        (child.0 - self.0)
            .min(child.1 - self.1)
            .min(self.right() - child.right())
            .min(self.bottom() - child.bottom())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Frame {
    pub scene: String,
    pub theme: String,
    pub layout: String,
    pub device_scale: f32,
    pub scale: f32,
    pub frame: u64,
    pub items: BTreeMap<String, Box2>,
    pub pane: String,
    pub stroke: f32,
    pub header: f32,
}

impl Frame {
    pub fn item(&self, id: &str) -> Option<Box2> {
        let key = if id.ends_with(':') {
            format!("{id}{}", self.pane)
        } else {
            id.to_owned()
        };
        self.items
            .get(&key)
            .copied()
            .filter(|b| b.2 > 0. && b.3 > 0.)
    }

    // Reported coordinates are absolute, so use the actual title center.
    // A workspace with a tab strip can start well below the window origin.
    fn check_header(
        &self,
        title: Box2,
        note: Option<Box2>,
        screen: Box2,
        errors: &mut Vec<String>,
    ) {
        let epsilon = 0.51 / self.device_scale;
        let level = |b: Box2| {
            (b.center_y() - title.center_y()).abs() <= epsilon
                && b.3 <= self.header + epsilon
                && screen.inset(b) >= -epsilon
        };
        if title.3 + epsilon < 13. * self.scale * 1.2 || !level(title) {
            errors.push(format!(
                "header name outside its scaled line at {}×: {title:?}",
                self.scale
            ));
        }
        if self.item("header-sidebar-toggle:").is_some() {
            errors.push("sidebar toggle duplicates the navigation rail in the chat header".into());
        }
        let mut end = title.right();
        if let Some(note) = note {
            if note.3 + epsilon < 10.5 * self.scale * 1.2
                || !level(note)
                || note.0 < end + 8. - epsilon
            {
                errors.push(format!(
                    "header subtitle must sit beside the name: {title:?} vs {note:?}"
                ));
            }
            end = note.right();
        }
        // The policy chip and the set of visible actions vary independently.
        // Keep the text gutter even when the first pill has no caption.
        let mut gap = 8.;
        for (id, after) in [
            ("composer-meter:", 8.),
            ("header-policy:", 8.),
            ("composer-model:", 4.),
            ("pane-skills:", 4.),
            ("pane-artifacts:", 2.),
            ("chat-menu:", 0.),
        ] {
            if let Some(item) = self.item(id) {
                if !level(item) || item.0 < end + gap - epsilon {
                    errors.push(format!(
                        "header {id} off center or before x={}: {item:?}",
                        end + gap
                    ));
                }
                end = item.right();
                gap = after;
            }
        }
    }

    pub fn faults(&self, width: f32, height: f32) -> Vec<String> {
        let mut errors = vec![];
        let screen = Box2(0., 0., width, height);
        let epsilon = 0.51 / self.device_scale;
        let mut require = |name: &str| {
            let b = self.item(name);
            if b.is_none() {
                errors.push(format!("missing visible {name}"));
            } else if b.is_some_and(|b| screen.inset(b) < -epsilon) {
                errors.push(format!("{name} escapes the screen: {b:?}"));
            }
            b
        };
        if self.scene == "picker" {
            if let Some(picker) = require("model-picker")
                && picker.3 > picker_limit(height) + epsilon
            {
                errors.push(format!(
                    "model picker height {:.1} exceeds {:.1}px at a window height of {height}",
                    picker.3,
                    picker_limit(height)
                ));
            }
            if let Some(menu) = self.item("model-picker") {
                let top = menu.1 + 6.;
                let bottom = menu.bottom() - 6.;
                for (key, row) in &self.items {
                    if key.starts_with("composer-model-choice:")
                        && row.bottom() > top + epsilon
                        && row.1 < bottom - epsilon
                        && (row.1 < top - epsilon || row.bottom() > bottom + epsilon)
                    {
                        errors.push(format!(
                            "keyboard preview clips {key} at {row:?} in {menu:?}"
                        ));
                    }
                }
            }
            return errors;
        }
        if self.scene == "tooltip" {
            require("tooltip-overlay");
            return errors;
        }
        let title = require("pane-name:");
        let subtitle = if self.scale >= 1.5 {
            require("pane-subtitle:")
        } else {
            self.item("pane-subtitle:")
        };
        let surface = require("composer-surface:");
        let lane = require("row:trip-end");
        let new_chat = require("sidebar-new-chat");
        let search = require("sidebar-search-box");
        let avatar = require("sidebar-avatar:rachel");
        let row = require("row-Rachel");
        // The dense fixture keeps the agent busy while the draft grows.
        let action = require("composer-stop");
        let attach = require("composer-attach");
        let editor = require("composer-editor");
        if self.scene == "workspace" {
            require("composer-model:");
        }
        if self.item("composer-send").is_some() {
            errors.push("unexpected Send button".into());
        }
        if let Some(label) = title {
            self.check_header(label, subtitle, screen, &mut errors);
        }
        if let Some(outer) = surface {
            if let Some(text) = editor {
                if text.2 < 48. - epsilon || outer.inset(text) < -epsilon {
                    errors.push(format!("missing draft space: {text:?} in {outer:?}"));
                }
                for key in [action, attach].into_iter().flatten() {
                    if text.right().min(key.right()) - text.0.max(key.0) > epsilon
                        && text.bottom().min(key.bottom()) - text.1.max(key.1) > epsilon
                    {
                        errors.push(format!("draft overlaps key: {text:?} vs {key:?}"));
                    }
                }
            }
            for (name, child) in [("action", action), ("attach", attach)] {
                if let Some(inner) = child {
                    let gap = outer.inset(inner) - self.stroke;
                    if gap < 4. - epsilon {
                        errors.push(format!(
                            "{name} clearance {gap:.2}px after stroke, needs 4px"
                        ));
                    }
                }
            }
            if let Some(column) = lane {
                let left = (outer.0 - column.0).abs();
                let right = (outer.right() - column.right()).abs();
                if left.max(right) > 1. + epsilon {
                    errors.push(format!(
                        "column alignment differs by {left:.2}px left and {right:.2}px right"
                    ));
                }
            }
        }
        if let (Some(a), Some(r)) = (avatar, row) {
            let gap = r.inset(a.pad(3.));
            if gap < 2. - epsilon {
                errors.push(format!(
                    "Story ring clearance {gap:.2}px inside clipped row, needs 2px"
                ));
            }
        }
        if self.item("rail-new-chat").is_some() {
            errors.push("duplicate New chat on navigation rail".into());
        }
        if let (Some(button), Some(field)) = (new_chat, search) {
            for (name, rect) in [("New chat", button), ("search", field)] {
                let gap = (self.header - rect.bottom() - self.stroke).min(rect.1);
                if gap < 2. - epsilon || rect.3 < 32. - epsilon {
                    errors.push(format!("{name} header clearance {gap:.2}px or target height {:.2}px is too small", rect.3));
                }
            }
            if (button.2 - button.3).abs() > epsilon {
                errors.push(format!("New chat must be square: {button:?}"));
            }
            if (field.center_y() - button.center_y()).abs() > epsilon
                || button.0 - field.right() < 6. - epsilon
            {
                errors.push(format!(
                    "search and New chat must share a row: {field:?} {button:?}"
                ));
            }
        }
        errors
    }
}

/// A frame can briefly pair the previous surface with the next text.
/// Ignore isolated noise by using the fourth darkest and lightest samples.
/// This is a visibility check on a tightly bounded, single-label crop. The
/// stricter static foreground requirements apply to the original tokens.
pub fn ink_ratio(pixels: impl Iterator<Item = crate::color::Rgb>) -> f64 {
    let mut luma = pixels
        .map(|p| crate::color::contrast(p, [0; 3]))
        .collect::<Vec<_>>();
    if luma.len() < 8 {
        return 1.;
    }
    luma.sort_unstable_by(f64::total_cmp);
    luma[luma.len() - 4] / luma[3]
}

/// Ordered native navigation targets in window coordinates. The rail may
/// have a scrolling body in very short windows. This check is for the
/// sizes that can show the entire registered catalog at once.
pub fn rail_targets(rail: Box2, buttons: &[(&str, Box2)]) -> Result<(), String> {
    if buttons.is_empty()
        || ![rail.0, rail.1, rail.2, rail.3]
            .into_iter()
            .all(f32::is_finite)
    {
        return Err("expected navigation buttons in a finite activity bar".into());
    }
    let mut last: Option<(&str, Box2)> = None;
    for &(name, rect) in buttons {
        let Box2(x, y, width, height) = rect;
        if ![x, y, width, height].iter().all(|x| x.is_finite())
            || width < 24.
            || height < 24.
            || rail.inset(rect) < -0.01
        {
            return Err(format!(
                "{name} {rect:?} needs a 24 px target inside {rail:?}"
            ));
        }
        if let Some((previous, above)) = last {
            let gap = y - above.bottom();
            if gap < 1.99 {
                return Err(format!(
                    "{previous} ends at {:.1}, {name} starts at {y:.1}, gap {gap:.1} px needs >= 2 px",
                    above.bottom()
                ));
            }
        }
        last = Some((name, rect));
    }
    Ok(())
}

/// Capture one sibling per badge in the same frame. Comparing extrema (not
/// just neighbours or distances to the first icon) bounds every pair.
pub const RAIL_BADGES: [i32; 4] = [0, 7, 17, 999];

pub fn rail_aligned(rail: Box2, icons: [(i32, Box2); 4]) -> bool {
    let center = rail.0 + rail.2 / 2.;
    if !center.is_finite() || rail.2 <= 0. {
        return false;
    }
    let (mut left, mut right) = (center, center);
    for (expected, (badge, icon)) in RAIL_BADGES.into_iter().zip(icons) {
        let x = icon.0 + icon.2 / 2.;
        if badge != expected || !x.is_finite() || icon.2 <= 0. || !icon.3.is_finite()
            || icon.3 <= 0. || !icon.1.is_finite() {
            return false;
        }
        left = left.min(x);
        right = right.max(x);
    }
    right - left <= 0.5
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_activity_bar_rejects_inverted_rows_even_if_both_fit_individually() {
        let frame = Box2(42., 16., 56., 408.);
        let dashboards = ("dashboards", Box2(46., 296., 48., 40.));
        let voice = |y| ("voice", Box2(46., y, 48., 40.));
        assert!(rail_targets(frame, &[]).is_err());
        assert!(rail_targets(frame, &[dashboards, voice(292.)]).is_err());
        assert!(rail_targets(frame, &[dashboards, voice(337.)]).is_err());
        assert!(rail_targets(frame, &[dashboards, voice(338.)]).is_ok());
        assert!(rail_targets(frame, &[dashboards, voice(385.)]).is_err());
        assert!(rail_targets(frame, &[dashboards, voice(f32::NAN)]).is_err());
    }

    #[test]
    fn the_picker_caps_short_and_tall_viewports() {
        assert_eq!(picker_limit(600.), 330.);
        assert_eq!(picker_limit(850.), 340.);
    }

    #[test]
    fn the_small_log_keeps_a_short_prompt_and_its_time_readable() {
        let clipped = Box2(350., 82., 25., 16.);
        let complete = Box2(334., 82., 57., 16.);
        for (glyphs, em) in [(5, 15.), (8, 11.)] {
            assert!(!clipped.fits_mono_ascii(glyphs, em));
            assert!(complete.fits_mono_ascii(glyphs, em));
        }
    }

    #[test]
    fn narrow_header_rejects_lost_warnings_and_colliding_actions() {
        let pane = Box2(0., 40., 100., 30.);
        let warning = Box2(23., 8., 14., 14.);
        let library = Box2(39., 2., 28., 28.);
        let menu = Box2(69., 2., 28., 28.);
        assert!(pane.split_header(warning, library, menu));
        assert!(!pane.split_header(Box2(35., 2., 0., 12.), library, menu));
        assert!(!pane.split_header(warning, Box2(39., 2., 51., 28.), menu));
    }

    #[test]
    fn keyboard_meter_must_clear_both_neighbours_and_share_the_title_baseline() {
        let title = Box2(10., 8., 100., 20.);
        let actions = Box2(300., 4., 90., 28.);
        assert!(Box2(118., 8., 174., 20.).beside_title(title, actions, 2.));
        for bad in [
            Box2(118., 0., 174., 20.),
            Box2(114., 8., 178., 20.),
            Box2(118., 8., 176., 20.),
            Box2(118., 8., 0., 20.),
        ] {
            assert!(!bad.beside_title(title, actions, 2.));
        }
    }

    #[test]
    fn virtual_selection_needs_a_visible_label() {
        let viewport = Box2(8., 150., 310., 160.);
        assert!(!viewport.shows(None, 2.));
        assert!(!viewport.shows(Some(Box2(20., 300., 250., 20.)), 2.));
        assert!(!viewport.shows(Some(Box2(20., 149.5, 250., 20.)), 2.));
        assert!(viewport.shows(Some(Box2(20., 290., 250., 20.)), 2.));
    }

    #[test]
    fn a_mixed_palette_does_not_pass_the_intermediate_frame_gate() {
        let fill = std::iter::repeat_n([43, 42, 37], 100);
        let dark = std::iter::repeat_n([25, 22, 19], 16);
        let light = std::iter::repeat_n([245, 242, 234], 16);
        assert!(ink_ratio(fill.clone().chain(dark).chain(light.clone().take(3))) < 3.);
        assert!(ink_ratio(fill.chain(light)) >= 4.5);
    }

    #[test]
    fn the_frame_audit_rejects_contacts_even_if_a_theme_has_good_contrast() {
        let fixture = serde_json::json!({
            "scene":"workspace","theme":"sample","layout":"wide","deviceScale":2,"scale":1,
            "frame":1,"pane":"a","stroke":2,"header":42,
            "items":{
                "pane-name:a":[340,12,65,18],"pane-subtitle:a":[421,12,134,18],
                "header-policy:a":[563,11,88,20],"composer-model:a":[659,5,148,32],
                "pane-skills:a":[813,7,60,28],
                "pane-artifacts:a":[877,7,101,28],"chat-menu:a":[984,5,32,32],
                "composer-surface:a":[400,700,600,60],"row:trip-end":[400,422,600,100],
                "sidebar-new-chat":[216,5,32,32],"sidebar-search-box":[8,5,202,32],
                "sidebar-avatar:rachel":[12,127,44,44],"row-Rachel":[4,120,248,60],
                "composer-editor":[460,710,180,40],"composer-attach":[408,710,40,40],"composer-stop":[952,710,40,40]
            }
        });
        let mut f: Frame = serde_json::from_value(fixture).unwrap();
        let issues = f.faults(1360., 850.);
        assert!(
            issues.is_empty(),
            "the inline policy layout must pass: {issues:?}"
        );
        for (item, axis, shift, label) in [
            ("pane-subtitle:a", 1, -4., "subtitle"),
            ("pane-subtitle:a", 1, 20., "subtitle"),
            ("pane-subtitle:a", 0, -17., "subtitle"),
            ("pane-subtitle:a", 2, 9., "header"),
            ("header-policy:a", 0, 10., "header"),
            ("pane-skills:a", 1, 3., "header"),
            ("pane-artifacts:a", 2, 10., "header"),
            ("composer-model:a", 1, -4., "header composer-model"),
            ("composer-model:a", 2, 8., "header pane-skills"),
            ("composer-stop", 0, 6., "clearance"),
            ("composer-editor", 2, -170., "draft space"),
            ("composer-editor", 0, -26., "draft overlaps"),
            ("composer-surface:a", 2, 32., "column"),
            ("sidebar-new-chat", 1, 7., "header"),
            ("sidebar-new-chat", 2, 12., "square"),
            ("sidebar-search-box", 2, 5., "search"),
            ("sidebar-search-box", 1, 54., "search"),
            ("sidebar-avatar:rachel", 1, -6., "Story"),
        ] {
            let mut rect = f.items[item];
            match axis {
                0 => rect.0 += shift,
                1 => rect.1 += shift,
                _ => rect.2 += shift,
            }
            let previous = f.items.insert(item.into(), rect).unwrap();
            assert!(
                f.faults(1360., 850.).iter().any(|m| m.contains(label)),
                "{label}"
            );
            f.items.insert(item.into(), previous);
        }
    }
}

//! Two chats side by side on one canvas: each transcript shows the theme at its own offset.
use i_slint_core::{item_tree::ItemRc, window::WindowInner};
use serde_json::{Value, json};
use slint::ComponentHandle;

use super::super::Case;
use super::{Tree, bounds};
use crate::e2e::within;
use crate::{AppWindow, headless};

/// In a split, pixels inside each transcript must be sampled at that
/// transcript's offset on the single canvas. The divider is excluded.
pub(in crate::e2e::visual_matrix) fn split(case: &Case, w: &AppWindow) -> Result<Value, String> {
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

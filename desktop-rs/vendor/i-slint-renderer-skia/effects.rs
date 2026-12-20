//! Optional paint hooks for a window. A weak adapter key keeps popups and
//! replacement windows independent, including when an address is reused.
use super::{Rc, Weak, Window, WindowAdapter, WindowInner};
pub use skia_safe as skia;
use std::cell::RefCell;

/// A window background and the opacity of the scene it underlies.
pub struct Background {
    pub shader: skia::Shader,
    pub opacity: f32,
}

impl Background {
    pub fn draw(&self, canvas: &skia::Canvas) {
        canvas.draw_paint(skia::Paint::default().set_shader(self.shader.clone()));
    }

    pub fn finish(&self, canvas: &skia::Canvas) {
        // Scale premultiplied RGB and alpha together, after all backdrop
        // sampling and source-over drawing. No additional full-size layer.
        if self.opacity < 1.0 {
            let mut mask = skia::Paint::default();
            mask.set_blend_mode(skia::BlendMode::DstIn);
            mask.set_alpha_f(self.opacity.clamp(0.0, 1.0));
            canvas.draw_paint(&mask);
        }
    }
}

pub trait Effects {
    /// Return a full-window shader when the effect is active.
    fn background(&self, canvas: &skia::Canvas, presenting: bool) -> Option<Background>;
    /// The size, radii (clockwise from top left) and blur are in physical pixels.
    fn backdrop(
        &self,
        canvas: &skia::Canvas,
        bounds: skia::Rect,
        radii: [f32; 4],
        blur: f32,
    ) -> Option<skia::ImageFilter>;
}

type Entry = (Weak<dyn WindowAdapter>, Rc<dyn Effects>);
thread_local! {
    static WINDOWS: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
}

pub fn set(window: &Window, effects: Option<Rc<dyn Effects>>) {
    let key = Rc::downgrade(&WindowInner::from_pub(window).window_adapter());
    WINDOWS.with_borrow_mut(|list| {
        list.retain(|(w, _)| w.strong_count() != 0 && !w.ptr_eq(&key));
        if let Some(effects) = effects {
            list.push((key, effects));
        }
    });
    window.request_redraw();
}

pub(super) fn get(window: &Window) -> Option<Rc<dyn Effects>> {
    let key = Rc::downgrade(&WindowInner::from_pub(window).window_adapter());
    WINDOWS.with_borrow(|list| {
        list.iter()
            .find(|(w, _)| w.ptr_eq(&key))
            .map(|(_, e)| e.clone())
    })
}

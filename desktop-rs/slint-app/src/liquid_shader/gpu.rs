//! Skia keeps both the background and each filtered layer on the window's
//! own device. No texture readback or independent animation thread.
use super::{AppWindow, ComponentHandle, IDLE, LiquidPrism, STILL_PHASE, WORKING, fields};
use crate::{ChatLook, Palette};
use i_slint_renderer_skia::effects::{self, Effects, skia};
use skia::{
    Canvas, FilterMode, ImageFilter, Matrix, RuntimeEffect, image_filters as filters,
    runtime_effect::RuntimeShaderBuilder as Builder,
};
use std::{cell::Cell, rc::Rc, time::Instant};

struct Programs {
    field: RuntimeEffect,
    lens: RuntimeEffect,
    pyramid: [ImageFilter; 3],
}

impl Programs {
    fn compile() -> Result<Self, String> {
        let kawase = RuntimeEffect::make_for_shader(include_str!("kawase.sksl"), None)?;
        let frost = |levels| Self::frost(&kawase, levels).ok_or("invalid blur filter");
        Ok(Self {
            field: RuntimeEffect::make_for_shader(include_str!("field.sksl"), None)?,
            lens: RuntimeEffect::make_for_shader(include_str!("lens.sksl"), None)?,
            pyramid: [frost(1)?, frost(2)?, frost(3)?],
        })
    }

    fn frost(kawase: &RuntimeEffect, levels: usize) -> Option<ImageFilter> {
        let mut input = None;
        for up in [false, true] {
            let mut pass = Builder::new(kawase.clone());
            pass.set_uniform_float("up", &[if up { 1. } else { 0. }])
                .ok()?;
            for _ in 0..levels {
                if !up {
                    input = Some(filters::matrix_transform(
                        &Matrix::scale((0.5, 0.5)),
                        FilterMode::Linear,
                        input,
                    )?);
                }
                input = Some(filters::runtime_shader_with_options(
                    &pass, 1., "source", input, false,
                )?);
                if up {
                    input = Some(filters::matrix_transform(
                        &Matrix::scale((2., 2.)),
                        FilterMode::Linear,
                        input,
                    )?);
                }
            }
        }
        input
    }
}

thread_local! {
    static PROGRAMS: Option<Rc<Programs>> = Programs::compile().map(Rc::new)
        .map_err(|e| eprintln!("Liquid shader unavailable: {e}")).ok();
}

#[derive(Clone, Copy)]
struct Spring {
    x: f32,
    v: f32,
}

impl Spring {
    fn step(&mut self, target: f32, dt: f32, omega: f32) -> f32 {
        // Exact solution of x'' + 2ωx' + ω²(x-target) = 0. Retarget
        // without dropping velocity when work starts or stops mid-frame.
        let delta = self.x - target;
        let b = self.v + omega * delta;
        let decay = (-omega * dt).exp();
        self.x = target + (delta + b * dt) * decay;
        self.v = (self.v - omega * b * dt) * decay;
        self.x
    }
}

#[derive(Clone, Copy)]
struct Clock {
    last: Instant,
    phase: f64,
    energy: Spring,
    blend: Spring,
}

struct Scene {
    window: slint::Weak<AppWindow>,
    programs: Rc<Programs>,
    theme: f32,
    previous: f32,
    previous_base: [f32; 3],
    clock: Cell<Clock>,
    announced: Cell<bool>,
}

fn index(id: &str) -> Option<f32> {
    if id == "liquid-prism" {
        return Some(0.);
    }
    fields::THEMES
        .iter()
        .position(|(key, _)| *key == id)
        .map(|i| (i + 1) as f32)
}

pub(super) fn install(window: &AppWindow, old: &str, id: &str, old_color: slint::Color) {
    let prism = window.global::<LiquidPrism>();
    let Some(theme) = index(id) else {
        effects::set(window.window(), None);
        prism.set_gpu(false);
        return;
    };
    let previous = index(old).unwrap_or(theme);
    // Use the displayed canvas, including any personal colour override.
    let previous_base =
        [old_color.red(), old_color.green(), old_color.blue()].map(|x| f32::from(x) / 255.);
    let programs = PROGRAMS.with(Clone::clone);
    let Some(programs) = programs else { return };
    let animate = prism.get_gpu() && !window.global::<ChatLook>().get_reduced_motion();
    let clock = Clock {
        last: Instant::now(),
        phase: STILL_PHASE.into(),
        energy: Spring { x: IDLE, v: 0. },
        blend: Spring {
            x: if animate { 0. } else { 1. },
            v: 0.,
        },
    };
    effects::set(
        window.window(),
        Some(Rc::new(Scene {
            window: window.as_weak(),
            programs,
            theme,
            previous,
            previous_base,
            clock: Cell::new(clock),
            announced: Cell::new(prism.get_gpu()),
        })),
    );
}

impl Scene {
    fn shader(&self, window: &AppWindow) -> Option<effects::Background> {
        let prism = window.global::<LiquidPrism>();
        let size = window.window().size();
        if size.width == 0 || size.height == 0 {
            return None;
        }
        let mut clock = self.clock.get();
        let now = Instant::now();
        let elapsed = now.duration_since(clock.last).as_secs_f32();
        let dt = elapsed.min(0.067);
        clock.last = now;
        if window.global::<ChatLook>().get_reduced_motion() {
            clock.phase = STILL_PHASE.into();
            clock.energy = Spring { x: 0., v: 0. };
            clock.blend = Spring { x: 1., v: 0. };
        } else if window.get_prism_running() {
            clock
                .energy
                .step(if prism.get_working() { WORKING } else { IDLE }, dt, 7.);
            clock.phase += f64::from(dt);
            // A slow frame must not prolong the palette transition. Only
            // the continuous field limits steps after a pause or suspension.
            if clock.blend.step(1., elapsed, 22.) > 0.999 {
                clock.blend = Spring { x: 1., v: 0. };
            }
        }
        self.clock.set(clock);
        let color = window.global::<Palette>().get_window();
        let frame = FieldFrame {
            physical: [size.width as f32, size.height as f32],
            scale: window.window().scale_factor(),
            base: [color.red(), color.green(), color.blue()].map(|x| f32::from(x) / 255.),
            theme: self.theme,
            previous: self.previous,
            previous_base: self.previous_base,
            blend: clock.blend.x,
            energy: clock.energy.x,
            time: clock.phase as f32,
            chat: window.get_surface() == "chats" && !window.get_selected_name().is_empty(),
        };
        Self::compose(&self.programs.field, &frame, window.get_window_opacity())
    }

    fn compose(
        effect: &RuntimeEffect,
        frame: &FieldFrame,
        opacity: f32,
    ) -> Option<effects::Background> {
        Some(effects::Background {
            shader: frame.shader(effect)?,
            opacity,
        })
    }
}

struct FieldFrame {
    physical: [f32; 2],
    scale: f32,
    base: [f32; 3],
    theme: f32,
    previous: f32,
    previous_base: [f32; 3],
    blend: f32,
    energy: f32,
    time: f32,
    chat: bool,
}

impl FieldFrame {
    fn shader(&self, effect: &RuntimeEffect) -> Option<skia::Shader> {
        // draw_paint uses physical coordinates. Convert both axes to points
        // here and the fragment to points in SkSL, exactly once.
        let size = self.physical.map(|v| (v / self.scale).max(1.));
        let mut b = Builder::new(effect.clone());
        b.set_uniform_float("size", &size).ok()?;
        b.set_uniform_float("base", &self.base).ok()?;
        b.set_uniform_float("previousBase", &self.previous_base)
            .ok()?;
        for (name, value) in [
            ("displayScale", self.scale),
            ("ribCount", super::rib_count(size[0])),
            ("chatLight", if self.chat { 1. } else { 0. }),
            ("theme", self.theme),
            ("previous", self.previous),
            ("blend", self.blend),
            ("energy", self.energy.clamp(0., 1.)),
            ("time", self.time),
        ] {
            b.set_uniform_float(name, &[value]).ok()?;
        }
        b.make_shader(&Matrix::default())
    }
}

impl Effects for Scene {
    fn background(&self, canvas: &Canvas, presenting: bool) -> Option<effects::Background> {
        let window = self.window.upgrade()?;
        let gpu = window.global::<LiquidPrism>().get_gpu();
        if !presenting {
            // A raster screenshot must not switch the live window to fallback.
            return (gpu && self.announced.get())
                .then(|| self.shader(&window))
                .flatten();
        }
        let shader = canvas
            .recording_context()
            .and_then(|_| self.shader(&window));
        let active = shader.is_some();
        if self.announced.replace(active) != active {
            // Do not mutate bindings during the component traversal.
            let weak = self.window.clone();
            let theme = self.theme;
            slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                if let Some(w) = weak.upgrade() {
                    let prism = w.global::<LiquidPrism>();
                    if index(&prism.get_theme()) == Some(theme) {
                        prism.set_gpu(active);
                        if !active {
                            prism.invoke_settle();
                        }
                    }
                }
            });
        }
        // Slint still owns the opacity group until the queued GPU flag
        // change. Do not paint a second background during that handoff.
        shader.filter(|_| gpu)
    }

    fn backdrop(
        &self,
        canvas: &Canvas,
        bounds: skia::Rect,
        radii: [f32; 4],
        blur: f32,
    ) -> Option<ImageFilter> {
        let w = self.window.upgrade()?;
        let scale = w.window().scale_factor();
        let size = [bounds.width(), bounds.height()];
        let bevel = (blur * 1.8).min(size[0].min(size[1]) * 0.42);
        if bevel < 1. {
            return None;
        }
        let (x, y) = crate::platform::desktop::last_pointer_pos();
        let (x, y) = if x < 0. || y < 0. || w.global::<ChatLook>().get_reduced_motion() {
            (-10000., -10000.)
        } else {
            (x, y)
        };
        let point = canvas
            .local_to_device_as_3x3()
            .invert()?
            .map_point((x as f32, y as f32));
        let mut b = Builder::new(self.programs.lens.clone());
        b.set_uniform_float("size", &size).ok()?;
        b.set_uniform_float("corners", &radii).ok()?;
        b.set_uniform_float("bevel", &[bevel]).ok()?;
        b.set_uniform_float(
            "light",
            &[if w.global::<Palette>().get_light() {
                1.
            } else {
                0.
            }],
        )
        .ok()?;
        b.set_uniform_float("pointer", &[point.x, point.y]).ok()?;
        let levels = if blur / scale < 5. {
            1
        } else if blur / scale < 10. {
            2
        } else {
            3
        };
        // Both inputs read the same live layer. Blurring the refracted
        // sample first would erase the narrow spectral fringe and glyphs.
        let edge = filters::runtime_shader_with_options(&b, bevel.ceil(), "source", None, false)?;
        filters::blend(
            skia::BlendMode::SrcOver,
            self.programs.pyramid[levels - 1].clone(),
            edge,
            None,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compile_materials_and_pyramid() {
        Programs::compile().unwrap();
    }

    fn raster(shader: skia::Shader, size: (i32, i32)) -> skia::Data {
        let mut surface = skia::surfaces::raster_n32_premul(size).unwrap();
        surface
            .canvas()
            .draw_paint(skia::Paint::default().set_shader(shader));
        surface
            .image_snapshot()
            .encode(None, skia::EncodedImageFormat::PNG, None)
            .unwrap()
    }

    #[test]
    fn every_field_draws_and_crossfades() {
        let programs = Programs::compile().unwrap();
        let mut frame = FieldFrame {
            physical: [160., 100.],
            scale: 2.,
            base: [0.02, 0.03, 0.05],
            previous_base: [0.02, 0.03, 0.05],
            theme: 0.,
            previous: 0.,
            blend: 1.,
            time: STILL_PHASE,
            energy: IDLE,
            chat: false,
        };
        let draw = |f: &FieldFrame| raster(f.shader(&programs.field).unwrap(), (160, 100));
        let mut images = std::collections::HashSet::new();
        let mut previous = draw(&frame);
        images.insert(previous.as_bytes().to_vec());
        for (key, _) in fields::THEMES {
            frame.theme = index(key).unwrap();
            let theme = clarp_core::reading_theme::effective(key);
            let color = crate::view::color(theme["window"].as_str().unwrap()).unwrap();
            frame.base = [color.red(), color.green(), color.blue()].map(|v| f32::from(v) / 255.);
            frame.blend = 1.;
            let current = draw(&frame);
            assert!(images.insert(current.as_bytes().to_vec()), "{key}");
            if frame.theme >= index("lava-lamp").unwrap() {
                frame.energy = WORKING;
                assert_ne!(draw(&frame).as_bytes(), current.as_bytes(), "{key} energy");
                frame.energy = IDLE;
                frame.time = STILL_PHASE + 0.6;
                assert_ne!(draw(&frame).as_bytes(), current.as_bytes(), "{key} motion");
                frame.time = STILL_PHASE;
            }
            frame.blend = 0.;
            assert_eq!(draw(&frame).as_bytes(), previous.as_bytes(), "{key}");
            frame.blend = 0.5;
            let middle = draw(&frame);
            assert_ne!(middle.as_bytes(), current.as_bytes(), "{key}");
            assert_ne!(middle.as_bytes(), previous.as_bytes(), "{key}");
            frame.previous = frame.theme;
            frame.previous_base = frame.base;
            previous = current;
        }
    }

    #[test]
    fn window_opacity_premultiplies_the_complete_scene_once() {
        let programs = Programs::compile().unwrap();
        let frame = FieldFrame {
            physical: [96., 64.],
            scale: 1.,
            base: [0.02, 0.03, 0.05],
            previous_base: [0.02, 0.03, 0.05],
            theme: index("orbital-rings").unwrap(),
            previous: index("arctic-prism").unwrap(),
            blend: 0.5,
            time: STILL_PHASE,
            energy: IDLE,
            chat: true,
        };
        let draw = |opacity| {
            let scene = Scene::compose(&programs.field, &frame, opacity).unwrap();
            let mut surface = skia::surfaces::raster_n32_premul((96, 64)).unwrap();
            let canvas = surface.canvas();
            canvas.clear(skia::Color::TRANSPARENT);
            scene.draw(canvas);
            // Include translucent chrome as well as exposed field pixels.
            let mut paint = skia::Paint::default();
            paint.set_color(skia::Color::from_argb(160, 255, 210, 140));
            canvas.draw_rect(skia::Rect::from_wh(32., 32.), &paint);
            scene.finish(canvas);
            canvas.peek_pixels().unwrap().bytes().unwrap().to_vec()
        };
        let opaque = draw(1.);
        let opaque = opaque.as_chunks::<4>().0;
        assert!(opaque.iter().all(|p| p[3] == 255));
        assert!(opaque[32 * 96..].iter().any(|p| p[0] > 60));
        for opacity in [0.99, 0.95, 0.85, 0.80] {
            let pixels = draw(opacity);
            for (pixel, reference) in pixels.as_chunks::<4>().0.iter().zip(opaque) {
                assert!(pixel[..3].iter().all(|&c| c <= pixel[3]));
                for (&actual, &full) in pixel.iter().zip(reference) {
                    assert!(actual.abs_diff((f32::from(full) * opacity).round() as u8) <= 1);
                }
            }
        }
    }

    #[test]
    fn critical_motion_is_frame_rate_independent() {
        let mut a = Spring { x: IDLE, v: 0. };
        let mut b = a;
        for _ in 0..60 {
            a.step(WORKING, 1. / 60., 7.);
        }
        for _ in 0..120 {
            b.step(WORKING, 1. / 120., 7.);
        }
        assert!((a.x - b.x).abs() < 0.00001 && a.x < WORKING && a.x > 0.84);
    }
}

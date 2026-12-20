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

pub(super) fn install(window: &AppWindow, old: &str, id: &str) {
    let prism = window.global::<LiquidPrism>();
    let Some(theme) = index(id) else {
        effects::set(window.window(), None);
        prism.set_gpu(false);
        return;
    };
    let previous = index(old).unwrap_or(theme);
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
            clock: Cell::new(clock),
            announced: Cell::new(prism.get_gpu()),
        })),
    );
}

impl Scene {
    fn shader(&self, window: &AppWindow) -> Option<skia::Shader> {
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
            clock.energy = Spring { x: IDLE, v: 0. };
            clock.blend = Spring { x: 1., v: 0. };
        } else if window.get_prism_running() {
            let e = clock
                .energy
                .step(if prism.get_working() { WORKING } else { IDLE }, dt, 7.);
            clock.phase += f64::from(dt * (0.55 + 0.76 * e));
            // A slow frame must not prolong the palette transition. Only
            // the continuous field limits steps after a pause or suspension.
            if clock.blend.step(1., elapsed, 22.) > 0.999 {
                clock.blend = Spring { x: 1., v: 0. };
            }
        }
        self.clock.set(clock);
        let color = window.global::<Palette>().get_window();
        let mut b = Builder::new(self.programs.field.clone());
        b.set_uniform_float("size", &[size.width as f32, size.height as f32])
            .ok()?;
        b.set_uniform_float(
            "base",
            &[color.red(), color.green(), color.blue()].map(|x| f32::from(x) / 255.),
        )
        .ok()?;
        for (name, value) in [
            ("theme", self.theme),
            ("previous", self.previous),
            ("blend", clock.blend.x),
            ("energy", clock.energy.x),
            ("time", clock.phase as f32),
        ] {
            b.set_uniform_float(name, &[value]).ok()?;
        }
        b.make_shader(&Matrix::default())
    }
}

impl Effects for Scene {
    fn background(&self, canvas: &Canvas, presenting: bool) -> Option<skia::Shader> {
        let window = self.window.upgrade()?;
        if !presenting {
            // A raster screenshot must not switch the live window to fallback.
            return self.announced.get().then(|| self.shader(&window)).flatten();
        }
        let shader = canvas
            .recording_context()
            .filter(|_| window.get_window_opacity() >= 1.)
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
        shader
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

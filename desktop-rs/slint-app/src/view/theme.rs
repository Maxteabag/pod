use clarp_core::reading_theme::{FontFamily, FontOverride, ResolvedFont};
use slint::ComponentHandle;

use crate::{AppWindow, Palette, WidgetPalette};

pub(crate) fn color(value: &str) -> Option<slint::Color> {
    let hex = value.strip_prefix('#')?;
    let n = u32::from_str_radix(hex, 16).ok()?;
    Some(match hex.len() {
        6 => slint::Color::from_rgb_u8((n >> 16) as u8, (n >> 8) as u8, n as u8),
        8 => slint::Color::from_argb_u8((n >> 24) as u8, (n >> 16) as u8, (n >> 8) as u8, n as u8),
        _ => return None,
    })
}

/// The installed fonts, as `fc-list` lists them.
pub(crate) struct Fonts {
    /// Every name a family answers to (its other names too).
    names: std::collections::HashSet<String>,
    /// The families, once each, for the font picker.
    list: Vec<FontFamily>,
}

thread_local! {
    /// Installed font families, once they are listed.
    static FONTS: std::cell::RefCell<Option<Fonts>> = const { std::cell::RefCell::new(None) };
}

/// The installed families and whether they are monospace, as
/// `fc-list -f '%{family}\t%{spacing}\n'` prints them.
#[cfg(target_os = "linux")]
fn font_lines() -> Result<String, String> {
    let output = std::process::Command::new("fc-list")
        .args(["-f", "%{family}\\t%{spacing}\\n"])
        .output()
        .map_err(|error| format!("cannot list fonts: {error}"))?;
    if !output.status.success() {
        return Err(format!("fc-list failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// macOS has no fontconfig: the system's font folders, scanned, in the
/// same lines (spacing 100 for monospace, 0 otherwise).
#[cfg(any(target_os = "macos", windows))]
fn font_lines() -> Result<String, String> {
    let mut fonts = fontdb::Database::new();
    fonts.load_system_fonts();
    if fonts.is_empty() {
        return Err("cannot list fonts: no system fonts found".into());
    }
    Ok(fonts
        .faces()
        .filter_map(|face| face.families.first().map(|(name, _)| format!("{name}\t{}\n", if face.monospaced { 100 } else { 0 })))
        .collect())
}

fn list_fonts() -> Fonts {
    // The embedded faces are available before OS discovery and remain
    // selectable on hosts without a font enumerator.
    let mut text = font_lines().unwrap_or_else(|error| {
        eprintln!("clarp-slint: {error}");
        String::new()
    });
    for &(family, mono) in beauty_compiler::generate::BUNDLED_FAMILIES {
        text.push('\n');
        text.push_str(family);
        text.push_str(if mono { "\t100" } else { "\t0" });
    }
    text.push('\n');
    let names = text
        .lines()
        .flat_map(|line| line.split('\t').next().unwrap_or_default().split(',').map(|f| f.trim().to_owned()).collect::<Vec<_>>())
        .filter(|f| !f.is_empty())
        .collect();
    Fonts { names, list: clarp_core::reading_theme::parse_font_list(&text) }
}

/// Reads the installed families off the UI thread, then applies the theme
/// again with the family it can really use (`chosen` is the reader's own,
/// for a window without its app yet).
pub(crate) fn load_fonts(theme: String, chosen: Option<FontOverride>) {
    let spawned = std::thread::Builder::new().name("font-list".into()).spawn(move || {
        let fonts = list_fonts();
        let applied = slint::invoke_from_event_loop(move || {
            FONTS.with(|f| *f.borrow_mut() = Some(fonts));
            if let Some(window) = crate::window() {
                match crate::app() {
                    Some(app) => apply_app_theme(&app, &window),
                    None => apply_theme(&window, &theme, chosen.as_ref()),
                }
            }
        });
        if let Err(error) = applied {
            eprintln!("clarp-slint: dropped the font list: {error}");
        }
    });
    if let Err(error) = spawned {
        eprintln!("clarp-slint: cannot list fonts: {error}");
    }
}

/// The installed families for the font picker; listed now if the
/// background listing has not answered yet.
pub(crate) fn font_list() -> Vec<FontFamily> {
    if let Some(list) = FONTS.with(|f| f.borrow().as_ref().map(|fonts| fonts.list.clone())) {
        return list;
    }
    let fonts = list_fonts();
    let list = fonts.list.clone();
    FONTS.with(|f| *f.borrow_mut() = Some(fonts));
    list
}

fn installed(family: &str) -> bool {
    FONTS.with(|fonts| fonts.borrow().as_ref().is_none_or(|f| f.names.contains(family)))
}

/// Bundled monospace families are known even before system discovery.
fn monospace(family: &str) -> bool {
    family == "monospace"
        || beauty_compiler::generate::BUNDLED_FAMILIES.contains(&(family, true))
        || FONTS.with(|fonts| fonts.borrow().as_ref().is_some_and(|f| f.list.iter().any(|l| l.monospace && l.name == family)))
}

pub(crate) fn mono_family() -> &'static str {
    "IBM Plex Mono"
}

/// Resolve the interface family separately from the user's reading override.
pub(crate) fn chrome_family(theme_id: &str) -> String {
    use beauty_compiler::grammar::Chrome;
    let grammar = clarp_core::reading_theme::grammar(theme_id);
    if grammar.chrome == Chrome::Mono {
        return mono_family().to_owned();
    }
    if theme_id == "lemon-pop" || grammar.chrome == Chrome::Serif {
        return theme_font(&clarp_core::reading_theme::effective(theme_id));
    }
    if grammar.display_face == beauty_compiler::grammar::DisplayFace::Grotesque {
        return grammar.display_face.family().to_owned();
    }
    "Figtree".to_owned()
}

/// The theme's first installed family (its first choice until the font
/// list is known).
pub(crate) fn theme_font(theme: &clarp_core::json::Object) -> String {
    clarp_core::reading_theme::resolve_font(theme, installed)
}

/// The font `theme` draws in with the reader's `chosen` one over it.
pub(crate) fn resolved_font(theme: &clarp_core::json::Object, chosen: Option<&FontOverride>) -> ResolvedFont {
    clarp_core::reading_theme::resolve(theme, chosen, installed)
}

/// The app's theme with the font the reader sees: the picker's while it is
/// open, else the theme's saved one.
pub(crate) fn apply_app_theme(app: &crate::App, window: &AppWindow) {
    let engine = app.engine.borrow();
    let theme = engine.reading_theme();
    let chosen = crate::font_view::previewed().or_else(|| engine.font_override(&theme));
    drop(engine);
    apply_theme(window, &theme, chosen.as_ref());
    // Font discovery and live font previews also invalidate saved row heights.
    crate::look::apply(app, window);
}

thread_local! {
    // Slint computes animation details when the binding is first drawn.
    // A timer can expire before a busy event loop draws the new palette.
    static PALETTE_CHANGE: std::cell::Cell<(u64, bool)> = const { std::cell::Cell::new((0, false)) };
}

/// Capture the pending transition at frame start. Only a paint of that
/// generation may re-enable hover animation, including after rapid switches.
pub(crate) fn finish_palette_frame() -> impl FnOnce() + Send + 'static {
    let (generation, pending) = PALETTE_CHANGE.get();
    move || {
        if pending && PALETTE_CHANGE.get() == (generation, true)
            && let Some(window) = crate::window()
        {
            PALETTE_CHANGE.set((generation, false));
            window.global::<crate::Design>().set_changing_palette(false);
        }
    }
}

pub(crate) fn apply_theme(window: &AppWindow, id: &str, chosen: Option<&FontOverride>) {
    let active = clarp_core::reading_theme::effective(id);
    let theme = active.as_ref();
    let design = window.global::<crate::Design>();
    let g = clarp_core::reading_theme::grammar(id);
    crate::avatar_view::set_shape(g.avatar);
    let palette = window.global::<Palette>();
    // A dark-to-dark change can replace the entire button palette. Compare
    // the actual colours after overrides so a font refresh keeps hover motion.
    let controls = || (palette.get_accent(), palette.get_border(), palette.get_control(), palette.get_window());
    let previous = controls();
    let begin_change = || {
        PALETTE_CHANGE.set((PALETTE_CHANGE.get().0.wrapping_add(1), true));
        design.set_changing_palette(true);
    };
    let light = theme.get("light").and_then(|v| v.as_bool()).unwrap_or(false);
    let scheme_changed = light != palette.get_light();
    if scheme_changed {
        begin_change();
    }
    palette.set_light(light);
    window.global::<WidgetPalette>().set_color_scheme(if light { slint::language::ColorScheme::Light } else { slint::language::ColorScheme::Dark });
    let font = resolved_font(theme, chosen);
    palette.set_body_size(font.size as f32);
    // Code keeps its monospaced fallback unless the reader chose a monospace family.
    let own = chosen.is_some_and(|c| !c.family.is_empty()) && font.missing.is_none();
    palette.set_code_family(if own && monospace(&font.family) { font.family.as_str() } else { mono_family() }.into());
    palette.set_body_family(font.family.into());
    palette.set_chrome_family(chrome_family(id).into());
    // A working row's shimmer, per tone.
    let shimmer = |tone: &str| crate::live_view::shimmer_colours(theme, tone).and_then(|(low, high)| Some((color(&low)?, color(&high)?)));
    match (shimmer("accent"), shimmer("mutedText")) {
        (Some((accent_low, accent_high)), Some((muted_low, muted_high))) => {
            palette.set_shimmer_accent_low(accent_low);
            palette.set_shimmer_accent_high(accent_high);
            palette.set_shimmer_muted_low(muted_low);
            palette.set_shimmer_muted_high(muted_high);
        }
        _ => eprintln!("clarp-slint: theme {id} has no shimmer colours"),
    }
    // Apply personal overrides before resolving the rail's count colours.
    crate::slint_theme::apply(&palette, &design, id, || crate::look::over_theme(window, id));
    if !scheme_changed && previous != controls() {
        begin_change();
    }
    crate::liquid_shader::apply(window, id, previous.3);
}

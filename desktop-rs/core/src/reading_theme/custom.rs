//! Independent Studio and desktop slots per UI thread. Only validated values
//! enter the slot. Editing a draft never changes the catalog.
use super::{Object, Value, builtin_grammar, default_theme_id, files, theme, themes};
use crate::settings::Settings;
use beauty_compiler::{Verified, grammar::Grammar};
use std::{borrow::Cow, cell::RefCell};

pub const CUSTOM_KEY: &str = "appearance/studioTheme";
pub const CUSTOM_ID: &str = "custom";

thread_local! {
    pub(super) static OMARCHY: RefCell<Option<Verified>> = const { RefCell::new(None) };
    static SLOT: RefCell<Option<Verified>> = const { RefCell::new(None) };
}

impl Settings {
    /// Validate without publishing. Only the reserved id can enter the slot.
    pub(crate) fn validate_studio(value: &Value) -> Result<Verified, String> {
        let spec = value.as_object().ok_or("Studio theme must be an object")?;
        let mut verified = beauty_compiler::validate(spec.clone())?;
        verified.spec.insert("id".into(), Value::from(CUSTOM_ID));
        Ok(verified)
    }

    /// A successful transaction can publish the exact value it validated
    /// without another fallible compilation after the file was replaced.
    pub(crate) fn publish_studio(verified: Verified) {
        SLOT.with_borrow_mut(|slot| *slot = Some(verified));
    }
}

pub fn restore(value: Option<&Value>) -> Result<(), String> {
    let replacement = value.map(Settings::validate_studio).transpose()?;
    SLOT.with_borrow_mut(|slot| *slot = replacement);
    Ok(())
}

fn dynamic<T>(id: &str, get: impl FnOnce(&Verified) -> T) -> Option<T> {
    let slot = match id {
        CUSTOM_ID => &SLOT,
        super::OMARCHY_ID => &OMARCHY,
        _ => return None,
    };
    slot.with_borrow(|s| s.as_ref().map(get))
}

pub(super) fn installed(id: &str) -> bool {
    dynamic(id, |_| ()).is_some()
}

pub fn effective(id: &str) -> Cow<'static, Object> {
    dynamic(id, |t| Cow::Owned(t.spec.clone())).unwrap_or_else(|| Cow::Borrowed(theme(id)))
}

pub fn available() -> impl Iterator<Item = Cow<'static, Object>> {
    themes()
        .iter()
        .chain(files::installed().iter().map(|t| &t.spec))
        .map(Cow::Borrowed)
        .chain([super::OMARCHY_ID, CUSTOM_ID].into_iter().filter_map(|id| {
            dynamic(id, |t| Cow::Owned(t.spec.clone()))
        }))
}

pub fn paint(id: &str) -> beauty_compiler::paint::Paint {
    dynamic(id, |t| t.paint)
        .or_else(|| super::generated::colors(id))
        .or_else(|| files::find(id).map(|t| t.paint))
        .unwrap_or_else(|| super::generated::colors(default_theme_id()).unwrap())
}

/// Read the limit produced at compilation or import, including replacements
/// of the same slot. Never fade an unknown document.
pub fn minimum_opacity(id: &str) -> u8 {
    dynamic(id, |t| t.window_minimum)
        .or_else(|| super::generated::minimum_opacity(id))
        .or_else(|| files::find(id).map(|t| t.window_minimum))
        .unwrap_or(100)
}

pub fn grammar(id: &str) -> Grammar {
    dynamic(id, |t| t.grammar)
        .or_else(|| builtin_grammar(id))
        .or_else(|| files::find(id).map(|t| t.grammar))
        .unwrap_or_else(|| builtin_grammar(default_theme_id()).unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_desktop_palette_means_no_omarchy_option_or_selectable_id() {
        let id = crate::reading_theme::OMARCHY_ID;
        assert!(available().all(|t| t["id"] != id));
        assert_eq!(crate::reading_theme::normalized_theme_id(id), default_theme_id());
    }

    #[test]
    fn slot_is_replaceable_and_bad_reload_keeps_the_last_verified_theme() {
        let presets = available().count();
        let mut spec = theme("swiss-editorial").clone();
        restore(Some(&Value::Object(spec.clone()))).unwrap();
        assert_eq!(effective(CUSTOM_ID)["id"], CUSTOM_ID);
        assert_eq!(grammar(CUSTOM_ID), grammar("swiss-editorial"));
        spec.remove("text");
        assert!(restore(Some(&Value::Object(spec))).is_err());
        assert_eq!(effective(CUSTOM_ID)["label"], "Swiss Editorial");
        assert_eq!(available().count(), presets + 1);
        restore(None).unwrap();
        assert_eq!(available().count(), presets);
        assert_eq!(effective(CUSTOM_ID)["id"], default_theme_id());
    }
}

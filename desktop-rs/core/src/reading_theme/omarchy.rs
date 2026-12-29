//! A read-only snapshot of the active Linux desktop theme. Only a complete,
//! verified replacement crosses from the file watcher to the UI thread.
mod palette;

use super::{OMARCHY_ID, custom};
use beauty_compiler::Verified;
use std::{fs, io::Read, path::Path};

pub struct Snapshot(Verified);

impl Snapshot {
    pub fn load(current: &Path) -> Option<Self> {
        let theme = current.join("theme");
        let source = read(&theme.join("colors.toml"), 64 * 1024)?;
        let name = read(&current.join("theme.name"), 256)
            .or_else(|| {
                fs::read_link(&theme)
                    .ok()?
                    .file_name()?
                    .to_str()
                    .map(str::to_owned)
            })
            .map(|s| display_name(s.trim()))
            .filter(|s| !s.is_empty() && !s.contains(char::is_control))
            .unwrap_or_else(|| "Omarchy".into());
        let palette = toml::from_str(&source).ok()?;
        palette::compile(&palette, theme.join("light.mode").is_file(), &name).map(Self)
    }

    /// Publish on the UI thread, without writing to the user's settings.
    pub fn publish(self) -> bool {
        custom::OMARCHY.with_borrow_mut(|slot| {
            if slot.as_ref().is_some_and(|old| old.spec == self.0.spec) {
                return false;
            }
            *slot = Some(self.0);
            true
        })
    }
}

fn read(path: &Path, limit: u64) -> Option<String> {
    let metadata = path.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > limit {
        return None;
    }
    let mut text = String::new();
    fs::File::open(path)
        .ok()?
        .take(limit + 1)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() as u64 <= limit).then_some(text)
}

fn display_name(slug: &str) -> String {
    slug.split('-')
        .filter_map(|word| {
            let mut chars = word.chars();
            Some(format!(
                "{}{}",
                chars.next()?.to_uppercase(),
                chars.as_str()
            ))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests;

//! File presets are a read-only snapshot for the process. A restart picks up
//! file changes, so the picker, settings and renderer always see the same bytes.
use super::{CUSTOM_ID, builtin_grammar};
use beauty_compiler::Verified;
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    io::{self, BufRead, BufReader},
    path::Path,
    sync::LazyLock,
};

#[derive(Default)]
struct Catalog {
    entries: Vec<Verified>,
    by_id: HashMap<String, usize>,
}

static INSTALLED: LazyLock<Catalog> = LazyLock::new(|| {
    crate::dirs::app_config_dir()
        .map(|dir| load(&dir.join("themes")))
        .unwrap_or_default()
});

pub(super) fn installed() -> &'static [Verified] {
    &INSTALLED.entries
}

pub(super) fn find(id: &str) -> Option<&'static Verified> {
    INSTALLED.entries.get(*INSTALLED.by_id.get(id)?)
}

fn load(dir: &Path) -> Catalog {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            if error.kind() != io::ErrorKind::NotFound {
                eprintln!("Desktop themes {dir:?}: {error}");
            }
            return Catalog::default();
        }
    };
    let mut paths = Vec::new();
    for entry in entries {
        match entry {
            Ok(entry) => {
                let path = entry.path();
                if path.extension().is_some_and(|ext| ext == "json") {
                    paths.push(path);
                }
            }
            Err(error) => eprintln!("Desktop themes {dir:?}: {error}"),
        }
    }
    paths.sort_unstable();
    let mut catalog = Catalog::default();
    for path in paths {
        let items = match read(&path) {
            Ok(items) => items,
            Err(error) => {
                eprintln!("Desktop theme {path:?}: {error}");
                continue;
            }
        };
        for (index, item) in items.into_iter().enumerate() {
            if let Err(error) = catalog.insert(item) {
                eprintln!("Desktop theme {path:?}[{index}]: {error:?}");
            }
        }
    }
    catalog
}

fn read(path: &Path) -> io::Result<Vec<Value>> {
    // A pipe named *.json must not block desktop startup.
    if !path.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file",
        ));
    }
    let mut input = BufReader::new(fs::File::open(path)?);
    if input.fill_buf()?.starts_with(b"\xef\xbb\xbf") {
        input.consume(3);
    }
    Ok(match serde_json::from_reader(input)? {
        Value::Array(items) => items,
        single => vec![single],
    })
}

impl Catalog {
    fn insert(&mut self, item: Value) -> Result<(), String> {
        let Value::Object(spec) = item else {
            return Err("expected a theme object".into());
        };
        let theme = beauty_compiler::validate(spec)?;
        let id = theme
            .spec
            .get("id")
            .and_then(Value::as_str)
            .ok_or("missing theme id")?;
        if matches!(id, CUSTOM_ID | super::OMARCHY_ID) || builtin_grammar(id).is_some() || self.by_id.contains_key(id) {
            return Err(format!("duplicate or reserved id {id}"));
        }
        self.by_id.insert(id.to_owned(), self.entries.len());
        self.entries.push(theme);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reading_theme::theme;
    use serde_json::json;

    #[test]
    fn files_then_array_order_and_first_valid_id_win() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        assert!(load(&dir).entries.is_empty());
        fs::create_dir(&dir).unwrap();
        let preset = |id: &str| {
            let mut item = json!(theme("terminal"));
            item["id"] = json!(id);
            item
        };
        let mut invalid = preset("test-slate");
        invalid["text"] = invalid["window"].clone();
        let mut first = preset("test-slate");
        first["label"] = json!("First");
        first["shadow"] = json!([0.0, 0.0, 0.0]);
        let batch = json!([
            null,
            preset(CUSTOM_ID),
            preset(super::super::OMARCHY_ID),
            preset("paper"),
            preset("nordic-paper"),
            invalid,
            first,
            preset("test-slate"),
            preset("test-ash")
        ]);
        fs::write(dir.join("z.json"), preset("test-stone").to_string()).unwrap();
        fs::write(dir.join("b.json"), preset("test-slate").to_string()).unwrap();
        fs::write(dir.join("a.json"), format!("\u{feff}{batch}")).unwrap();
        fs::write(dir.join("broken.json"), "[{").unwrap();
        fs::write(dir.join("other.txt"), preset("ignored").to_string()).unwrap();
        fs::create_dir(dir.join("nested.json")).unwrap();
        let installed = load(&dir).entries;
        fs::remove_dir_all(dir).unwrap();
        let ids: Vec<_> = installed
            .iter()
            .map(|t| t.spec["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["test-slate", "test-ash", "test-stone"]);
        assert_eq!(installed[0].spec["label"], "First");
        assert!(installed[0].spec["shadow"].is_string());
        assert_eq!(installed[0].paint.shadow, [255, 0, 0, 0]);
    }
}

use super::*;
use std::{
    io::Read,
    path::{Path, PathBuf},
};

// The Host preserves '+' literally when parsing file queries.
fn request(endpoint: &str, session: &str, root: &str, path: &str) -> String {
    let q = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs([("session", session), ("root", root), ("path", path)])
        .finish();
    format!("/{endpoint}?{}", q.replace('+', "%20"))
}
fn local_image(root: &str, key: &str) -> Option<PathBuf> {
    let home = std::env::home_dir()?.canonicalize().ok()?;
    let base = Path::new(root).canonicalize().ok()?;
    if home != base {
        return None;
    }
    let path = home.join(key).canonicalize().ok()?;
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    (path.starts_with(&home)
        && path.is_file()
        && matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif"))
    .then_some(path)
}
impl Visit {
    pub(super) fn directory(&mut self, b: &HubBridge) {
        self.selected.clear();
        self.rows.clear();
        self.render(b, false);
        self.api.get(
            "dir",
            &request("agent-files", &self.session, "@home", &self.path),
            &[],
        );
    }
    pub(super) fn files(&mut self, b: &HubBridge, v: &Value) {
        self.root = field(v, "root_path").into();
        self.rows = array(v, "entries").map(vm::file).collect();
        let home = vm::state_label("Home");
        let mut parts = vec![(home, String::new(), String::new())];
        let mut path = String::new();
        for name in self.path.split('/').filter(|x| !x.is_empty()) {
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(name);
            parts.push((name.to_owned(), path.clone(), String::new()));
        }
        b.set_crumbs(lines(&parts));
        show_choices(
            b,
            "explorer",
            self.path.split('/').next().unwrap_or_default(),
        );
        if v["truncated"] == true {
            self.failed = true;
            b.set_note(
                {
                    // i18n: Explorer, only part of a folder was listed
                    clarp_core::tr!("Some files aren’t shown.")
                }
                .into(),
            );
        }
    }
    pub(super) fn explore(&mut self, app: &App, b: &HubBridge, verb: &str, arg: &str) {
        if b.get_busy() {
            return;
        }
        match verb {
            "jump" if matches!(arg, "Home" | "GIT" | "Shared") => {
                self.path = if arg == "Home" {
                    String::new()
                } else {
                    arg.into()
                }
            }
            "crumb"
                if arg.is_empty()
                    || self.path == arg
                    || self.path.starts_with(&format!("{arg}/")) =>
            {
                self.path = arg.into()
            }
            "pick" => {
                let Some(row) = self.rows.iter().find(|r| r.key == arg) else {
                    return;
                };
                if row.kind == "folder" {
                    self.path = arg.into();
                } else {
                    self.selected = arg.into();
                    self.render(b, false);
                    b.set_preview(Default::default());
                    b.set_readable(false);
                    if app.engine.borrow().shared_filesystem()
                        && let Some(path) = local_image(&self.root, arg)
                    {
                        match slint::Image::load_from_path(&path) {
                            Ok(image) => {
                                b.set_preview(image);
                                b.set_content("".into());
                                b.set_readable(true);
                            }
                            Err(_) => b.set_content(
                                {
                                    // i18n: Explorer, a picture could not be read
                                    clarp_core::tr!("This image can’t be shown.")
                                }
                                .into(),
                            ),
                        }
                        return;
                    }
                    b.set_content(clarp_core::tr!("Loading…").into());
                    self.api.get(
                        &format!("file:{arg}"),
                        &request("agent-file", &self.session, &self.root, arg),
                        &[],
                    );
                    return;
                }
            }
            "save" | "open" if b.get_readable() && !self.selected.is_empty() => {
                let Some(name) = Path::new(&self.selected)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .map(str::to_owned)
                else {
                    return;
                };
                let image = if b.get_preview().size().width > 0 {
                    if !app.engine.borrow().shared_filesystem() {
                        return;
                    }
                    let Some(path) = local_image(&self.root, &self.selected) else {
                        return;
                    };
                    Some(path)
                } else {
                    None
                };
                let content = b.get_content().to_string();
                let open = verb == "open";
                app.engine.borrow().runtime().spawn_blocking(move || {
                    let Some(path) = rfd::FileDialog::new().set_file_name(name).save_file() else {
                        return;
                    };
                    let result = if let Some(image) = image {
                        if path == image {
                            return;
                        }
                        std::fs::copy(image, &path).map(|_| ())
                    } else {
                        std::fs::write(&path, content)
                    };
                    let result = result.map_err(|e| e.to_string()).and_then(|_| {
                        if open {
                            // As in Uploads, reveal code or unfamiliar formats in the
                            // file manager instead of executing a downloaded file.
                            let mut prefix = Vec::new();
                            std::fs::File::open(&path)
                                .and_then(|f| f.take(4096).read_to_end(&mut prefix))
                                .map_err(|err| err.to_string())?;
                            let file = path
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or_default();
                            let target =
                                if clarp_core::links::is_safe_openable_artifact(file, &prefix) {
                                    path.as_path()
                                } else {
                                    path.parent().unwrap_or(&path)
                                };
                            crate::platform::opener::open_path(target)
                        } else {
                            Ok(())
                        }
                    });
                    if let Err(err) = result {
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(app) = crate::app() {
                                app.engine.borrow_mut().report_error(&err)
                            }
                        });
                    }
                });
                return;
            }
            _ => return,
        }
        b.set_query("".into());
        self.load(app, b);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn spaces_and_plus_are_distinct() {
        assert_eq!(
            request("agent-files", "sam", "@home", "notes/A + B"),
            "/agent-files?session=sam&root=%40home&path=notes%2FA%20%2B%20B"
        );
    }
    #[test]
    fn every_file_of_a_folder_shows_when_explorer_opens() {
        let file = vm::file(&serde_json::json!({"name": "notes.md", "path": "notes.md", "size": 12}));
        assert!(file.matches(super::super::first_filter("explorer"), ""));
        assert_eq!(super::super::first_filter("goals"), "All");
    }
}

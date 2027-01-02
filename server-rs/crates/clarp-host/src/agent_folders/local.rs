//! The definition lives beside, never inside, a conversation or project.
use super::*;
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

fn directory(path: &Path) -> Result<()> {
    if !path.try_exists().map_err(disk)? {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
            .map_err(disk)?;
    }
    if path.is_symlink() || !path.is_dir() {
        return Err(bad("unsafe agent directory"));
    }
    Ok(())
}

pub(super) fn location(base: &Path, id: &str) -> Result<PathBuf> {
    if !package::valid_path(id) || id.contains('/') {
        return Err(bad("invalid agent id"));
    }
    let parent = base.join("agent-folders");
    directory(&parent)?;
    Ok(parent.join(id))
}

pub(crate) fn materialize(dest: &Path, files: &Files) -> Result<()> {
    let parent = dest.parent().ok_or_else(|| bad("folder needs a parent"))?;
    if dest.try_exists().map_err(disk)? || dest.is_symlink() {
        return Err(conflict());
    }
    let tmp = parent.join(format!(".adding-{}", crate::ids::hex(16)));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&tmp)
        .map_err(disk)?;
    let result = (|| {
        for name in ["files", "skills"] {
            directory(&tmp.join(name))?;
        }
        for (name, value) in files {
            if !definition::valid(name) {
                return Err(bad("invalid file"));
            }
            let path = tmp.join(name);
            if let Some(p) = path.parent() {
                directory(p)?;
            }
            let mut file = fs::File::create_new(&path).map_err(disk)?;
            std::io::Write::write_all(&mut file, &decode(value)?).map_err(disk)?;
            file.sync_all().map_err(disk)?;
        }
        fs::rename(&tmp, dest).map_err(disk)?;
        Ok(())
    })();
    if result.is_err()
        && let Err(why) = fs::remove_dir_all(tmp)
    {
        eprintln!("agent staging cleanup failed: {why}");
    }
    result
}

pub(crate) fn start(base: &Path, id: &str) -> Result<()> {
    let dir = location(base, id)?;
    directory(&dir)
}
pub(crate) fn retire(base: &Path, id: &str) -> Result<()> {
    if !package::valid_path(id) || id.contains('/') {
        return Ok(());
    }
    let pages = base.join("dashboards");
    if !pages.is_symlink() {
        for page in clarp_dashboards::discover_all(&pages) {
            if page.manifest.maker.as_deref() == Some(id) {
                clarp_dashboards::store::delete(&pages, &page.id)?;
            }
        }
    }
    let parent = base.join("agent-folders");
    let path = parent.join(id);
    if !parent.is_symlink() && path.is_dir() && !path.is_symlink() {
        fs::remove_dir_all(path).map_err(disk)?;
    }
    Ok(())
}
pub(crate) fn ensure(base: &Path, r: &AgentRecord) -> Result<PathBuf> {
    let path = location(base, &r.agent_id)?;
    if path.is_symlink() {
        return Err(bad("unsafe agent directory"));
    }
    directory(&path)?;
    if !path.join("agent.toml").exists() {
        let files = initial(&r.persona, &r.personality, &r.voice_id)?;
        for dir in ["skills", "files"] {
            directory(&path.join(dir))?;
        }
        for (name, content) in files {
            match fs::File::create_new(path.join(name)) {
                Ok(mut file) => {
                    std::io::Write::write_all(&mut file, &decode(&content)?).map_err(disk)?
                }
                Err(why) if why.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(why) => return Err(disk(why)),
            }
        }
    }
    Ok(path)
}

pub(super) fn read(app: &App, r: &AgentRecord) -> Result<Reviewed> {
    let path = ensure(&app.config.data_dir, r)?;
    let mut files = folder(&path).map_err(bad)?;
    if let Some(digest) = r.avatar.as_deref() {
        let key = crate::fleet::picture_name(digest);
        let picture = app.blobs.read(&key, 0, package::LIMIT).map_err(disk)?;
        files.insert("picture.png".into(), STANDARD.encode(picture));
    }
    let mut source = Reviewed::parse(files)?;
    source.manifest.name.clone_from(&r.persona);
    source.manifest.personality.clone_from(&r.personality);
    source.manifest.voice_id.clone_from(&r.voice_id);
    let toml = toml::to_string_pretty(&source.manifest).map_err(disk)?;
    source
        .files
        .insert("agent.toml".into(), STANDARD.encode(toml));
    Reviewed::parse(source.files)
}

// Only the current agent's directory is consulted. A helper or another
// conversation in the same project gets its own, unrelated directory.
pub(crate) fn standing(root: &Path, id: &str) -> Option<String> {
    if !package::valid_path(id) || id.contains('/') {
        return None;
    }
    let parent = root.join("agent-folders");
    let dir = parent.join(id);
    if parent.is_symlink() || dir.is_symlink() || !dir.is_dir() {
        return None;
    }
    let source = |p: &Path| {
        if p.is_symlink() || !p.is_file() {
            return None;
        }
        if p.metadata().ok()?.len() > package::LIMIT as u64 {
            return None;
        }
        let bytes = fs::read(p).ok()?;
        package::plain(&bytes).map(|s| s.trim().to_string())
    };
    let instructions = source(&dir.join("instructions.md")).unwrap_or_default();
    let mut skills = Vec::new();
    let shelf = dir.join("skills");
    if !shelf.is_symlink()
        && let Ok(items) = fs::read_dir(&shelf)
    {
        for item in items.flatten() {
            if !item.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let path = item.path().join("SKILL.md");
            if let Some(skill) = source(&path) {
                let description = skill
                    .lines()
                    .find_map(|line| line.strip_prefix("description:"))
                    .or_else(|| skill.lines().next())
                    .unwrap_or_default();
                skills.push(format!("{} — {}", path.display(), description.trim()));
            }
        }
    }
    skills.sort();
    let has_files = dir
        .join("files")
        .read_dir()
        .is_ok_and(|mut files| files.next().is_some());
    if skills.is_empty() && instructions.is_empty() && !has_files {
        return None;
    }
    let mut result = format!("Your agent folder is {}.\n{instructions}", dir.display());
    if has_files {
        result.push_str("\nCheck that your scripts work here using sample data. Fix local problems in your own copy. Show your user any proposed changes and wait for approval before sending them anywhere.");
    }
    if !skills.is_empty() {
        result.push_str("\nYour own skills. Read the relevant SKILL.md before using it.\n");
        result.push_str(&skills.join("\n"));
    }
    // Linux bounds a single argument. Use a small, stable instruction
    // pointing to the full files, never a truncated copy of their contents.
    if result.len() > 64 * 1024 {
        let mut message = format!(
            "Your agent folder is {}. Read instructions.md there before starting.",
            dir.display()
        );
        if !skills.is_empty() {
            message.push_str(" Read relevant skills in skills/*/SKILL.md there.");
        }
        return Some(message);
    }
    Some(result)
}

fn warning_at(dir: &Path, backend: &str) -> Option<&'static str> {
    let warning = match backend {
        "muse" => "This agent’s own skills have not been tested on Muse.",
        "gateway" => "Gateway has no local file tools and cannot use this agent’s own skills.",
        _ => return None,
    };
    let shelf = dir.join("skills");
    if dir.is_symlink() || shelf.is_symlink() {
        return None;
    }
    fs::read_dir(shelf)
        .ok()?
        .flatten()
        .any(|file| {
            file.file_type().is_ok_and(|t| t.is_dir()) && file.path().join("SKILL.md").is_file()
        })
        .then_some(warning)
}

pub(crate) fn warning(root: &Path, id: &str, backend: &str) -> Option<&'static str> {
    if !package::valid_path(id) || id.contains('/') {
        return None;
    }
    warning_at(&root.join("agent-folders").join(id), backend)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    #[test]
    fn identity_keeps_skills_beside_their_own_agent() {
        let base = std::env::temp_dir().join(crate::ids::hex(16));
        let src = location(&base, "source").unwrap();
        let mut files = initial("Source", "", "").unwrap();
        files.insert(
            "skills/hills/SKILL.md".into(),
            STANDARD.encode("---\nname: hills\ndescription: Look up hills\n---\nUse files/run.sh"),
        );
        files.insert(
            "instructions.md".into(),
            STANDARD.encode("Only propose walks."),
        );
        materialize(&src, &files).unwrap();
        let other = location(&base, "other").unwrap();
        materialize(&other, &initial("Other", "", "").unwrap()).unwrap();
        let own = standing(&base, "source").unwrap();
        assert!(
            own.contains("Look up hills")
                && own.contains("Only propose walks.")
                && own.contains("hills/SKILL.md")
        );
        assert!(standing(&base, "other").is_none());
        assert!(
            warning_at(&src, "muse")
                .unwrap()
                .contains("not been tested")
        );
        assert!(warning_at(&src, "gateway").unwrap().contains("cannot use"));
        assert!(warning_at(&src, "claude").is_none());
        assert!(warning_at(&other, "muse").is_none());
        assert!(standing(&base, "../source").is_none());
        std::fs::write(src.join("instructions.md"), "Repeat. ".repeat(32_000)).unwrap();
        let late = standing(&base, "source").unwrap();
        assert!(late.contains("instructions.md") && late.len() < 1024);
        fs::remove_dir_all(base).unwrap();
    }
}

//! A directory of a tool's own for one question, with a home there that is not its user's.

use std::path::{Path, PathBuf};

use clarp_backend::{Apart, Backend, Launch, OwnHome};

use super::Unanswered;

/// Removed when an in-flight model question is cancelled, and when it is answered.
pub(crate) struct Scratch(pub(crate) PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn not_started(why: std::io::Error) -> Unanswered {
    Unanswered::NotStarted(why.to_string())
}

/// A directory of the Host's own for one question, that nobody else may look into.
pub(crate) fn a_place(what: &str) -> Result<PathBuf, Unanswered> {
    private_place(&std::env::temp_dir(), what)
}

pub(super) fn private_place(parent: &Path, what: &str) -> Result<PathBuf, Unanswered> {
    use std::os::unix::fs::DirBuilderExt as _;
    let place = std::path::absolute(parent)
        .map_err(not_started)?
        .join(format!("clarp-{what}-{}", crate::ids::hex(8)));
    let made = std::fs::DirBuilder::new().mode(0o700).create(&place);
    made.map_err(|error| Unanswered::NotStarted(format!("{}: {error}", place.display())))?;
    Ok(place)
}

/// An empty home in `place` (`home`), and beside it an empty directory to work in (`work`): what
/// a tool works on is not where its login is.
fn a_home(place: &Path) -> Result<PathBuf, Unanswered> {
    let home = place.join("home");
    std::fs::create_dir_all(&home).map_err(not_started)?;
    std::fs::create_dir_all(place.join("work")).map_err(not_started)?;
    Ok(home)
}

/// Makes the directory that `ours` is to lie in.
fn a_directory_for(ours: &Path) -> Result<(), Unanswered> {
    let made = ours.parent().map_or(Ok(()), std::fs::create_dir_all);
    made.map_err(not_started)
}

/// Makes a tool's own home in `place` (`home`), with what it is given of its user's: the
/// login linked, the settings copied, and beside it an empty directory to work in
/// (`work`). What its user has not got is left out. Answers the home.
pub(crate) fn own_home(place: &Path, given: &OwnHome) -> Result<String, Unanswered> {
    let users = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let home = a_home(place)?;
    let both = given.linked.iter().map(|relative| (relative, true));
    for (relative, linked) in both.chain(given.copied.iter().map(|relative| (relative, false))) {
        let (theirs, ours) = (users.join(relative), home.join(relative));
        if !theirs.exists() {
            continue;
        }
        a_directory_for(&ours)?;
        if linked {
            std::os::unix::fs::symlink(&theirs, &ours).map_err(not_started)?;
        } else {
            std::fs::copy(&theirs, &ours).map_err(not_started)?;
        }
    }
    Ok(home.to_string_lossy().into_owned())
}

/// How a tool that only reads is started in `place`, and where: in the directory its files are
/// in, or beside its home where it has one of its own.
pub(super) fn set_apart(
    place: &Path,
    tool: &dyn Backend,
    apart: &Apart,
) -> Result<(Launch, PathBuf), Unanswered> {
    let here = place.to_string_lossy();
    let mut launch = apart.launch.clone();
    let values = launch.env.iter_mut().map(|(_, value)| value);
    for word in launch.args.iter_mut().chain(values) {
        *word = word.replace("{dir}", &here);
    }
    for (name, holds) in &apart.files {
        std::fs::write(place.join(name), holds).map_err(not_started)?;
    }
    let home = match tool.own_home() {
        Some(given) => own_home(place, &given)?,
        None if apart.links.is_empty() => return Ok((launch, place.to_path_buf())),
        None => {
            let home = a_home(place)?;
            for (ours, theirs) in &apart.links {
                let ours = home.join(ours);
                a_directory_for(&ours)?;
                // One that is not there yet is made where it belongs, through the link.
                if theirs.parent().is_some_and(Path::is_dir) {
                    std::os::unix::fs::symlink(theirs, ours).map_err(not_started)?;
                }
            }
            home.to_string_lossy().into_owned()
        }
    };
    launch.env.push(("HOME".to_string(), home));
    Ok((launch, place.join("work")))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use clarp_backend::Reading;

    #[test]
    fn a_tool_that_reads_works_beside_a_home_with_links_to_what_is_its_users() {
        let users = Scratch(a_place("users-test").unwrap());
        let place = Scratch(a_place("place-test").unwrap());
        std::fs::write(users.0.join("login"), "signed in").unwrap();
        let codex = clarp_backend::by_id("codex").unwrap();
        let link = |name: &str, theirs: PathBuf| (format!(".tool/{name}"), theirs);
        let apart = Apart {
            links: vec![
                link("login", users.0.join("login")),
                link("lock", users.0.join("lock")),
                link("nowhere", users.0.join("gone/file")),
            ],
            ..codex.reads(&Reading::default()).unwrap()
        };
        let (launch, cwd) = set_apart(&place.0, codex.as_ref(), &apart).unwrap();
        let home = place.0.join("home");
        let said = |name: &str| {
            let mut named = launch.env.iter().filter(|(one, _)| one == name);
            named.next().map(|(_, value)| PathBuf::from(value))
        };
        assert_eq!(said("HOME"), Some(home.clone()));
        assert_eq!(said("CODEX_HOME"), Some(home.join(".codex")));
        assert_eq!(cwd, place.0.join("work"));
        assert_eq!(std::fs::read_dir(&cwd).unwrap().count(), 0);
        assert!(launch.args.iter().all(|arg| !arg.contains("{dir}")));
        // What is there is read, and what is written goes where it belongs.
        let ours = home.join(".tool");
        assert_eq!(
            std::fs::read_to_string(ours.join("login")).unwrap(),
            "signed in"
        );
        std::fs::write(ours.join("lock"), "held").unwrap();
        assert_eq!(
            std::fs::read_to_string(users.0.join("lock")).unwrap(),
            "held"
        );
        assert!(ours.join("nowhere").symlink_metadata().is_err());
        assert!(ours.is_dir());
        // Taken away, it takes nothing of its user's with it.
        drop(place);
        assert_eq!(
            std::fs::read_to_string(users.0.join("login")).unwrap(),
            "signed in"
        );
    }
}

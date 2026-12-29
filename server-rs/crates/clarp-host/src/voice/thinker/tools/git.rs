//! `git`: what a repository remembers of the agent's folder, where it lies in one.
//!
//! Git is run with fixed orders that only read, and with what would have it run something else
//! switched off: a repository's own settings can name programs. What it tells of a file is held
//! to the same limits as the file ([`Root`]).
use super::root::Root;
use super::{MOST, bounded};
use std::path::PathBuf;
use std::process::Stdio;
use tokio::io::AsyncReadExt as _;

pub(super) const NO_REPOSITORY: &str =
    "the agent's folder is in no Git repository; the other tools work without one";
/// How many commits a log tells where the model does not say, and at most.
const COMMITS: usize = 20;
const COMMITS_MOST: usize = 200;
/// How many changed files the changes are told of at once.
const FILES: usize = 200;
/// How much is read of what Git says: more than is told, so that what is cut is seen to be.
const READ: usize = 4 * MOST;

#[derive(Clone, Copy, Debug, PartialEq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Order {
    Status,
    Log,
    Diff,
    Show,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Asked {
    pub rev: Option<String>,
    pub path: Option<String>,
    pub count: Option<usize>,
}

struct Repository<'a> {
    root: &'a Root,
    /// The agent's folder is all of it, and not a part.
    whole: bool,
    /// Settings that keep the repository's own filters from running, each with its value.
    filters: Vec<(String, &'static str)>,
}

pub(super) async fn git(root: &Root, order: Order, asked: &Asked) -> Result<String, String> {
    let mut repository = Repository {
        root,
        whole: false,
        filters: Vec::new(),
    };
    let inside = repository.run(&["rev-parse", "--show-toplevel"]).await;
    let top = inside.map_err(|_| NO_REPOSITORY.to_owned())?;
    let top = PathBuf::from(top.trim_end_matches('\n'));
    let top = top.canonicalize().map_err(|_| NO_REPOSITORY.to_owned())?;
    if !root.path.starts_with(&top) {
        return Err(NO_REPOSITORY.to_owned());
    }
    repository.whole = root.path == top;
    repository.filters = repository.filters_off().await;
    let told = match order {
        Order::Status => repository.status().await,
        Order::Log => repository.log(asked).await,
        Order::Diff => repository.diff(asked).await,
        Order::Show => repository.show(asked).await,
    }?;
    Ok(bounded(if told.trim().is_empty() {
        "nothing".to_owned()
    } else {
        told
    }))
}

impl Repository<'_> {
    async fn run(&self, args: &[&str]) -> Result<String, String> {
        let failed = |why: std::io::Error| format!("git cannot be run: {why}");
        let mut git = crate::child::one_off("git", Some(&["PATH"]));
        git.envs([
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ("GIT_OPTIONAL_LOCKS", "0"),
            ("GIT_NO_LAZY_FETCH", "1"),
            ("GIT_ALLOW_PROTOCOL", ""),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("LC_ALL", "C"),
        ])
        .env("GIT_CONFIG_COUNT", self.filters.len().to_string());
        for (at, (key, value)) in self.filters.iter().enumerate() {
            git.env(format!("GIT_CONFIG_KEY_{at}"), key)
                .env(format!("GIT_CONFIG_VALUE_{at}"), value);
        }
        let mut child = git
            .current_dir(&self.root.path)
            .args(["--no-pager", "--no-replace-objects"])
            .args(["-c", "core.fsmonitor=false", "-c", "core.quotePath=false"])
            .args(["-c", "core.hooksPath=/dev/null"])
            .args(["-c", "log.showSignature=false"])
            .args(args)
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(failed)?;
        let (Some(said), Some(mut complained)) = (child.stdout.take(), child.stderr.take()) else {
            return Err("git has no output".to_owned());
        };
        // Read beside what it says: git waits for a reader of either.
        let why = tokio::spawn(async move {
            let mut why = Vec::new();
            let _ = (&mut complained).take(2_000).read_to_end(&mut why).await;
            let _ = tokio::io::copy(&mut complained, &mut tokio::io::sink()).await;
            why
        });
        let mut told = Vec::new();
        said.take(READ as u64)
            .read_to_end(&mut told)
            .await
            .map_err(failed)?;
        if told.len() >= READ {
            // There is more, and nobody reads it.
            let _ = child.start_kill();
        } else if !child.wait().await.map_err(failed)?.success() {
            let why = why.await.unwrap_or_default();
            return Err(format!("git: {}", String::from_utf8_lossy(&why).trim()));
        }
        Ok(String::from_utf8_lossy(&told).into_owned())
    }

    /// A filter is a command that the repository names, and that status and diff would run on
    /// every changed file.
    async fn filters_off(&self) -> Vec<(String, &'static str)> {
        let named = ["config", "--name-only", "--get-regexp", r"^filter\."];
        let named = self.run(&named).await.unwrap_or_default();
        let off = |key: &str| {
            let off = if key.ends_with(".required") {
                "false"
            } else {
                ""
            };
            (key.to_owned(), off)
        };
        named.lines().map(off).collect()
    }

    async fn status(&self) -> Result<String, String> {
        self.run(&[
            "status",
            "--short",
            "--branch",
            "--ignore-submodules=dirty",
            "--",
            ".",
        ])
        .await
    }

    async fn log(&self, asked: &Asked) -> Result<String, String> {
        let count = asked.count.unwrap_or(COMMITS).clamp(1, COMMITS_MOST);
        let count = format!("--max-count={count}");
        let from = self.commit(asked.rev.as_deref().unwrap_or("HEAD")).await?;
        let path = self.path(asked)?.map(literal);
        let mut order = vec![
            "log",
            &count,
            "--date=iso",
            "--format=%h %ad %an: %s",
            &from,
        ];
        // Held to a path, a log leaves out merges.
        let part = path.as_deref().or((!self.whole).then_some("."));
        order.push("--");
        order.extend(part);
        self.run(&order).await
    }

    /// What was changed: since a commit, or since the last one.
    async fn diff(&self, asked: &Asked) -> Result<String, String> {
        let since = self.commit(asked.rev.as_deref().unwrap_or("HEAD")).await?;
        let path = self.path(asked)?.map(literal);
        self.changes(
            &["diff", "--ignore-submodules=dirty"],
            &since,
            path.as_deref(),
        )
        .await
    }

    /// A commit with its changes, or a file as a commit has it.
    async fn show(&self, asked: &Asked) -> Result<String, String> {
        let commit = self.commit(asked.rev.as_deref().unwrap_or("HEAD")).await?;
        if let Some(path) = self.path(asked)? {
            let blob = format!("{commit}:./{path}");
            let held = self.run(&["cat-file", "blob", &blob]).await?;
            return match held.contains('\0') {
                true => Err("it is no text".to_owned()),
                false => Ok(held),
            };
        }
        let about = [
            "show",
            "--no-patch",
            "--date=iso",
            "--format=medium",
            &commit,
        ];
        let about = self.run(&about).await?;
        let of = ["show", "--format=", "--first-parent", "-m"];
        let changes = self.changes(&of, &commit, None).await?;
        Ok(format!("{about}\n{changes}"))
    }

    /// The changes of an order, without those of files that are kept out.
    async fn changes(
        &self,
        order: &[&str],
        commit: &str,
        path: Option<&str>,
    ) -> Result<String, String> {
        // A renamed file is told as one that went and one that came, each with its own name.
        let safe = [
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--submodule=short",
            "--relative",
        ];
        let names = [order, &safe, &["--name-only", "-z", commit, "--"]].concat();
        let names = self
            .run(&[&names[..], &[path.unwrap_or(".")]].concat())
            .await?;
        let all: Vec<&str> = names.split('\0').filter(|name| !name.is_empty()).collect();
        let (told, kept): (Vec<&str>, Vec<&str>) = all
            .iter()
            .partition(|name| self.root.refusal(&self.root.path.join(name)).is_none());
        let mut notes = String::new();
        if !kept.is_empty() {
            notes.push_str(&format!(
                "[{} changed files are kept out for what they may hold.]\n",
                kept.len()
            ));
        }
        if told.len() > FILES {
            notes.push_str(&format!(
                "[CUT: more than {FILES} files changed, and only the first are told of. Name a \
                 path.]\n"
            ));
        }
        if told.is_empty() {
            return Ok(notes);
        }
        let files = told.iter().take(FILES);
        let files: Vec<String> = files.map(|name| literal((*name).to_owned())).collect();
        let files: Vec<&str> = files.iter().map(String::as_str).collect();
        let told = [order, &safe, &["--patch", "--stat", commit, "--"], &files].concat();
        Ok(notes + &self.run(&told).await?)
    }

    /// The commit that is meant, by its number: what the model writes is never an option.
    async fn commit(&self, rev: &str) -> Result<String, String> {
        let meant = format!("{rev}^{{commit}}");
        let found = ["rev-parse", "--verify", "--end-of-options", &meant];
        let found = self
            .run(&found)
            .await
            .map_err(|_| format!("there is no commit {rev:?}"))?;
        Ok(found.trim().to_owned())
    }

    /// The path that is meant, from the folder on. It may be of a file that is gone.
    fn path(&self, asked: &Asked) -> Result<Option<String>, String> {
        let Some(path) = asked.path.as_deref().filter(|path| !path.is_empty()) else {
            return Ok(None);
        };
        let named = self.root.named(path)?;
        let inside = named.strip_prefix(&self.root.path).unwrap_or(&named);
        Ok(Some(inside.to_string_lossy().into_owned()).filter(|path| !path.is_empty()))
    }
}

/// A path that Git takes as it is written, whatever signs are in it.
fn literal(path: String) -> String {
    format!(":(literal){path}")
}

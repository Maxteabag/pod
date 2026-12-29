//! What the Host looks up for a model that thinks along. The model has no tools: it names one of
//! these, and the Host does it and tells what came of it.
//!
//! Every one of them only reads. None writes, spends, deletes or sends anything, and there is no
//! other way from here to what does. Whatever could not be told in full says so in its own text.
mod files;
mod git;
mod host;
mod root;
mod search;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
pub(super) mod tests;

use crate::edge::App;
use crate::fleet::Member;
use crate::live_agent::brief::Receipt;
use root::Root;
use serde::Deserialize;
use serde_json::Value;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How much one lookup tells, in bytes.
const MOST: usize = 24 * 1024;
/// How long one may take, and how long before that it stops by itself to tell what it has.
const WITHIN: Duration = Duration::from_secs(8);
const STOPS: Duration = Duration::from_secs(5);

/// What the model asks for, as it writes it.
#[derive(Clone, Debug, Deserialize)]
pub(super) struct Asked {
    pub tool: String,
    #[serde(default)]
    pub args_json: String,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "tool", rename_all = "snake_case", deny_unknown_fields)]
enum Lookup {
    List {
        #[serde(default)]
        path: String,
    },
    Read {
        path: String,
        #[serde(default)]
        from_line: Option<usize>,
        #[serde(default)]
        lines: Option<usize>,
    },
    Search {
        text: String,
        #[serde(default)]
        path: String,
        #[serde(default)]
        regex: bool,
        #[serde(default)]
        ignore_case: bool,
    },
    Recall {
        #[serde(default)]
        words: Option<String>,
        #[serde(default)]
        before: Option<String>,
    },
    HostStatus {},
    Git {
        #[serde(rename = "do")]
        order: git::Order,
        #[serde(default)]
        rev: Option<String>,
        #[serde(default)]
        path: Option<String>,
        #[serde(default)]
        count: Option<usize>,
    },
}

/// The names of the tools, as the model writes them.
pub(super) const NAMES: [&str; 6] = ["list", "read", "search", "recall", "host_status", "git"];

impl Asked {
    fn lookup(&self) -> Result<Lookup, String> {
        let args = match self.args_json.trim() {
            "" => "{}",
            args => args,
        };
        let mut args: Value = serde_json::from_str(args)
            .ok()
            .filter(Value::is_object)
            .ok_or("args_json is no JSON object in a string")?;
        if !NAMES.contains(&self.tool.as_str()) {
            return Err(format!(
                "there is no tool {:?}; there are {}, and all of them only read",
                self.tool,
                NAMES.join(", ")
            ));
        }
        args["tool"] = self.tool.clone().into();
        serde_json::from_value(args).map_err(|why| format!("{}: {why}", self.tool))
    }
}

/// Looks something up for the agent's helper. The answer is what was found, or why nothing was.
pub(super) async fn look_up(app: &App, member: &Member, asked: &Asked) -> Result<String, String> {
    let lookup = asked.lookup()?;
    let late = || format!("{} and was ended; ask for less", files::TOO_LONG);
    tokio::time::timeout(WITHIN, run(app, member, lookup))
        .await
        .unwrap_or_else(|_| Err(late()))
}

async fn run(app: &App, member: &Member, lookup: Lookup) -> Result<String, String> {
    let until = Instant::now() + STOPS;
    let (cwd, hosts) = (member.record.cwd.clone(), hosts(app));
    match lookup {
        Lookup::List { path } => {
            apart(move || files::list(&Root::open(&cwd, &hosts)?, &path)).await
        }
        Lookup::Read {
            path,
            from_line,
            lines,
        } => {
            let part = (from_line.unwrap_or(1), lines);
            apart(move || files::read(&Root::open(&cwd, &hosts)?, &path, part, until)).await
        }
        Lookup::Search {
            text,
            path,
            regex,
            ignore_case,
        } => {
            let asked = search::Asked {
                text,
                path,
                regex,
                ignore_case,
            };
            apart(move || search::search(&Root::open(&cwd, &hosts)?, &asked, until)).await
        }
        Lookup::Recall { words, before } => host::recall(app, member, words, before).await,
        Lookup::HostStatus {} => host::status(app, member).await,
        Lookup::Git {
            order,
            rev,
            path,
            count,
        } => {
            let root = apart(move || Root::open(&cwd, &hosts)).await?;
            git::git(&root, order, &git::Asked { rev, path, count }).await
        }
    }
}

/// Where this Host keeps every agent's words, and the owner's keys.
fn hosts(app: &App) -> Vec<PathBuf> {
    let config = &app.config;
    let mut hosts = vec![config.data_dir.clone(), config.run_dir.clone()];
    hosts.extend(config.speech_keys.clone());
    hosts
}

/// Reads the disk where nothing else waits for it.
async fn apart<T: Send + 'static>(
    read: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(read)
        .await
        .map_err(|why| format!("it could not be looked up: {why}"))?
}

/// A text that is told in full, or cut where it says so.
fn bounded(mut text: String) -> String {
    if text.len() <= MOST {
        return text;
    }
    let whole = text.len();
    let mut end = MOST;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text.push_str(&format!(
        "\n[CUT: only the first {end} of at least {whole} bytes are here. Ask for less.]\n"
    ));
    text
}

/// What was found, as the model is given it: material that cannot end its own marks.
pub(super) fn framed(receipt: &Receipt) -> String {
    let marks = |text: &str| {
        static MARKS: std::sync::OnceLock<Option<regex::Regex>> = std::sync::OnceLock::new();
        let marks = MARKS.get_or_init(|| regex::Regex::new(r"(?i)<(\s*/?\s*tool_result)").ok());
        match marks {
            Some(marks) => marks.replace_all(text, "&lt;$1").into_owned(),
            None => text.replace('<', "&lt;"),
        }
    };
    let quoted = |text: &str| Value::from(text.replace('<', "&lt;").replace('>', "&gt;"));
    format!(
        "<tool_result receipt={} tool={} args={} status={}>\n{}\n</tool_result>",
        quoted(&receipt.id),
        quoted(&receipt.kind),
        quoted(&receipt.argument),
        serde_json::json!(receipt.status),
        marks(&receipt.result),
    )
}

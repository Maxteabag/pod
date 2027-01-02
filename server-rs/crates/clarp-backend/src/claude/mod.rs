//! Claude Code, run as `claude -p` with stream-json in both directions.
//!
//! The message goes in as one JSON line on standard input, which is then closed, so the process
//! runs one turn and ends. What it prints is a line of JSON per event: the session it runs in,
//! the reply as it is written piece by piece, each whole message, each tool result, and at the
//! end a result. Everything this file knows is what those lines mean.

mod interpreter;
mod shown;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use clarp_kernel::takeover::{self, Input};
use clarp_kernel::told;
use serde_json::{Value, json};

use crate::{Apart, Backend, Interpreter, Launch, Reading, SESSION_ENV, TurnSpec};

pub use interpreter::ClaudeInterpreter;

/// Minimal system prompt for read-only structured calls (`Claude::reads`), replacing the
/// heavyweight coding-agent prompt so TTFT stays low without changing the configured model.
const READ_SYSTEM_PROMPT: &str = "You are a fast read-only assistant. Follow the user instructions and return only the requested JSON object.";

/// Set for every read-only call. Without it Claude Code puts the file before its model that
/// somebody names with an `@` in what it is to read, wherever it lies on this computer and
/// although every tool is off.
const NO_FILE_BY_NAME: (&str, &str) = ("CLAUDE_CODE_DISABLE_ATTACHMENTS", "1");

/// Environment variables retained for isolated read-only Claude calls.
const KEPT_APART: [&str; 25] = [
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "LANG",
    "LC_ALL",
    "CLAUDE_CONFIG_DIR",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_RUNTIME_DIR",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "DBUS_SESSION_BUS_ADDRESS",
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "https_proxy",
    "http_proxy",
    "all_proxy",
    "no_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
];

/// What a turn that ran into the provider's limit failed with, where the tool's own words do
/// not say so: before them.
pub const USAGE_LIMIT: &str = "Claude usage limit reached";

/// The most of a tool's output that is kept with the conversation.
const MAX_TOOL_OUTPUT: usize = crate::TOOL_OUTPUT_KEPT;

/// How long a Claude Code that was interrupted has to exit by itself before it is ended with
/// SIGTERM. It exits within a second after its result.
const STOP_GRACE_MS: u64 = 3_000;

pub struct Claude {
    program: String,
}

impl Claude {
    pub fn new() -> Self {
        Self::with_program("claude")
    }

    /// Claude Code under another name or path.
    pub fn with_program(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
        }
    }
}

impl Default for Claude {
    fn default() -> Self {
        Self::new()
    }
}

impl Claude {
    fn isolated(&self, reading: &Reading, web: bool) -> Apart {
        let tools_arg = if web {
            "WebSearch"
        } else if reading.read_dir.is_some() {
            "Read,Glob,Grep"
        } else {
            ""
        };
        let (system, prompt) = if reading.schema.is_empty() {
            (reading.instructions.as_str(), reading.asked.clone())
        } else {
            let prompt = format!(
                "{}\n{}\nReturn only the assistant answer as one JSON object matching this \
                 exact schema: {}",
                reading.instructions, reading.asked, reading.schema
            );
            (READ_SYSTEM_PROMPT, prompt)
        };
        let mut args = apart(tools_arg, ["--system-prompt", system]);
        if reading.read_dir.is_some() {
            args.extend(["--permission-mode", "plan"].map(str::to_owned));
        }
        if web {
            args.extend(["--allowedTools", tools_arg].map(str::to_owned));
        }
        args.extend(chosen(reading));
        Apart {
            launch: self.launched(args, prompt.into_bytes()),
            files: Vec::new(),
            links: Vec::new(),
            keeps: KEPT_APART.to_vec(),
        }
    }
}

impl Backend for Claude {
    fn id(&self) -> &'static str {
        "claude"
    }

    fn context_window(&self) -> Option<u64> {
        // What the Python Host declares for Claude Code, whatever model runs.
        Some(1_000_000)
    }

    fn supports_conversation_fork(&self) -> bool {
        true
    }

    fn apply_conversation_fork(
        &self,
        launch: &mut Launch,
        first_turn: bool,
        fork_session: &str,
        edit_guard: &str,
    ) {
        if first_turn {
            launch.args.extend([
                "--fork-session".to_owned(),
                "--session-id".to_owned(),
                fork_session.to_owned(),
            ]);
        }
        launch
            .args
            .extend(["--settings".to_owned(), edit_guard.to_owned()]);
    }

    fn keep_no_session(&self, launch: &mut Launch) {
        launch.args.push("--no-session-persistence".to_owned());
    }

    fn efforts(&self) -> &'static [&'static str] {
        &["low", "medium", "high", "xhigh", "max"]
    }

    /// Claude Code echoes a message it reads and names it in the result that answers it, when
    /// it is started with `--replay-user-messages`.
    fn steers(&self) -> crate::Steers {
        crate::Steers::Stdin
    }

    /// The words, and the Host's reminder after them, as a turn is given its message.
    fn steered_with_speech(&self, told: &told::Turn, session: &str, text: &str) -> Vec<String> {
        match reminder(told, session) {
            Some(said) => vec![text.to_string(), said],
            None => vec![text.to_string()],
        }
    }

    /// A message Claude Code read inside a tool call can be in its session file without an
    /// echo on its output.
    fn records_reads(&self) -> bool {
        true
    }

    fn followups_read(
        &self,
        owner: &clarp_kernel::steering::InputOwner,
        cwd: &Path,
        session: &str,
        waiting: &std::collections::BTreeSet<String>,
    ) -> Option<BTreeMap<String, crate::past::ReadFollowup>> {
        crate::past::claude_read_followups(
            &owner.projects,
            &cwd.to_string_lossy(),
            session,
            waiting,
        )
    }

    /// Claude Code takes its own command for it as a message, also outside its screen: it
    /// sums the conversation up, goes on under the same name, and ends without a word
    /// (measured with 2.1.321 on 17 Nov 2026, `tests/fixtures/claude-2.1.321-compact.jsonl`).
    fn shortens_with(&self) -> Option<&'static str> {
        Some("/compact")
    }

    fn launch(&self, spec: &TurnSpec) -> Launch {
        let mut args: Vec<String> = [
            "-p",
            "--dangerously-skip-permissions",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--include-partial-messages",
            // Without this the stream is not a stream: the lines come when the turn is over.
            "--verbose",
            // What the model thinks comes as a summary in words, which the Host shows as the
            // turn's reasoning. Without it Claude Code sends no words of it outside its own
            // screen, only an estimate of how much there was (measured with 2.1.321).
            "--thinking-display",
            "summarized",
            // The Host may name a subset for this agent. A slow or broken server in
            // the user's own configuration must not hold up every other turn's start.
            "--strict-mcp-config",
        ]
        .iter()
        .map(|arg| (*arg).to_string())
        .collect();
        let mut option = |flag: &str, value: &Option<String>| {
            if let Some(value) = value.as_ref().filter(|value| !value.is_empty()) {
                args.push(flag.to_string());
                args.push(value.clone());
            }
        };
        option("--model", &spec.model);
        option("--effort", &spec.effort);
        let (first, fresh) = match &spec.takeover {
            Some(Input::ClaudeFresh { first }) => (Some(first.as_str()), true),
            Some(Input::ClaudeResume { first, .. }) => (Some(first.as_str()), false),
            _ => (None, false),
        };
        // Normal turns keep the Host's reminder after the user's text. A takeover uses
        // exactly two user blocks, so its reminder travels with the system instructions.
        let reminder = spec
            .told
            .as_ref()
            .and_then(|told| reminder(told, &spec.session));
        let identity = if first.is_some() {
            let instructions = spec
                .identity
                .as_deref()
                .into_iter()
                .chain(reminder.as_deref())
                .collect::<Vec<_>>()
                .join("\n\n");
            Some(instructions).filter(|value| !value.is_empty())
        } else {
            spec.identity.clone()
        };
        option("--append-system-prompt", &identity);
        if !fresh
            && spec
                .backend_session
                .as_ref()
                .is_some_and(|session| !session.is_empty())
        {
            option("--resume", &spec.backend_session);
        } else {
            option("--session-id", &spec.new_session);
        }
        if let Some(Input::ClaudeResume {
            resume_at,
            drops_turn,
            ..
        }) = &spec.takeover
        {
            args.extend([
                "--resume-session-at".to_string(),
                resume_at.clone(),
                "--resume-drops-turn".to_string(),
                drops_turn.clone(),
            ]);
        }
        let mut texts = Vec::with_capacity(2);
        texts.extend(first);
        texts.push(spec.prompt.as_str());
        if first.is_none() {
            texts.extend(reminder.as_deref());
        }
        let uuid = takeover::attempt_prompt_uuid(
            &spec.agent_id,
            spec.turn,
            spec.trace_id.as_deref(),
            spec.attempt,
        );
        let message = takeover::claude_user_line(&uuid, &texts);
        let mut stdin = message.to_string().into_bytes();
        stdin.push(b'\n');
        Launch {
            prompt_as_file: false,
            // Asked to stop with an interrupt, Claude Code says at once that its turn is over
            // (a `result` of `error_during_execution`, some 40 ms after) and then exits by
            // itself; ended with SIGTERM it says nothing and goes only once it has sent what it
            // counted, a second later. SIGTERM and the kill follow where no exit comes.
            before_stop: Some(("SIGINT", STOP_GRACE_MS)),
            program: self.program.clone(),
            args,
            env: vec![
                (SESSION_ENV.to_string(), spec.session.clone()),
                (crate::MANAGED_CLAUDE_ENV.into(), "1".into()),
            ],
            stdin,
        }
    }

    /// Claude Code's own directory (`CLAUDE_CONFIG_DIR`, else `.claude` at home) holds the
    /// login it runs with.
    fn login_file(&self, home: &Path) -> Option<PathBuf> {
        let dir = std::env::var_os("CLAUDE_CONFIG_DIR")
            .filter(|dir| !dir.is_empty())
            .map_or_else(|| home.join(".claude"), PathBuf::from);
        Some(dir.join(".credentials.json"))
    }

    fn interpreter(&self, turn: u64, name: &str) -> Box<dyn Interpreter> {
        Box::new(ClaudeInterpreter::new(turn, name))
    }

    /// The result that answers the turn's own message: a sub-agent's result is its own.
    fn ends_turn(&self, line: &str) -> bool {
        serde_json::from_str::<Value>(line).is_ok_and(|event| {
            event["type"] == "result" && text_of(&event["parent_tool_use_id"]).is_empty()
        })
    }

    /// One `claude -p` whose conversation is not kept, as the Python Host asks Claude Code
    /// one question (`backend/claude.py`, `routing_cmd`), and with none of the user's own
    /// MCP servers, which a question has no use for and would wait for. What it prints is
    /// its answer.
    fn once(&self, question: &crate::Question) -> Option<Launch> {
        let mut args: Vec<String> = [
            "-p",
            "--dangerously-skip-permissions",
            "--no-session-persistence",
            "--strict-mcp-config",
        ]
        .iter()
        .map(|arg| (*arg).to_string())
        .collect();
        for (flag, value) in [("--model", &question.model), ("--effort", &question.effort)] {
            if let Some(value) = value.as_ref().filter(|value| !value.is_empty()) {
                args.push(flag.to_string());
                args.push(value.clone());
            }
        }
        Some(Launch {
            prompt_as_file: false,
            before_stop: None,
            program: self.program.clone(),
            args,
            env: Vec::new(),
            stdin: question.prompt.clone().into_bytes(),
        })
    }

    /// One `claude -p` with everything a turn has: every tool, the user's settings, skills and
    /// MCP servers, and no permission asked for. Its conversation is not kept. It prints the
    /// events of a turn, so that what it looked at can be told.
    fn acts(&self, question: &crate::Question, schema: &str) -> Option<crate::Acting> {
        let mut args: Vec<String> = [
            "-p",
            "--dangerously-skip-permissions",
            "--no-session-persistence",
            "--output-format",
            "stream-json",
            "--include-partial-messages",
            "--verbose",
            "--thinking-display",
            "summarized",
        ]
        .iter()
        .map(|arg| (*arg).to_string())
        .collect();
        for (flag, value) in [("--model", &question.model), ("--effort", &question.effort)] {
            if let Some(value) = value.as_ref().filter(|value| !value.trim().is_empty()) {
                args.push(flag.to_string());
                args.push(value.clone());
            }
        }
        Some(crate::Acting {
            launch: Launch {
                prompt_as_file: false,
                before_stop: None,
                program: self.program.clone(),
                args,
                // The user's hooks leave the agent's state alone, as in a turn of the Host's.
                env: vec![(crate::MANAGED_CLAUDE_ENV.into(), "1".into())],
                stdin: crate::acting::asked(question, schema).into_bytes(),
            },
            files: Vec::new(),
            profile: None,
        })
    }

    fn acted(&self, printed: &str) -> Result<String, String> {
        let Some(result) = crate::agy_acp::question_result(printed) else {
            return self.answered(printed);
        };
        let text = text_of(&result["result"]).trim();
        if result["is_error"] == true {
            return Err(crate::shorten(text, 300));
        }
        Ok(text.to_string())
    }

    /// Lightweight isolated `claude -p` for read-only JSON decisions: disables MCP servers,
    /// slash commands/skills, and setting/CLAUDE.md sources while keeping the agent's configured
    /// frontier model. When `reading.read_dir` is set, enables strictly read-only workspace
    /// inspection (`Read,Glob,Grep` in `plan` permission mode); otherwise disables all tools.
    fn reads(&self, reading: &Reading) -> Option<Apart> {
        Some(self.isolated(reading, false))
    }

    fn host_reads_pages(&self) -> bool {
        true
    }

    fn reads_web(&self, reading: &Reading) -> Option<Apart> {
        (reading.read_dir.is_none() && self.reads_bare()).then(|| self.isolated(reading, true))
    }

    /// `--tools ""`, with no MCP server, no command and no setting of the user's.
    fn reads_bare(&self) -> bool {
        true
    }

    /// Claude Code stays for the next line of its input, and answers each with a `result`. It
    /// starts once, and what was said before is in the provider's cache at every message but the
    /// first. The instructions are in a file: an argument is 128 KiB at most, and everybody on
    /// the machine can read it.
    fn reads_on(&self, reading: &Reading) -> Option<Apart> {
        let system = format!(
            "{READ_SYSTEM_PROMPT}\n\n{}\n\nReturn only the assistant answer as one JSON object \
             matching this exact schema: {}",
            reading.instructions, reading.schema
        );
        let mut args = apart("", ["--system-prompt-file", "{dir}/system.txt"]);
        args.extend(chosen(reading));
        let both_ways = [
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
        ];
        args.extend(both_ways.map(str::to_owned));
        Some(Apart {
            launch: self.launched(args, Vec::new()),
            files: vec![("system.txt".to_owned(), system)],
            links: Vec::new(),
            keeps: KEPT_APART.to_vec(),
        })
    }

    fn remembers(&self) -> bool {
        true
    }

    fn next_message(&self, message: &str) -> Vec<u8> {
        let said = json!({"type": "user", "message": {"role": "user", "content": message}});
        format!("{said}\n").into_bytes()
    }

    fn next_answer(&self, line: &str) -> Option<Result<String, String>> {
        let event: Value = serde_json::from_str(line).ok()?;
        if event["type"] != "result" {
            return None;
        }
        let said = event["result"].as_str().unwrap_or_default().to_owned();
        Some(if event["is_error"] == true {
            Err(said)
        } else {
            Ok(said)
        })
    }
}

impl Claude {
    fn launched(&self, args: Vec<String>, stdin: Vec<u8>) -> Launch {
        Launch {
            prompt_as_file: false,
            before_stop: None,
            program: self.program.clone(),
            args,
            env: vec![(NO_FILE_BY_NAME.0.to_owned(), NO_FILE_BY_NAME.1.to_owned())],
            stdin,
        }
    }
}

/// A `claude -p` that keeps no conversation and has nothing of its user's: no tools but these,
/// no MCP servers, commands or settings, and this system prompt in place of its own.
fn apart(tools: &str, system: [&str; 2]) -> Vec<String> {
    let bare = [
        "-p",
        "--no-session-persistence",
        "--strict-mcp-config",
        "--tools",
        tools,
        "--disable-slash-commands",
        "--setting-sources",
        "",
    ];
    bare.into_iter().chain(system).map(str::to_owned).collect()
}

/// The model and effort a reading is set to.
fn chosen(reading: &Reading) -> impl Iterator<Item = String> + '_ {
    [("--model", &reading.model), ("--effort", &reading.effort)]
        .into_iter()
        .filter_map(|(flag, value)| Some((flag, value.as_ref()?)))
        .filter(|(_, value)| !value.trim().is_empty())
        .flat_map(|(flag, value)| [flag.to_owned(), value.clone()])
}

/// The marks between which Claude Code hands the model what is not the user's own words.
const REMINDER: (&str, &str) = ("<system-reminder>", "</system-reminder>");

/// What the Host says after the user's words: who the agent is, whose turn it is, and how to
/// speak when the answer is read aloud. `None` when a primed turn has no per-turn directives.
fn reminder(told: &told::Turn, session: &str) -> Option<String> {
    let said = told.beside(session);
    if said.is_empty() {
        return None;
    }
    let (opens, ends) = REMINDER;
    Some(format!("{opens}\n{said}\n{ends}"))
}

fn text_of(value: &Value) -> &str {
    value.as_str().unwrap_or("")
}

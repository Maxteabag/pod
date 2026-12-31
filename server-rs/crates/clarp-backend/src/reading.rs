//! A question that a tool answers by itself, apart from every agent and with nothing to act with.
use crate::Launch;
use std::path::PathBuf;

/// Something a tool's model is to read and say something of, and must never act on: a
/// janitor that explains what agents do is shown what they did, which is whatever stood in
/// their work.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reading {
    /// How to answer: for whom, how long.
    pub instructions: String,
    /// What is to be read.
    pub asked: String,
    /// The shape the answer has to have, as a JSON schema. Empty: the instructions say it
    /// themselves, and Claude Code is given them alone as its system prompt.
    pub schema: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Optional workspace directory for strictly read-only file inspection.
    /// When `None`, the tool runs in an empty scratch directory with all tools disabled.
    pub read_dir: Option<PathBuf>,
}

/// How to start a tool for a [`Reading`]: in a directory of its own that holds these files
/// and nothing else, with nothing to act with, and with no more of the Host's environment
/// than is named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Apart {
    /// `{dir}` in an argument or a variable stands for the directory that is made for it.
    pub launch: Launch,
    /// The files it is given there, each by its name.
    pub files: Vec<(String, String)>,
    /// What is linked into a home of its own there (`{dir}/home`), each by its place in it: a
    /// tool that tells its model what stands in its user's home runs in one that holds its login
    /// and nothing else. The login is renewed where it lies, so only a tool that saves it through
    /// a link may be given one. Empty: it runs in its user's home.
    pub links: Vec<(String, PathBuf)>,
    /// The variables of the environment it is left with.
    pub keeps: Vec<&'static str>,
}

/// What a tool is given of its user's home when it answers one question in a home of its
/// own: a tool that keeps every conversation it ever had in its user's home, and lets go
/// of the oldest, would otherwise forget its agents' conversations for the questions a
/// Host asks it all day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnHome {
    /// What is linked there from the user's home, by its place in it: the tool's login, so
    /// that a login that is made anew reaches it.
    pub linked: &'static [&'static str],
    /// What is copied there: the settings the tool would otherwise ask its user for.
    pub copied: &'static [&'static str],
}

/// How a tool can be held to reading, with nothing of the Host's or the user's to act with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadsOnly {
    /// It stays, and answers one message after another ([`crate::Backend::reads_on`]).
    Kept,
    /// It starts for each question ([`crate::Backend::reads`]).
    Once,
}

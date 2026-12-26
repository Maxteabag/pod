//! Pure Goals domain rules, validation, CLI parsing, and summary/receipt projections
//! without any Host, HTTP, or async runtime dependencies.
//!
//! Covers:
//! - [`cli`]: `clarp-goal` CLI argument parsing (`Ask`, `About`, `Written`, `owner_of`),
//!   exit-code conventions, and tool refusal formatting.
//! - [`events`]: Goals feature hub event constants, bookkeeping job/wake ID helpers, and
//!   keeper event cursor clamping.
//! - [`validation`]: `/task-plan/*` request parsing and native-goal validation.
//! - [`keeper`]: Goal keeper receipt ordering, per-goal/age/global rolling retention pruning,
//!   and client receipt projection.

pub mod cli;
pub mod events;
pub mod keeper;
pub mod validation;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;

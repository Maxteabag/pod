//! Durable ledger state machine for saved Claude profile authentication repair.
//!
//! Persisted inside `Kept.repair` (`fleet.db`). Enforces host-wide and per-profile daily caps,
//! exponential failure backoff (6h -> 24h), `needs_user` stop, clock-rollback / salt-rotation
//! refusal, and quarantine/independent verification.
//!
//! An attempt that ended without proof of what it left behind (its cleanup unconfirmed, or its
//! Host gone while it ran) pauses automatic repair of that account alone: it gives the one
//! repair slot back, so the other accounts are repaired as before. The pause is told to the
//! owner once, and ends when a fresh reading shows the account signed in and usable.

use std::collections::{BTreeMap, BTreeSet};

use clarp_kernel::seat_switch::Seat;
use clarp_kernel::seats::Seats;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::policy::{
    MAX_PROFILES, RepairCode, RepairProfile, repair_profile_usable, saved_inactive_profiles,
};

pub const DAY_MS: i64 = 86_400_000;
pub const HOUR_MS: i64 = 3_600_000;
pub const FIRST_BACKOFF_MS: i64 = 6 * HOUR_MS;
pub const REPEAT_BACKOFF_MS: i64 = 24 * HOUR_MS;
pub const PER_PROFILE_DAILY_CAP: u32 = 2;
pub const HOST_DAILY_CAP: u32 = 3;
pub const MAX_RECENT_RUNS: usize = 32;
const LEDGER_VERSION: u32 = 1;

/// Per-profile durable repair state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepairStatus {
    Cooldown,
    Failed,
    NeedsUser,
    Repaired,
    RepairedUnverified,
    Repairing,
}

impl RepairStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cooldown => "cooldown",
            Self::Failed => "failed",
            Self::NeedsUser => "needs_user",
            Self::Repaired => "repaired",
            Self::RepairedUnverified => "repaired_unverified",
            Self::Repairing => "repairing",
        }
    }
}

/// Lifecycle phase of an in-flight repair claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepairPhase {
    Reserved,
    SpawnPending,
    Running,
    Cleaned,
    Uncertain,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControllerId {
    pub pid: u32,
    pub token: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveRepair {
    pub key: String,
    pub nonce: String,
    pub owner_id: String,
    pub generation: u64,
    pub run_id: String,
    pub controller: ControllerId,
    pub phase: RepairPhase,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileRecord {
    pub alias_key: String,
    pub status: RepairStatus,
    pub attempts: u32,
    pub failures: u32,
    pub next_retry_at: i64,
    pub last_code: RepairCode,
    pub day: i64,
    pub day_count: u32,
    pub updated_at: i64,
    pub nonce: String,
    pub unverified: bool,
    /// Since when automatic repair of this account is paused, after an attempt whose outcome is
    /// not known. A Host from before it ignores it and still holds the account by `unverified`.
    #[serde(default)]
    pub paused_at: Option<i64>,
    /// Whether the owner was told of this pause.
    #[serde(default)]
    pub pause_told: bool,
}

impl ProfileRecord {
    fn pause_untold(&self) -> bool {
        self.paused_at.is_some() && !self.pause_told
    }
}

/// A pause the owner is to be told of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PauseNotice {
    pub alias: String,
    pub paused_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepairClaim {
    pub key: String,
    pub nonce: String,
    pub owner_id: String,
    pub generation: u64,
    pub run_id: String,
}

fn default_version() -> u32 {
    LEDGER_VERSION
}

/// Durable Host-wide repair ledger persisted inside `Kept` in `fleet.db`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RepairLedger {
    #[serde(default = "default_version")]
    pub v: u32,
    pub identity_binding: Option<String>,
    pub clock: i64,
    pub day: i64,
    pub day_count: u32,
    pub active: Option<ActiveRepair>,
    pub runs: Vec<String>,
    pub profiles: BTreeMap<String, ProfileRecord>,
}

impl Default for RepairLedger {
    fn default() -> Self {
        Self {
            v: LEDGER_VERSION,
            identity_binding: None,
            clock: 0,
            day: 0,
            day_count: 0,
            active: None,
            runs: Vec::new(),
            profiles: BTreeMap::new(),
        }
    }
}

impl RepairLedger {
    pub fn identity_key(seats: &Seats, alias: &str, email: &str, org_uuid: &str) -> String {
        let lower_email = email.to_ascii_lowercase();
        seats.bound_key(&[
            "identity",
            "claude",
            alias,
            &lower_email,
            org_uuid,
            "auth-repair",
        ])
    }

    pub fn alias_key(seats: &Seats, alias: &str) -> String {
        seats.bound_key(&["identity", "claude", alias, "", "", "auth-repair-alias"])
    }

    fn check_state(&self, seats: &Seats, now: i64) -> Result<(), &'static str> {
        if self.v != LEDGER_VERSION {
            return Err("invalid_state");
        }
        if now < 0 || self.clock > now {
            return Err("clock_rollback");
        }
        if !self.profiles.is_empty() {
            if !seats.has_salt() {
                return Err("invalid_identity_binding");
            }
            if self.identity_binding.as_deref() != Some(seats.salt_binding().as_str()) {
                return Err("invalid_identity_binding");
            }
        }
        Ok(())
    }

    fn apply_failure(row: &mut ProfileRecord, code: RepairCode, now: i64) {
        row.status = RepairStatus::Failed;
        row.last_code = code;
        row.failures = row.failures.saturating_add(1);
        row.updated_at = now;
        let delay = if row.failures == 1 {
            FIRST_BACKOFF_MS
        } else {
            REPEAT_BACKOFF_MS
        };
        row.next_retry_at = now.saturating_add(delay);
    }

    /// Stops automatic repair of this account alone. One that already waits for its owner
    /// (`needs_user`) was told of as that, and is not paused on top of it.
    fn pause(row: &mut ProfileRecord, now: i64) {
        row.unverified = true;
        if row.status != RepairStatus::NeedsUser && row.paused_at.is_none() {
            row.paused_at = Some(now);
            row.pause_told = false;
        }
    }

    /// Gives the one repair slot back where the attempt that holds it is over: its controller
    /// ended, or it was settled as uncertain by a Host that kept the slot for such an attempt.
    /// Where a child may have run, its account is paused. Returns `true` if the ledger changed.
    pub fn release_ended(
        &mut self,
        seats: &Seats,
        controller_ended: impl Fn(&ControllerId) -> bool,
        now: i64,
    ) -> Result<bool, &'static str> {
        if self.active.is_none() {
            return Ok(false);
        }
        self.check_state(seats, now)?;
        let Some(active) = self.active.as_ref() else {
            return Ok(false);
        };
        let row = self.profiles.get_mut(&active.key);
        let settled = active.phase == RepairPhase::Uncertain
            && row
                .as_ref()
                .is_none_or(|row| row.status != RepairStatus::Repairing);
        if !settled && !controller_ended(&active.controller) {
            return Ok(false);
        }
        if let Some(row) = row {
            if row.status == RepairStatus::Repairing {
                Self::apply_failure(row, RepairCode::Interrupted, now);
            }
            if !matches!(active.phase, RepairPhase::Reserved | RepairPhase::Cleaned) {
                Self::pause(row, now);
            }
        }
        self.active = None;
        self.clock = now;
        Ok(true)
    }

    /// The pauses the owner was not told of yet, of the accounts named here. Each is given out
    /// once: it counts as told from then on.
    pub fn take_untold_pauses(&mut self, seats: &Seats, aliases: &[String]) -> Vec<PauseNotice> {
        if !self.profiles.values().any(ProfileRecord::pause_untold) {
            return Vec::new();
        }
        let mut notices = Vec::new();
        for alias in aliases {
            let alias_key = Self::alias_key(seats, alias);
            let mut latest = None;
            for row in self.profiles.values_mut() {
                if row.alias_key == alias_key && row.pause_untold() {
                    row.pause_told = true;
                    latest = latest.max(row.paused_at);
                }
            }
            if let Some(paused_at) = latest {
                notices.push(PauseNotice {
                    alias: alias.clone(),
                    paused_at,
                });
            }
        }
        notices
    }

    fn matches_claim(active: &ActiveRepair, claim: &RepairClaim) -> bool {
        active.key == claim.key
            && active.nonce == claim.nonce
            && active.owner_id == claim.owner_id
            && active.generation == claim.generation
            && active.run_id == claim.run_id
    }

    /// Atomically reserves a single repair attempt for `profile`, enforcing one attempt at a
    /// time, per-profile pause/backoff/daily cap, host-wide daily cap, and one attempt per run.
    #[allow(clippy::too_many_arguments)]
    pub fn reserve(
        &mut self,
        seats: &Seats,
        profile: &RepairProfile,
        owner_id: &str,
        generation: u64,
        run_id: &str,
        nonce: String,
        controller: ControllerId,
        controller_ended: impl Fn(&ControllerId) -> bool,
        now: i64,
    ) -> Result<Option<RepairClaim>, &'static str> {
        self.check_state(seats, now)?;
        if !seats.has_salt() {
            return Err("invalid_identity_binding");
        }
        self.release_ended(seats, controller_ended, now)?;
        if self.active.is_some() {
            return Ok(None);
        }

        let today = now / DAY_MS;
        if self.day < today {
            self.day = today;
            self.day_count = 0;
        }
        if self.day_count >= HOST_DAILY_CAP || self.runs.iter().any(|r| r == run_id) {
            return Ok(None);
        }

        let key = Self::identity_key(seats, &profile.alias, &profile.email, &profile.org_uuid);
        if let Some(row) = self.profiles.get(&key)
            && (row.next_retry_at > now
                || row.status == RepairStatus::NeedsUser
                || row.unverified
                || row.paused_at.is_some()
                || (row.day == today && row.day_count >= PER_PROFILE_DAILY_CAP))
        {
            return Ok(None);
        }

        if !self.profiles.contains_key(&key) {
            if self.profiles.len() >= MAX_PROFILES {
                return Err("state_capacity");
            }
            self.profiles.insert(
                key.clone(),
                ProfileRecord {
                    alias_key: Self::alias_key(seats, &profile.alias),
                    status: RepairStatus::Repairing,
                    attempts: 0,
                    failures: 0,
                    next_retry_at: 0,
                    last_code: RepairCode::Started,
                    day: today,
                    day_count: 0,
                    updated_at: now,
                    nonce: nonce.clone(),
                    unverified: false,
                    paused_at: None,
                    pause_told: false,
                },
            );
            self.identity_binding = Some(seats.salt_binding());
        }

        if let Some(row) = self.profiles.get_mut(&key) {
            if row.day != today {
                row.day = today;
                row.day_count = 0;
            }
            row.status = RepairStatus::Repairing;
            row.attempts = row.attempts.saturating_add(1);
            row.day_count = row.day_count.saturating_add(1);
            row.last_code = RepairCode::Started;
            row.nonce = nonce.clone();
            row.updated_at = now;
        }
        self.day_count = self.day_count.saturating_add(1);
        self.runs.push(run_id.to_string());
        if self.runs.len() > MAX_RECENT_RUNS {
            let drain = self.runs.len() - MAX_RECENT_RUNS;
            self.runs.drain(0..drain);
        }
        self.active = Some(ActiveRepair {
            key: key.clone(),
            nonce: nonce.clone(),
            owner_id: owner_id.to_string(),
            generation,
            run_id: run_id.to_string(),
            controller,
            phase: RepairPhase::Reserved,
        });
        self.clock = now;
        Ok(Some(RepairClaim {
            key,
            nonce,
            owner_id: owner_id.to_string(),
            generation,
            run_id: run_id.to_string(),
        }))
    }

    /// Advances the active claim's phase (`Reserved -> SpawnPending -> Running -> Cleaned|Uncertain`).
    pub fn advance_phase(
        &mut self,
        seats: &Seats,
        claim: &RepairClaim,
        controller: &ControllerId,
        next: RepairPhase,
        now: i64,
    ) -> Result<bool, &'static str> {
        self.check_state(seats, now)?;
        let Some(active) = self.active.as_mut() else {
            return Ok(false);
        };
        if !Self::matches_claim(active, claim) || &active.controller != controller {
            return Ok(false);
        }
        let valid = matches!(
            (active.phase, next),
            (RepairPhase::Reserved, RepairPhase::SpawnPending)
                | (
                    RepairPhase::SpawnPending,
                    RepairPhase::Running | RepairPhase::Uncertain
                )
                | (
                    RepairPhase::Running,
                    RepairPhase::Cleaned | RepairPhase::Uncertain
                )
        );
        if !valid {
            return Err("invalid_phase");
        }
        active.phase = next;
        if let Some(row) = self.profiles.get_mut(&claim.key) {
            row.unverified = true;
            row.updated_at = now;
        }
        self.clock = now;
        Ok(true)
    }

    /// Settles an active repair attempt with its closed primitive outcome. Without a confirmed
    /// cleanup its account is paused; the slot is free for the others either way.
    #[allow(clippy::too_many_arguments)]
    pub fn finish(
        &mut self,
        seats: &Seats,
        claim: &RepairClaim,
        controller: &ControllerId,
        code: RepairCode,
        cleanup_confirmed: bool,
        owner_current: bool,
        now: i64,
    ) -> Result<bool, &'static str> {
        if matches!(code, RepairCode::Started | RepairCode::Verified) {
            return Err("invalid_outcome");
        }
        self.check_state(seats, now)?;
        let Some(active) = self.active.as_ref() else {
            return Ok(false);
        };
        if !Self::matches_claim(active, claim) || &active.controller != controller {
            return Ok(false);
        }
        let Some(row) = self.profiles.get_mut(&claim.key) else {
            return Err("invalid_state");
        };
        if row.status != RepairStatus::Repairing {
            return Ok(false);
        }
        let effective = if owner_current {
            code
        } else {
            RepairCode::Interrupted
        };
        Self::apply_failure(row, effective, now);
        row.unverified =
            matches!(code, RepairCode::Repaired | RepairCode::AlreadyOk) || !cleanup_confirmed;
        if matches!(effective, RepairCode::Repaired | RepairCode::AlreadyOk) && cleanup_confirmed {
            row.status = RepairStatus::RepairedUnverified;
        } else if matches!(
            effective,
            RepairCode::NeedsUser | RepairCode::IdentityMismatch
        ) {
            row.status = RepairStatus::NeedsUser;
        } else if effective == RepairCode::Cooldown {
            row.status = RepairStatus::Cooldown;
        }
        if !cleanup_confirmed {
            Self::pause(row, now);
        }
        self.active = None;
        self.clock = now;
        Ok(true)
    }

    /// Read-only quarantine when `auto_repair_auth` is OFF: never mutates state, and withholds
    /// only inactive aliases with existing unverified repair debt.
    pub fn quarantine_readonly(
        &self,
        seats: &Seats,
        accounts: &mut [Seat],
        now: i64,
    ) -> Result<(), &'static str> {
        let protected: BTreeSet<&str> = self
            .profiles
            .values()
            .filter(|row| row.unverified || row.status == RepairStatus::RepairedUnverified)
            .map(|row| row.alias_key.as_str())
            .collect();
        if protected.is_empty() {
            return Ok(());
        }
        self.check_state(seats, now)?;
        for seat in accounts.iter_mut() {
            if !seat.active && protected.contains(Self::alias_key(seats, &seat.alias).as_str()) {
                seat.remaining = None;
                seat.secondary = None;
            }
        }
        Ok(())
    }

    /// Verifies unverified (and recovers manually-fixed `needs_user`) profiles against a fresh
    /// `hotseat list --json` read, and quarantines any still-unverified inactive aliases.
    /// A paused account that is signed in again is verified here, which ends its pause and the
    /// wait that came with it.
    /// Returns `true` if the ledger changed and should be persisted.
    pub fn verify_and_quarantine(
        &mut self,
        seats: &Seats,
        accounts: &mut [Seat],
        payload: &Value,
        requested_model: &str,
        read_started_ms: i64,
        now: i64,
    ) -> Result<bool, &'static str> {
        let needs_check = self.profiles.values().any(|row| {
            row.unverified
                || matches!(
                    row.status,
                    RepairStatus::Repairing
                        | RepairStatus::RepairedUnverified
                        | RepairStatus::NeedsUser
                )
        });
        if !needs_check {
            return Ok(false);
        }
        self.check_state(seats, now)?;

        let saved = saved_inactive_profiles(payload);
        let active_key = self.active.as_ref().map(|a| a.key.clone());
        let mut verified_keys = Vec::new();
        for profile in &saved {
            let key = Self::identity_key(seats, &profile.alias, &profile.email, &profile.org_uuid);
            if active_key.as_deref() == Some(key.as_str()) {
                continue;
            }
            let Some(row) = self.profiles.get(&key) else {
                continue;
            };
            let checkable = row.unverified
                || matches!(
                    row.status,
                    RepairStatus::RepairedUnverified | RepairStatus::NeedsUser
                );
            if !checkable || read_started_ms < row.updated_at {
                continue;
            }
            let other_unverified_same_alias = self.profiles.iter().any(|(other_key, other)| {
                other_key != &key && other.alias_key == row.alias_key && other.unverified
            });
            if other_unverified_same_alias {
                continue;
            }
            if repair_profile_usable(payload, profile, requested_model, read_started_ms, now) {
                verified_keys.push(key);
            }
        }

        let changed = !verified_keys.is_empty();
        for key in verified_keys {
            if let Some(row) = self.profiles.get_mut(&key) {
                row.status = RepairStatus::Repaired;
                row.last_code = RepairCode::Verified;
                row.unverified = false;
                row.failures = 0;
                row.updated_at = now;
                if row.paused_at.take().is_some() {
                    row.pause_told = false;
                    row.next_retry_at = 0;
                }
            }
        }
        if changed {
            self.clock = now;
        }

        let protected: BTreeSet<&str> = self
            .profiles
            .values()
            .filter(|row| {
                row.unverified
                    || matches!(
                        row.status,
                        RepairStatus::Repairing | RepairStatus::RepairedUnverified
                    )
            })
            .map(|row| row.alias_key.as_str())
            .collect();
        for seat in accounts.iter_mut() {
            if !seat.active && protected.contains(Self::alias_key(seats, &seat.alias).as_str()) {
                seat.remaining = None;
                seat.secondary = None;
            }
        }
        Ok(changed)
    }

    /// Withholds inactive seats whose aliases are currently in flight.
    pub fn withhold_aliases(accounts: &mut [Seat], aliases: &[String]) {
        if aliases.is_empty() {
            return;
        }
        for seat in accounts.iter_mut() {
            if !seat.active && aliases.iter().any(|a| a == &seat.alias) {
                seat.remaining = None;
                seat.secondary = None;
            }
        }
    }

    /// Closed status counts for the janitor run summary; never includes raw identities.
    pub fn preview(&self) -> String {
        let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
        for row in self.profiles.values() {
            if row.paused_at.is_some() {
                *counts.entry("paused").or_insert(0) += 1;
            } else if row.status != RepairStatus::Repaired {
                *counts.entry(row.status.as_str()).or_insert(0) += 1;
            }
        }
        if counts.is_empty() {
            return String::new();
        }
        let parts: Vec<String> = counts
            .into_iter()
            .map(|(status, count)| format!("{status}: {count}"))
            .collect();
        format!("Auth repair: {}", parts.join(", "))
    }
}

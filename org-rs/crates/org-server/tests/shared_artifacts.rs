//! Artifacts that their owner shares: what each caller can do with them on every route, who hears
//! when that changes, and that nothing is left to somebody from whom they were taken back.
use org::*;
use scene::*;
use serde_json::{json, Value};

#[path = "shared_artifacts/by_agent.rs"]
mod by_agent;
#[path = "shared_artifacts/files.rs"]
mod files;
#[path = "shared_artifacts/gone.rs"]
mod gone;
#[path = "shared_artifacts/left.rs"]
mod left;
#[path = "people/org.rs"]
mod org;
#[path = "shared_artifacts/pages.rs"]
mod pages;
#[path = "shared_artifacts/scene.rs"]
mod scene;
#[path = "shared_artifacts/versions.rs"]
mod versions;
#[path = "shared_artifacts/who.rs"]
mod who;

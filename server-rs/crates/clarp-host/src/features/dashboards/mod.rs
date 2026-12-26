//! The Dashboards feature: custom owner dashboards served by the Host.
//!
//! The domain (the three drop-in forms under `<data_dir>/dashboards/`, discovery, writing,
//! assets and the payloads) is the `clarp-dashboards` crate. This module joins it to the Host
//! and is registered only when the `dashboards` module is enabled:
//!
//! - `GET /dashboards` — list discovered dashboards + directory path.
//! - `GET /dashboards/{id}` — load one dashboard (running its live `command` if configured).
//! - `PUT /dashboards/{id}` — create or update a dashboard from the app or an agent.
//!   With `?validate_only=1` it only checks a native one and answers every mistake.
//! - `DELETE /dashboards/{id}` — remove a dashboard.
//! - `POST /dashboards/{id}/action` — invoke a dashboard's `action_command`.
//! - `GET /dashboards/{id}/assets/{*path}` — serve static assets inside `<id>/`.
//!
//! When it is off these paths answer the Host's 404, and nothing is read or written under
//! `<data_dir>/dashboards/`.

pub(super) mod routes;

use std::sync::Arc;

use axum::Router;
use axum::http::StatusCode;
use clarp_dashboards::{Error, ErrorKind};

use super::{EventKinds, FeatureBuild, PodHostFeature};
use crate::edge::{ApiError, App};
use crate::modules::Module;

/// The `FEATURES` entries this feature owns. Clients find Dashboards itself by the `dashboards`
/// key of the `modules` manifest; a Host without `dashboard_validate_only` would keep what it was
/// only asked to check.
pub const CAPABILITIES: &[&str] = &["dashboard_validate_only"];

/// The hub events that belong to Dashboards.
pub const EVENT_KINDS: EventKinds = EventKinds {
    exact: &[],
    prefixes: &["dashboard-", "dashboards-", "dashboard_"],
    roster_prefixes: &["dashboard-", "dashboards-"],
    artifact_types: &["dashboard"],
};

/// Builds the feature; the registry calls it only when the `dashboards` module is enabled.
pub fn build(_: &FeatureBuild<'_>) -> Result<Arc<dyn PodHostFeature>, String> {
    Ok(Arc::new(Dashboards))
}

struct Dashboards;

impl PodHostFeature for Dashboards {
    fn id(&self) -> &'static str {
        Module::Dashboards.key()
    }

    fn capabilities(&self) -> &'static [&'static str] {
        CAPABILITIES
    }

    fn event_kinds(&self) -> &'static EventKinds {
        &EVENT_KINDS
    }

    fn routes(&self) -> Router<App> {
        routes::routes()
    }
}

impl From<Error> for ApiError {
    fn from(error: Error) -> Self {
        let status = match error.kind() {
            ErrorKind::BadRequest => StatusCode::BAD_REQUEST,
            ErrorKind::NotFound => StatusCode::NOT_FOUND,
            ErrorKind::Forbidden => StatusCode::FORBIDDEN,
            ErrorKind::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            ErrorKind::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        };
        ApiError::new(status, error.message())
    }
}

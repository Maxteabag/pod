//! Host routes and first-class module registration for custom widgets.

mod routes;

use std::any::Any;
use std::sync::Arc;

use axum::Router;
use axum::http::StatusCode;
use clarp_widgets::{Error, Widgets};

use super::{EventKinds, FeatureBuild, PodHostFeature};
use crate::edge::{ApiError, App};
use crate::modules::Module;

pub const CAPABILITIES: &[&str] = &["custom_widgets"];

pub const EVENT_KINDS: EventKinds = EventKinds {
    exact: &[],
    prefixes: &[],
    roster_prefixes: &[],
    artifact_types: &["widget"],
};

pub fn build(input: &FeatureBuild<'_>) -> Result<Arc<dyn PodHostFeature>, String> {
    let root = input.config.data_dir.join("widgets");
    Ok(Arc::new(WidgetFeature(Arc::new(Widgets::new(root)))))
}

struct WidgetFeature(Arc<Widgets>);

impl PodHostFeature for WidgetFeature {
    fn id(&self) -> &'static str {
        Module::Widgets.key()
    }

    fn capabilities(&self) -> &'static [&'static str] {
        CAPABILITIES
    }

    fn event_kinds(&self) -> &'static EventKinds {
        &EVENT_KINDS
    }

    fn service(&self) -> Option<Arc<dyn Any + Send + Sync>> {
        Some(self.0.clone())
    }

    fn routes(&self) -> Router<App> {
        routes::routes()
    }
}

impl From<Error> for ApiError {
    fn from(error: Error) -> Self {
        let status = match error {
            Error::Invalid(_) => StatusCode::BAD_REQUEST,
            Error::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Error::Missing => StatusCode::NOT_FOUND,
            Error::Storage(_) => StatusCode::INTERNAL_SERVER_ERROR,
            Error::Command(_) => StatusCode::BAD_GATEWAY,
        };
        ApiError::new(status, error.to_string())
    }
}

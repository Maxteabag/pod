//! Keep public catalog errors stable without echoing rejected input.
use org_core::ApiError;
use pod_ui_v1::{is_valid_slug, Definition};
use serde_json::Value;

pub(super) fn check_id(id: &str) -> Result<(), ApiError> {
    if !is_valid_slug(id) {
        return Err(ApiError::bad_request(
            "invalid_artifact_type",
            "invalid artifact type id",
        ));
    }
    Ok(())
}

pub(super) fn definition(id: &str, raw: &Value) -> Result<(), ApiError> {
    Definition::from_catalog(id, raw).map(|_| ()).map_err(|_| {
        ApiError::bad_request(
            "invalid_artifact_type",
            "expected a portable pod_ui_v1 or pod_ui_v2 template",
        )
    })
}

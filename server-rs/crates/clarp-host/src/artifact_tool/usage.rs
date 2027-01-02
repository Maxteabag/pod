use serde_json::{Map, Value};

use crate::edge::ApiError;
use crate::media_manage::Denied;

pub(super) const USAGE: &str = "usage: agent_artifacts.py create SESSION TYPE TITLE [SUMMARY] [JSON_PAYLOAD] [--library ID] [--artifact-id ID] [--version-label L] | \
publish-version ARTIFACT_ID [--file FILE] [--title T] [--summary S] [--cover FILE] [--chapters FILE] [--payload FILE] [--version-label L] [--expected-revision N] | \
history ARTIFACT_ID [--revision N] [--limit N] [--offset N] | \
restore ARTIFACT_ID --revision N [--expected-revision N] | \
link ARTIFACT_ID [--expires 7d] [--one-person] [--from NAME] [--ask [--to WHOM]] | links ARTIFACT_ID | end-link ARTIFACT_ID LINK_ID | \
create-ui SESSION TITLE (JSON|@FILE|--type ID [--org]) [--data JSON] [--validate-only] | \
update-ui ARTIFACT_ID JSON [--expected-revision N] [--replace|--layout|--desktop-layout] [--desktop-only|--universal] [--validate-only] | \
promote-type ARTIFACT_ID TYPE_ID [--name NAME] [--expected-revision N] [--validate-only] | \
share-type TYPE_ID [--expected-digest DIGEST] [--validate-only] | list-types [--org] | \
publish-render-spec REQUEST_FILE [--validate-only] | \
create-form SESSION TITLE HTML_FILE SCHEMA_FILE --version V --artifact-id ID [--version-label L] | \
create-report SESSION TITLE HTML_FILE [--summary S] [--artifact-id ID] [--version V] [--version-label L] | \
form-events ARTIFACT_ID [--draft-key KEY] [--after N] [--limit N] [--output JSONL] [--overwrite] | \
report-history ARTIFACT_ID [--version V] [--revision N] [--limit N] [--offset N] | \
decision SESSION TITLE QUESTION YES_LABEL NO_LABEL [JSON_PAYLOAD] [OPTIONS] | \
question SESSION TITLE QUESTION JSON_OPTIONS [--no-custom] [OPTIONS] | \
input SESSION TITLE PROMPT [--hint one_time_code] [--expires-in S] [OPTIONS] | \
wait ARTIFACT_ID [--timeout S] | \
attention [--session SESSION] [--include-archived] | withdraw SESSION DECISION_ID | \
answer-on-behalf SESSION DECISION_ID EXPECTED_REVISION JSON_BODY | \
update ARTIFACT_ID STATUS [JSON_PAYLOAD] | chapters ARTIFACT_ID CHAPTERS_FILE | progress ARTIFACT_ID VALUE [CONTENT] | list SESSION | \
library {list [ARTIFACT_ID],create,rename,edit,move,delete} ... | \
library add LIBRARY_ID ARTIFACT_ID (move primary) | library include LIBRARY_ID ARTIFACT_ID (keep primary) | \
library remove LIBRARY_ID ARTIFACT_ID --if-revision REVISION (remove extra) | \
library set ARTIFACT_ID [LIBRARY_ID ...] [--if-revision REVISION] (replace all placements)";

/// A refusal of the Host as the tool says it: the status as the Python tool prints it, and
/// why.
pub(super) fn refusal(error: &ApiError) -> String {
    let status = error.status();
    format!(
        "HTTP Error {}: {}: {}",
        status.as_u16(),
        status.canonical_reason().unwrap_or("Error"),
        error.message()
    )
}

/// Why a file was not published, as the tool says it.
pub(super) fn denied(denied: &Denied) -> String {
    match denied {
        Denied::Error(error) => refusal(error),
        Denied::Gone { id, .. } => format!("media asset removed: {id}"),
    }
}

pub(super) fn json_object(given: &str, what: &str) -> Result<Map<String, Value>, String> {
    clarp_artifacts::cli::json_object(given, what)
}

/// `decision`, `question` and `input`: what is asked of the user, as a body for the Host.
pub(super) fn ask_body(
    cmd: &str,
    args: &[String],
    now_ms: i64,
) -> Result<(Map<String, Value>, bool), String> {
    clarp_artifacts::cli::build_ask_body(cmd, args, now_ms)
}

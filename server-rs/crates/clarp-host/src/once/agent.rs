use super::{Duration, Reading, Unanswered, read_answer, read_on};

/// A private conversation must never go through the shared login.
pub(crate) async fn read_for_agent(
    app: &crate::edge::App,
    record: &crate::fleet::AgentRecord,
    reading: &Reading,
    within: Duration,
) -> Result<String, Unanswered> {
    let Some(binding) = record.binding().map_err(Unanswered::NotStarted)? else {
        return read_on(app, &record.backend, reading, within).await;
    };
    let tool = super::reader::bound(binding).await?;
    read_answer(
        &app.config.shim,
        &record.backend,
        reading,
        within,
        false,
        Some(tool),
        super::ReadPolicy::Standard,
    )
    .await
    .map(|(text, _)| text)
}

use super::{Duration, Reading, Unanswered, read_answer, read_on};

/// A private conversation must never go through the shared login.
pub(crate) async fn read_for_agent(
    app: &crate::edge::App,
    record: &crate::fleet::AgentRecord,
    reading: &Reading,
    within: Duration,
) -> Result<String, Unanswered> {
    use crate::fleet::AgentBinding;
    let Some(binding) = record.binding().map_err(Unanswered::NotStarted)? else {
        return read_on(app, &record.backend, reading, within).await;
    };
    let tool = tokio::task::spawn_blocking(move || {
        binding.admits()?;
        Ok::<_, String>(match binding {
            AgentBinding::Codex(own) => clarp_backend::codex_bound(own),
            AgentBinding::Agy(own) => clarp_backend::agy_acp_bound(own),
        })
    })
    .await
    .map_err(|e| Unanswered::NotStarted(e.to_string()))?
    .map_err(Unanswered::NotStarted)?;
    read_answer(
        &app.config.shim,
        &record.backend,
        reading,
        within,
        false,
        Some(tool),
    )
    .await
    .map(|(text, _)| text)
}

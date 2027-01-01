use super::*;

pub(super) async fn resolve(
    app: &App,
    tool: &str,
    model: &str,
    effort: &str,
) -> Result<janitor_defaults::JanitorDefaults, Ended> {
    janitor_defaults::for_job(
        app,
        janitor_defaults::Job::Agent,
        IDENTITY.tier,
        tool,
        model,
        effort,
    )
    .await
    .map_err(|why| {
        eprintln!("clarp-host: Goal keeper: {why}");
        Ended::Failed(Cow::Borrowed("janitor_tool_unavailable"))
    })
}

pub(super) async fn record_failure(app: &App, run: &Run, count: usize, why: String) {
    let recorded = app
        .janitors
        .with(app, |book, world, now_ms| {
            let result = json!({"summary":why, "item_count":0, "target_count":count});
            book.complete_run(
                &run.run_id,
                "failed",
                Some(&result),
                &why,
                Some(("failed", why.as_str())),
                world,
                now_ms,
            )
        })
        .await;
    if !matches!(recorded, Ok(Ok(_))) {
        eprintln!("clarp-host: could not record Goal keeper readiness failure");
    }
}

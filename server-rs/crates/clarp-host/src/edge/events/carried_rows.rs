use super::*;

/// The rows a `transcript-updated` stands for, as `/log` answers a delta from its `rows_from`
/// with `include_tool_details=0` and the connection's own options (`include_automated`, and
/// `coordination=auto` where asked), put in the event for a connection that asked (`carried`):
/// read once for every connection that asks with the same options, and not waited for past
/// `carried::WITHIN`. `None`: the event goes as it is.
pub(super) async fn with_rows(
    app: &App,
    published: &Published,
    options: crate::carried::Options,
) -> Option<crate::carried::Carried> {
    if !published.has_rows_from {
        return None;
    }
    let read = || {
        rows_of(
            app.clone(),
            published.json.clone(),
            Arc::clone(&published.id_str),
            options,
        )
    };
    let page = app
        .hub
        .carried
        .get(published.id, options, crate::carried::WITHIN, read)
        .await?;
    if options.log {
        let directory = app.fleet.directory();
        let id = &directory.by_session_any(&page.session)?.record.agent_id;
        let policy = crate::hidden_coordination::policy(
            &directory,
            id,
            clarp_kernel::hidden_coordination::Mode::Auto,
        );
        if !page.matches_chat(published.preview.as_ref()?, id, policy.visibility.word()) {
            return None;
        }
    }
    Some(page)
}

async fn rows_of(
    app: App,
    json: crate::hub::SharedStr,
    id_str: Arc<str>,
    options: crate::carried::Options,
) -> Option<crate::carried::Carried> {
    let mut event: Value = serde_json::from_str(&json).ok()?;
    if event["type"] != "transcript-updated" {
        return None;
    }
    let from = event["rows_from"].as_u64().filter(|from| *from > 0)?;
    let session = event["session"].as_str()?.to_string();
    let same_agent = || {
        app.anyone(&session).is_some_and(|member| {
            Some(member.record.agent_id.as_str()) == event["agent_id"].as_str()
        })
    };
    if options.log && !same_agent() {
        return None;
    }
    let query = LogQuery {
        session: session.clone(),
        limit: Some(crate::carried::ROWS_MAX),
        after_revision: Some(from),
        include_automated: Some(if options.automated { "1" } else { "0" }.to_string()),
        include_tool_details: Some("0".to_string()),
        coordination: options.coordination.then(|| "auto".to_string()),
        ..LogQuery::default()
    };
    let answer = log_answer(&app, query, None).await.ok()?;
    if options.log && !same_agent() {
        return None;
    }
    let visibility = answer["coordination"]["visibility"]
        .as_str()
        .map(str::to_string);
    let carried = if options.log {
        crate::carried::carry_log(&mut event, answer)
    } else {
        crate::carried::carry(&mut event, answer, options.coordination)
    };
    carried.then(|| {
        let (json, sse_frame) = crate::hub::frame_value_with_id(&event, &id_str);
        crate::carried::Carried {
            json,
            sse_frame,
            session,
            visibility,
        }
    })
}

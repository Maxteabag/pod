//! On whose word an agent works on what it was asked for in a call.

use super::*;

/// On its user's. Where an agent's tool opened the call, or wrote something into it, that is not
/// known, and the message says so.
#[tokio::test]
async fn work_from_a_call_that_a_tool_has_a_part_in_says_so() {
    for tool in ["delegate_to_agent", "investigate_with_oracle"] {
        for by_a_tool in [false, true] {
            let name = format!("oracle-whose-word-{tool}-{by_a_tool}");
            let place = crate::unkept::at_the_port::place(&name);
            let app = place.app().await;
            let worker = CreateAgentRequest {
                name: "Worker".into(),
                backend: Some("scripted".into()),
                ..CreateAgentRequest::default()
            };
            let worker = app.fleet.create(worker).await.unwrap().unwrap();
            let mut call = call_for(tool, &worker.session);
            if call.asked.strategy == Strategy::DirectContact {
                call.asked.direct_agent_id = Some(worker.agent_id.clone());
            }
            earlier_action(&app, &call).await;
            let (mut session, mut comes) = open(&app, &call).await;
            call.by_a_tool.has_a_part(by_a_tool);
            launch(&mut session, &mut comes, tool, false).await;
            assert!(matches!(comes.recv().await.unwrap(), Came::Done(_)));
            let member = app.member(&worker.session).unwrap();
            let rows = member.agent.tail(20, Which::All).await.unwrap().entries;
            let marks: Vec<bool> = rows
                .iter()
                .filter_map(|row| match &row.entry {
                    Entry::Message(said) => Some(said.by_a_tool),
                    _ => None,
                })
                .collect();
            assert_eq!(marks, [by_a_tool], "{tool}");
        }
    }
}

//! Source positions for replies in a privacy-filtered review.
use super::{ActorError, Entry, Item, REVISION_STEP, Reader, Versioned};

impl Reader<'_> {
    pub(super) fn review_answer(
        &mut self,
        row: &mut Versioned,
        item: &Item,
    ) -> Result<(), ActorError> {
        let seq = item.seq;
        let Entry::Reply(reply) = &row.entry else {
            return Ok(());
        };
        let turn = if reply.turn == 0 {
            let Some(id) = clarp_kernel::front_desk::answers(&reply.id) else {
                return Ok(());
            };
            if let Some((turn, revision)) =
                id.strip_prefix("progress-").and_then(|v| v.split_once('-'))
            {
                let (Ok(turn), Ok(_)) = (turn.parse::<u64>(), revision.parse::<u64>()) else {
                    return Ok(());
                };
                turn
            } else {
                let id = id.strip_prefix("failed-").unwrap_or(id);
                row.dashboard_origin = Some(clarp_kernel::turn::Origin::User);
                row.prompt = super::super::anchors::original_question(self.log, id, seq)?
                    .map(|(pos, at)| (pos * REVISION_STEP, at));
                #[derive(serde::Deserialize)]
                struct Questions {
                    #[serde(default)]
                    answered_messages: Vec<String>,
                }
                let group: Questions = serde_json::from_slice(&item.body)
                    .map_err(|e| super::super::corrupt(item, e))?;
                for source in group.answered_messages {
                    if source == id {
                        continue;
                    }
                    let Some((pos, at)) =
                        super::super::anchors::original_question(self.log, &source, seq)?
                    else {
                        row.prompt = None;
                        break;
                    };
                    row.joined_prompts.push((pos * REVISION_STEP, at));
                }
                return Ok(());
            }
        } else {
            reply.turn
        };
        let anchors = self.anchors(turn)?;
        row.dashboard_origin = anchors.dashboard_origin.clone();
        row.prompt = anchors
            .prompt
            .filter(|(pos, _)| *pos < seq)
            .map(|(pos, at)| (pos * REVISION_STEP, at));
        row.joined_prompts = anchors
            .joined_prompts
            .iter()
            .filter(|(pos, _)| *pos <= seq)
            .map(|(pos, at)| (pos * REVISION_STEP, *at))
            .collect();
        if row.prompt.is_none()
            && matches!(reply.origin, clarp_kernel::turn::Origin::NativeGoal)
            && let Some(start) = self.log.find(&format!("native-goal-{turn}"))?.filter(|r| {
                r.kind == clarp_kernel::journal::kind::NATIVE_GOAL_ATTEMPT && r.seq < seq
            })
        {
            row.dashboard_origin = Some(clarp_kernel::turn::Origin::NativeGoal);
            row.prompt = Some((start.seq * REVISION_STEP, start.ts_ms));
        }
        Ok(())
    }
}

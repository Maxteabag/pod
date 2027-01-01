//! Source positions for replies in a privacy-filtered review.
use super::{ActorError, Entry, REVISION_STEP, Reader, Seq, Versioned};

impl Reader<'_> {
    pub(super) fn review_answer(
        &mut self,
        row: &mut Versioned,
        seq: Seq,
    ) -> Result<(), ActorError> {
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
                row.prompt = super::super::anchors::original_question(self.log, id, seq)?
                    .map(|(pos, at)| (pos * REVISION_STEP, at));
                return Ok(());
            }
        } else {
            reply.turn
        };
        let anchors = self.anchors(turn)?;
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
        Ok(())
    }
}

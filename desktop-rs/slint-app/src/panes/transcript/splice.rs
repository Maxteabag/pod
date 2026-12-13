//! Place live entries and folded history among the durable transcript rows.

use super::*;

impl App {
    /// Puts the live rows where the turn happened (`Presented::anchors`):
    /// after its prompt, before any row written after it began, below every
    /// row written before an entry began, and before unsent messages of
    /// one's own. A durable row that took over a message shows in that
    /// entry's place under the entry's key, so it is updated there, not
    /// inserted, and keeps that key while the chat is shown.
    pub(in crate::panes) fn splice_live(&self, pane: &mut PaneState, live: &clarp_core::live_present::Presented, fresh: &mut Vec<Shown>, rows: &mut Vec<MessageRow>) {
        let mut placed: std::collections::HashMap<String, (Shown, MessageRow)> = std::collections::HashMap::new();
        for entry in live.entries.iter().filter(|e| !e.row.is_empty()) {
            if let Some(index) = fresh.iter().position(|(row, ..)| row.message.id == entry.row) {
                placed.insert(entry.row.clone(), (fresh.remove(index), rows.remove(index)));
            }
        }
        // Where the turn happened: after its prompt and what came before
        // it, before anything written once it began; unsent messages last.
        let messages: Vec<&clarp_core::protocol::Message> = fresh.iter().map(|(row, ..)| &row.message).collect();
        let sent = fresh.iter().rposition(|(row, ..)| !(row.message.pending || row.message.delivery_failed)).map_or(0, |i| i + 1);
        // Each entry at its own place: a turn the Host never settled splits
        // at the newer prompts its later items started after.
        let mut anchors: Vec<usize> = live.anchors(&messages).into_iter().map(|at| at.min(sent)).collect();
        // Only this turn's own local prompt may precede its Working row.
        // A second send still pending in the FIFO stays underneath it.
        if let Some((client, trace)) = self.engine.borrow().feedback_prompt(&pane.session)
            && let Some(prompt) = messages.iter().rposition(|m| m.sent_here && m.id.strip_prefix("u-") == Some(client))
            && let Some(fold) = live.entries.iter().position(|e| e.key.strip_prefix("live:fold:") == Some(trace))
        {
            for at in &mut anchors[fold..] {
                *at = (*at).max(prompt + 1);
            }
        }
        let built: Vec<(Shown, MessageRow)> = live
            .entries
            .iter()
            .map(|entry| {
                if let Some((mut shown, row)) = placed.remove(&entry.row) {
                    pane.slots.insert(entry.row.clone(), entry.key.clone());
                    shown.3 = entry.key.clone();
                    return (shown, row);
                }
                (live_source(entry), pane.rows.live_row(entry))
            })
            .collect();
        // A durable row that held an entry's place keeps it once the turn
        // is gone from the live state, so it never moves.
        for shown in fresh.iter_mut() {
            if let Some(slot) = pane.slots.get(&shown.0.message.id) {
                shown.3 = slot.clone();
            }
        }
        // Last first, so the earlier places still hold; equal places keep
        // the entries' order.
        for ((source, row), at) in built.into_iter().zip(anchors).rev() {
            let at = at.min(fresh.len());
            fresh.insert(at, source);
            rows.insert(at, row);
        }
    }

    /// The quiet line where the Host left coordination between agents out
    /// (`hidden_coordination`, #653): "3 messages between agents" above the
    /// row that follows a run (`hidden_before`), and after the newest row
    /// for a run at the end (`hidden_after`). Opened, the chat is read again
    /// with every run shown for the visit. None when this device turned
    /// the line off, nor while the visit shows them.
    pub(in crate::panes) fn splice_coordination(&self, pane: &mut PaneState, fresh: &mut Vec<Shown>, rows: &mut Vec<MessageRow>, kept: &mut std::collections::HashSet<String>) {
        let after = {
            let engine = self.engine.borrow();
            if !engine.chat_hidden_coordination(&pane.session) || engine.coordination_visit(&pane.session) || !engine.settings().boolean(crate::catalogue::COORDINATION_LINE, true) {
                return;
            }
            engine.conversation(&pane.session).and_then(|c| c.hidden_after().cloned())
        };
        let line = |anchor: &str, count: &clarp_core::json::Object| clarp_core::live_present::Entry {
            key: format!("{}{anchor}", crate::artifacts_view::COORDINATION_PREFIX),
            kind: clarp_core::live_present::Kind::Fold,
            status: "completed".into(),
            title: clarp_core::coordination::line(&clarp_core::coordination::Count::from_json(count)),
            expandable: true,
            ..Default::default()
        };
        let mut at = 0;
        while at < fresh.len() {
            if let Some(count) = fresh[at].0.message.hidden_before.clone() {
                let entry = line(&fresh[at].0.message.id, &count);
                kept.insert(entry.key.clone());
                rows.insert(at, pane.rows.live_row(&entry));
                fresh.insert(at, live_source(&entry));
                at += 1;
            }
            at += 1;
        }
        if let Some(count) = after {
            // After the newest row the Host sent, before unsent ones.
            let end = fresh.iter().rposition(|(row, ..)| !(row.message.pending || row.message.delivery_failed)).map_or(0, |i| i + 1);
            let entry = line("end", &count);
            kept.insert(entry.key.clone());
            rows.insert(end, pane.rows.live_row(&entry));
            fresh.insert(end, live_source(&entry));
        }
    }

    /// Puts each finished turn's fold where the turn is: its entries after
    /// its prompt, among the rows it keeps (every message, commentary
    /// too), in the turn's order. `kept` gathers the entries' keys.
    pub(in crate::panes) fn splice_history(
        &self,
        pane: &mut PaneState,
        history: &clarp_core::history_fold::Folded,
        fresh: &mut Vec<Shown>,
        rows: &mut Vec<MessageRow>,
        kept: &mut std::collections::HashSet<String>,
    ) {
        use clarp_core::history_fold::Piece;
        for fold in &history.folds {
            let position = |fresh: &Vec<Shown>, id: &str| fresh.iter().position(|(row, ..)| row.message.id == id);
            // The turn's rows in its order, in the places they hold.
            if let Some((places, sources)) = clarp_core::history_fold::turn_order(fold, |id| position(&*fresh, id)) {
                let mut taken: Vec<(usize, (Shown, MessageRow))> = Vec::new();
                let mut by_index: Vec<usize> = sources.clone();
                by_index.sort_unstable_by(|a, b| b.cmp(a));
                for index in by_index {
                    taken.push((index, (fresh.remove(index), rows.remove(index))));
                }
                for (place, source) in places.into_iter().zip(sources) {
                    let at = taken.iter().position(|(index, _)| *index == source).expect("a taken row");
                    let (_, (shown, row)) = taken.swap_remove(at);
                    fresh.insert(place, shown);
                    rows.insert(place, row);
                }
            }
            let first_row = fold.pieces.iter().find_map(|p| if let Piece::Row(id) = p { position(fresh, id) } else { None });
            let mut at = fold
                .prompt
                .as_deref()
                .and_then(|id| position(fresh, id))
                .map(|i| i + 1)
                .or(first_row)
                .or_else(|| fold.next.as_deref().and_then(|id| position(fresh, id)))
                .unwrap_or(fresh.len());
            for piece in &fold.pieces {
                match piece {
                    Piece::Row(id) => {
                        if let Some(index) = position(fresh, id) {
                            at = index + 1;
                        }
                    }
                    Piece::Entry(entry) => {
                        kept.insert(entry.key.clone());
                        fresh.insert(at, live_source(entry));
                        rows.insert(at, pane.rows.live_row(entry));
                        at += 1;
                    }
                }
            }
        }
    }
}

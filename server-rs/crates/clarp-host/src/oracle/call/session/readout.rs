//! Keep readout progress provisional through phone cues and provider writes.
use super::*;
use crate::oracle::managed;

/// The ordinary voice writes each append. The other voices combine a
/// function's appends at its finish hook. Keep a read and everything that
/// follows it in order here until we know the route can still deliver it.
pub(super) struct Gather<'a> {
    pub(super) said: &'a mut Said,
    pub(super) function: Option<(String, &'a mut Vec<Value>)>,
}

impl<'a> Gather<'a> {
    pub(super) fn route(
        machine: &mut Conversation,
        route: &Route,
        said: &'a mut Said,
        buffered: &'a mut Option<Vec<Value>>,
    ) -> Self {
        let function = buffered.as_mut().map(|parts| {
            let id = route.ident().to_owned();
            if !parts.is_empty() {
                let write = ReadoutWrite::Function(id.clone());
                if !machine.readout_current(route) || machine.next_readout() != Some(&write) {
                    machine.discard_readout(&write);
                    parts.clear();
                }
            }
            (id, parts)
        });
        Self { said, function }
    }
}

impl Wire for Gather<'_> {
    fn readout(&mut self, event: Value) -> Option<ReadoutWrite> {
        Some(if let Some((id, parts)) = &mut self.function {
            parts.push(event);
            ReadoutWrite::Function(id.clone())
        } else {
            let id = event["event_id"].as_str().unwrap_or_default().to_owned();
            self.said.voice(event);
            ReadoutWrite::Append(id)
        })
    }

    fn voice(&mut self, event: Value) {
        if let Some((_, parts)) = &mut self.function
            && !parts.is_empty()
        {
            parts.push(event);
        } else {
            self.said.voice(event);
        }
    }

    fn hook(&mut self, hook: Hook) {
        self.said.hook(hook);
    }

    fn phone(&mut self, event: Value) {
        self.said.phone(event);
    }
}

/// Neither earlier phone cues nor unrelated voice traffic can settle a
/// pending read. Only take the context for its own output, once.
pub(super) fn take_readout(
    machine: &Conversation,
    buffered: &mut Option<Vec<Value>>,
    output: &Output,
) -> Option<(ReadoutWrite, Vec<Value>)> {
    let write = machine.next_readout()?;
    let parts = match (write, output) {
        (ReadoutWrite::Append(id), Output::Voice(event))
            if event["type"] == "session.commentary.append" && event["event_id"] == *id =>
        {
            vec![event.clone()]
        }
        (ReadoutWrite::Function(id), Output::Hook(Hook::DelegationFinished(done)))
            if done == id =>
        {
            std::mem::take(buffered.as_mut()?)
        }
        _ => return None,
    };
    Some((write.clone(), parts))
}

/// A hold may have arrived during a phone cue or a storage wait. Take the
/// controls already queued before the provider write. Stop at the first
/// hold so a rollback cannot reauthorize the old batch.
pub(super) fn readout_permitted(
    handoffs: &mut mpsc::UnboundedReceiver<handoffs::Notice>,
    mut apply: impl FnMut(handoffs::Notice),
) -> bool {
    for _ in 0..handoffs.len() {
        let Ok(what) = handoffs.try_recv() else {
            break;
        };
        let hold = matches!(what.0, ToCall::Hold);
        apply(what);
        if hold {
            return false;
        }
    }
    true
}

/// Keep the finish hook after suspension, but never send the old
/// function's commentary or an ordinary queued read as fresh context.
pub(super) fn retain_after_hold(output: &Output) -> bool {
    match output {
        Output::Voice(frame) => !matches!(
            frame["type"].as_str(),
            Some("session.commentary.append" | "session.thinking.append")
        ),
        Output::Hook(_) | Output::Phone(_) => true,
    }
}

/// A WebSocket close can already be observed while the carrier still
/// owns the phone queue. Preserve the transfer's precedence for takeover.
pub(super) fn readout_caller(
    line: &Line,
    stopped: &mut mpsc::UnboundedReceiver<()>,
) -> Result<(), Disconnected> {
    if stopped.try_recv().is_ok() {
        Err(Disconnected::Replaced)
    } else if line.closed_cleanly() || line.disconnected() {
        Err(Disconnected::Phone)
    } else {
        Ok(())
    }
}

/// A queued interrupt can supersede the read between the phone cue
/// and the frame containing its text. Revalidate after draining the
/// already available input and keep finish hooks even across a cut.
pub(super) struct DeferredReadout {
    write: ReadoutWrite,
    revision: i64,
    outputs: Vec<Output>,
}

impl DeferredReadout {
    pub(super) fn new(
        machine: &Conversation,
        write: ReadoutWrite,
        first: Output,
        rest: impl Iterator<Item = Output>,
    ) -> Self {
        Self {
            write,
            revision: machine.revision(),
            outputs: std::iter::once(first).chain(rest).collect(),
        }
    }

    pub(super) fn resume(
        self,
        machine: &mut Conversation,
        said: &mut Said,
        buffered: &mut Option<Vec<Value>>,
    ) {
        if machine.revision() == self.revision && machine.next_readout() == Some(&self.write) {
            said.0.extend(self.outputs);
        } else {
            machine.discard_pending_readouts();
            if let Some(parts) = buffered {
                parts.clear();
            }
            said.0
                .extend(self.outputs.into_iter().filter(retain_after_hold));
        }
    }
}

impl Session<'_> {
    pub(super) async fn deliver_readout(
        &mut self,
        line: &Line,
        stopped: &mut mpsc::UnboundedReceiver<()>,
        voice: &mut Upstream,
        write: ReadoutWrite,
        parts: &[Value],
    ) -> Result<bool, Disconnected> {
        readout_caller(line, stopped)?;
        let mut receipt = ReadoutReceipt::new(&write, parts);
        let sent = connected_by(line, stopped, voice.deadline(), async {
            if voice.managed() {
                let directory = self.app.fleet.directory();
                let allowed = |id: &str| managed::permits_result(&directory, id);
                if !self.machine.permit_readout(&write, allowed) {
                    // Finish a function without feeding its withheld parts
                    // to the adapter or earning a receipt for them.
                    if let ReadoutWrite::Function(id) = &write {
                        return voice.hook(Hook::DelegationFinished(id.clone())).await;
                    }
                    return Ok(());
                }
            }
            voice.readout(self.app, &mut receipt).await
        })
        .await;
        // A takeover can cancel a following transfer, including another
        // frame in the same batch. Keep this write before propagating it.
        let ours = if receipt.written {
            let now = self.now();
            self.machine.readout_written(&write, now);
            let began = Instant::now();
            let kept = self.keeps().await;
            voice.excuse(began.elapsed());
            kept
        } else {
            self.machine.discard_readout(&write);
            true
        };
        sent.map(|()| ours)
    }
}

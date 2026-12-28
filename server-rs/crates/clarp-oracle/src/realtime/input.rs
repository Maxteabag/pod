//! A press of Done can end PCM before semantic VAD receives any silence.
//! Wait for provider speech evidence. Neither an arbitrary gap nor a guard
//! timeout is authority to create a new conversation item.

use super::{HashMap, HashSet, Speech, Value, limits, nonempty};

const SAMPLES_PER_MS: u64 = 24;
const MIN_SAMPLES: u64 = 100 * SAMPLES_PER_MS;

pub(super) enum End {
    Wait,
    Commit(String),
    Ambiguous,
}

struct Done {
    event: String,
    // A VAD stop crossing Done can commit the onset separately from its tail.
    possible_tail: bool,
}

#[derive(Default)]
enum Buffer {
    #[default]
    Quiet,
    Speaking {
        start: u64,
    },
    // VAD stop and explicit Done both seal the current buffer. From that
    // point bytes and end intent belong to the following microphone input.
    Stopped,
    Manual(Done),
    // A second commit may describe the same tail. Require another onset.
    AfterManual,
    // A handoff additionally needs fresh PCM and all ordered clear receipts.
    AfterClear,
}

#[derive(Default)]
pub(super) struct Boundary {
    // Absolute PCM16 positions on this socket. Retiring an item (or
    // clearing the buffer) advances the floor, never the provider clock.
    sent: u64,
    floor: u64,
    uncertain: bool,
    buffer: Buffer,
    ended: bool,
    sequence: u64,
    // Onset -> Done event. Each key is already in the socket's bounded
    // seen_items set. A later clear or commit cannot settle an older Done.
    retired: HashMap<String, String>,
    // Matching retired receipts may cross the current acknowledgement in
    // either order. Each excuses only its own empty-buffer error, once.
    crossed: HashSet<String>,
    acknowledged: Option<Done>,
    clears: usize,
    clear_ids: HashSet<String>,
}

impl Boundary {
    fn replace_buffer(&mut self, next: Buffer, speech: &Speech) {
        // Another onset can replace the buffer even before a hold arrives.
        // Keep the correlation, never the audio or authority to start a turn.
        let previous = std::mem::replace(&mut self.buffer, next);
        if let (Buffer::Manual(done), Speech::Listening(item)) = (previous, speech) {
            self.retired.insert(item.clone(), done.event);
        }
    }

    pub(super) fn discard(&mut self, speech: &Speech) -> bool {
        if self.clears >= limits::OUTSTANDING {
            return false;
        }
        self.clears += 1;
        // The automatic receipt can precede Hold. A clear settles neither
        // the crossed Done nor the identity of a later reassigned commit.
        if let Some(done) = self.acknowledged.take_if(|done| done.possible_tail) {
            self.crossed.insert(done.event);
        }
        self.replace_buffer(Buffer::AfterClear, speech);
        self.seal();
        true
    }

    pub(super) fn retired_commit(&mut self, item: &str) -> bool {
        let Some(event) = self.retired.remove(item) else {
            return false;
        };
        self.crossed.insert(event);
        true
    }

    pub(super) fn cleared(&mut self, event: &Value) -> bool {
        // The server names its event, not the client clear. Count distinct
        // receipts in socket order, even across repeated hold/resume cycles.
        let Some(id) = nonempty(&event["event_id"]) else {
            return false;
        };
        if id.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return false;
        }
        if self.clear_ids.insert(id.to_owned()) {
            if self.clears == 0 || self.clear_ids.len() > limits::IDS {
                return false;
            }
            self.clears -= 1;
        }
        true
    }

    pub(super) fn accepts_start(&self) -> bool {
        self.clears == 0 && (!matches!(self.buffer, Buffer::AfterClear) || self.sent > self.floor)
    }

    pub(super) fn outstanding_clears(&self) -> std::ops::Range<usize> {
        // Receipts are distinct and ordered. Each newly sent clear gets
        // its own position even while earlier ones remain outstanding.
        let first = self.clear_ids.len();
        first..first + self.clears
    }

    pub(super) fn awaiting_commit(&self) -> bool {
        matches!(self.buffer, Buffer::Stopped | Buffer::Manual(_))
    }

    /// The input was ended with sound in it that nobody was heard in yet.
    pub(super) fn ended(&self) -> bool {
        self.ended
    }

    pub(super) fn pcm(&mut self, audio: &str) {
        // The phone decoder has validated PCM16. Count base64 data symbols,
        // ignoring optional whitespace and padding. Do not copy the audio.
        let symbols = audio
            .bytes()
            .filter(|b| b.is_ascii_alphanumeric() || matches!(*b, b'+' | b'/'))
            .count();
        let samples = (symbols as u64) * 3 / 8;
        self.sent = self.sent.saturating_add(samples);
        self.ended = false;
    }

    fn seal(&mut self) {
        self.floor = self.sent;
        self.uncertain = false;
        self.ended = false;
    }

    fn position(&self, ms: &Value) -> Option<u64> {
        let samples = ms.as_u64()?.checked_mul(SAMPLES_PER_MS)?;
        (samples <= self.sent).then_some(samples)
    }

    pub(super) fn started(&mut self, event: &Value, previous: &Speech) -> bool {
        // A second start without a stop cannot borrow the first buffer.
        // Prefix padding can move a start back, never reopen sealed PCM.
        if matches!(self.buffer, Buffer::Speaking { .. }) {
            self.uncertain |= self.sent > self.floor;
            self.floor = self.sent;
        }
        // Check stop order against the onset. The 100 ms threshold
        // applies to the pending buffer, including any leading silence.
        let start = match event.get("audio_start_ms") {
            None => self.floor,
            Some(ms) => self.position(ms).unwrap_or_else(|| {
                self.uncertain = true;
                self.floor = self.sent;
                self.sent
            }),
        };
        self.replace_buffer(Buffer::Speaking { start }, previous);
        std::mem::take(&mut self.ended)
    }

    pub(super) fn stopped(&mut self, event: &Value) {
        // The caller matched this stop to the listening item. Remember
        // the race without sealing twice or consuming the next input.
        if let Buffer::Manual(done) = &mut self.buffer {
            done.possible_tail = true;
            return;
        }
        let Buffer::Speaking { start } = self.buffer else {
            return;
        };
        self.buffer = Buffer::Stopped;
        // A's stop may arrive after the phone already sent B. Retire
        // only through the provider boundary. If it cannot be placed,
        // only later packets can prove enough PCM for a manual commit.
        let end = self
            .position(&event["audio_end_ms"])
            .filter(|&at| at > self.floor && at > start);
        self.uncertain = end.is_none() && (self.uncertain || self.sent > self.floor);
        self.floor = end.unwrap_or(self.sent);
        self.ended = false;
    }

    pub(super) fn accepts_new_id(&self) -> bool {
        // A successful commit names no client event. A new ID could be
        // reassigned from any unresolved Done, even after a clear receipt.
        // A matching old VAD receipt alone need not cover the manual tail.
        self.retired.is_empty()
            && self.crossed.is_empty()
            && matches!(self.buffer, Buffer::Quiet | Buffer::Manual(_))
    }

    pub(super) fn finish(&mut self) -> End {
        if !matches!(self.buffer, Buffer::Speaking { .. }) {
            self.ended = self.uncertain || self.sent - self.floor >= MIN_SAMPLES;
            return End::Wait;
        }
        if self.sent - self.floor < MIN_SAMPLES {
            return if self.uncertain {
                End::Ambiguous
            } else {
                End::Wait
            };
        }
        self.sequence += 1;
        let id = format!("oracle-done-{}", self.sequence);
        self.buffer = Buffer::Manual(Done {
            event: id.clone(),
            possible_tail: false,
        });
        self.seal();
        End::Commit(id)
    }

    pub(super) fn committed(&mut self, matches_onset: bool) {
        match std::mem::take(&mut self.buffer) {
            Buffer::Manual(mut done) => {
                // A reassigned ID already accounts for the manual commit.
                // Only the onset's own receipt could be the automatic one.
                done.possible_tail &= matches_onset;
                self.acknowledged = Some(done);
                self.buffer = Buffer::AfterManual;
            }
            Buffer::Stopped => {}
            _ => self.seal(),
        }
    }

    pub(super) fn redundant(&mut self, error: &Value) -> bool {
        // An automatic commit can cross Done on the wire. Only ignore an
        // empty-buffer error for the specific already acknowledged request.
        error["code"] == "input_audio_buffer_commit_empty"
            && error["event_id"].as_str().is_some_and(|id| {
                self.crossed.remove(id)
                    || self.acknowledged.take_if(|done| done.event == id).is_some()
            })
    }
}

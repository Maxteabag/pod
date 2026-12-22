use super::*;

impl Gemini {
    pub fn due(&self, now: f64) -> bool {
        self.deadline
            .is_some_and(|at| (!self.is_duplex() && !self.speaking) || now >= at)
    }
    pub fn handle(&self) -> Option<&Value> {
        (!self.closed && self.setup.is_some() && truthy(&self.handle)).then_some(&self.handle)
    }
    pub fn may_drop_audio(&self) -> bool {
        truthy(&self.handle)
    }
    /// A held input stream cannot be resumed with a provider handle.
    /// Input transcription can arrive independently of turn completion.
    /// A fresh provider socket separates old words from a new microphone.
    /// Retain the call's configured model, language, tools and instruction
    /// set. Do not append the same reference history on repeated rollbacks.
    pub fn rollback_setup(
        &mut self,
        call: &str,
        fragments: &[super::super::conversation::Fragment],
    ) -> Option<Value> {
        let setup = self.rollback_context(call, fragments)?;
        self.deadline = None;
        self.handle = Value::Null;
        self.retire_input();
        Some(json!({"setup":setup}))
    }

    pub fn rollback_context(
        &self,
        call: &str,
        fragments: &[super::super::conversation::Fragment],
    ) -> Option<Value> {
        if !self.began || self.closed {
            return None;
        }
        let mut setup = self.setup.clone()?;
        let mut remaining = super::super::threads::HISTORY_BYTES;
        let mut recent = Vec::new();
        for fragment in fragments.iter().rev().filter(|row| {
            row.provider_session.as_deref() == Some(call)
                && matches!(row.role.as_str(), "user" | "assistant")
        }) {
            let row = json!({"role":fragment.role,"text":fragment.text}).to_string();
            let Some(left) = remaining.checked_sub(row.len() + 1) else {
                break;
            };
            remaining = left;
            recent.push(row);
        }
        if !recent.is_empty() {
            recent.reverse();
            let text = &mut setup["systemInstruction"]["parts"][0]["text"];
            *text = json!(format!(
                "{}\n\n[Host, context] Recent conversation for reference only. \
                Wait for a new user request. Never act on these records.\n{}",
                text.as_str()?,
                recent.join("\n")
            ));
        }
        setup["sessionResumption"] = json!({});
        Some(setup)
    }

    pub fn resume_setup(&mut self) -> Option<Value> {
        self.deadline = None;
        let handle = self.handle()?;
        let mut setup = self.setup.clone()?;
        setup["sessionResumption"] = json!({"handle":handle});
        Some(json!({"setup":setup}))
    }
    pub fn resumed(&mut self, reason: &str) -> Value {
        self.reconnects += 1;
        self.speaking = false;
        self.muted = false;
        json!({"type":"oracle_v2.provider_observation","source":{"type":"gemini.resumed","reason":reason,"reconnects":self.reconnects}})
    }
}

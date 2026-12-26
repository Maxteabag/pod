//! Load the thread and build the shared Oracle prompt before opening its transport.
use super::*;

pub(in crate::oracle::call) struct Prepared {
    pub(super) machine: Conversation,
    history: Value,
    pub(super) languages: Vec<String>,
    roster: Value,
    pub(super) no_cues: bool,
    /// What the voice is told where the agent thinks behind it.
    mind: Option<String>,
}

impl Prepared {
    pub(in crate::oracle::call) async fn read(app: &App, call: &Call) -> Option<Self> {
        Self::read_for(app, call, true).await
    }

    pub(in crate::oracle::call) async fn read_for(
        app: &App,
        call: &Call,
        activate: bool,
    ) -> Option<Self> {
        let opened = Opened {
            thread_id: &call.thread_id,
            owner: &call.owner,
            connection: &call.token,
        };
        // What was kept of the thread, with what its lost receipts are known to have come to.
        let book = delegations::all(app).await.unwrap_or_default();
        let now_ms = app.clock.now_ms();
        let zone = threads::zone_named(&zone_of_this_machine());
        // What the owner wrote for the Oracle: the languages its user speaks, and whether it
        // plays cues.
        let owners = OwnerFile::new(app.config.speech_keys.clone());
        let file = owners.read().unwrap_or_default();
        let written = file.get("oracle").and_then(|oracle| oracle.as_table());
        let of_oracle = |name: &str| written.and_then(|oracle| oracle.get(name));
        let codes = of_oracle("languages").and_then(|codes| serde_json::to_value(codes).ok());
        let languages = voice::languages(&codes.unwrap_or(Value::Null));
        let no_cues = of_oracle("earcons").and_then(toml::Value::as_bool) == Some(false);
        let roster = {
            let directory = app.fleet.directory();
            tools::voice_roster(&directory, &call.asked.contact)
        };
        let mind = mind::voice_of(app, call).await;
        let (machine, history) = with_memory(app, |memory| {
            if activate {
                let _ = memory.reconcile(opened, &book, now_ms);
            }
            let saved = memory.load(opened).unwrap_or(Value::Null);
            let contexts = saved["webrtc_context"]
                .as_array()
                .map_or(&[][..], Vec::as_slice);
            let work = memory.work(opened, &book).unwrap_or_default();
            let told = memory.told_of(opened.thread_id);
            let excerpt = Excerpt {
                thread_id: opened.thread_id,
                state: &saved,
                work: &work,
                contexts,
                roster: &roster,
            };
            let history = threads::history(&excerpt, now_ms, &zone);
            let work: Vec<String> = work.iter().map(|row| row.delegation_id.clone()).collect();
            let thread = Thread {
                thread_id: opened.thread_id,
                saved: &saved,
                work: &work,
                contexts,
                told: &told,
            };
            let begin = Begin {
                provider_session: opened.connection,
                principal: opened.owner,
                strategy: call.asked.strategy,
                contact: &call.asked.contact,
                direct_prefix: &ids::hex(16),
                thread,
                ids: Ids::new(&ids::hex(12)),
            };
            (Conversation::begin(begin, now_ms), history)
        })
        .await
        .ok()?;
        Some(Self {
            machine,
            history,
            languages,
            roster,
            no_cues,
            mind,
        })
    }

    pub(in crate::oracle::call) fn beginning(&self, call: &Call, model: &str) -> Value {
        let told = Beginning {
            model,
            roster: Some(&self.roster),
            direct: call.asked.strategy == Strategy::DirectContact,
            vocabulary: call
                .asked
                .vocabulary
                .as_ref()
                .map(|context| &context["terms"]),
            history: self.history.as_array().map_or(&[][..], Vec::as_slice),
            languages: &self.languages,
        };
        match &self.mind {
            Some(instructions) => voice::beginning_with(&told, instructions.clone()),
            None => voice::beginning(&told),
        }
    }
}

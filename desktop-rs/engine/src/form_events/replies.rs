use super::*;

impl Engine {
    fn form_event_sent(&mut self, tag: &str, outcome: Result<&Object, (&str, u16)>) {
        let Some((key, request)) = request(tag, "form-events:") else {
            return;
        };
        let Some(store) = self.sender_for(key) else {
            return;
        };
        let mut owner = lock(&store);
        let Some(entry) = owner.delivery_entry(key, self.form_event_token) else {
            return;
        };
        let Some((_, batch)) = entry
            .delivery
            .in_flight
            .take_if(|(sent, _)| *sent == request)
        else {
            return;
        };
        match outcome {
            Ok(receipt) => {
                let generation = self.form_event_token;
                let journal = entry.journal.clone();
                entry.delivery.confirming = true;
                drop(owner);
                let receipt = Value::Object(receipt.clone());
                let key = key.to_owned();
                self.runtime.spawn_blocking(move || {
                    let result = journal.acknowledge(&batch, &receipt);
                    let mut owner = lock(&store);
                    drop(journal);
                    if let Some(entry) = owner.delivery_entry(&key, generation) {
                        entry.delivery.confirming = false;
                        entry.settle(result);
                    }
                    owner.release_idle(&key);
                    drop(owner);
                    FormEvents::ready(&store, key);
                });
            }
            Err((message, status)) => {
                entry.delivery.stopped = is_permanent(status);
                entry.settle(Err(if status > 0 {
                    format!("{message} (HTTP {status})")
                } else {
                    message.to_owned()
                }));
                drop(owner);
                self.form_events_due(key, self.form_event_token);
            }
        }
    }

    fn form_events_config(&mut self, tag: &str, config: Option<&Object>) {
        let Some((key, request)) = request(tag, "form-events-config:") else {
            return;
        };
        if !self.active_journals() {
            return;
        }
        let mut owner = lock(&self.form_events);
        let Some(entry) = owner.delivery_entry(key, self.form_event_token) else {
            return;
        };
        if entry.delivery.config != Some(request) {
            return;
        }
        entry.delivery.config = None;
        let Some(config) = config else {
            owner.release_idle(key);
            return;
        };
        let journal = &entry.journal;
        if json::string(config, "artifact_id") != journal.artifact
            || config.get("version") != Some(&journal.version)
        {
            eprintln!("Engine: the Host's event policy names another form");
            owner.release_idle(key);
            return;
        }
        let draft_key = config
            .get("draft_key")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if !journal.set_policy(draft_key) {
            owner.release_idle(key);
            return;
        }
        let journal = journal.clone();
        drop(owner);
        let generation = self.form_event_token;
        let (store, key) = (self.form_event_store(), key.to_owned());
        self.runtime.spawn_blocking(move || {
            if let Err(error) = journal.apply_policy() {
                eprintln!("Engine: the form's draft events are not queued: {error}");
                let mut owner = lock(&store);
                if let Some(entry) = owner.delivery_entry(&key, generation) {
                    // i18n: form card status: the form's event recording failed; {} is the error
                    entry.delivery.status = Some(tr!("Event log: {}", error));
                }
            }
            FormEvents::finish(&store, &key, journal);
            FormEvents::ready(&store, key);
        });
    }

    pub(crate) fn form_events_json(&mut self, tag: &str, object: &Object) -> bool {
        if tag.starts_with("form-events-config:") {
            self.form_events_config(tag, Some(object));
            return true;
        }
        if tag.starts_with("form-events:") {
            self.form_event_sent(tag, Ok(object));
            return true;
        }
        false
    }

    pub(crate) fn form_events_failure(&mut self, tag: &str, message: &str, status: u16) -> bool {
        if tag.starts_with("form-events-config:") {
            self.form_events_config(tag, None);
            return true;
        }
        if tag.starts_with("form-events:") {
            self.form_event_sent(tag, Err((message, status)));
            return true;
        }
        false
    }
}

fn request<'a>(tag: &'a str, prefix: &str) -> Option<(&'a str, u64)> {
    let (key, token) = tag.strip_prefix(prefix)?.rsplit_once(':')?;
    Some((key, token.parse().ok()?))
}

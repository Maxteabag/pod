//! The whole talk of a thread, for its owner to read: the fragments the retained talk no longer
//! has, each kept in a row of its own, and after them those it still has.

use super::*;

/// A fragment that left the retained talk, as it is kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Past {
    pub thread_id: String,
    /// Its place in the whole talk of the thread, from 0.
    pub index: usize,
    #[serde(flatten)]
    pub fragment: Fragment,
}

/// The name a fragment of the past is kept under: in the order of its thread's talk.
pub fn past_name(thread_id: &str, index: usize) -> String {
    format!("{thread_id}:{index:012}")
}

/// A part of the talk of a thread, the oldest first.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub messages: Vec<Value>,
    /// Where the part before this one ends; none where this one begins the talk.
    pub before: Option<usize>,
}

impl Memory {
    /// Fragments that left the talk of a thread are to be written, by the connection that has
    /// the thread. The place of a fragment names its row: written twice, it is there once.
    pub fn keep_past(
        &mut self,
        opened: Opened,
        rows: &[(usize, Fragment)],
    ) -> Result<(), &'static str> {
        self.active_mut(opened)?;
        self.past.extend(rows.iter().map(|(index, fragment)| Kept {
            kind: PAST,
            id: past_name(opened.thread_id, *index),
            row: Some(json!(Past {
                thread_id: opened.thread_id.to_string(),
                index: *index,
                fragment: fragment.clone(),
            })),
        }));
        Ok(())
    }

    /// These rows of [`Memory::written`] could not be written: they are to be written still.
    pub fn unwritten(&mut self, rows: Vec<Kept>) {
        let (mut past, rows): (Vec<Kept>, Vec<Kept>) =
            rows.into_iter().partition(|row| row.kind == PAST);
        // What left a thread since goes after them.
        past.append(&mut self.past);
        self.past = past;
        self.changed
            .extend(rows.into_iter().map(|row| (row.kind, row.id)));
    }

    /// The threads of an owner, the last written first.
    pub fn owned_by(&self, owner: &str) -> Vec<&Thread> {
        let mut threads: Vec<&Thread> = self
            .threads
            .iter()
            .filter(|thread| !owner.is_empty() && thread.owner_principal == owner)
            .collect();
        threads.sort_by_key(|thread| std::cmp::Reverse(thread.updated_at));
        threads
    }
}

impl Thread {
    fn evicted(&self) -> usize {
        self.state["evicted_fragments"]
            .as_u64()
            .and_then(|evicted| usize::try_from(evicted).ok())
            .unwrap_or(0)
    }

    /// What the list of an owner's threads says of this one.
    pub fn listed(&self) -> Value {
        let retained = self.state["fragments"].as_array().map_or(0, Vec::len);
        json!({
            "thread_id": self.thread_id,
            "contact": self.contact,
            "created_at": self.created_at,
            "updated_at": self.updated_at,
            "message_count": self.evicted() + retained,
        })
    }

    /// What the user typed into the calls of this thread and did not take back.
    pub fn typed(&self) -> &Value {
        &self.state["webrtc_context"]
    }
}

/// At most `limit` messages of a thread that come before the place `before`, or its last ones.
/// `past`: rows of the past, of this thread or of others.
pub fn page(thread: &Thread, past: Vec<Past>, before: Option<usize>, limit: usize) -> Page {
    let evicted = thread.evicted();
    let retained = thread.state["fragments"].as_array();
    let retained = retained.into_iter().flatten().enumerate();
    let retained = retained.filter_map(|(at, row)| {
        let fragment = serde_json::from_value::<Fragment>(row.clone()).ok()?;
        Some((evicted + at, fragment))
    });
    // A row can be written before the thread says that the fragment left it: it is still the
    // retained one until then.
    let mut talk: Vec<(usize, Fragment)> = past
        .into_iter()
        .filter(|row| row.thread_id == thread.thread_id && row.index < evicted)
        .map(|row| (row.index, row.fragment))
        .chain(retained)
        .filter(|(index, _)| before.is_none_or(|before| *index < before))
        .collect();
    talk.sort_by_key(|(index, _)| *index);
    let from = talk.len().saturating_sub(limit);
    let shown = talk.split_off(from);
    Page {
        before: (!talk.is_empty())
            .then(|| shown.first().map(|(index, _)| *index))
            .flatten(),
        messages: shown
            .into_iter()
            .map(|(index, row)| {
                let mut shown =
                    json!({"index": index, "role": row.role, "text": row.text, "at": row.at});
                if row.by_a_tool {
                    shown["by_a_tool"] = json!(true);
                }
                shown
            })
            .collect(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn said(text: &str) -> Fragment {
        serde_json::from_value(json!({"role":"user","text":text,"at":7})).unwrap()
    }

    fn open<'a>(memory: &mut Memory, owner: &'a str, connection: &'a str) -> Opened<'a> {
        let opening = Opening {
            owner,
            contact: "desk",
            thread_id: None,
            connection,
            fresh: false,
            new_id: owner,
        };
        memory.open(&opening, 1).unwrap();
        Opened {
            thread_id: owner,
            owner,
            connection,
        }
    }

    #[test]
    fn a_call_that_lost_its_thread_writes_no_past_over_its_successors() {
        let mut memory = Memory::default();
        let earlier = open(&mut memory, "phone", "earlier");
        let later = open(&mut memory, "phone", "later");
        memory.written();
        assert_eq!(memory.keep_past(earlier, &[(0, said("old"))]), Err(STALE));
        assert!(memory.written().is_empty());
        memory.keep_past(later, &[(0, said("new"))]).unwrap();
        let written = memory.written();
        assert_eq!(
            (written[0].kind, written[0].id.as_str()),
            (PAST, "phone:000000000000")
        );
        assert!(memory.written().is_empty());
    }

    #[test]
    fn pages_join_the_past_and_the_retained_talk_once_and_in_order() {
        let mut memory = Memory::default();
        let opened = open(&mut memory, "phone", "call");
        let state = json!({"evicted_fragments":2,"fragments":[said("c"), said("d")]});
        memory.save(opened, &state, 2).unwrap();
        let row = |thread: &str, index, text| Past {
            thread_id: thread.into(),
            index,
            fragment: said(text),
        };
        // The last row was written, but its thread still retains that fragment.
        let past = vec![
            row("phone", 1, "b"),
            row("phone", 0, "a"),
            row("other", 1, "theirs"),
            row("phone", 2, "c"),
        ];
        let thread = memory.owned_by("phone")[0];
        assert_eq!(thread.listed()["message_count"], 4);
        let texts = |page: &Page| -> Vec<String> {
            let texts = page.messages.iter().map(|row| row["text"].as_str());
            texts.map(|text| text.unwrap().to_owned()).collect()
        };
        let last = page(thread, past.clone(), None, 3);
        assert_eq!(texts(&last), ["b", "c", "d"]);
        assert_eq!(last.before, Some(1));
        let first = page(thread, past, last.before, 3);
        assert_eq!((texts(&first), first.before), (vec!["a".to_owned()], None));
        assert!(memory.owned_by("other").is_empty() && memory.owned_by("").is_empty());
    }
}

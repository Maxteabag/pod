use std::cell::Cell;
use std::path::Path;

use clarp_kernel::conversation::{Entry, Imported};
use clarp_ports::log::{AgentLog, Item, Kinds, LogError, NewItem, Seq};

use super::*;

/// A log that counts the items it was read for.
struct Counted {
    log: Box<dyn AgentLog>,
    read: Cell<usize>,
}

impl Counted {
    fn told(&self, items: Vec<Item>) -> Vec<Item> {
        self.read.set(self.read.get() + items.len());
        items
    }
}

impl AgentLog for Counted {
    fn append(&mut self, items: &[NewItem]) -> Result<Seq, LogError> {
        self.log.append(items)
    }
    fn last_seq(&self) -> Result<Seq, LogError> {
        self.log.last_seq()
    }
    fn read_after(&self, after: Seq, kinds: Kinds, limit: usize) -> Result<Vec<Item>, LogError> {
        Ok(self.told(self.log.read_after(after, kinds, limit)?))
    }
    fn read_before(&self, before: Seq, kinds: Kinds, limit: usize) -> Result<Vec<Item>, LogError> {
        Ok(self.told(self.log.read_before(before, kinds, limit)?))
    }
    fn find(&self, key: &str) -> Result<Option<Item>, LogError> {
        self.log.find(key)
    }
}

/// A chat brought over from another Host: `turns` turns of a question and an answer.
fn moved_chat(turns: usize) -> Counted {
    let mut log = clarp_store_mem::MemEngine::new()
        .open(
            Path::new("/agents/moved"),
            clarp_codec::standard_set("zstd").unwrap(),
        )
        .unwrap();
    let rows: Vec<_> = (0..turns * 2)
        .map(|n| {
            let id = format!("row-{n}");
            let row = if n % 2 == 0 {
                json!({"id": id, "role": "user", "text": "Asked", "trace_id": format!("t-{}", n / 2)})
            } else {
                json!({"id": id, "role": "assistant", "text": "Answered", "phase": "final",
                    "trace_id": format!("t-{}", n / 2), "turn": {"status": "completed"}})
            };
            Entry::Imported(Imported { id, row }).to_item(0).unwrap()
        })
        .collect();
    log.append(&rows).unwrap();
    Counted {
        log,
        read: Cell::new(0),
    }
}

/// The page before `id`, and how many items of the log it was read from.
fn older(slot: &CommittedLogSlot, at: u64, log: &Counted, id: &str) -> (Page, usize) {
    log.read.set(0);
    let meta = clarp_actor::DormantLogMeta::default();
    let page = slot
        .read_with_kept(at, |kept| {
            clarp_actor::dormant_before(log, kept, &meta, 0, id, 10, Which::chat(true)).ok()?
        })
        .unwrap();
    (page, log.read.get())
}

#[test]
fn an_older_page_of_a_moved_chat_does_not_read_its_whole_history_again() {
    let log = moved_chat(500);
    let slot = CommittedLogSlot::default();

    let (first, _) = older(&slot, 0, &log, "row-900");
    let (second, read) = older(&slot, 0, &log, "row-890");
    assert_eq!(first.entries.last().unwrap().entry.id(), "row-899");
    assert_eq!(second.entries.last().unwrap().session_rows, Some(0));
    assert!(read < 50, "a page of 10 rows read {read} items");

    // A log that was put away or written anew is walked again.
    slot.clear();
    let (again, read) = older(&slot, 1, &log, "row-890");
    assert_eq!(again, second);
    assert!(read >= 1_000, "read {read} items");
    // A read that began before that leaves nothing to the reads after it.
    slot.clear();
    older(&slot, 1, &log, "row-890");
    assert!(older(&slot, 2, &log, "row-890").1 >= 1_000);
}

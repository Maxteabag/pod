use super::*;
use clarp_ports::kv::{StoreError, Write};
use std::cell::Cell;

struct Observed {
    reads: Cell<usize>,
    scans: Cell<usize>,
}
impl KeyValue for Observed {
    fn get(&self, table: &str, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
        self.reads.set(self.reads.get() + 1);
        assert_eq!(table, "kept.opening_by_turn");
        Ok((key == "agent:4").then(|| vec![4]))
    }
    fn list(&self, _: &str) -> Result<Vec<(String, Vec<u8>)>, StoreError> {
        self.scans.set(self.scans.get() + 1);
        Ok(vec![("previous".into(), vec![1])])
    }
    fn put(&mut self, _: &str, _: &str, _: &[u8]) -> Result<(), StoreError> {
        unreachable!()
    }
    fn put_together(&mut self, _: &[Write]) -> Result<(), StoreError> {
        unreachable!()
    }
    fn delete(&mut self, _: &str, _: &str) -> Result<bool, StoreError> {
        unreachable!()
    }
}

#[test]
fn ordinary_audio_reads_at_most_one_key_and_walks_no_openings() {
    let port = Observed {
        reads: Cell::new(0),
        scans: Cell::new(0),
    };
    for (agent, turn, expected, reads) in [
        ("agent", 0, None, 0),
        ("agent", 3, None, 1),
        ("other", 4, None, 1),
        ("agent", 4, Some(vec![4]), 1),
    ] {
        port.reads.set(0);
        assert_eq!(read_opening_audio(&port, agent, turn).ok(), Some(expected));
        assert_eq!((port.reads.get(), port.scans.get()), (reads, 0));
    }
}

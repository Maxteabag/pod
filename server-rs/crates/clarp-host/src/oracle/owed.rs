//! What a book of the Oracle owes the store.
//!
//! A question changes the book first and the store after it. A row the store did not take, or
//! whose question was dropped before it was written, is owed: the next question writes it with
//! its own, so that what the book says is not lost at the next start.

use std::collections::VecDeque;

use clarp_kernel::oracle::delegations::{Book, Delegation};
use clarp_kernel::oracle::threads::{Kept, Memory};

use crate::agent::Unavailable;
use crate::edge::App;

/// A row as the fleet keeps it: its kind, its name, and what it holds; nothing where it is to
/// be taken away.
type Row = (&'static str, String, Option<Vec<u8>>);

/// A book that says which of its rows are to be written.
pub(super) trait Owes {
    type Changed: Send;
    /// The rows that changed since this was last asked.
    fn changed(&mut self) -> Vec<Self::Changed>;
    /// These were not written: they are among the changed ones again.
    fn not_written(&mut self, rows: Vec<Self::Changed>);
    fn row(changed: &Self::Changed) -> Result<Row, serde_json::Error>;
}

impl Owes for Memory {
    type Changed = Kept;

    fn changed(&mut self) -> Vec<Kept> {
        self.written()
    }

    fn not_written(&mut self, rows: Vec<Kept>) {
        self.unwritten(rows);
    }

    fn row(kept: &Kept) -> Result<Row, serde_json::Error> {
        let row = kept.row.as_ref().map(serde_json::to_vec).transpose()?;
        Ok((kept.kind, kept.id.clone(), row))
    }
}

impl Owes for Book {
    type Changed = Delegation;

    fn changed(&mut self) -> Vec<Delegation> {
        self.written()
    }

    fn not_written(&mut self, rows: Vec<Delegation>) {
        self.unwritten(&rows);
    }

    fn row(row: &Delegation) -> Result<Row, serde_json::Error> {
        let kept = serde_json::to_vec(row)?;
        Ok((
            super::delegations::KEPT,
            row.delegation_id.clone(),
            Some(kept),
        ))
    }
}

/// A book in the hands of one question, with what it owed before that question.
pub(super) struct Owing<'a, B: Owes> {
    pub book: &'a mut B,
    rows: VecDeque<B::Changed>,
}

impl<'a, B: Owes> Owing<'a, B> {
    pub(super) fn of(book: &'a mut B) -> Self {
        let rows = book.changed().into();
        Self { book, rows }
    }

    /// Writes what was owed, then what this question changed. A question that changed nothing
    /// is not refused for what an earlier one still owes.
    pub(super) async fn written(mut self, app: &App) -> Result<(), Unavailable> {
        let changed = self.book.changed();
        let own = !changed.is_empty();
        self.rows.extend(changed);
        while let Some(row) = self.rows.front() {
            let row = B::row(row).map_err(|error| Unavailable::new(error.to_string()))?;
            let (kind, id, row) = row;
            match app.fleet.keep(kind, id, row).await {
                Ok(()) => {
                    self.rows.pop_front();
                }
                Err(why) if own => return Err(why),
                Err(_) => break,
            }
        }
        Ok(())
    }
}

impl<B: Owes> Drop for Owing<'_, B> {
    fn drop(&mut self) {
        let rows = std::mem::take(&mut self.rows);
        if !rows.is_empty() {
            self.book.not_written(rows.into());
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use clarp_kernel::oracle::threads::{Opening, THREADS};

    use super::super::memory::with_memory;

    #[tokio::test]
    async fn a_row_the_store_did_not_take_is_written_with_the_next_question() {
        let place = crate::unkept::at_the_port::place("oracle-owed-rows");
        let app = place.app().await;
        let opening = Opening {
            owner: "phone",
            contact: "",
            thread_id: None,
            connection: "socket",
            fresh: false,
            new_id: "thread",
        };
        place.refuse_writes(Some(THREADS));
        let opened = with_memory(&app, |memory| memory.open(&opening, 1).map(drop));
        assert!(opened.await.is_err(), "it was not kept");
        // A question that changes nothing is answered all the same.
        let known = with_memory(&app, |memory| memory.threads().len());
        assert_eq!(known.await.unwrap(), 1);
        assert!(app.fleet.kept_listed(THREADS).await.unwrap().is_empty());

        place.refuse_writes(None);
        with_memory(&app, |_| ()).await.unwrap();
        assert_eq!(app.fleet.kept_listed(THREADS).await.unwrap().len(), 1);
    }
}

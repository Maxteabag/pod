use super::*;

impl Memory {
    /// The voice could not be told after all: it may be told again.
    pub fn release(
        &mut self,
        opened: Opened,
        (kind, id): (&str, &str),
    ) -> Result<(), &'static str> {
        let id = python::strip(id);
        if id.is_empty() {
            return Err(NO_ID);
        }
        let kind = python::first(python::strip(kind), KIND_SIGNS);
        self.owned(opened, true)?;
        let of_it = |row: &Told| {
            row.thread_id == opened.thread_id
                && row.owner_principal == opened.owner
                && row.source_kind == kind
                && row.source_id == id
        };
        let gone = self.told.iter().filter(|row| of_it(row)).map(Told::name);
        self.changed.extend(gone.map(|name| (TOLD, name)));
        self.told.retain(|row| !of_it(row));
        Ok(())
    }

    /// What the voice of a thread was told of, each as its kind, a colon and its id: what a
    /// call of the thread begins with.
    pub fn told_of(&self, thread_id: &str) -> Vec<String> {
        let of_thread = self.told.iter().filter(|row| row.thread_id == thread_id);
        of_thread
            .map(|row| format!("{}:{}", row.source_kind, row.source_id))
            .collect()
    }
}

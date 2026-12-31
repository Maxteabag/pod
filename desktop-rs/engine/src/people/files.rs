//! How the files of a shared artifact are read, by whoever shows it.

use clarp_core::org_client::OrgKey;
use clarp_net::SharedFiles;

use super::{Organization, People};

impl People {
    /// The reader of an artifact's files. Whoever shows the artifact has the
    /// same one, and it ends when this person may not read it any more. None
    /// while nobody is signed in there, or before the organization has said
    /// how it sends them.
    pub fn files(&mut self, org: &OrgKey, id: &str) -> Option<SharedFiles> {
        let at = self.at(org)?;
        let org = &self.orgs[at];
        if let Some(files) = org.files.get(id) {
            return Some(files.clone());
        }
        let client = org.client.clone().filter(|_| org.told && !org.waits)?;
        let (back, asked) = (self.back(at), id.to_owned());
        let files = SharedFiles::new(client, &org.abilities, move || {
            let id = asked.clone();
            back.send(move |people, at| people.file_refused(at, id));
        });
        self.orgs[at].files.insert(id.to_owned(), files.clone());
        Some(files)
    }

    /// A file was refused. What became of its artifact is for the artifact
    /// itself to say.
    fn file_refused(&mut self, at: usize, id: String) {
        if self.orgs[at].opened.contains_key(&id) {
            return self.read_opened(at, &id);
        }
        let asked = id.clone();
        self.ask(at, |client| async move { client.artifact_of(&asked).await }, move |people, at, answer| {
            if answer.is_err_and(|failure| failure.closes_artifact()) {
                people.artifact_over(at, &id);
            }
        });
    }
}

impl Organization {
    /// Nothing is read of this artifact any more, not even by what plays it.
    pub(super) fn close_files_of(&mut self, id: &str) {
        if let Some(files) = self.files.remove(id) {
            files.retire();
        }
    }

    pub(super) fn close_files(&mut self) {
        for (_, files) in self.files.drain() {
            files.retire();
        }
    }
}

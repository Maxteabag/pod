//! Files that wait with a draft. A copy is taken when one is attached, so
//! that it goes as it was then, whatever happens to it since.

use std::path::Path;

use clarp_core::chat_key::ChatKey;
use clarp_core::org_client::OrgFailure;
use clarp_core::people::Attachment;
use clarp_core::tr;

use super::{NewFile, People, PeopleChange, disk, outgoing};

impl People {
    /// The files that wait with the draft of a chat, in the order they came.
    pub fn attached(&self, chat: &ChatKey) -> impl Iterator<Item = &Attachment> {
        let found = self.find(chat);
        found.into_iter().flat_map(|(at, user)| self.orgs[at].attachments.to(&user).collect::<Vec<_>>())
    }

    /// The ID it has among the attached files. None when the person is not in
    /// that organization.
    pub fn attach(&mut self, chat: &ChatKey, file: NewFile) -> Option<String> {
        let from = file.path;
        self.keep(chat, file.name, file.content_type, move |to, most| disk::copy(&from, to, most))
    }

    /// Attaches what is no file yet, as a pasted picture.
    pub fn attach_bytes(&mut self, chat: &ChatKey, name: &str, content_type: &str, bytes: Vec<u8>) -> Option<String> {
        self.keep(chat, name.into(), content_type.into(), move |to, most| {
            if bytes.len() as u64 > most {
                return Err(OrgFailure::too_large());
            }
            disk::write(to, &bytes, true).map_err(|error| {
                eprintln!("Teammates: a pasted file was not kept: {}", error.kind());
                OrgFailure::no_file()
            })
        })
    }

    fn keep(
        &mut self,
        chat: &ChatKey,
        name: String,
        content_type: String,
        copy: impl FnOnce(&Path, u64) -> Result<(), OrgFailure> + Send + 'static,
    ) -> Option<String> {
        let (at, user) = self.find(chat)?;
        let org = &mut self.orgs[at];
        let id = uuid::Uuid::new_v4().to_string();
        let (path, most, back) = (org.place.file(&id), outgoing::most(org), self.back(at));
        let file = Attachment {
            id: id.clone(), path: path.to_string_lossy().into_owned(), name, content_type, copying: true, problem: None,
        };
        self.orgs[at].attachments.add(user.clone(), file);
        self.tell(PeopleChange::Attached(chat.clone()));
        let attached = id.clone();
        self.disk.run(move || {
            let copied = copy(&path, most);
            back.send(move |people, at| {
                let org = &mut people.orgs[at];
                let Some(file) = org.attachments.find(&attached) else {
                    // It was taken away meanwhile.
                    return people.remove_files([path.to_string_lossy().into_owned()]);
                };
                file.copying = false;
                file.problem = copied.err().map(|failure| {
                    if failure.is("file_missing") {
                        // i18n: composer, error banner when attaching a file that cannot be read or is empty
                        tr!("Choose a readable, nonempty file")
                    } else {
                        failure.sentence()
                    }
                });
                org.unsaved.attachments = true;
                let changed = PeopleChange::Attached(org.chat_with(&user));
                people.tell(changed);
            });
        });
        Some(id)
    }

    pub fn detach(&mut self, chat: &ChatKey, id: &str) {
        let Some((at, _)) = self.find(chat) else { return };
        let org = &mut self.orgs[at];
        if let Some(file) = org.attachments.remove(id) {
            org.unsaved.attachments = true;
            self.remove_files([file.path]);
            self.tell(PeopleChange::Attached(chat.clone()));
        }
    }

    /// Whether a message with these words and what is attached can go, now or
    /// when the organization can be reached.
    pub fn can_send(&self, chat: &ChatKey, text: &str) -> bool {
        let Some((at, user)) = self.find(chat) else { return false };
        let org = &self.orgs[at];
        let mut files = org.attachments.to(&user).peekable();
        org.takes_messages_to(&user)
            && (!text.trim().is_empty() || files.peek().is_some())
            && files.all(|file| !file.copying && file.problem.is_none())
    }

    pub(super) fn remove_files(&self, paths: impl IntoIterator<Item = String>) {
        for path in paths {
            self.disk.remove(path.into());
        }
    }
}

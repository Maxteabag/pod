//! People's pictures. Each version of one is read once, and stays on this
//! computer until there is another.

use std::sync::Arc;

use clarp_core::chat_key::UserId;
use clarp_core::org_client::OrgKey;

use super::{Organization, People, PeopleChange, disk};

#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
    pub version: String,
    pub bytes: Arc<[u8]>,
}

#[derive(Default)]
pub(super) struct Shown {
    picture: Option<Picture>,
    /// The version that was asked for last.
    asked: Option<String>,
    /// It did not come. It is asked for again with the next connection.
    failed: bool,
}

impl Organization {
    fn picture_of(&self, user: &UserId) -> Option<Option<&String>> {
        if *user == self.me {
            return self.profile.as_ref().map(|profile| profile.member.picture.as_ref());
        }
        let listed = self.chats.get(user).map(|known| known.chat.peer.picture.as_ref());
        listed.or_else(|| self.members.get(user).map(|member| member.picture.as_ref()))
    }
}

impl People {
    /// Somebody's picture as it is here now. A newer one is on its way, and is
    /// told of when it has come.
    pub fn picture(&self, key: &OrgKey, user: &UserId) -> Option<Picture> {
        let at = self.at(key)?;
        let org = &self.orgs[at];
        let looked_up = || self.found.rows(org.run).find(|member| member.user == *user).map(|member| member.picture.as_ref());
        let version = org.picture_of(user).or_else(looked_up)??.clone();
        let mut pictures = org.pictures.borrow_mut();
        let shown = pictures.entry(user.clone()).or_default();
        let here = shown.picture.as_ref().is_some_and(|picture| picture.version == version);
        if !here && shown.asked.as_ref() != Some(&version) {
            shown.asked = Some(version.clone());
            shown.failed = false;
            self.read_picture(at, user.clone(), version);
        }
        shown.picture.clone()
    }

    fn read_picture(&self, at: usize, user: UserId, version: String) {
        let (path, back) = (self.orgs[at].place.picture(&user, &version), self.back(at));
        self.disk.run(move || {
            let kept = std::fs::read(path).ok().filter(|bytes| !bytes.is_empty());
            back.send(move |people, at| match kept {
                Some(bytes) => people.take_picture(at, user, version, bytes),
                None => people.fetch_picture(at, user, version),
            });
        });
    }

    fn fetch_picture(&mut self, at: usize, user: UserId, version: String) {
        let (whose, which) = (user.clone(), version.clone());
        let failed = user.clone();
        let asked = self.ask(at, |client| async move { client.member_picture(&whose, &which).await }, move |people, at, answer| {
            let Ok(bytes) = answer else {
                people.orgs[at].pictures.borrow_mut().entry(user).or_default().failed = true;
                return;
            };
            let place = &people.orgs[at].place;
            let (path, folder, start) = (place.picture(&user, &version), place.folder().to_owned(), place.pictures_of(&user));
            let kept = bytes.clone();
            people.disk.run(move || {
                if let Err(error) = disk::write(&path, &kept, false) {
                    eprintln!("Teammates: a picture was not saved: {error}");
                }
                disk::remove_all(&folder, &start, Some(&path));
            });
            people.take_picture(at, user, version, bytes);
        });
        if !asked {
            self.orgs[at].pictures.borrow_mut().entry(failed).or_default().failed = true;
        }
    }

    fn take_picture(&mut self, at: usize, user: UserId, version: String, bytes: Vec<u8>) {
        let org = &self.orgs[at];
        let mut pictures = org.pictures.borrow_mut();
        let shown = pictures.entry(user.clone()).or_default();
        // There may be a newer one by now, which was asked for since.
        if shown.asked.as_ref() == Some(&version) {
            shown.picture = Some(Picture { version, bytes: bytes.into() });
            let changed = PeopleChange::Picture(org.key.clone(), user);
            drop(pictures);
            self.tell(changed);
        }
    }

    pub(super) fn try_pictures_again(&mut self, at: usize) {
        let org = &self.orgs[at];
        let mut again = Vec::new();
        for (user, shown) in org.pictures.borrow_mut().iter_mut().filter(|(_, shown)| shown.failed) {
            (shown.failed, shown.asked) = (false, None);
            again.push(user.clone());
        }
        let key = org.key.clone();
        for user in again {
            self.tell(PeopleChange::Picture(key.clone(), user));
        }
    }
}

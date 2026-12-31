//! Who one is in an organization, and the devices one is signed in on.

use clarp_core::org_client::{OrgDevice, OrgFailure, OrgKey, OrgProfile, ProfileChange, check_bio, check_name};

use super::{Link, People, PeopleChange};

/// What is going on with one's account, for its page.
#[derive(Debug, Default)]
pub struct Account {
    pub saving: bool,
    pub problem: Option<String>,
    /// Bytes of a new picture that are there, and of how many.
    pub upload: Option<(u64, u64)>,
    pub picture_problem: Option<String>,
    pub device_problem: Option<String>,
}

impl People {
    /// The page about the account was opened.
    pub fn look_at_account(&mut self, key: &OrgKey) {
        let Some(at) = self.at(key) else { return };
        let org = &mut self.orgs[at];
        (org.account.problem, org.account.picture_problem, org.account.device_problem) = (None, None, None);
        if org.link == Link::Connected && org.abilities.profiles {
            self.read_profile(at);
            self.read_my_devices(at);
        }
        self.tell(PeopleChange::Account);
    }

    pub(super) fn read_profile(&mut self, at: usize) {
        self.ask(at, |client| async move { client.my_profile().await }, |people, at, answer| {
            if let Ok(profile) = answer {
                people.take_profile(at, profile);
            }
        });
    }

    fn take_profile(&mut self, at: usize, profile: OrgProfile) {
        let org = &mut self.orgs[at];
        // An answer to an older question can come last.
        if org.profile.as_ref().is_none_or(|known| known.member.revision <= profile.member.revision) {
            org.profile = Some(profile);
            org.unsaved.list = true;
        }
        self.tell(PeopleChange::Account);
    }

    /// Saves the name and what the person says about themselves, unless they
    /// were changed elsewhere since they were shown.
    pub fn save_profile(&mut self, key: &OrgKey, change: ProfileChange) {
        let Some(at) = self.at(key) else { return };
        let checked = change.name.as_deref().map(check_name).transpose().and_then(|name| {
            Ok(ProfileChange { name, bio: change.bio.as_deref().map(check_bio).transpose()? })
        });
        let org = &mut self.orgs[at];
        let ready = match (checked, &org.profile) {
            _ if org.account.saving => return,
            (Err(rule), _) => Err(rule),
            (Ok(_), None) => Err(OrgFailure::Unreachable.sentence()),
            (Ok(_), _) if org.client.is_none() => Err(OrgFailure::SignedOut.sentence()),
            (Ok(change), Some(profile)) => Ok((change, profile.member.revision)),
        };
        org.account.problem = None;
        match ready {
            Err(problem) => org.account.problem = Some(problem),
            Ok((change, revision)) => {
                org.account.saving = true;
                self.ask(at, |client| async move { client.change_profile(&change, revision).await }, |people, at, answer| {
                    let account = &mut people.orgs[at].account;
                    account.saving = false;
                    match answer {
                        Ok(profile) => people.take_profile(at, profile),
                        Err(failure) => {
                            account.problem = Some(failure.sentence());
                            if failure.is("stale_revision") {
                                people.read_profile(at);
                            }
                        }
                    }
                    people.tell(PeopleChange::Account);
                });
            }
        }
        self.tell(PeopleChange::Account);
    }

    /// Takes a picture that is square already.
    pub fn set_picture(&mut self, key: &OrgKey, content_type: &str, picture: Vec<u8>) {
        let Some(at) = self.at(key) else { return };
        let size = picture.len() as u64;
        self.orgs[at].account.upload = Some((0, size));
        let sent = self.told_in_steps(at, size, move |people, at, sent| {
            if let Some(upload) = &mut people.orgs[at].account.upload {
                *upload = (sent, size);
                people.tell(PeopleChange::Account);
            }
        });
        let content_type = content_type.to_owned();
        self.ask_about_picture(at, |client| async move { client.upload_my_picture(&content_type, picture, sent).await });
    }

    pub fn remove_picture(&mut self, key: &OrgKey) {
        let Some(at) = self.at(key) else { return };
        self.ask_about_picture(at, |client| async move { client.remove_my_picture().await });
    }

    fn ask_about_picture<F: Future<Output = Result<OrgProfile, OrgFailure>> + Send + 'static>(
        &mut self,
        at: usize,
        request: impl FnOnce(clarp_net::org::OrgHttpClient) -> F,
    ) {
        self.orgs[at].account.picture_problem = None;
        let asked = self.ask(at, request, |people, at, answer| {
            let account = &mut people.orgs[at].account;
            account.upload = None;
            match answer {
                Ok(profile) => people.take_profile(at, profile),
                Err(failure) => account.picture_problem = Some(failure.sentence()),
            }
            people.tell(PeopleChange::Account);
        });
        if !asked {
            let account = &mut self.orgs[at].account;
            account.upload = None;
            account.picture_problem = Some(OrgFailure::SignedOut.sentence());
        }
        self.tell(PeopleChange::Account);
    }

    // ---- devices

    pub(super) fn read_my_devices(&mut self, at: usize) {
        self.ask(at, |client| async move { client.my_devices().await }, |people, at, answer| {
            if let Ok(devices) = answer {
                people.orgs[at].devices = devices;
                people.tell(PeopleChange::Account);
            }
        });
    }

    /// Lets another device of this person read their chats.
    pub fn approve_device(&mut self, key: &OrgKey, device: &str) {
        let device = device.to_owned();
        self.ask_about_devices(key, |client| async move { client.approve_device(&device).await });
    }

    /// Lets this computer read what is said from now on, where no other device
    /// is left that could allow it to read everything.
    pub fn start_fresh(&mut self, key: &OrgKey) {
        self.ask_about_devices(key, |client| async move { client.start_fresh().await });
    }

    fn ask_about_devices<F: Future<Output = Result<OrgDevice, OrgFailure>> + Send + 'static>(
        &mut self,
        key: &OrgKey,
        request: impl FnOnce(clarp_net::org::OrgHttpClient) -> F,
    ) {
        let Some(at) = self.at(key) else { return };
        self.orgs[at].account.device_problem = None;
        self.ask(at, request, |people, at, answer| {
            let org = &mut people.orgs[at];
            match answer {
                Ok(device) => {
                    let current = device.current;
                    match org.devices.iter_mut().find(|known| known.id == device.id) {
                        Some(known) => *known = device,
                        None => org.devices.push(device),
                    }
                    if current {
                        people.read_list(at);
                    }
                }
                Err(failure) => org.account.device_problem = Some(failure.sentence()),
            }
            people.tell(PeopleChange::Account);
        });
        self.tell(PeopleChange::Account);
    }
}

//! Who one is in an organization, and the devices one is signed in on.

use clarp_core::attachments;
use clarp_core::org_client::{OrgDevice, OrgFailure, OrgKey, OrgProfile, OwnChange, ProfileChange, check_bio, check_name};

use clarp_core::tr;

use super::reading::{Once, Reading};
use super::{Link, People, PeopleChange};

/// What is going on with one's account, for its page.
#[derive(Debug, Default)]
pub struct Account {
    pub saving: bool,
    pub problem: Option<String>,
    /// That is, somebody else or another device of theirs was first. Whoever
    /// saves the same again means it.
    pub outrun: bool,
    /// Bytes of a new picture that are there, and of how many.
    pub upload: Option<(u64, u64)>,
    pub picture_problem: Option<String>,
    pub device_problem: Option<String>,
}

/// What is to end somewhere else. This computer leaves another way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignOut {
    /// `stolen`: somebody else may have it, and so the computers that were
    /// allowed on it.
    Device { id: String, stolen: bool },
    /// One of the person's own that runs agents.
    Computer(String),
}

/// What is being asked about the person themselves.
#[derive(Default)]
pub(super) struct Asked {
    pub(super) profile: Reading,
    devices: Once,
}

/// Why there is no profile to change in an organization.
pub(super) fn nothing_to_change(link: Link) -> String {
    match link {
        Link::SignedOut => OrgFailure::SignedOut.sentence(),
        Link::Removed => OrgFailure::removed().sentence(),
        // i18n: Account page, why the profile can't be saved in one organization: it runs a version without profiles (sentence)
        Link::Outdated => tr!("It needs an update before you can have a profile there."),
        Link::Connecting | Link::Connected | Link::Offline => OrgFailure::Unreachable.sentence(),
    }
}

impl People {
    /// The page about the account was opened.
    pub fn look_at_account(&mut self, key: &OrgKey) {
        let Some(at) = self.at(key) else { return };
        let org = &mut self.orgs[at];
        (org.account.problem, org.account.picture_problem, org.account.device_problem) = (None, None, None);
        org.account.outrun = false;
        if org.link == Link::Connected && org.abilities.profiles {
            self.read_profile(at);
            self.read_my_devices(at);
            self.read_acting_hosts(at);
        }
        self.tell(PeopleChange::Account);
    }

    /// One of the person's devices changed something about them.
    pub(super) fn own_changed(&mut self, at: usize, change: OwnChange) {
        let about = |one| change == one || change == OwnChange::Other;
        if about(OwnChange::Settings) {
            self.read_profile(at);
        }
        if about(OwnChange::Hosts) {
            self.read_acting_hosts(at);
        }
        if about(OwnChange::Devices) {
            self.read_my_devices(at);
            // It may be this computer that was let in.
            if self.orgs[at].waits {
                self.read_list(at);
            }
        }
    }

    pub(super) fn read_profile(&mut self, at: usize) {
        let Some(turn) = self.orgs[at].asked.profile.begin() else { return };
        let asked = self.ask(at, |client| async move { client.my_profile().await }, move |people, at, answer| {
            let reading = &mut people.orgs[at].asked.profile;
            if !reading.waits_for(turn) {
                return;
            }
            let again = reading.end();
            if let Ok(profile) = answer {
                people.take_profile(at, profile);
            }
            if again {
                people.read_profile(at);
            }
        });
        if !asked {
            self.orgs[at].asked.profile.drop_answer();
        }
    }

    /// The answer to a change of it. What the person decided is taken only
    /// where it was asked for: this one may be older than that.
    fn profile_changed(&mut self, at: usize, profile: OrgProfile) {
        self.take_profile(at, OrgProfile { settings: None, ..profile });
    }

    fn take_profile(&mut self, at: usize, profile: OrgProfile) {
        let org = &mut self.orgs[at];
        // An answer to an older question can come last.
        if org.profile.as_ref().is_none_or(|known| known.member.revision <= profile.member.revision) {
            // Only who asks about themselves is told what they have decided.
            let settings = profile.settings.or_else(|| org.profile.as_ref()?.settings);
            org.profile = Some(OrgProfile { settings, ..profile });
            org.unsaved.list = true;
            self.profile_said(at);
        }
        self.tell(PeopleChange::Account);
    }

    /// Saves the name and what the person says about themselves, unless they
    /// were changed elsewhere since they were shown.
    pub fn save_profile(&mut self, key: &OrgKey, change: ProfileChange) {
        self.save_against(key, change, None);
    }

    /// The same for what was written while `revision` was shown, and something
    /// else was saved there since. It is refused, and the person is told.
    pub fn save_profile_over(&mut self, key: &OrgKey, change: ProfileChange, revision: i64) {
        self.save_against(key, change, Some(revision));
    }

    fn save_against(&mut self, key: &OrgKey, change: ProfileChange, seen: Option<i64>) {
        let Some(at) = self.at(key) else { return };
        let most = self.orgs[at].abilities.bio_limit();
        let checked = change.name.as_deref().map(check_name).transpose().and_then(|name| {
            Ok(ProfileChange { name, bio: change.bio.as_deref().map(|bio| check_bio(bio, most)).transpose()? })
        });
        let org = &mut self.orgs[at];
        let ready = match (checked, &org.profile) {
            _ if org.account.saving => return,
            (Err(rule), _) => Err(rule),
            (Ok(change), Some(profile)) if org.client.is_some() => Ok((change, seen.unwrap_or(profile.member.revision))),
            _ => Err(nothing_to_change(org.link)),
        };
        (org.account.problem, org.account.outrun) = (None, false);
        match ready {
            Err(problem) => {
                org.next_picture = None;
                org.account.problem = Some(problem);
            }
            Ok((change, revision)) => {
                org.account.saving = true;
                self.ask(at, |client| async move { client.change_profile(&change, revision).await }, |people, at, answer| {
                    let org = &mut people.orgs[at];
                    org.account.saving = false;
                    let picture = org.next_picture.take();
                    match answer {
                        Ok(profile) => {
                            let key = org.key.clone();
                            people.profile_changed(at, profile);
                            if let Some(picture) = picture {
                                people.set_picture(&key, &attachments::content_type("", &picture), picture.to_vec());
                            }
                        }
                        Err(failure) => {
                            org.account.problem = Some(failure.sentence());
                            org.account.outrun = failure.is("stale_revision");
                            if org.account.outrun {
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

    /// Gives all organizations what the person has in `key`: this name, these
    /// words and the picture, where there is one. How it went is in the
    /// account of each. The picture waits for the name, since either is saved
    /// against the profile as it is then.
    pub fn save_everywhere(&mut self, key: &OrgKey, change: ProfileChange) {
        let Some(at) = self.at(key) else { return };
        let mine = &self.orgs[at];
        // The one before is given to nobody while it is replaced, or while the
        // new one is read.
        let theirs = mine.profile.as_ref().and_then(|profile| profile.member.picture.clone());
        let replaced = mine.account.upload.is_some();
        let picture = self.picture(key, &mine.me).filter(|picture| !replaced && Some(&picture.version) == theirs.as_ref()).map(|picture| picture.bytes);
        let missing = (theirs.is_some() || replaced) && picture.is_none();
        for other in 0..self.orgs.len() {
            let org = &mut self.orgs[other];
            org.account.picture_problem = None;
            if other != at {
                org.next_picture.clone_from(&picture);
                if missing {
                    // i18n: Account page, "Use this in all my organizations" while the picture itself is still being read
                    org.account.picture_problem = Some(tr!("The picture isn’t here yet. Try again."));
                }
            }
            let there = org.key.clone();
            self.save_profile(&there, change.clone());
        }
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
                Ok(profile) => people.profile_changed(at, profile),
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
        if !self.orgs[at].asked.devices.begin() {
            return;
        }
        let asked = self.ask(at, |client| async move { client.my_devices().await }, |people, at, answer| {
            let again = people.orgs[at].asked.devices.end();
            if let Ok(devices) = answer {
                people.orgs[at].devices = devices;
                people.tell(PeopleChange::Account);
            }
            if again {
                people.read_my_devices(at);
            }
        });
        if !asked {
            self.orgs[at].asked.devices.end();
        }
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

    /// Signs another device of the person's out, or one of their computers.
    pub fn sign_out(&mut self, key: &OrgKey, what: SignOut) {
        let Some(at) = self.at(key) else { return };
        let tells_stolen = self.orgs[at].abilities.spares_computers;
        self.orgs[at].account.device_problem = None;
        let request = |client: clarp_net::org::OrgHttpClient| async move {
            match what {
                SignOut::Device { id, stolen } => client.sign_out_device(&id, stolen && tells_stolen).await,
                SignOut::Computer(id) => client.sign_out_host(&id).await,
            }
        };
        let asked = self.ask(at, request, |people, at, answer| {
            match answer {
                // It may be out already.
                Err(failure) if !["device_not_found", "host_not_found"].iter().any(|code| failure.is(code)) => {
                    people.orgs[at].account.device_problem = Some(failure.sentence());
                }
                _ => {
                    people.read_my_devices(at);
                    people.read_acting_hosts(at);
                }
            }
            people.tell(PeopleChange::Account);
        });
        if !asked {
            self.orgs[at].account.device_problem = Some(OrgFailure::SignedOut.sentence());
        }
        self.tell(PeopleChange::Account);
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

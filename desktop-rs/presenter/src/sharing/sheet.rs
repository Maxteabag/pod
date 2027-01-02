//! The sheet where an artifact's owner says who can read it. What they choose
//! is kept beside how it is now, so nothing is sent before they say so, and
//! nothing of it is lost when somebody else was faster.

use clarp_core::chat_key::UserId;
use clarp_core::org_client::{ArtifactRole, Audience, OrgMember, Sharing, SharingChange};
use clarp_core::tr;

use super::names::group_name;
use super::role_label;

// i18n-screen: sharing an artifact

/// What the person can do on the sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    All,
    /// Its owner has left. An administrator takes access away, and gives none.
    Less,
    Nothing,
}

/// Somebody who can read the artifact, or will.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reader {
    pub user: UserId,
    pub name: String,
    pub role: ArtifactRole,
    /// What they can be given.
    pub roles: Vec<ArtifactRole>,
    pub me: bool,
}

/// What a button leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// There is nothing left to do.
    Close,
    /// Others lose what they have, so the person is asked first.
    Ask,
    Write(SharingChange),
    Stop,
}

#[derive(Debug, Clone)]
pub struct Sheet {
    me: UserId,
    /// It is for a copy of something from the chat with this person.
    copied_with: Option<UserId>,
    /// None: nobody else can read it so far.
    now: Option<Sharing>,
    /// Everybody who stood on the sheet, where they stood.
    order: Vec<(UserId, String)>,
    /// What somebody can do from now on. None: nothing.
    chosen: Vec<(UserId, Option<ArtifactRole>)>,
    audience: Option<Audience>,
    audience_role: Option<ArtifactRole>,
}

impl Sheet {
    pub fn new(me: &UserId, now: Option<Sharing>) -> Self {
        let mut sheet =
            Self { me: me.clone(), copied_with: None, now: None, order: Vec::new(), chosen: Vec::new(), audience: None, audience_role: None };
        sheet.settled(now);
        sheet
    }

    /// For a copy of something that lies in the chat with `with`. Nobody can
    /// read it before it is made, and it has no earlier versions.
    pub fn copy(me: &UserId, with: &UserId) -> Self {
        Self { copied_with: Some(with.clone()), ..Self::new(me, None) }
    }

    pub fn copied_with(&self) -> Option<&UserId> {
        self.copied_with.as_ref()
    }

    /// This is how it is now, and the person has chosen nothing since.
    pub fn settled(&mut self, now: Option<Sharing>) {
        self.chosen.clear();
        (self.audience, self.audience_role) = (None, None);
        self.stand(now);
        let (now, order) = (&self.now, &mut self.order);
        order.retain(|(user, _)| role_in(now.as_ref(), user).is_some());
    }

    /// The same, without what the person chose.
    pub fn as_it_is(&self) -> Self {
        let mut sheet = self.clone();
        sheet.settled(self.now.clone());
        sheet
    }

    /// Somebody else changed it, or ended it. What the person chose goes on
    /// top of that.
    pub fn outrun(&mut self, now: Option<Sharing>) {
        self.stand(now);
    }

    fn stand(&mut self, now: Option<Sharing>) {
        for reader in now.iter().flat_map(|now| &now.readers) {
            match self.order.iter_mut().find(|(user, _)| *user == reader.user) {
                Some((_, name)) => name.clone_from(&reader.name),
                None => self.order.push((reader.user.clone(), reader.name.clone())),
            }
        }
        self.now = now;
    }

    /// Whoever looks at it.
    pub fn me(&self) -> &UserId {
        &self.me
    }

    pub fn now(&self) -> Option<&Sharing> {
        self.now.as_ref()
    }

    /// Whether anybody else can read it now.
    pub fn is_shared(&self) -> bool {
        self.now.as_ref().is_some_and(|now| now.audience != Audience::Named || !now.readers.is_empty())
    }

    pub fn reach(&self) -> Reach {
        let Some(now) = &self.now else { return Reach::All };
        match now.my_role {
            // Whoever is in the chat can read it, and nobody else ever will.
            _ if !now.can_manage || now.audience == Audience::Room => Reach::Nothing,
            Some(ArtifactRole::Owner) => Reach::All,
            _ => Reach::Less,
        }
    }

    fn role_now(&self, user: &UserId) -> Option<ArtifactRole> {
        role_in(self.now.as_ref(), user)
    }

    fn role(&self, user: &UserId) -> Option<ArtifactRole> {
        let chosen = self.chosen.iter().find(|(known, _)| known == user);
        chosen.map_or_else(|| self.role_now(user), |(_, role)| *role)
    }

    /// The roles that somebody can be given who has `now`.
    fn roles(&self, now: Option<ArtifactRole>) -> Vec<ArtifactRole> {
        let all = [ArtifactRole::View, ArtifactRole::Edit];
        match self.reach() {
            Reach::All => all.into(),
            Reach::Less => all.into_iter().filter(|role| Some(*role) <= now).collect(),
            Reach::Nothing => now.into_iter().collect(),
        }
    }

    /// Everybody who is named, without the owner.
    pub fn people(&self) -> Vec<Reader> {
        let reader = |(user, name): &(UserId, String)| {
            let role = self.role(user)?;
            Some(Reader { user: user.clone(), name: name.clone(), role, roles: self.roles(self.role_now(user)), me: *user == self.me })
        };
        self.order.iter().filter_map(reader).collect()
    }

    /// Whether somebody is not there yet and could be.
    pub fn can_add(&self, user: &UserId) -> bool {
        let owner = self.now.as_ref().and_then(|now| now.owner.as_ref());
        let free = *user != self.me && Some(user) != owner && self.role(user).is_none();
        free && (self.reach() == Reach::All || self.role_now(user).is_some())
    }

    /// Lets somebody view it. Who was there before gets back what they had.
    pub fn add(&mut self, member: &OrgMember) {
        if !self.can_add(&member.user) || self.reach() == Reach::Nothing {
            return;
        }
        let role = self.role_now(&member.user).unwrap_or(ArtifactRole::View);
        if !self.order.iter().any(|(user, _)| *user == member.user) {
            self.order.insert(0, (member.user.clone(), member.name.clone()));
        }
        self.choose(&member.user, Some(role));
    }

    pub fn set_role(&mut self, user: &UserId, role: ArtifactRole) {
        if self.role(user).is_some() && self.roles(self.role_now(user)).contains(&role) {
            self.choose(user, Some(role));
        }
    }

    pub fn remove(&mut self, user: &UserId) {
        if self.reach() != Reach::Nothing {
            self.choose(user, None);
        }
    }

    /// What the choice beside somebody does: first the roles they can have,
    /// then to take them out.
    pub fn choose_for(&mut self, user: &UserId, index: usize) {
        let roles = self.roles(self.role_now(user));
        match roles.get(index) {
            Some(role) => self.set_role(user, *role),
            None if index == roles.len() => self.remove(user),
            None => {}
        }
    }

    /// What is as it was before is no choice.
    fn choose(&mut self, user: &UserId, role: Option<ArtifactRole>) {
        self.chosen.retain(|(known, _)| known != user);
        if role != self.role_now(user) {
            self.chosen.push((user.clone(), role));
        } else if role.is_none() {
            // Somebody who was only added here leaves nothing behind.
            self.order.retain(|(known, _)| known != user);
        }
    }

    fn audience_now(&self) -> (Audience, ArtifactRole) {
        self.now.as_ref().map(|now| (now.audience.clone(), now.audience_role)).unwrap_or_default()
    }

    /// Who can read it without being named, and what they may do.
    pub fn audience(&self) -> (Audience, ArtifactRole) {
        let (now, role_now) = self.audience_now();
        let audience = self.audience.clone().unwrap_or_else(|| now.clone());
        // Nobody new may change it unless the person says so.
        let role = self.audience_role.unwrap_or(if audience == now && now != Audience::Named { role_now } else { ArtifactRole::View });
        (audience, role)
    }

    /// Everybody it can be opened to, with `groups` being the person's own.
    pub fn audiences(&self, organization: &str, groups: &[String]) -> Vec<(Audience, String)> {
        let (now, _) = self.audience_now();
        let mut all = match self.reach() {
            Reach::All => {
                let groups = groups.iter().map(|group| Audience::Group(group.clone()));
                [Audience::Named, Audience::Everyone].into_iter().chain(groups).collect()
            }
            Reach::Less => vec![Audience::Named],
            Reach::Nothing => Vec::new(),
        };
        if !all.contains(&now) {
            all.push(now);
        }
        all.into_iter().map(|audience| {
            let label = audience_label(&audience, organization, groups);
            (audience, label)
        }).collect()
    }

    /// What everybody it is open to can be allowed.
    pub fn audience_roles(&self) -> Vec<ArtifactRole> {
        self.roles(Some(self.audience_now().1))
    }

    pub fn open_to(&mut self, audience: Audience) {
        let (now, _) = self.audience_now();
        let may = match self.reach() {
            Reach::All => audience != Audience::Room,
            Reach::Less => audience == Audience::Named || audience == now,
            Reach::Nothing => false,
        };
        if may {
            self.audience = Some(audience).filter(|audience| *audience != now);
            self.audience_role = None;
        }
    }

    /// Opens it to one of `audiences`, in the order they stand in.
    pub fn choose_audience(&mut self, groups: &[String], index: usize) {
        if let Some((audience, _)) = self.audiences("", groups).into_iter().nth(index) {
            self.open_to(audience);
        }
    }

    pub fn choose_audience_role(&mut self, index: usize) {
        if let Some(role) = self.audience_roles().get(index) {
            self.audience_may(*role);
        }
    }

    pub fn audience_may(&mut self, role: ArtifactRole) {
        if self.reach() != Reach::Nothing && self.audience_roles().contains(&role) {
            self.audience_role = Some(role);
        }
    }

    /// Who will be able to read it that could not before, where that is more
    /// than some people by name. `members`: how many there are in the
    /// organization, once they are counted. `groups`: the person's own.
    pub fn widening(&self, organization: &str, members: Option<usize>, groups: &[String]) -> Option<String> {
        let chosen = self.audience.as_ref().filter(|audience| **audience != Audience::Named)?;
        let members = members.filter(|_| !organization.is_empty());
        if self.copied_with.is_some() {
            return Some(match (chosen, members) {
                (Audience::Group(group), _) => everyone_can_open_the_copy(&group_name(group, groups)),
                // i18n: sharing a copy of something from a chat, before it is opened to a whole organization; {n} is how many members {} (the organization) has
                (_, Some(members)) => tr!("The {n} member of {} can open the copy." | "All {n} members of {} can open the copy." % members, organization),
                (_, None) => everyone_can_open_the_copy(organization),
            });
        }
        Some(match (chosen, members) {
            (Audience::Group(group), _) => everyone_can(&group_name(group, groups)),
            // i18n: sharing an artifact, before it is opened to a whole organization; {n} is how many members {} (the organization) has
            (_, Some(members)) => tr!("The {n} member of {} can open this and its earlier versions." | "All {n} members of {} can open this and its earlier versions." % members, organization),
            (_, None) => everyone_can(organization),
        })
    }

    /// Who can do more than the names above say, now or from then on: what
    /// somebody can do is the most of what they were given by name and what
    /// everybody there was given.
    pub fn beyond(&self, organization: &str, groups: &[String]) -> Vec<String> {
        let (audience, role) = self.audience();
        if matches!(audience, Audience::Named | Audience::Room) {
            return Vec::new();
        }
        let whose = audience_label(&audience, organization, groups);
        let group = matches!(audience, Audience::Group(_));
        let less = self.people().iter().any(|reader| reader.role < role);
        let removed = self.chosen.iter().any(|(_, role)| role.is_none());
        [
            // i18n: sharing an artifact with a group of the organization; {} is the group's name
            group.then(|| tr!("The organization’s administrators have the same access as “{}”.", whose)),
            // i18n: sharing an artifact: somebody was added who can only view it, and everybody can edit it; {0} is the choice for everybody, such as "Everyone in org-alpha", {1} is "Can view"
            less.then(|| tr!("“{0}” can edit this, also where “{1}” stands beside a name.", whose, role_label(ArtifactRole::View))),
            // i18n: sharing an artifact: somebody was taken off the list, and everybody in the organization or a group can open it; {} is the choice for everybody, such as "Everyone in org-alpha"
            removed.then(|| tr!("Whoever you remove can still open this if they belong to “{}”.", whose)),
        ].into_iter().flatten().collect()
    }

    /// What is to be sent. None where it is as it was, or for nobody else as
    /// before.
    pub fn change(&self) -> Option<SharingChange> {
        let (audience, audience_role) = self.audience();
        let readers = self.people().into_iter().map(|reader| (reader.user, reader.role)).collect();
        let change = SharingChange { audience, audience_role, readers, expected: self.now.as_ref().map_or(0, |now| now.revision) };
        let differs = match &self.now {
            Some(now) => change.differs(now),
            None => !is_for_nobody(&change),
        };
        differs.then_some(change)
    }

    /// The button that does all that was chosen. To take the last one out is
    /// to stop sharing it.
    pub fn done(&self) -> Option<Next> {
        match self.change() {
            _ if self.reach() == Reach::Nothing => None,
            Some(change) if is_for_nobody(&change) => Some(Next::Ask),
            Some(change) => Some(Next::Write(change)),
            None => self.is_shared().then_some(Next::Close),
        }
    }

    /// The button that takes it back from everybody. `waits`: it is on its
    /// way to its organization, and nobody could read it yet.
    pub fn stop(&self, waits: bool) -> Option<Next> {
        match self.is_shared() {
            _ if self.reach() == Reach::Nothing => None,
            true => Some(Next::Ask),
            false => waits.then_some(Next::Stop),
        }
    }
}

/// Who looks at it, as far as the organization's answer says so: whoever may
/// not decide is told of nobody but themselves.
pub fn whoever_looks(now: &Sharing) -> Option<&UserId> {
    match (now.my_role, &now.readers[..]) {
        (Some(ArtifactRole::Owner), _) => now.owner.as_ref(),
        (_, [only]) => Some(&only.user),
        _ => None,
    }
}

fn role_in(now: Option<&Sharing>, user: &UserId) -> Option<ArtifactRole> {
    now?.readers.iter().find(|reader| reader.user == *user).map(|reader| reader.role)
}

fn is_for_nobody(change: &SharingChange) -> bool {
    change.audience == Audience::Named && change.readers.is_empty()
}

fn everyone_can(whose: &str) -> String {
    if whose.is_empty() {
        // i18n: sharing an artifact, before it is opened to an organization whose name this app doesn't know
        return tr!("Everyone in the organization can open this and its earlier versions.");
    }
    // i18n: sharing an artifact, before it is opened to an organization or a group; {} is its name
    tr!("Everyone in {} can open this and its earlier versions.", whose)
}

fn everyone_can_open_the_copy(whose: &str) -> String {
    if whose.is_empty() {
        // i18n: sharing a copy of something from a chat, before it is opened to an organization whose name this app doesn't know
        return tr!("Everyone in the organization can open the copy.");
    }
    // i18n: sharing a copy of something from a chat, before it is opened to an organization or a group; {} is its name
    tr!("Everyone in {} can open the copy.", whose)
}

/// Who an artifact is open to, as its owner chooses it. `groups`: those the
/// person can choose.
pub fn audience_label(audience: &Audience, organization: &str, groups: &[String]) -> String {
    match audience {
        // i18n: sharing an artifact, choice: only the people in the list above can read it
        Audience::Named => tr!("Only people added"),
        // i18n: sharing an artifact, choice: all members of the organization, whose name this app doesn't know
        Audience::Everyone if organization.is_empty() => tr!("Everyone in the organization"),
        // i18n: sharing an artifact, choice; {} is the organization's name
        Audience::Everyone => tr!("Everyone in {}", organization),
        Audience::Group(group) => group_name(group, groups),
        // i18n: sharing an artifact that was sent in a chat of two people: who can read it, which cannot be changed
        Audience::Room => tr!("Only the people in its chat"),
    }
}

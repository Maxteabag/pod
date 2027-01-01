//! A change of an artifact that others in an organization had a part in.
//!
//! Such an artifact has two texts ([`clarp_kernel::artifacts::shared`]): what was written on this
//! side alone, which is all an agent reads, and what its owner is shown. Whoever changes it has
//! read one of the two. The change is made of that one and brought to the other in the same write,
//! by the arithmetic an organization's server puts two versions together with. No agent and no
//! model takes part in that.
//!
//! Where an agent changed what others had changed too, its text is shown and waits for the
//! organization's server to say what the two come to. Nothing of the others is lost: it is in the
//! history here, and there.

use std::borrow::Cow;

use clarp_kernel::artifacts::shared::{Says, Side, There};
use clarp_org::{OrgLink, Said};

use super::*;

/// What an artifact says, as it is put together with another version of it. `page` is the text of
/// one that has a page.
pub(crate) fn said(says: &Says, page: Option<String>) -> Said {
    Said::new(
        &says.kind,
        &says.title,
        &says.summary,
        &says.version_label,
        says.payload.clone(),
        page,
    )
}

/// The same as an artifact holds it. The page of one that has one is kept apart, and comes with
/// its text.
pub(crate) fn says(said: Said) -> (Says, Option<(Page, String)>) {
    let mut payload = said.payload;
    let page = match said.text {
        Some(text) if said.kind == "html_form" => Some((Page::of(&text), text)),
        Some(text) => {
            payload.insert("content".to_owned(), Value::String(text));
            None
        }
        None => None,
    };
    let says = Says {
        kind: said.kind,
        title: said.title,
        summary: said.summary,
        version_label: said.version_label,
        payload,
        page: page.as_ref().map(|(page, _)| page.clone()),
    };
    (says, page)
}

/// Whose change it is: what a person changes is what the owner was shown.
pub(super) fn side_of(by: &Author) -> Side {
    match by {
        Author::Human => Side::Owner,
        Author::Agent(_) | Author::Unknown => Side::Agent,
    }
}

/// The book a change is made in: the artifact as whoever makes it was shown it.
pub(crate) fn ground<'a>(
    book: &'a ArtifactBook,
    artifact_id: &str,
    by: &Author,
) -> Cow<'a, ArtifactBook> {
    let apart = book.get(artifact_id).is_some_and(|it| it.there.is_some());
    if apart && side_of(by) == Side::Owner {
        return book
            .shown_alone(artifact_id)
            .map_or(Cow::Borrowed(book), Cow::Owned);
    }
    Cow::Borrowed(book)
}

/// The pages of what is put together: those that came with the change, and those that are kept.
struct Texts<'a> {
    new: Vec<(Page, String)>,
    read: &'a dyn Fn(&Page) -> Option<String>,
}

impl Texts<'_> {
    /// `None` where its page is not on this computer any more.
    fn of(&self, says: &Says) -> Option<Said> {
        let page = match &says.page {
            None => None,
            Some(page) => {
                let new = self.new.iter().find(|(new, _)| new == page);
                Some(
                    new.map(|(_, text)| text.clone())
                        .or_else(|| (self.read)(page))?,
                )
            }
        };
        Some(said(says, page))
    }

    fn keep(&mut self, said: Said) -> Says {
        let (says, page) = says(said);
        self.new.extend(page);
        says
    }
}

/// Whether both say the same, but for what only its maker has of it.
fn same(own: &Says, shown: &Says) -> bool {
    own.page == shown.page && said(own, None).for_others() == said(shown, None).for_others()
}

/// What a change leaves of an artifact, on both sides of it, and the pages to be kept with it.
/// `made` is the side that was changed, in the book of [`ground`].
pub(super) fn both(
    book: &ArtifactBook,
    made: Artifact,
    page: Option<(Page, String)>,
    by: &Author,
    read: &dyn Fn(&Page) -> Option<String>,
    now: i64,
) -> (Artifact, Vec<(Page, String)>) {
    let mut texts = Texts {
        new: page.into_iter().collect(),
        read,
    };
    let Some(before) = book.any(&made.artifact_id) else {
        return (made, texts.new);
    };
    let (mut next, together) = match (&before.there, side_of(by)) {
        (None, _) => (made, true),
        (Some(there), Side::Owner) => (of_owner(before, there, &made, &mut texts), true),
        (Some(there), Side::Agent) => of_agent(before, there, made, &mut texts),
    };
    if !next.as_shown().says(&before.as_shown(), true)
        && let Some(link) = waits(book, &next, by, together, now)
    {
        next.org_sync = Some(link);
    }
    (next, texts.new)
}

/// The owner changed what is shown. What they did is done to the artifact's own text too, where
/// that says the same in the place.
fn of_owner(before: &Artifact, there: &There, made: &Artifact, texts: &mut Texts<'_>) -> Artifact {
    let shown = made.says_itself();
    let mut own = before.says_itself();
    let sides = (texts.of(&own), texts.of(&there.says), texts.of(&shown));
    if let (Some(says), Some(was), Some(now)) = sides {
        let next = Said::carried(&says, &was, &now).with_makers(&says);
        if next != says {
            own = texts.keep(next);
        }
    }
    let there = (!same(&own, &shown)).then(|| There {
        says: shown,
        revision: there.revision,
    });
    Artifact {
        revision: before.revision,
        there: there.map(Box::new),
        ..made.saying(own)
    }
}

/// An agent changed what it had written. What is shown is that and what the others made, or, where
/// the two do not go together, what the agent wrote.
fn of_agent(
    before: &Artifact,
    there: &There,
    made: Artifact,
    texts: &mut Texts<'_>,
) -> (Artifact, bool) {
    if made.says(before, true) {
        return (made, true);
    }
    let own = made.says_itself();
    let sides = (
        texts.of(&before.says_itself()),
        texts.of(&own),
        texts.of(&there.says),
    );
    let shown = match sides {
        (Some(was), Some(now), Some(theirs)) => {
            Said::merged(&was.for_others(), &now.for_others(), &theirs).ok()
        }
        _ => None,
    };
    let together = shown.is_some();
    let shown = shown.map(|shown| texts.keep(shown));
    let there = shown.filter(|shown| !same(&own, shown)).map(|says| There {
        says,
        revision: there.revision,
    });
    let next = Artifact {
        there: there.map(Box::new),
        ..made
    };
    (next, together)
}

/// The link of an artifact that shows something else now: the change waits until the organization
/// has it. One that does not go together with what others made is one of what the agent had read,
/// and the organization's server is to say so.
fn waits(
    book: &ArtifactBook,
    artifact: &Artifact,
    by: &Author,
    together: bool,
    now: i64,
) -> Option<Value> {
    let mut link: OrgLink = serde_json::from_value(artifact.org_sync.clone()?).ok()?;
    if book.is_unwritten(&artifact.artifact_id)
        && let Some(left) = link.left_behind()
    {
        link = left;
    }
    link.edited(&by.to_string(), now);
    if !together
        && let Some(revision) = book.own_there(&artifact.artifact_id, &link.org_artifact_id)
    {
        link.based_on(revision);
    }
    serde_json::to_value(link).ok()
}

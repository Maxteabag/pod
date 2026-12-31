//! Which organization an agent that is being made works for.

use super::*;
use crate::bound_privacy::{OTHER_ORG, other_org_words};

type Refused = (StatusCode, Value);

fn refused(status: StatusCode, code: &str, message: String) -> Refused {
    (status, json!({ "error": code, "message": message }))
}

/// The organization a request names for the agent it makes, by who asks. What an organization's
/// agent makes works for that organization, said or not. An agent that is started again stays
/// where it is: it is moved with `pod-admin org bind`, which asks whom it has to.
pub(super) fn asked_for(
    app: &App,
    said: Option<String>,
    reader: &Reader,
    again: Option<&AgentRecord>,
) -> Result<Option<String>, Refused> {
    let said = said.as_deref().and_then(crate::fleet::non_empty);
    if let Some(before) = again {
        if said.is_some() && said != before.org_id {
            let why = "An agent that is started again keeps the organization it works for. Move \
                       it with pod-admin org bind.";
            return Err(refused(StatusCode::CONFLICT, "org_by_bind", why.into()));
        }
        return Ok(None);
    }
    let Some(said) = said else {
        return Ok(reader.org_id().map(str::to_string));
    };
    let may = match reader {
        Reader::Owner => true,
        Reader::Agent { org_id, .. } => org_id.as_ref().is_none_or(|own| *own == said),
        Reader::Unknown | Reader::Elsewhere => false,
    };
    if !may {
        let why = "Only the owner, or an agent of the owner's own from a turn of its own, makes \
                   an agent for an organization.";
        return Err(refused(StatusCode::FORBIDDEN, OTHER_ORG, why.into()));
    }
    if !app.org.knows(&said) {
        let why = format!("This computer does not belong to an organization {said}.");
        return Err(refused(StatusCode::NOT_FOUND, "org_not_joined", why));
    }
    Ok(Some(said))
}

/// The organization that governs the agent a request makes or starts again, before the fleet has
/// it: which models it may have is that one's to say.
pub(super) fn governs(
    app: &App,
    request: &CreateAgentRequest,
    again: Option<&AgentRecord>,
) -> Option<String> {
    if let Some(before) = again {
        return before.org_id.clone();
    }
    let parent = request.parent.as_deref().map(str::trim).unwrap_or("");
    let directory = app.fleet.directory();
    request.org_id.clone().or_else(|| {
        let parent = directory.named(parent)?;
        parent.record.org_id.clone()
    })
}

/// An agent that begins with a session of an organization's agent works for that organization:
/// the session holds what was said there. A copy of a session of the owner's own agent, in the
/// same way, is not given to an organization's.
pub(super) fn with_its_past(
    app: &App,
    request: &mut CreateAgentRequest,
    session: &str,
) -> Result<(), Refused> {
    let directory = app.fleet.directory();
    let everyone = directory.members.iter().chain(&directory.janitors);
    if !everyone
        .clone()
        .any(|member| member.record.org_id.is_some())
    {
        return Ok(());
    }
    let Some(source) = crate::past::whose(app, session, everyone) else {
        return Ok(());
    };
    let parent = request.parent.as_deref().map(str::trim);
    let parent = parent.and_then(|parent| directory.named(parent));
    let of_another = |org_id: &Option<String>| *org_id != source.record.org_id;
    if request
        .org_id
        .as_ref()
        .is_some_and(|_| of_another(&request.org_id))
        || parent.is_some_and(|parent| of_another(&parent.record.org_id))
    {
        let why = other_org_words(&source.record.persona);
        return Err(refused(StatusCode::CONFLICT, OTHER_ORG, why));
    }
    request.org_id.clone_from(&source.record.org_id);
    Ok(())
}

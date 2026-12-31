//! Who keeps an artifact: one of the person's computers, or an organization.
//! Its files are read there and nowhere else, whatever an address says.

use clarp_core::chat_key::names_shared;
use clarp_core::org_client::media_id;
use clarp_engine::Engine;
use clarp_net::{ApiClient, MediaClient};

use super::artifact_host_url;

/// The path of a file of artifact `id`, as its keeper reads it.
pub(crate) fn kept_path<'a>(engine: &Engine, id: &str, raw: &'a str) -> Option<&'a str> {
    if names_shared(id) {
        return media_id(raw).map(|_| raw);
    }
    artifact_host_url(engine.form_owner(id)?, raw)
}

/// Reads the files of artifact `id`.
pub(crate) fn kept_media(engine: &Engine, id: &str) -> Option<MediaClient> {
    if names_shared(id) {
        return engine.shared_keeper(id)?.files.clone().map(Into::into);
    }
    media_of(engine.form_owner(id)?)
}

/// Reads the files of a computer.
pub(crate) fn media_of(owner: &Engine) -> Option<MediaClient> {
    let (base, token) = owner.endpoint()?;
    let api = ApiClient::new(crate::platform::runtime::handle(), |_| {});
    api.set_endpoint(base, &token);
    Some(api.into())
}

//! The signed policy of an organization that was joined, kept up to date: asked for when the Host
//! starts and every minute, in force once it is verified, and kept beside the membership so that
//! it holds after a restart too.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use super::members::{Joined, Membership, held, write_private};
use super::{BundleFetchOutcome, OrgBundleClient, OrgConfig, OrgError, Orgs};

/// How often an organization is asked whether its policy changed.
const EVERY: Duration = Duration::from_secs(60);
/// How soon it is asked again while it does not answer and no policy of its is known.
const SOON: Duration = Duration::from_secs(3);
/// What the last verified one is kept as, in the organization's folder.
pub(super) const KEPT: &str = "bundle.json";

/// Reads the organization's policy now and every minute, until it is left. `file` is where the
/// last verified one is kept.
pub(super) fn watch(orgs: Orgs, member: Arc<Membership>, file: Option<PathBuf>) {
    let begun = std::thread::Builder::new()
        .name("org-policy".into())
        .spawn(move || {
            member.policy_thread.get_or_init(std::thread::current);
            read(&orgs, &member, file.as_deref());
        });
    if let Err(why) = begun {
        eprintln!("clarp-host: an organization's policy cannot be read: {why}");
    }
}

fn read(orgs: &Orgs, member: &Membership, file: Option<&Path>) {
    let joined = member.joined();
    let mut signed_in = joined.host_token.clone();
    let mut client = OrgBundleClient::new(config_of(&joined));
    // What was verified before the Host was started again holds until its server says otherwise,
    // as it does while the Host runs. It is verified again: the file is only a copy.
    if let Some(raw) = file
        .and_then(|file| fs::read(file).ok())
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        && let Ok(bundle) = client.resume(raw)
        && bundle.org_id == joined.org_id
    {
        member.state.set_verified(bundle);
    }
    while !member.has_left() {
        let joined = member.joined();
        if joined.host_token != signed_in {
            signed_in = joined.host_token.clone();
            client.sign_in(&signed_in);
        }
        let said = client.fetch_bundle();
        if member.has_left() {
            return;
        }
        match &said {
            Ok(_) => orgs.is_let_in(member, &signed_in),
            Err(OrgError::HttpStatus(401, why)) => member.entrance.refuses(&signed_in, why),
            Err(_) => {}
        }
        let trouble = taken(member, &joined.org_id, &client, said, file);
        let waits = if trouble.is_some() && member.state.still_verified(None) {
            SOON
        } else {
            EVERY
        };
        *held(&member.trouble) = trouble;
        std::thread::park_timeout(waits);
    }
}

/// Puts what the organization answered in force. Answers what is wrong, when something is.
fn taken(
    member: &Membership,
    org_id: &str,
    client: &OrgBundleClient,
    said: Result<BundleFetchOutcome, OrgError>,
    file: Option<&Path>,
) -> Option<String> {
    match said {
        Ok(BundleFetchOutcome::NotModified(_)) => None,
        Ok(BundleFetchOutcome::Updated(bundle)) if bundle.org_id != org_id => {
            member.state.clear();
            Some("its server signs the policy of another organization".to_string())
        }
        Ok(BundleFetchOutcome::Updated(bundle)) => {
            if let (Some(file), Some(raw)) = (file, client.cached_raw()) {
                let kept = file
                    .parent()
                    .map_or(Ok(()), crate::crash_hook::ensure_private_dir)
                    .and_then(|()| write_private(file, raw.to_string().as_bytes()));
                if let Err(why) = kept {
                    eprintln!("clarp-host: an organization's policy was not kept: {why}");
                }
            }
            eprintln!(
                "clarp-host: organization {org_id}: policy revision {} is in force",
                bundle.revision
            );
            member.state.set_verified(bundle);
            None
        }
        Err(why) => {
            // Access that was withdrawn is withdrawn after a restart too, so what is kept goes
            // first.
            if matches!(why, OrgError::HttpStatus(401 | 403, _)) {
                if let Some(file) = file {
                    let _ = fs::remove_file(file);
                }
                member.state.clear();
                return Some("its server refuses this computer's sign-in".to_string());
            }
            Some(match why {
                OrgError::HttpStatus(status, _) => format!("its server answered HTTP {status}"),
                OrgError::Transport(_) => "its server did not answer".to_string(),
                other => other.to_string(),
            })
        }
    }
}

fn config_of(joined: &Joined) -> OrgConfig {
    OrgConfig::new(&joined.url, &joined.host_token, &joined.org_public_key)
}

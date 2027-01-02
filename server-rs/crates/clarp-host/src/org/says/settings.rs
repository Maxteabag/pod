//! The card on which an owner is asked to change their per-organization settings on this Host.

use std::collections::BTreeMap;

use clarp_kernel::artifacts::decisions::CardSaid;
use clarp_kernel::turn_error::Said;
use clarp_org::plain_name;
use serde_json::json;

use super::asked::{joined, labels};
use super::{an_org, name};

/// What the owner is asked when an agent outside their own turn asks to change organization
/// settings on this Host.
pub(crate) fn changes_settings(
    asker: &str,
    org: Option<&str>,
    changes: &BTreeMap<String, bool>,
) -> CardSaid {
    let (asker, there) = (plain_name(asker), an_org(org));
    let mut lines: Vec<Said> = Vec::new();
    for (setting, &on) in changes {
        lines.push(line_for(setting, on));
    }
    lines.push(Said::new(
        "Only your own answer counts: an agent cannot approve this on your behalf.",
        "Bare ditt eget svar teller: en agent kan ikke godkjenne dette på dine vegne.",
    ));
    let (yes_label, no_label) = labels(("Change", "Endre"), ("Leave as it is", "La det være"));
    CardSaid {
        key: "org.ask.change_settings".to_owned(),
        params: json!({ "asker": asker, "org": name(org) }),
        title: Said::new(
            format!("Change your settings for {}?", there.en),
            format!("Endre innstillingene dine for {}?", there.nb),
        ),
        question: Said::new(
            format!(
                "{asker} asks to change your settings for {} on this computer.",
                there.en
            ),
            format!(
                "{asker} ber om å endre innstillingene dine for {} på denne datamaskinen.",
                there.nb
            ),
        ),
        context: joined(&lines.iter().collect::<Vec<_>>(), "\n"),
        yes_label,
        no_label,
    }
}

fn line_for(setting: &str, on: bool) -> Said {
    match (setting, on) {
        ("scrub_contact_info", true) => Said::new(
            "- Remove email addresses and phone numbers before sharing.",
            "- Fjern e-postadresser og telefonnumre før deling.",
        ),
        ("scrub_contact_info", false) => Said::new(
            "- Keep email addresses and phone numbers when sharing.",
            "- Behold e-postadresser og telefonnumre ved deling.",
        ),
        ("scrub_secrets", true) => Said::new(
            "- Remove known keys, tokens, invitations and home paths before sharing.",
            "- Fjern kjente nøkler, tokens, invitasjoner og hjemmemapper før deling.",
        ),
        ("scrub_secrets", false) => Said::new(
            "- Keep keys, tokens, invitations and home paths when sharing.",
            "- Behold nøkler, tokens, invitasjoner og hjemmemapper ved deling.",
        ),
        ("personal_agent_read", true) => Said::new(
            "- Let your personal agents read what is published there.",
            "- La dine personlige agenter lese det som er publisert der.",
        ),
        ("personal_agent_read", false) => Said::new(
            "- Keep your personal agents from reading what is published there.",
            "- La dine personlige agenter ikke lese det som er publisert der.",
        ),
        ("room_full_access", true) => Said::new(
            "- Give agents full access to your files, accounts and tools when answering teammates \
             in chats and rooms.",
            "- Gi agenter full tilgang til filer, kontoer og verktøy når de svarer kolleger i \
             chatter og rom.",
        ),
        ("room_full_access", false) => Said::new(
            "- Keep agents sandboxed when answering teammates in chats and rooms.",
            "- Hold agenter i sandkasse når de svarer kolleger i chatter og rom.",
        ),
        ("org_agents_reach_owner", true) => Said::new(
            "- Let this organization's agents reach your location, calendar, recordings, connected \
             accounts and personal agents.",
            "- La denne organisasjonens agenter nå posisjon, kalender, opptak, tilkoblede kontoer \
             og dine personlige agenter.",
        ),
        ("org_agents_reach_owner", false) => Said::new(
            "- Keep this organization's agents from reaching your location, calendar, recordings, \
             connected accounts and personal agents.",
            "- Hold denne organisasjonens agenter unna posisjon, kalender, opptak, tilkoblede \
             kontoer og dine personlige agenter.",
        ),
        (other, true) => Said::new(
            format!("- Turn on {other}."),
            format!("- Slå på {other}."),
        ),
        (other, false) => Said::new(
            format!("- Turn off {other}."),
            format!("- Slå av {other}."),
        ),
    }
}

//! Somebody comes into an organization by an invitation: where it leads, what
//! they read before they press, and who the organization hears it from.

use crate::control::bindings::*;
use clarp_core::org_client::{self, OrgAuthSession, OrgHealth, OrgJoinLink};
use clarp_core::people::CALL_TEXT;
use clarp_net::org::OrgHttpClient;
use slint::{ComponentHandle, SharedString};

use super::auth::{device_name, needs_encryption, save_auth_session};
use super::{console, set_busy, set_error};
use crate::{OrgBridge, call_view, control};

enum Joining {
    Done(OrgHealth, Box<OrgAuthSession>),
    /// Calls there become text. Whoever joins agrees to it, so they read
    /// first what that means. The code was not sent yet.
    Agree,
}

/// Redeems an invitation. It counts once, so the address first says which
/// organization it is: a link that names another one is not for it. `agreed`:
/// the number of the text about calls that stands above the button.
async fn join(client: &OrgHttpClient, invite: &OrgJoinLink, device: &str, agreed: Option<i64>) -> Result<Joining, String> {
    let mut found = client.healthz().await.unwrap_or_default();
    if let Some(named) = invite.org_id.as_deref().filter(|named| !named.is_empty()) {
        if found.org_id.is_empty() {
            found.org_id = named.to_owned();
        } else if found.org_id != named {
            // i18n: Organization, the invitation is for another organization than the one at its address; {} is the one that answered
            return Err(clarp_core::tr!("This invitation isn’t for {}. Ask your organization for a new link.", found.org_name));
        }
    }
    // A text that this app does not have is asked about by nobody.
    if agreed.is_none() && found.call_text == Some(CALL_TEXT) {
        return Ok(Joining::Agree);
    }
    hears_who(client).await?;
    match client.join_invite(&invite.code, device_name(device), None, agreed).await {
        Ok(session) if !session.access_token.is_empty() && !session.user.id.is_empty() => Ok(Joining::Done(found, Box::new(session))),
        // i18n: Invite redemption, no confirmed membership and no automatic repeat
        _ => Err(clarp_core::tr!("We couldn’t confirm your invitation. Check your connection or ask your organization for a new link.")),
    }
}

/// Before anything is sent to an organization that the person does not belong
/// to yet. Where it goes by no word about agents, what one of theirs does
/// would count as their own, so that one is told and nothing is sent.
pub(super) async fn hears_who(client: &OrgHttpClient) -> Result<(), String> {
    match client.can_be_told().await {
        Ok(true) => Ok(()),
        // i18n: Organization, an agent tried to join or to set up an organization that would take it for the person
        Ok(false) => Err(clarp_core::tr!("This organization can’t tell you and your agents apart yet. Do this yourself.")),
        Err(failure) => Err(failure.sentence()),
    }
}

pub(super) fn wire(bridge: &OrgBridge<'_>) {
    bridge.on_invite_preview(|input, address| {
        match invitation(&input, &address) {
            // i18n: Organization, destination preview before sharing a private invitation code
            Ok((_, target)) => clarp_core::tr!("Join at {}", target).into(),
            Err(message) => message.into(),
        }
    });
    bridge.on_invite_needs_address(|input| needs_address(&input));
    bridge.bind_submit_join(|| {
        let Some(window) = crate::window() else { return };
        let b = window.global::<OrgBridge>();
        if b.get_busy() {
            return;
        }
        let device = b.get_join_device().to_string();
        let (typed, address) = (b.get_join_input(), b.get_join_address());
        let (invite, target) = match invitation(&typed, &address) {
            Ok(invite) => invite,
            Err(message) => {
                set_error(&window, message);
                return;
            }
        };
        let Some(app) = crate::app() else { return };
        let runtime = app.engine.borrow().runtime();
        // It carries no access: what is held here is for other organizations.
        let Some(client) = control::introduced(OrgHttpClient::new(target.clone(), "")) else { return };
        let agreed = b.get_join_agreement().then_some(CALL_TEXT);
        // It is theirs to agree. An agent has shown them the words.
        if agreed.is_some() && !(control::at_their_word() && call_view::can_be_read(&app, &window)) {
            return;
        }
        b.set_error_message(SharedString::new());
        set_busy(&window, true);
        let generation = console::epoch();
        runtime.spawn(async move {
            let res = join(&client, &invite, &device, agreed).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                match res {
                    // The code is spent, so this is taken whatever is on
                    // screen by now.
                    Ok(Joining::Done(found, session)) => {
                        let b = window.global::<OrgBridge>();
                        b.set_join_input(SharedString::new());
                        b.set_join_read(SharedString::new());
                        // i18n: Organization, success after redeeming an invitation
                        save_auth_session(&window, &target, &found, &session, &clarp_core::tr!("You’ve joined the organization."));
                    }
                    _ if generation != console::epoch() => {}
                    Ok(Joining::Agree) => {
                        set_busy(&window, false);
                        window.global::<OrgBridge>().set_join_read(format!("{typed} {address}").into());
                    }
                    Err(message) => set_error(&window, message),
                }
            });
        });
    });
}

/// The invitation is a code, or a link that leaves its organization out.
fn needs_address(input: &str) -> bool {
    let raw = input.trim();
    let parsed = org_client::parse_org_join_link(raw);
    let named = url::Url::parse(raw).is_ok_and(|link| org_client::org_join_field_counts(&link).1 > 0);
    let unreadable = parsed.code.is_empty() || (raw.contains("://") && parsed.code == raw);
    !unreadable && !named && parsed.server_url.is_none()
}

// Preview and submit must agree. A pasted link with a broken destination
// must never silently send its code to the last organization instead.
pub(super) fn invitation(input: &str, address: &str) -> Result<(org_client::OrgJoinLink, String), String> {
    let raw = input.trim();
    let parsed = org_client::parse_org_join_link(raw);
    let (codes, destinations) = url::Url::parse(raw)
        .map(|link| org_client::org_join_field_counts(&link))
        .unwrap_or_default();
    if codes > 1 || parsed.code.is_empty() || (raw.contains("://") && parsed.code == raw) {
        // i18n: Organization, the pasted value is incomplete or for a different purpose
        return Err(clarp_core::tr!("Check the invite link or ask your organization for a new one."));
    }
    if destinations > 1 || (destinations == 1 && parsed.server_url.is_none()) {
        // i18n: Organization, invitation contains an unusable destination
        return Err(clarp_core::tr!("Ask your organization for a link with a valid address."));
    }
    let target = parsed.server_url.clone().unwrap_or_else(|| org_client::normalize_org_base_url(address));
    if !org_client::keeps_secrets(&target) || !url::Url::parse(&target).is_ok_and(|u| {
        u.username().is_empty() && u.password().is_none() && u.query().is_none() && u.fragment().is_none()
    }) {
        return Err(needs_encryption());
    }
    Ok((parsed, target))
}

#[cfg(test)]
mod invite_tests {
    use super::{invitation, needs_address};

    #[test]
    fn only_an_invitation_without_a_destination_asks_for_the_address() {
        for code in ["1234", " 1234 ", "pod://org-join?code=1234"] {
            assert!(needs_address(code), "{code}");
        }
        for other in ["", "  ", "pod://pair?code=1234", "pod://org-join?url=https://org.example",
                      "pod://org-join?code=1234&url=https://org.example", "pod://org-join?code=1234&url="] {
            assert!(!needs_address(other), "{other}");
        }
    }

    #[test]
    fn invite_preview_uses_the_same_destination_as_join() {
        let old = "https://old.example";
        for scheme in ["pod", "clarp"] {
            let link = format!("{scheme}://org-join?code=a%2Bb&url=https%3A%2F%2Fteam.example%2F");
            let (invite, target) = invitation(&link, old).unwrap();
            assert_eq!(invite.code, "a+b");
            assert_eq!(target, "https://team.example");
        }
        assert_eq!(invitation(" 1234 ", old).unwrap().1, old);
        let alternate = "pod://org-join?invite_code=a%3Fb&org_url=https%3A%2F%2Fteam.example";
        let (invite, target) = invitation(alternate, old).unwrap();
        assert_eq!(invite.code, "a?b");
        assert_eq!(target, "https://team.example");
        for bad in ["pod://org-join?code=1234&url=https://old.example&server=https://new.example",
                    "pod://org-join?code=1234&invite_code=other",
                    "pod://org-join?code=1234&org_url=https://team.example&url=",
                    "pod://pair?code=1234", "pod://org-join?code=1234&url=file:///secret",
                    "pod://org-join?url=https://team.example", "pod://org-join?code=1234&url="] {
            assert!(invitation(bad, old).is_err());
        }
        assert!(invitation("1234", "").is_err());
    }

    /// Neither the code nor the sign-in it is traded for crosses a network
    /// that others can listen to.
    #[test]
    fn an_invitation_is_sent_encrypted_or_stays_on_this_computer() {
        for open in ["http://team.example.test", "http://192.0.2.5:7690", "http://localhost.example.test", "team.example.test"] {
            let link = format!("pod://org-join?code=1234&url={open}");
            for refused in [invitation("1234", open), invitation(&link, "https://old.example")] {
                assert!(refused.is_err_and(|error| error.contains("https") || error.contains("valid address")), "{open}");
            }
        }
        for kept in ["http://127.0.0.1:7690", "http://localhost:7690", "http://[::1]:7690", "https://team.example.test"] {
            assert_eq!(invitation("1234", kept).unwrap().1, kept);
        }
        let page = "https://team.example.test/join#org_id=org_alpha&code=a%2Bb";
        assert!(!needs_address(page));
        let (invite, target) = invitation(page, "").unwrap();
        assert_eq!((invite.code.as_str(), target.as_str()), ("a+b", "https://team.example.test"));
        for bad in ["https://team.example.test/join?code=1234", "http://team.example.test/join#code=1234", "https://team.example.test/join#code=1&code=2",
                    "https://team.example.test/join#code=1234&url=https://other.example.test"] {
            assert!(invitation(bad, "https://old.example").is_err(), "{bad}");
        }
    }
}

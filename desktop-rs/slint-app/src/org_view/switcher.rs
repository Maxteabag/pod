//! The organizations in the header: the one on screen, and the way to the
//! others. Letters and a colour say on every page whose it is. They never
//! stand without the name: not everybody sees colours, and letters repeat.

use crate::control::bindings::*;
use clarp_core::org_client::{ORG_COLORS, OrgConnection, OrgKey};
use clarp_core::tr;
use slint::{Color, ComponentHandle};

use super::rooms::stop_room_stream;
use super::{OrgState, STATE, know_connections, live, load_page, show_connection};
use crate::artifact_panel::document_org;
use crate::{AppWindow, ArtifactPanelBridge, OrgBridge, OrgGovBridge, OrgListItem, model_sync};

/// Equally light and equally strong, so that none looks more important, and
/// the same in every theme: a member knows an organization by its colour.
const COLORS: [u32; ORG_COLORS] =
    [0x3a95cd, 0xc17938, 0x50a064, 0xb570af, 0x97902a, 0x8581d2, 0x2aa1a2, 0xca6b74];
/// An address nobody signed in at.
const NEUTRAL: u32 = 0x8e9196;
/// The letters on any of them.
const INK: u32 = 0x14161a;

fn rgb_of(color: Option<usize>) -> u32 {
    color.and_then(|color| COLORS.get(color)).copied().unwrap_or(NEUTRAL)
}

fn rgb(org: &OrgConnection) -> u32 {
    rgb_of(org.color)
}

/// The organization's colour, where only its number is known.
pub(crate) fn mark(color: Option<usize>) -> Color {
    opaque(rgb_of(color))
}

fn opaque(rgb: u32) -> Color {
    Color::from_argb_encoded(0xff00_0000 | rgb)
}

/// The organization's colour as "#3a95cd".
pub(super) fn hex(org: &OrgConnection) -> String {
    format!("#{:06x}", rgb(org))
}

/// What the organization is called. Not every server gives a name.
pub(super) fn name(org: &OrgConnection) -> String {
    let given = [org.org_name.trim(), org.org_id.trim()].into_iter().find(|name| !name.is_empty());
    given.map_or_else(|| address(org), str::to_owned)
}

/// Where it is, without the scheme.
pub(super) fn address(org: &OrgConnection) -> String {
    let origin = org.key().origin;
    origin.split_once("://").map(|(_, rest)| rest.to_owned()).unwrap_or(origin)
}

/// The first letters of the first and the last word.
pub(super) fn letters(name: &str) -> String {
    let mut initials = name.split_whitespace().filter_map(|word| word.chars().find(|c| c.is_alphanumeric()));
    let first = initials.next();
    first.into_iter().chain(initials.next_back()).flat_map(char::to_uppercase).collect()
}

impl OrgState {
    /// Whether the member has to sign in there again. Nobody knows before the
    /// credential store was asked.
    pub(super) fn signed_out(&self, org: &OrgConnection) -> bool {
        !org.has_session() && self.looked_up.contains(&org.key())
    }

    fn list(&self, unseen: impl Fn(&OrgKey) -> usize) -> Vec<OrgListItem> {
        let members: Vec<_> = self.orgs.all().filter(|org| org.is_member()).map(|org| (org, name(org))).collect();
        let shown = self.orgs.active.key();
        let row = |(org, name): &(&OrgConnection, String)| {
            let key = org.key();
            let alike = members.iter().filter(|(_, other)| other.to_lowercase() == name.to_lowercase()).count() > 1;
            let needs_sign_in = self.signed_out(org);
            let unseen = if key == shown { 0 } else { unseen(&key) };
            let note = if needs_sign_in {
                // i18n: list of the member's organizations, note beside one: the session there ended (adjective)
                tr!("organization" => "Signed out")
            } else if unseen > 0 {
                // i18n: list of the member's organizations, note beside one; {n} is how many rooms and artifacts there have something new
                tr!("{n} new" | "{n} new" % unseen)
            } else {
                String::new()
            };
            OrgListItem {
                id: key.to_string().into(),
                name: name.into(),
                address: if alike { address(org) } else { String::new() }.into(),
                letter: letters(name).into(),
                color: opaque(rgb(org)),
                active: key == shown,
                unseen: unseen as i32,
                note: note.into(),
                needs_sign_in,
            }
        };
        members.iter().map(row).collect()
    }
}

/// Draws the header and the marks on the pages again.
pub(super) fn sync(window: &AppWindow) {
    let (rows, shown) = STATE.with_borrow(|st| (st.list(live::unseen), st.orgs.active.clone()));
    let bridge = window.global::<OrgBridge>();
    let name = name(&shown);
    bridge.set_org_letter(letters(&name).into());
    bridge.set_org_label(name.into());
    bridge.set_org_color(opaque(rgb(&shown)));
    bridge.set_org_news(rows.iter().any(|row| row.unseen > 0));
    model_sync::sync_model_rc(&bridge.get_organizations(), rows, |m| bridge.set_organizations(m));
    if let Some(org) = document_org(window) {
        tag_document(window, &org);
    }
}

/// Says on the side panel which organization keeps the document there.
pub(crate) fn tag_document(window: &AppWindow, key: &OrgKey) {
    let tag = STATE.with_borrow(|st| st.orgs.get(key).map(|org| (name(org), opaque(rgb(org)))));
    let Some((name, color)) = tag else { return };
    let panel = window.global::<ArtifactPanelBridge>();
    panel.set_organization_letters(letters(&name).into());
    panel.set_organization_label(name.into());
    panel.set_organization_color(color);
}

/// Brings another of the member's organizations on screen, as it was left.
pub(super) fn switch(window: &AppWindow, key: &OrgKey) -> bool {
    let Some(app) = crate::app() else { return false };
    know_connections(&app);
    let switched = STATE.with_borrow_mut(|st| st.orgs.switch_to(key, app.engine.borrow_mut().settings_mut()));
    if !switched {
        return false;
    }
    stop_room_stream();
    live::seen(key);
    forget_typed(window);
    show_connection(window);
    live::sync(window);
    // Its session may still be on its way from the credential store. The page
    // is read when it is there.
    if !STATE.with_borrow(|st| st.reading.contains(key)) {
        load_page(window, false);
    }
    true
}

/// What was typed and said about the last organization, and does not belong to
/// its account.
fn forget_typed(window: &AppWindow) {
    let b = window.global::<OrgBridge>();
    b.set_status_message("".into());
    b.set_error_message("".into());
    b.set_error_sign_in(false);
    b.set_join_form(false);
    b.set_join_input("".into());
    b.set_join_read("".into());
    b.set_bootstrap_token("".into());
    b.set_bootstrap_name("".into());
    b.set_bootstrap_email("".into());
    b.set_device_user_code("".into());
    let gov = window.global::<OrgGovBridge>();
    gov.set_managed_domain("".into());
    super::managed_host::note(window, "");
    gov.set_discovered_org_name("".into());
    gov.set_discovered_profiles_summary("".into());
    gov.set_discovered_managed_mode(false);
    gov.set_discovered_oidc_enabled(false);
}

pub(super) fn wire(bridge: &OrgBridge<'_>) {
    bridge.set_org_ink(opaque(INK));
    bridge.bind_switch_org(|id| {
        let Some(window) = crate::window() else { return };
        let named = STATE.with_borrow(|st| st.orgs.all().map(OrgConnection::key).find(|key| key.to_string() == id.as_str()));
        if let Some(key) = named {
            switch(&window, &key);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use beauty_compiler::color::{Rgb, contrast, oklch};

    fn org(id: &str, name: &str, base_url: &str) -> OrgConnection {
        OrgConnection {
            org_id: id.into(),
            org_name: name.into(),
            base_url: base_url.into(),
            user_id: "alice".into(),
            access_token: "access".into(),
            ..Default::default()
        }
    }

    fn state(orgs: impl IntoIterator<Item = OrgConnection>) -> OrgState {
        let mut settings = clarp_core::settings::Settings::in_memory();
        let mut state = OrgState::default();
        for org in orgs {
            let session = clarp_core::org_client::OrgAuthSession {
                user: clarp_core::org_client::OrgUserProfile { id: org.user_id.clone(), ..Default::default() },
                access_token: org.access_token.clone(),
                refresh_token: "refresh".into(),
                ..Default::default()
            };
            state.orgs.sign_in(&org.base_url, &org.org_id, &org.org_name, &session, &mut settings);
        }
        state
    }

    fn bytes(rgb: u32) -> Rgb {
        let [_, r, g, b] = rgb.to_be_bytes();
        [r, g, b]
    }

    #[test]
    fn the_colours_carry_the_letters_and_are_far_apart() {
        for color in COLORS.into_iter().chain([NEUTRAL]) {
            assert!(contrast(bytes(INK), bytes(color)) >= 5., "{color:06x}");
        }
        for (at, one) in COLORS.into_iter().enumerate() {
            let (light, strong, hue) = oklch(bytes(one));
            assert!((0.63..=0.65).contains(&light) && strong >= 0.1, "{one:06x} stands out or fades");
            for other in COLORS.into_iter().skip(at + 1) {
                let apart = (hue - oklch(bytes(other)).2).abs();
                assert!(apart.min(360. - apart) >= 40., "{one:06x} and {other:06x} look alike");
            }
        }
    }

    #[test]
    fn letters_come_from_the_ends_of_the_name() {
        for (name, wanted) in [
            ("Org Alpha", "OA"),
            ("Org Beta", "OB"),
            ("north harbour trading co", "NC"),
            ("Studio", "S"),
            ("(the) Studio", "TS"),
            ("  ", ""),
        ] {
            assert_eq!(letters(name), wanted, "{name}");
        }
    }

    #[test]
    fn an_organization_without_a_name_goes_by_its_id_or_its_address() {
        assert_eq!(name(&org("org-alpha", " Org Alpha ", "https://alpha.example.test")), "Org Alpha");
        assert_eq!(name(&org("org-alpha", "", "https://alpha.example.test")), "org-alpha");
        assert_eq!(name(&org("", "", "https://alpha.example.test/team")), "alpha.example.test/team");
    }

    #[test]
    fn the_list_tells_the_organizations_apart() {
        clarp_core::i18n::set_current("en");
        let mut state = state([
            org("org-alpha", "Org Alpha", "https://alpha.example.test"),
            org("org-beta", "Org Beta", "https://beta.example.test"),
        ]);
        let beta = OrgKey::new("org-beta", "https://beta.example.test");
        let rows = state.list(|_| 2);
        assert_eq!(rows.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(), ["Org Alpha", "Org Beta"]);
        assert_ne!(rows[0].color, rows[1].color);
        assert!(rows.iter().all(|row| row.address.is_empty()), "the names are enough");
        assert_eq!((rows[0].unseen, rows[0].note.as_str(), rows[0].active), (2, "2 new", false));
        assert_eq!((rows[1].unseen, rows[1].note.as_str(), rows[1].active), (0, "", true), "that one is on screen");
        assert_eq!(rows[1].id, beta.to_string().as_str());

        // Another server may take the same name. Then the address decides.
        state.orgs.active.org_name = "org alpha".into();
        let rows = state.list(|_| 0);
        assert_eq!([rows[0].address.as_str(), rows[1].address.as_str()], ["alpha.example.test", "beta.example.test"]);

        state.orgs.expire(&beta, "refresh");
        assert!(!state.list(|_| 0)[1].needs_sign_in, "the credential store was not asked yet");
        state.looked_up.insert(beta);
        let row = &state.list(|_| 0)[1];
        assert!(row.needs_sign_in && row.note == "Signed out");
    }

    #[test]
    fn an_address_without_an_account_is_no_organization_of_the_member() {
        let mut state = state([org("org-alpha", "Org Alpha", "https://alpha.example.test")]);
        let mut settings = clarp_core::settings::Settings::in_memory();
        state.orgs.go_to("https://new.example.test", &mut settings);
        let rows = state.list(|_| 0);
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].active);
        assert_eq!(rgb(&state.orgs.active), NEUTRAL);
    }
}

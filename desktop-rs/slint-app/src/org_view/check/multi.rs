//! A member of two organizations at once, driven by slint-app/tests/org_multi.py.
//! Both servers are loopback fixtures and use the same IDs on purpose, so
//! whatever lands in the wrong place shows the other one's name.
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use i_slint_core::accessibility::AccessibleStringProperty as Property;
use i_slint_core::item_tree::ItemRc;
use i_slint_core::window::{PopupWindowLocation, WindowInner};
use serde_json::{Value, json};
use slint::platform::Key;
use slint::{ComponentHandle, Model, ModelRc};

use super::{center, click, find, item, open_page};
use crate::control::registry::DesktopCommandRegistry;
use crate::{AppWindow, ArtifactPanelBridge, MessageBlock, OrgBridge, OrgListItem, headless};

const STAGES: [&str; 26] = [
    "the organization of an older version opens signed in, and only it is known",
    "its room opens, without a mark while there is nothing to tell apart, and is stopped and goes on",
    "its artifact opens",
    "an invitation of another organization than its address is refused before it is used",
    "a command fills in an invitation and leaves the joining to the member",
    "org-beta is joined beside org-alpha, with nothing of it on the page",
    "the artifact with the same ID is org-beta's own",
    "what somebody reads stays until they ask for the new version, and the other organization is marked",
    "so it does in the side panel",
    "a file is shown and saved",
    "a picture in a text is drawn there, and stays while the text changes",
    "so it is in the side panel",
    "both sessions run out at once and go on, each with one renewal",
    "the list of organizations names both and what is new",
    "a click opens org-alpha as it was left, with its own artifacts",
    "the picture with the same ID is org-alpha's own",
    "its room says whose it is",
    "an approval says whose it is, and is answered while the page moves on",
    "that answer changes nothing in org-beta",
    "sharing names the organization, and never the wrong one",
    "an agent sees both organizations and no secret",
    "a question about signing out is about the organization it was asked for",
    "signing out ends one session",
    "org-beta leaves the list",
    "the keyboard opens the other one",
    "org-alpha is still signed in",
];

struct Walk {
    out: String,
    control: PathBuf,
    stage: usize,
    entered: bool,
    since: Instant,
    color: slint::Color,
    /// The button for a newer version was there, and was pressed.
    renewed: bool,
}

fn command(id: &str, params: Value) -> Result<(), String> {
    DesktopCommandRegistry::named(id, params)
}

/// The middle of a control in the open menu, which is a tree of its own.
fn in_menu(w: &AppWindow, id: &str) -> Option<(f32, f32)> {
    let inner = WindowInner::from_pub(w.window());
    inner.active_popups().iter().find_map(|popup| {
        let PopupWindowLocation::ChildWindow(origin) = &popup.location else { return None };
        let control = find(ItemRc::new_root(popup.component.clone()), id)?;
        let area = control.geometry();
        let at = control.map_to_item_tree(area.origin, &popup.component);
        Some((origin.x + at.x + area.size.width / 2., origin.y + at.y + area.size.height / 2.))
    })
}

/// The buttons of the artifact on the page lie whole in its frame, however
/// narrow the page is.
fn buttons_fit(w: &AppWindow, ids: &[&str]) {
    let area = |id: &str| {
        let item = item(w, id).unwrap_or_else(|| panic!("missing {id}"));
        let (area, at) = (item.geometry(), item.map_to_window(item.geometry().origin));
        (at.x, at.y, at.x + area.size.width, at.y + area.size.height)
    };
    let frame = area("pub-detail");
    for id in ids {
        let button = area(id);
        let fits = button.0 >= frame.0 && button.1 >= frame.1 && button.2 <= frame.2 && button.3 <= frame.3;
        assert!(fits, "{id} at {button:?} sticks out of {frame:?}");
    }
}

fn label(w: &AppWindow, id: &str) -> String {
    item(w, id)
        .and_then(|item| item.accessible_string_property(Property::Label))
        .unwrap_or_default()
        .to_string()
}

/// The size of the one picture among a text's blocks, once it was read.
fn picture(blocks: &ModelRc<MessageBlock>) -> Option<(u32, u32)> {
    let mut pictures = blocks.iter().filter(|block| block.kind == "images").map(|block| block.images);
    let picture = pictures.next()?.row_data(0)?;
    assert!(pictures.next().is_none() && !picture.failed && picture.alt == "Floor plan");
    let size = picture.image.size();
    picture.loaded.then_some((size.width, size.height))
}

/// Everything in the window that says `word`, a word of one organization.
fn saying(w: &AppWindow, word: &str) -> Vec<String> {
    let mut said = Vec::new();
    let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let _ = root.visit_descendants(|item| {
        for property in [Property::Label, Property::Value, Property::Description] {
            if let Some(text) = item.accessible_string_property(property)
                && text.to_lowercase().contains(word)
            {
                said.push(text.to_string());
            }
        }
        ControlFlow::<()>::Continue(())
    });
    said
}

/// Neither what is drawn nor what waits on another page is of `word`.
fn nothing_of(w: &AppWindow, word: &str) {
    let b = w.global::<OrgBridge>();
    assert_eq!(saying(w, word), Vec::<String>::new());
    let mut kept = vec![
        b.get_org_id(), b.get_org_name(), b.get_selected_room_name(), b.get_selected_artifact_title(),
        b.get_selected_artifact_content(), b.get_status_message(), b.get_error_message(), b.get_join_input(), b.get_join_read(),
        b.get_pub_art_title(), b.get_room_composer_text(),
    ];
    kept.extend(b.get_rooms().iter().map(|room| room.name));
    kept.extend(b.get_room_messages().iter().map(|message| message.body));
    kept.extend(b.get_artifacts().iter().map(|artifact| artifact.title));
    kept.extend(b.get_approvals().iter().map(|approval| approval.tool_name));
    for text in kept {
        assert!(!text.to_lowercase().contains(word), "{text}");
    }
}

fn organization(b: &OrgBridge<'_>, name: &str) -> OrgListItem {
    b.get_organizations().iter().find(|row| row.name == name).unwrap_or_else(|| panic!("{name} is not listed"))
}

/// Where a control is in the window: x, y, width and height.
fn area(w: &AppWindow, id: &str) -> Option<(f32, f32, f32, f32)> {
    let item = item(w, id)?;
    let area = item.geometry();
    let at = item.map_to_window(area.origin);
    Some((at.x, at.y, area.size.width, area.size.height))
}

/// Whether the organization's colour is painted inside a control.
fn painted(w: &AppWindow, id: &str, color: slint::Color) -> bool {
    let scale = headless::size_from_env().2;
    area(w, id).is_some_and(|area| headless::frame_color(area, scale, color) > 40)
}

impl Walk {
    fn ask(&self, name: &str) {
        std::fs::write(self.control.join(name), []).unwrap();
    }

    fn asked(&self, name: &str) -> bool {
        self.control.join(name).exists()
    }

    fn shot(&self, name: &str) {
        headless::save_frame(&format!("{}/{name}.png", self.out)).unwrap();
    }

    /// One look at the window. True when the stage is over.
    fn step(&mut self, w: &AppWindow) -> bool {
        let b = w.global::<OrgBridge>();
        let first = !std::mem::replace(&mut self.entered, true);
        if first && self.stage == 0 {
            assert!(crate::commands::run(&crate::app().unwrap(), w, "organization"));
            return false;
        }
        if b.get_busy() {
            return false;
        }
        match self.stage {
            0 => {
                if b.get_user_display_name().is_empty() {
                    return false;
                }
                assert!(b.get_signed_in() && b.get_error_message().is_empty());
                assert_eq!((b.get_org_id().as_str(), b.get_user_id().as_str()), ("org-alpha", "alice"));
                assert_eq!(b.get_organizations().row_count(), 1);
                center(w, "org-switcher");
                open_page(w, "rooms");
            }
            1 => {
                if b.get_room_messages().row_count() == 0 {
                    return false;
                }
                assert_eq!(b.get_room_messages().row_data(0).unwrap().body, "Only for alpha");
                assert!(item(w, "room-organization").is_none(), "one organization needs no mark");
                // Somebody else stops the agents in it and lets them go on. The room's own stream says both.
                let stopped = b.get_selected_room_stopped();
                if !self.asked("room-stopped") {
                    assert!(!stopped);
                    b.set_status_message("".into());
                    self.ask("room-stopped");
                    return false;
                }
                if !self.asked("room-resumed") {
                    if stopped {
                        assert!(!b.get_status_message().is_empty(), "the page says so");
                        b.set_status_message("".into());
                        self.ask("room-resumed");
                    }
                    return false;
                }
                if stopped {
                    return false;
                }
                assert!(!b.get_status_message().is_empty(), "and that they go on");
                b.set_status_message("".into());
                open_page(w, "artifacts");
            }
            2 => {
                if first || b.get_artifacts().row_count() == 0 {
                    return false;
                }
                if b.get_selected_artifact_id().is_empty() {
                    click(w, "pub-row:plan");
                    return false;
                }
                assert_eq!(b.get_selected_artifact_content(), "The alpha plan, first draft");
                self.shot("one-organization");
            }
            3 => {
                let address = std::env::var("CLARP_TEST_ORG").unwrap();
                assert!(address.starts_with("http://127.0.0.1:"));
                if first {
                    command("org.join", json!({"link": invitation(&address, "org-gamma")})).unwrap();
                    assert_eq!(b.get_active_tab(), "connect");
                    b.invoke_submit_join();
                    return false;
                }
                if b.get_error_message().is_empty() {
                    return false;
                }
                assert_eq!(b.get_org_id(), "org-alpha");
                assert!(b.get_signed_in(), "a refused invitation ends no session");
                assert_eq!(b.get_organizations().row_count(), 1);
            }
            4 => {
                let address = std::env::var("CLARP_TEST_ORG").unwrap();
                if first {
                    assert!(command("org.join", json!({"link": "https://example.test"})).is_err());
                    command("org.join", json!({"link": invitation(&address, "org-beta")})).unwrap();
                    assert!(b.get_error_message().is_empty(), "that was about the last invitation");
                    return false;
                }
                if item(w, "org-invite-join").is_none() {
                    return false;
                }
                assert_eq!(b.get_organizations().row_count(), 1, "nothing is joined before the member says so");
                assert!(saying(w, &address).len() == 1, "the form says where the invitation leads");
                self.shot("join");
                click(w, "org-invite-join");
            }
            5 => {
                if b.get_org_id() != "org-beta" || b.get_user_display_name().is_empty() {
                    assert!(b.get_error_message().is_empty(), "{}", b.get_error_message());
                    return false;
                }
                assert!(b.get_signed_in() && b.get_user_id() == "bob");
                let (alpha, beta) = (organization(&b, "Org Alpha"), organization(&b, "Org Beta"));
                assert!(beta.active && !alpha.active && b.get_organizations().row_count() == 2);
                assert_ne!(alpha.color, beta.color);
                assert_eq!(b.get_org_color(), beta.color);
                if !painted(w, "org-switcher", beta.color) {
                    return false;
                }
                self.color = beta.color;
                assert!(b.get_artifacts().row_count() == 0 && b.get_selected_artifact_id().is_empty());
                nothing_of(w, "alpha");
                self.shot("joined");
                open_page(w, "artifacts");
            }
            6 => {
                if first || b.get_artifacts().row_count() == 0 {
                    return false;
                }
                if b.get_selected_artifact_id().is_empty() {
                    click(w, "pub-row:plan");
                    return false;
                }
                assert_eq!(b.get_selected_artifact_content(), "The beta plan, first draft");
                if !painted(w, "artifact-organization", self.color) {
                    return false;
                }
                assert!(label(w, "artifact-organization").contains("Org Beta"));
                nothing_of(w, "alpha");
                self.ask("update");
            }
            7 => {
                let alpha = organization(&b, "Org Alpha");
                if alpha.unseen == 0 {
                    return false;
                }
                assert_eq!(b.get_selected_artifact_id(), "plan", "it stays open");
                let listed = b.get_artifacts().iter().find(|row| row.artifact_id == "plan").unwrap();
                assert!(listed.selected);
                if b.get_selected_artifact_content() == "The beta plan, first draft" {
                    let there = b.get_selected_artifact_newer() && item(w, "pub-newer").is_some();
                    if there && listed.title == "Org Beta plan, revised" {
                        assert_eq!(b.get_selected_artifact_title(), "Org Beta plan", "nothing jumps under who reads it");
                        assert_eq!((alpha.unseen, organization(&b, "Org Beta").unseen), (1, 0));
                        nothing_of(w, "alpha");
                        self.shot("newer");
                        buttons_fit(w, &["pub-newer", "pub-inspect"]);
                        click(w, "pub-newer");
                        self.renewed = true;
                    }
                    return false;
                }
                assert!(self.renewed, "it changes only when the person says so");
                assert_eq!(b.get_selected_artifact_content(), "The beta plan, second draft");
                assert_eq!(b.get_selected_artifact_title(), "Org Beta plan, revised");
                if item(w, "pub-newer").is_some() {
                    return false;
                }
                assert!(!b.get_selected_artifact_newer());
                self.shot("updated");
                click(w, "pub-inspect");
            }
            8 => {
                let panel = w.global::<ArtifactPanelBridge>();
                if w.get_overlay() != "report" {
                    return false;
                }
                if panel.get_source_text() == "The beta plan, second draft" {
                    if !self.asked("panel") {
                        self.ask("panel");
                    } else if panel.get_newer() && item(w, "artifact-panel-newer").is_some() {
                        self.shot("side-panel-newer");
                        click(w, "artifact-panel-newer");
                    }
                    return false;
                }
                assert_eq!(panel.get_source_text(), "The beta plan, third draft");
                if panel.get_newer() || !painted(w, "artifact-panel-organization", self.color) {
                    return false;
                }
                assert!(label(w, "artifact-panel-organization").contains("Org Beta"));
                assert!(panel.get_open() && panel.get_title() == "Org Beta plan, revised");
                assert_eq!(b.get_selected_artifact_content(), "The beta plan, second draft", "the page beside it is read, too");
                self.shot("side-panel");
                // Choosing the open one again is as good as the button.
                click(w, "pub-row:plan");
                assert_eq!(b.get_selected_artifact_content(), "The beta plan, third draft");
                panel.invoke_close();
                assert!(w.get_overlay().is_empty() && panel.get_title().is_empty() && !panel.get_from_organization());
                b.invoke_dismiss_banner();
            }
            9 => {
                // The page is as wide as before once it was drawn again.
                if first {
                    return false;
                }
                if b.get_selected_artifact_id() == "plan" {
                    click(w, "pub-row:photo");
                    return false;
                }
                if b.get_selected_artifact_image().size().width == 0 {
                    return false;
                }
                let size = b.get_selected_artifact_image().size();
                assert_eq!((size.width, size.height), (6, 4));
                // It has the card that it has in a chat, and that says how saving it goes.
                let Some(card) = b.get_selected_artifact_card().row_data(0) else { return false };
                assert_eq!((card.title.as_str(), card.kind.as_str()), ("Org Beta photo", "file"));
                assert!(b.get_selected_artifact_file().is_empty());
                let folder = self.control.join("Downloads");
                let saved: Vec<_> = std::fs::read_dir(&folder).unwrap().map(|file| file.unwrap().file_name()).collect();
                if saved.is_empty() {
                    if item(w, "pub-download").is_some() && item(w, "pub-share").is_some() && !self.asked("download") {
                        self.shot("file");
                        buttons_fit(w, &["pub-share", "pub-download", "pub-inspect"]);
                        click(w, "pub-download");
                        self.ask("download");
                    }
                    return false;
                }
                if !card.status_text.contains("Org Beta photo.png") {
                    return false;
                }
                assert_eq!(saved, ["Org Beta photo.png"]);
                self.shot("saved");
            }
            10 => {
                // The list moves up where the banner was once it is drawn again.
                if first {
                    return false;
                }
                if b.get_selected_artifact_id() == "photo" {
                    click(w, "pub-row:guide");
                    return false;
                }
                let revised = b.get_selected_artifact_content().starts_with("How to get here");
                let Some(size) = picture(&b.get_selected_artifact_blocks()) else {
                    assert!(!revised, "it is not read again for other words around it");
                    return false;
                };
                assert_eq!(size, (10, 5));
                assert_eq!(saying(w, "/v1/media/"), Vec::<String>::new());
                let color = slint::Color::from_rgb_u8(170, 40, 140);
                if !revised && !self.asked("picture") && painted(w, "photo:::0", color) {
                    self.shot("picture");
                    self.ask("picture");
                }
                if b.get_selected_artifact_newer() && item(w, "pub-newer").is_some() {
                    click(w, "pub-newer");
                    return false;
                }
                if !revised {
                    return false;
                }
                click(w, "pub-inspect");
            }
            11 => {
                let panel = w.global::<ArtifactPanelBridge>();
                if first || w.get_overlay() != "report" {
                    return false;
                }
                assert_eq!((panel.get_title().as_str(), picture(&panel.get_blocks())), ("Org Beta guide, revised", Some((10, 5))));
                self.shot("side-panel-picture");
                panel.invoke_close();
            }
            12 => {
                // The page is as wide as before once it was drawn again.
                if first {
                    return false;
                }
                if b.get_selected_artifact_id() == "guide" {
                    click(w, "pub-row:plan");
                    self.ask("expire");
                    return false;
                }
                if b.get_selected_artifact_newer() && item(w, "pub-newer").is_some() {
                    click(w, "pub-newer");
                    return false;
                }
                if b.get_selected_artifact_content() != "The beta plan, fourth draft"
                    || organization(&b, "Org Alpha").unseen != 2
                {
                    return false;
                }
                assert!(b.get_signed_in() && b.get_connected() && b.get_error_message().is_empty());
                assert!(b.get_organizations().iter().all(|row| !row.needs_sign_in));
                nothing_of(w, "alpha");
                click(w, "org-switcher");
            }
            13 => {
                let alpha = organization(&b, "Org Alpha");
                let Some((x, y)) = in_menu(w, &format!("org-choice:{}", alpha.id)) else { return false };
                if !first && headless::frames_drawn() > 0 {
                    self.shot("organizations");
                    self.color = alpha.color;
                    headless::click(x, y);
                    return true;
                }
                return false;
            }
            14 => {
                if b.get_org_id() != "org-alpha" || b.get_artifacts().row_count() == 0 || b.get_user_display_name().is_empty() {
                    return false;
                }
                assert_eq!(b.get_active_tab(), "artifacts", "the page stays the one it was");
                let titles: Vec<_> = b.get_artifacts().iter().map(|row| row.title.to_string()).collect();
                assert_eq!(titles, ["Org Alpha plan, revised", "Org Alpha photo, renamed", "Org Alpha guide"]);
                assert!(b.get_selected_artifact_id().is_empty());
                assert_eq!(organization(&b, "Org Alpha").unseen, 0, "what was new is on the page");
                if !painted(w, "org-switcher", self.color) {
                    return false;
                }
                nothing_of(w, "beta");
                self.shot("switched");
                click(w, "pub-row:guide");
            }
            15 => {
                let Some(size) = picture(&b.get_selected_artifact_blocks()) else { return false };
                assert_eq!(size, (9, 4));
                nothing_of(w, "beta");
                open_page(w, "rooms");
            }
            16 => {
                if b.get_room_messages().row_count() == 0 || !painted(w, "room-organization", self.color) {
                    return false;
                }
                assert!(label(w, "room-organization").contains("Org Alpha"));
                nothing_of(w, "beta");
                self.shot("room");
                open_page(w, "mcp");
            }
            17 => {
                if b.get_approvals().row_count() == 0 || !painted(w, "approvals-organization", self.color) {
                    return false;
                }
                assert!(label(w, "approvals-organization").contains("Org Alpha"));
                assert_eq!(b.get_approvals().row_data(0).unwrap().tool_name, "write_alpha");
                self.shot("approval");
                click(w, "mcp-approve:approval-1");
                assert!(command("org.switch", json!({"org_id": "org-gamma"})).is_err());
                command("org.switch", json!({"org_id": "org-beta"})).unwrap();
                assert_eq!(b.get_org_id(), "org-beta");
            }
            18 => {
                if !self.control.join("resolved").exists() || self.since.elapsed() < Duration::from_secs(2) {
                    return false;
                }
                assert_eq!(b.get_approvals().row_count(), 0);
                assert!(b.get_error_message().is_empty(), "{}", b.get_error_message());
                nothing_of(w, "alpha");
            }
            19 => {
                let note = |org: &str, title: &str| {
                    command("org.share_artifact", json!({"org_id": org, "title": title, "content": "A note"}))
                };
                if first {
                    let refused = note("org-alpha", "Org Alpha note").unwrap_err();
                    assert!(refused.contains("org-alpha"), "{refused}");
                    note("org-beta", "Org Beta note").unwrap();
                    return false;
                }
                if !b.get_artifacts().iter().any(|row| row.title == "Org Beta note") {
                    assert!(b.get_error_message().is_empty(), "{}", b.get_error_message());
                    return false;
                }
            }
            20 => {
                let state = crate::control::state(&crate::app().unwrap(), w);
                let listed = state["organizations"].as_array().unwrap();
                let told: Vec<_> = listed
                    .iter()
                    .map(|row| (row["org_id"].as_str().unwrap(), row["user_id"].as_str().unwrap(), row["active"] == true))
                    .collect();
                assert_eq!(told, [("org-alpha", "alice", false), ("org-beta", "bob", true)]);
                assert!(listed.iter().all(|row| row["signed_in"] == true && row["color"].is_string()));
                let text = state.to_string();
                for secret in ["access-", "refresh-", "scim-", "invite-beta"] {
                    assert!(!text.contains(secret), "{secret} is in the state");
                }
                click(w, "org-sign-out");
            }
            21 => {
                if first {
                    return false;
                }
                assert!(item(w, "org-sign-out-confirm").is_some());
                command("org.switch", json!({"org_id": "org-alpha"})).unwrap();
                command("org.switch", json!({"org_id": "org-beta"})).unwrap();
            }
            22 => {
                if first {
                    return false;
                }
                assert!(item(w, "org-sign-out-confirm").is_none(), "the question does not wait for a return");
                assert!(b.get_signed_in());
                click(w, "org-sign-out");
            }
            23 => {
                if item(w, "org-sign-out-confirm").is_some() {
                    click(w, "org-sign-out-confirm");
                    return false;
                }
                if b.get_signed_in() {
                    return false;
                }
                assert_eq!(b.get_organizations().row_count(), 1, "only org-alpha is left");
                assert!(!organization(&b, "Org Alpha").active);
                self.shot("signed-out");
                click(w, "org-switcher");
            }
            24 => {
                let alpha = organization(&b, "Org Alpha");
                if in_menu(w, &format!("org-choice:{}", alpha.id)).is_none() {
                    return false;
                }
                headless::press(Key::DownArrow);
                headless::press(Key::Return);
            }
            _ => {
                if b.get_org_id() != "org-alpha" || b.get_user_display_name().is_empty() {
                    return false;
                }
                // The store forgets org-beta a moment after the page does.
                let saved = std::env::var("CLARP_CREDENTIALS_FILE").unwrap();
                if std::fs::read_to_string(saved).unwrap().contains("org-beta") {
                    return false;
                }
                assert!(b.get_signed_in() && b.get_user_id() == "alice");
                nothing_of(w, "beta");
                self.shot("back");
            }
        }
        true
    }
}

fn invitation(address: &str, org: &str) -> String {
    let mut link = url::Url::parse("pod://org-join").unwrap();
    link.query_pairs_mut()
        .append_pair("code", &std::env::var("CLARP_TEST_INVITE").unwrap())
        .append_pair("url", address)
        .append_pair("org_id", org);
    link.to_string()
}

pub(crate) fn start(out: String) {
    let mut walk = Walk {
        out,
        control: PathBuf::from(std::env::var("CLARP_ORG_CONTROL").unwrap()),
        stage: 0,
        entered: false,
        since: Instant::now(),
        color: Default::default(),
        renewed: false,
    };
    let timer = std::rc::Rc::new(slint::Timer::default());
    let running = timer.clone();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(120), move || {
        let w = crate::window().unwrap();
        let b = w.global::<OrgBridge>();
        assert!(!walk.control.join("failed").exists(), "the servers gave up at {}", STAGES[walk.stage]);
        if walk.since.elapsed() > Duration::from_secs(25) {
            walk.shot("stuck");
            panic!("stuck at {}: {} {}", STAGES[walk.stage], b.get_error_message(), b.get_status_message());
        }
        if !walk.step(&w) {
            return;
        }
        println!("ok  {}", STAGES[walk.stage]);
        walk.stage += 1;
        walk.entered = false;
        walk.since = Instant::now();
        if walk.stage == STAGES.len() {
            println!("E2E_PASS");
            running.stop();
            slint::quit_event_loop().unwrap();
        }
    });
    std::mem::forget(timer);
}

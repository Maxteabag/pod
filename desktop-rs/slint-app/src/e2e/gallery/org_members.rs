//! Display-only directory examples. Do not issue invitations or change membership.
use super::*;
use crate::{AppWindow, OrgBridge, OrgConsole};
use crate::org_view::check::{gallery_members, item};
use clarp_core::tr;
use clarp_core::org_client::console::{Invitation, Member, Person};
use i_slint_core::items::{Clip, Flickable};

const NAME: &str = "Alexandra Nystad Fernández — Regional Passenger Information and Accessibility";
const EMAIL: &str = "alexandra.nystad.fernandez@example.org";
const GROUPS: &str = "station-accessibility, passenger-information, regional-operations";
const ROOMS: &str = "winter-timetable, lift-maintenance, regional-dispatch";

fn ready(w: &AppWindow) -> bool {
    w.get_surface() == "organization"
        && w.global::<OrgBridge>().get_active_tab() == "members"
        && w.global::<OrgConsole>().get_allowed()
}

fn example(w: &AppWindow, state: &str) {
    let mut members = Vec::new();
    let mut invites = Vec::new();
    let person = Person {
        id: "sample".into(),
        name: NAME.into(),
        email: EMAIL.into(),
        role: match state {
            "owner" => "org_owner",
            "active" | "disabled" => "org_admin",
            "unknown" => "other",
            _ => "external_guest",
        }.into(),
        groups: GROUPS.split(", ").map(str::to_owned).collect(),
    };
    match state {
        "active" | "disabled" | "owner" | "unknown" => members.push(Member {
            person,
            active: state != "disabled",
            created_at: 1_797_800_000_000,
            host_id: None,
            host_name: Some("Central station information desk".into()),
        }),
        "pending" | "accepted" | "expired" | "revoked" => invites.push(Invitation {
            person,
            status: state.into(),
            expires_at: 1_800_000_000_000,
        }),
        "empty" => {}
        _ => unreachable!(),
    }
    gallery_members(w, members, invites);
}

// A soft break can include the advance of an unpainted space. For the
// left-to-right gallery inputs, locate actual line starts using the cursor,
// then shape the visible spans without changing the field or its font.
fn line_width(node: &i_slint_core::item_tree::ItemRc, value: &str) -> Option<f32> {
    use i_slint_core::{
        graphics::FontRequest,
        item_rendering::{HasFont, PlainOrStyledText, RenderString},
        item_tree::ItemRc,
        items::{TextCursorAffinity, TextInput, TextWrap},
    };
    use std::pin::Pin;

    struct Line(FontRequest, slint::SharedString);
    impl HasFont for Line {
        fn font_request(self: Pin<&Self>, _: &ItemRc) -> FontRequest {
            self.0.clone()
        }
    }
    impl RenderString for Line {
        fn text(self: Pin<&Self>) -> PlainOrStyledText {
            PlainOrStyledText::Plain(self.1.clone())
        }
    }

    let adapter = node.window_adapter()?;
    let renderer = adapter.renderer();
    let field = node.downcast::<TextInput>()?;
    let input = field.as_pin_ref();
    let width = |span: &str| {
        let line = Line(input.font_request(node), span.into());
        let pinned = Pin::new(&line);
        renderer.text_size(pinned, node, None, TextWrap::NoWrap).width
    };
    let mut start = 0;
    let mut widest = 0_f32;
    let mut previous_y = None;
    for (offset, ch) in value.char_indices() {
        if ch == ' ' {
            continue;
        }
        let cursor = renderer.text_input_cursor_rect_for_byte_offset(
            input, node, offset, TextCursorAffinity::NextCharacter,
        );
        let y = cursor.origin.y;
        if previous_y.is_some_and(|last| y > last + 1.) {
            widest = widest.max(width(value[start..offset].trim_end_matches(' ')));
            start = offset;
        }
        previous_y = Some(y);
    }
    Some(widest.max(width(&value[start..])))
}

// Shape the populated field itself. A fixed-width TextInput can have the
// same bounds as its clip while its value extends past the right inset.
pub(super) fn value_size(node: &i_slint_core::item_tree::ItemRc, expected: &str) -> Option<(f32, f32, f32)> {
    use i_slint_core::lengths::LogicalLength;
    use i_slint_core::items::{TextInput, TextWrap};
    let field = node.downcast::<TextInput>()?;
    let input = field.as_pin_ref();
    if input.text() != expected {
        return None;
    }
    let adapter = node.window_adapter()?;
    let renderer = adapter.renderer();
    let natural = renderer.text_size(input, node, None, TextWrap::NoWrap);
    let limit = LogicalLength::new(row_overlap_checks::rect(node).2);
    let actual = renderer.text_size(input, node, Some(limit), input.wrap());
    let visible = if input.wrap() == TextWrap::WordWrap && actual.width > limit.get() + 1. {
        let width = line_width(node, expected)?;
        println!("directory line advance {} visible {width} limit {}", actual.width, limit.get());
        width
    } else {
        actual.width
    };
    Some((natural.width, visible, actual.height))
}

fn inspect(w: &AppWindow, scene: &str) {
    let c = w.global::<OrgConsole>();
    let rows = c.get_people();
    let visible = |bounds: Option<Rect>, viewport: Option<Rect>| {
        in_window(w, bounds) && bounds.zip(viewport).is_some_and(|(a, v)| within(&a, &v))
    };
    println!("directory state {scene} rows={} loading={}", rows.row_count(), c.get_loading());
    for id in ["invite-email", "invite-name", "invite-role", "invite-groups",
        "invite-rooms", "invite-create", "members-search", "members-refresh"]
    {
        let Some(node) = item(w, id) else {
            check(false, &format!("missing {id}"));
            continue;
        };
        let r = row_overlap_checks::rect(&node);
        let v = chrome_layout_checks::ancestors(node.clone())
            .find(|it| it.downcast::<Flickable>().is_some())
            .map(|it| row_overlap_checks::rect(&it));
        println!("directory control {scene} {id} {r:?} viewport {v:?}");
        let on_form = matches!(scene, "loading" | "empty" | "draft" | "return");
        let on_search = matches!(scene, "search" | "no-match");
        if (on_form && matches!(id, "invite-role" | "invite-create"))
            || (on_search && id == "members-refresh")
        {
            check(visible(Some(r), v), &format!("{scene} {id} control visible"));
        }
        if id == "invite-role" {
            let role = usize::try_from(c.get_invite_index()).ok()
                .and_then(|index| c.get_invite_roles().row_data(index));
            let label = role.as_ref().and_then(|value| errorbar::label_bounds(&node, value.as_str()));
            if on_form {
                check(visible(label, Some(r)), &format!("{scene} invitation role readable"));
            }
            println!("directory picker {scene} {id} {role:?} {label:?}");
        }
        if matches!(id, "invite-name" | "invite-email" | "invite-groups" | "invite-rooms" | "members-search") {
            let clip = chrome_layout_checks::ancestors(node.clone())
                .find(|it| it.downcast::<Clip>().is_some_and(|c| c.as_pin_ref().clip()))
                .map(|it| row_overlap_checks::rect(&it));
            println!("directory field {scene} {id} {r:?} clip {clip:?}");
            let expected = match (scene, id) {
                ("draft" | "return", "invite-name") => NAME,
                ("draft" | "return", "invite-email") => EMAIL,
                ("draft" | "return", "invite-groups") => GROUPS,
                ("draft" | "return", "invite-rooms") => ROOMS,
                ("no-match", "members-search") => "station",
                _ => continue,
            };
            let size = value_size(&node, expected);
            let visible_text = size.zip(clip).is_some_and(|((_, width, height), slot)| {
                let text = (r.0, r.1.max(slot.1), width, height);
                width > 0. && height > 0. && within(&text, &slot) && within(&text, &r)
            });
            println!("directory size {scene} {id} measured {size:?} slot {clip:?}");
            check(
                visible(clip, v) && visible_text,
                &format!("{scene} {id} value readable"),
            );
        }
    }
    if let Some(person) = rows.row_data(0) {
        let Some(card) = item(w, "directory-entry:sample") else {
            return check(false, "missing example card");
        };
        let area = row_overlap_checks::rect(&card);
        let viewport = chrome_layout_checks::ancestors(card.clone())
            .find(|it| it.downcast::<Flickable>().is_some())
            .map(|it| row_overlap_checks::rect(&it));
        println!("directory card {scene} {area:?} viewport {viewport:?}");
        for (part, text) in [("name", &person.name), ("email", &person.email),
            ("role", &person.role), ("status", &person.status), ("detail", &person.detail)]
        {
            let bounds = errorbar::label_bounds(&card, text.as_str());
            // An active member is the normal case and carries no badge.
            let shown = part != "status" || person.invitation || person.tone != "good";
            check(if shown { visible(bounds, viewport) } else { bounds.is_none() }, &format!("{scene} {part} profile readable"));
            println!("directory label {scene} {part} {text:?} {bounds:?}");
        }
        for (part, expected) in [
            ("member-role", person.manageable),
            ("member-change", person.manageable),
            ("member-toggle", person.manageable),
            ("org-offboard", person.manageable && person.active),
            ("member-revoke", person.revocable),
        ] {
            let control = item(w, &format!("{part}:sample"));
            let r = control.as_ref().map(row_overlap_checks::rect);
            if let Some(node) = control {
                let words = match part {
                    "member-role" => person.role.to_string(),
                    // i18n: Members, review a proposed role change
                    "member-change" => tr!("Change role"),
                    // i18n: Members, disable an active account
                    "member-toggle" if person.active => tr!("Disable"),
                    // i18n: Members, enable a disabled account
                    "member-toggle" => tr!("Enable"),
                    // i18n: Members, start the offboarding review
                    "org-offboard" => tr!("Offboard"),
                    // i18n: Members, invalidate a pending invite
                    "member-revoke" => tr!("Revoke invite"),
                    _ => unreachable!(),
                };
                let label = errorbar::label_bounds(&node, words.as_str());
                check(
                    visible(r, viewport) && visible(label, r),
                    &format!("{scene} {part} action readable"),
                );
                println!("directory caption {scene} {part} {words:?} {label:?}");
            }
            println!("directory action {scene} {part} {r:?}");
            check(r.is_some() == expected, &format!("{scene} {part} availability"));
        }
    }
}

// Use the actual suffix position so a soft break must work for hit testing
// as well as for drawing. Edit the unsent draft only.
pub(super) fn edit_suffix(w: &AppWindow, id: &str, expected: &str) {
    use i_slint_core::items::{TextCursorAffinity, TextInput};
    let Some(node) = item(w, id) else {
        return check(false, "missing editable draft field");
    };
    let Some(field) = node.downcast::<TextInput>() else {
        return check(false, "expected draft input");
    };
    let input = field.as_pin_ref();
    let Some(adapter) = node.window_adapter() else {
        return check(false, "missing draft window");
    };
    let end = adapter.renderer().text_input_cursor_rect_for_byte_offset(
        input, &node, expected.len(), TextCursorAffinity::PreviousCharacter,
    );
    let r = row_overlap_checks::rect(&node);
    let target = (r.0 + end.origin.x + 1., r.1 + end.origin.y, 1., end.size.height);
    println!("draft suffix {target:?} input {r:?}");
    if !in_window(w, Some(target)) || !within(&target, &r) || input.text() != expected {
        return check(false, "draft suffix must be inside the field");
    }
    headless::click(target.0, target.1 + target.3 / 2.);
    let at_end = input.has_focus() && input.selection_anchor_and_cursor() == (expected.len(), expected.len());
    check(at_end, "click selects the end of the draft field");
    if at_end {
        headless::type_text("!");
    }
}

fn reveal(id: &'static str) -> Stage {
    (id, Box::new(move |_, w, elapsed| {
        if !ready(w) || elapsed < Duration::from_millis(300) {
            return false;
        }
        let Some(node) = item(w, id) else {
            check(false, &format!("missing {id}"));
            return true;
        };
        let (_, y, _, _) = row_overlap_checks::rect(&node);
        let viewport = chrome_layout_checks::ancestors(node)
            .find(|it| it.downcast::<Flickable>().is_some())
            .map(|it| row_overlap_checks::rect(&it));
        if let Some((left, top, _, height)) = viewport {
            headless::wheel(left + 4., top + height * 0.6, top - y);
        } else {
            check(false, "missing member viewport");
        }
        true
    }))
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("open isolated directory", Box::new(|_, w, _| {
        feeds::organization(w);
        let org = w.global::<OrgBridge>();
        org.on_submit_create_invite(|| check(false, "unexpected invite submission"));
        org.set_invite_name("".into());
        org.set_invite_email("".into());
        org.set_invite_groups("".into());
        org.set_invite_rooms("".into());
        example(w, "empty");
        w.global::<OrgConsole>().set_loading(true);
        true
    })));
    stages.push(feeds::capture(out, "people-01-loading", ready, |w| {
        inspect(w, "loading");
        w.global::<OrgConsole>().set_loading(false);
    }));
    stages.push(feeds::capture(out, "people-02-empty", ready, |w| {
        inspect(w, "empty");
        let org = w.global::<OrgBridge>();
        org.set_invite_email(EMAIL.into());
        org.set_invite_name(NAME.into());
        org.set_invite_groups(GROUPS.into());
        org.set_invite_rooms(ROOMS.into());
        w.global::<OrgConsole>().set_invite_index(2);
    }));
    stages.push(feeds::capture(out, "people-03-draft", ready, |w| {
        inspect(w, "draft");
    }));
    stages.push(reveal("members-search"));
    stages.push(feeds::capture(out, "people-04-search", ready, |w| {
        inspect(w, "search");
        w.global::<OrgConsole>().set_query("station".into());
    }));
    stages.push(reveal("members-search"));
    stages.push(feeds::capture(out, "people-05-no-match", ready, |w| {
        inspect(w, "no-match");
        w.global::<OrgConsole>().set_query("".into());
        example(w, "active");
    }));
    stages.push(reveal("directory-entry:sample"));
    stages.push(feeds::capture(out, "people-06-active", ready, |w| {
        inspect(w, "active");
        example(w, "disabled");
    }));
    stages.push(reveal("directory-entry:sample"));
    stages.push(feeds::capture(out, "people-07-disabled", ready, |w| {
        inspect(w, "disabled");
        example(w, "owner");
    }));
    stages.push(reveal("directory-entry:sample"));
    stages.push(feeds::capture(out, "people-08-owner", ready, |w| {
        inspect(w, "owner");
        example(w, "unknown");
    }));
    stages.push(reveal("directory-entry:sample"));
    stages.push(feeds::capture(out, "people-09-unknown", ready, |w| {
        inspect(w, "unknown");
        example(w, "pending");
    }));
    stages.push(reveal("directory-entry:sample"));
    stages.push(feeds::capture(out, "people-10-pending", ready, |w| {
        inspect(w, "pending");
        example(w, "accepted");
    }));
    stages.push(reveal("directory-entry:sample"));
    stages.push(feeds::capture(out, "people-11-accepted", ready, |w| {
        inspect(w, "accepted");
        example(w, "expired");
    }));
    stages.push(reveal("directory-entry:sample"));
    stages.push(feeds::capture(out, "people-12-expired", ready, |w| {
        inspect(w, "expired");
        example(w, "revoked");
    }));
    stages.push(reveal("directory-entry:sample"));
    stages.push(feeds::capture(out, "people-13-revoked", ready, |w| {
        inspect(w, "revoked");
        example(w, "empty");
    }));
    stages.push(reveal("invite-form"));
    stages.push(feeds::capture(out, "people-14-return", ready, |w| {
        inspect(w, "return");
        check(w.global::<OrgBridge>().get_invite_name() == NAME, "unsent invite retained");
        edit_suffix(w, "invite-name", NAME);
    }));
    stages.push(feeds::capture(out, "people-15-edit", ready, |w| {
        let org = w.global::<OrgBridge>();
        let edited = org.get_invite_name() == format!("{NAME}!").as_str();
        check(edited, "typing extends only the invitation name suffix");
        if edited {
            headless::press(slint::platform::Key::Backspace);
        }
        check(
            org.get_invite_name() == NAME && org.get_invite_email() == EMAIL
                && org.get_invite_groups() == GROUPS && org.get_invite_rooms() == ROOMS
                && w.global::<OrgConsole>().get_invite_index() == 2,
            "backspace restores the unsent invitation draft",
        );
    }));
}

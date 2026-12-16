//! Inspect translated controls, full-size labels and painted unread markers.
use super::*;

fn check_controls(window: &crate::AppWindow, tag: &str, labels: [&str; 7]) {
    let element = |id: &'static str| {
        ElementQuery::from_root(window)
            .match_predicate(move |e| {
                e.size().width > 0.0
                    && e.size().height > 0.0
                    && e.accessible_id().is_some_and(|s| s == id)
            })
            .find_first()
    };
    let Some(strip) = element("explorer-scopes") else {
        check(false, "the chat filters are drawn");
        return;
    };
    let mut buttons = Vec::<Rect>::new();
    let ids = [
        "sidebar-new-chat",
        "sidebar-search",
        "composer-editor",
        "scope-all",
        "scope-working",
        "scope-needs-you",
        "scope-snoozed",
    ];
    for (id, expected) in ids.into_iter().zip(labels) {
        if window.get_explorer_compact() && id == "sidebar-search" {
            continue;
        }
        let Some(item) = element(id) else {
            check(false, &format!("{tag} exposes {id}"));
            continue;
        };
        let label = item.accessible_label().unwrap_or_default();
        let pill = id.starts_with("scope-");
        let count = label
            .strip_prefix(expected)
            .and_then(|s| s.strip_prefix(' '))
            .and_then(|s| s.parse::<usize>().ok());
        check(
            label.as_str() == expected || (pill && count.is_some_and(|n| n > 0)),
            &format!("{tag} {id} says {label}"),
        );
        if pill {
            let bounds = rect(&item);
            let (x, y, w, h) = bounds;
            let clear = buttons
                .iter()
                .all(|&(a, b, c, d)| x >= a + c || y >= b + d || x + w <= a || y + h <= b);
            check(
                clear && w >= 33.0 && h >= 24.0 && within(&bounds, &rect(&strip)),
                &format!("{tag} {id} has a separate target at {bounds:?}"),
            );
            buttons.push(bounds);
        }
    }
}

pub(super) enum Mark {
    ChatCount,
    Name,
    RoomHeading,
    RoomNumber,
    RoomTotal,
}

// Mike is the only unread row in this stage.
pub(super) fn visible_marks(window: &crate::AppWindow, mark: Mark) -> Vec<Rect> {
    ElementQuery::from_root(window)
        .match_predicate(move |e| {
            let matches = match mark {
                Mark::ChatCount => e.accessible_id().is_some_and(|s| s == "sidebar-unread-count:mike"),
                Mark::Name => e.accessible_id().is_some_and(|s| s == "sidebar-name:mike"),
                Mark::RoomHeading => e.type_name().is_some_and(|s| s == "RoomHeading"),
                Mark::RoomNumber => e.type_name().is_some_and(|s| s == "RoomUnreadValue"),
                Mark::RoomTotal => e.type_name().is_some_and(|s| s == "RoomTotal"),
            };
            matches && e.size().width > 0.0 && e.size().height > 0.0
        })
        .find_all()
        .iter()
        .map(rect)
        .collect()
}

pub(super) fn largest(out: &str, compact: bool) -> Stage {
    let folder = out.to_owned();
    let mut original = None;
    let name = if compact {
        "maximum-compact"
    } else {
        "maximum-narrow"
    };
    (
        name,
        Box::new(move |app, window, elapsed| {
            let look = window.global::<crate::Look>();
            if window.get_explorer_compact() != compact
                || (look.get_unit() - 1.8).abs() > 0.001
                || (look.get_explorer_width() - 180.0).abs() > 0.1
                || clarp_core::i18n::current() != "es"
                || description_for(window, "Mike").as_deref() != Some("Mensajes sin leer")
                || elapsed < Duration::from_millis(500)
            {
                return false;
            }
            // save_frame copies the last completed draw. Keep the large
            // counts in the model until the renderer has presented them.
            let Some((frame, original_rooms, original_count, actual)) = original.as_ref() else {
                shot(&folder, name);
                let rooms = window.get_rooms();
                let Some(room) = rooms.row_data(0) else {
                    check(
                        false,
                        "the large number check needs the room from the fixture",
                    );
                    return true;
                };
                let actual = [
                    window.get_triage_working(),
                    window.get_triage_needs(),
                    window.get_triage_snoozed(),
                ];
                original = Some((
                    headless::frames_drawn(),
                    rooms,
                    window.get_unread_rooms(),
                    actual,
                ));
                window.set_triage_working(35);
                window.set_triage_needs(123);
                window.set_triage_snoozed(8);
                window.set_rooms(slint::ModelRc::new(slint::VecModel::from(vec![room; 234])));
                window.set_unread_rooms(123);
                return false;
            };
            if headless::frames_drawn() <= *frame {
                return false;
            }
            check(
                window.get_rooms().row_count() == 234 && window.get_unread_rooms() == 123,
                &format!("{name} drew a new frame with both large counts"),
            );
            check_controls(
                window,
                name,
                [
                    "Nuevo chat",
                    "Buscar chats…",
                    "Mensaje para Rachel",
                    "Todos",
                    "Trabajando 35",
                    "Te necesitan 123",
                    "Pospuestos 8",
                ],
            );
            let list = ElementQuery::from_root(window)
                .match_predicate(|e| {
                    e.accessible_role() == Some(AccessibleRole::List)
                        && e.accessible_id().is_none_or(|id| id != "explorer-scopes")
                        && e.size().width > 0.0
                })
                .find_all()
                .into_iter()
                .min_by(|a, b| a.absolute_position().x.total_cmp(&b.absolute_position().x));
            check(
                list.is_some_and(|e| e.size().height >= 100.0),
                "the 180% filters leave room for chat rows",
            );
            let row = ElementQuery::from_root(window)
                .match_predicate(|e| {
                    e.accessible_role() == Some(AccessibleRole::ListItem)
                        && e.accessible_label().is_some_and(|s| s.contains("Mike"))
                        && e.size().width > 0.0
                })
                .find_first()
                .map(|e| rect(&e));
            let badges = visible_marks(window, Mark::ChatCount);
            let labels = visible_marks(window, Mark::Name);
            if compact {
                let width = window.get_explorer_compact_width();
                check(
                    app.engine.borrow().reading_theme() == "studio"
                        && (look.get_density_pad() + 4.0).abs() < 0.1
                        && (window.global::<crate::AvatarArt>().get_compact() - 28.0).abs() < 0.1
                        && row.is_some_and(|(x, _, w, _)| x >= 0.0 && x + w <= width + 1.0),
                    &format!(
                        "compact Studio row with small portrait and tight density fits the actual {width}px sidebar"
                    ),
                );
            }
            check(
                matches!((row, &badges[..], &labels[..]), (Some(row), [badge], [label])
                    if within(badge, &row) && within(label, &row) && badge.2 >= 18.0 && badge.3 >= 18.0
                    && label.0 + label.2 <= badge.0 + 1.0
                    && (label.1 + label.3 / 2.0 - badge.1 - badge.3 / 2.0).abs() <= 1.0),
                &format!(
                    "{name} has one visible badge and a name inside the row {row:?}, badges {badges:?}, names {labels:?}"
                ),
            );
            let rooms = ElementQuery::from_root(window)
                .match_predicate(|e| e.accessible_id().is_some_and(|id| id == "list-rooms"))
                .find_first()
                .map(|e| rect(&e));
            let headings = visible_marks(window, Mark::RoomHeading);
            let numbers: Vec<_> = visible_marks(window, Mark::RoomNumber).into_iter()
                .filter(|number| rooms.is_some_and(|room| within(number, &room))).collect();
            check(
                matches!((rooms, &headings[..], &numbers[..]), (Some(row), [heading], [number])
                    if within(heading, &row) && within(number, &row) && heading.2 >= 120.0
                    && heading.3 >= 35.0 && number.1 >= heading.1 + heading.3 - 1.0),
                &format!(
                    "{name} wraps the room heading above the unread count, row {rooms:?}, heading {headings:?}, count {numbers:?}"
                ),
            );
            shot(&folder, &format!("{name}-counts"));
            if let [badge] = badges.as_slice() {
                let image = headless::frame_rgb();
                let color = window.global::<crate::Palette>().get_accent();
                let dpi = window.window().scale_factor();
                let px = |n: f32| (n * dpi).round() as u32;
                let ink = (px(badge.1)..px(badge.1 + badge.3))
                    .flat_map(|y| (px(badge.0)..px(badge.0 + badge.2)).map(move |x| (x, y)))
                    .filter(|&(x, y)| {
                        image.get_pixel_checked(x, y).is_some_and(|p| {
                            p[0].abs_diff(color.red()) <= 8
                                && p[1].abs_diff(color.green()) <= 8
                                && p[2].abs_diff(color.blue()) <= 8
                        })
                    })
                    .count();
                check(
                    ink as f32 >= badge.2 * badge.3 * dpi * dpi * 0.4,
                    &format!("{name}: the unread badge paints {ink} accent pixels beside the name"),
                );
            }
            let totals = visible_marks(window, Mark::RoomTotal);
            check(
                matches!((rooms, &totals[..], &numbers[..]), (Some(row), [total], [count])
                    if within(total, &row) && within(count, &row)
                    && total.0 + total.2 < count.0 && total.2 >= 24.0 && count.2 >= 24.0),
                &format!(
                    "{name} keeps 123 unread separate from 234 rooms, total {totals:?}, count {numbers:?}"
                ),
            );
            window.set_rooms(original_rooms.clone());
            window.set_unread_rooms(*original_count);
            window.set_triage_working(actual[0]);
            window.set_triage_needs(actual[1]);
            window.set_triage_snoozed(actual[2]);
            if !compact {
                app.engine.borrow_mut().set_reading_theme("studio");
                crate::pump_now(&app_now());
                for setting in ["density=compact", "avatarsize=small", "chromesize=180"] {
                    check(
                        crate::commands::run(&app_now(), window, &format!("pref-set:{setting}")),
                        setting,
                    );
                }
                check(
                    crate::commands::run(&app_now(), window, "toggle-compact"),
                    "enable compact explorer",
                );
            } else {
                send(
                    "/__control/event",
                    json!({
                        "type":"chat-read","agent_id":"other","session":"mike",
                        "chat_cursor":{"latest":2,"read_through":2}
                    }),
                );
            }
            true
        }),
    )
}

pub(super) fn translated(
    out: &str,
    tag: &'static str,
    label: &'static str,
    one: &'static str,
    many: &'static str,
    controls: [&'static str; 7],
) -> Stage {
    let out = out.to_owned();
    let mut before_language = None;
    (
        tag,
        Box::new(move |_, window, _| {
            let Some(frame) = before_language else {
                before_language = Some(headless::frames_drawn());
                crate::settings_view::pick(&app_now(), window, "language", tag);
                return false;
            };
            if headless::frames_drawn() <= frame
                || clarp_core::i18n::current() != tag
                || row_description(window).as_deref() != Some(label)
            {
                return false;
            }
            check(
                unread() && !report().reading_the_end(),
                &format!("{tag} has an unread chat above the end"),
            );
            check(
                posts("/chat-read").is_empty(),
                "changing language or layout never reads the chat",
            );
            check_controls(window, tag, controls);
            let rooms = ElementQuery::from_root(window)
                .match_predicate(|e| e.accessible_id().is_some_and(|id| id == "list-rooms"))
                .find_first();
            if let Some(rooms) = rooms {
                let original = window.get_unread_rooms();
                for (count, expected) in [(1, one), (123, many)] {
                    window.set_unread_rooms(count);
                    let actual = rooms.accessible_description().unwrap_or_default();
                    check(
                        actual.as_str() == expected,
                        &format!("{tag} count {count} announced as {actual}"),
                    );
                }
                window.set_unread_rooms(original);
                shot(&out, &format!("unread-{tag}"));
            } else {
                check(false, "agent conversation counter is accessible");
            }
            true
        }),
    )
}

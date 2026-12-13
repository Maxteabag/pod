//! The rendered chat, keyboard and accessibility tree share the same unread state.
//! The Host intentionally refuses the first read while its event stream stays up.
use super::{
    Rect, Stage, app_now, check, control, posts, rect, report, run_stages, scroll_checks, shot,
    within,
};
use crate::headless;
use i_slint_backend_testing::{AccessibleRole, ElementQuery};
use serde_json::json;
use slint::{ComponentHandle, Model, platform::Key};
use std::time::Duration;

fn send(path: &str, body: serde_json::Value) {
    check(
        control(path, &body).is_ok(),
        &format!("Host accepts {path}"),
    );
}

fn unread() -> bool {
    app_now()
        .engine
        .borrow()
        .roster()
        .find("rachel")
        .is_some_and(|r| r.unread)
}

fn upsert(text: &str) {
    send(
        "/__control/upsert",
        json!({"session":"rachel", "turns":[
            {"role":"assistant", "id":"streamed", "text":text}
        ]}),
    );
}

fn row_description(window: &crate::AppWindow) -> Option<String> {
    description_for(window, "Rachel")
}

fn description_for(window: &crate::AppWindow, name: &'static str) -> Option<String> {
    ElementQuery::from_root(window)
        .match_predicate(move |e| {
            e.size().width > 0.0
                && e.accessible_role() == Some(AccessibleRole::ListItem)
                && e.accessible_label().is_some_and(|s| s.contains(name))
        })
        .find_first()
        .map(|e| e.accessible_description().unwrap_or_default().to_string())
}

fn same_preview(position: i32) {
    send(
        "/__control/event",
        json!({
            "type":"chat-unread","event":"reply","session":"mike","agent_id":"a2",
            "source_message_id":format!("reply-{position}"),"unread":true,"badge":true,
            "alert":false,"preview":"Done","chat_cursor":{"latest":position,"read_through":0}
        }),
    );
}

fn check_local_filter(app: &crate::App, window: &crate::AppWindow, visible: bool) {
    let engine = app.engine.borrow();
    let row = window.get_chats().iter().find(|r| r.session == "mike");
    check(
        row.is_some_and(|r| r.unread == visible && r.snoozed.is_empty() == visible),
        "the row and the local snooze agree",
    );
    check(
        description_for(window, "Mike").is_some_and(|s| s.is_empty() != visible),
        "the screen reader and the dot agree",
    );
    check(
        crate::switcher::agents(&engine, "Mike")
            .iter()
            .any(|item| item.target == "mike" && item.detail.contains("未读") == visible),
        "the switcher reflects the same localized unread state",
    );
    check(
        engine
            .roster()
            .find("mike")
            .is_some_and(|agent| agent.unread)
            && posts("/chat-read").is_empty()
            && posts("/agent-snooze").is_empty(),
        "the device filter does not consume a reply or change the Host snooze",
    );
}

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

fn decision(id: &str, owner: &str) {
    send(
        "/__control/attention",
        json!({"items":[{
            "session":"mike", "agent_id":owner, "decision_id":id, "id":id,
            "revision":1, "kind":"decision", "title":"Review", "response_type":"approval"
        }]}),
    );
}

fn place_question(app: &crate::App, owner: &str, id: &str) {
    // The selected chat already has two replies from 09:00 and 09:01.
    // This decision belongs to the 10:00 turn on 29 September 2026.
    send(
        "/__control/artifacts",
        json!({"session":"mike","artifacts":[{
            "artifact_id":id, "type":"decision", "status":"ready", "title":"Confirm",
            "session":"mike","agent_id":owner,"source_trace_id":id,
            "updated_at":1_790_676_000_000_i64,"created_at":1_790_675_999_000_i64,
            "decision":{"decision_id":id,"revision":1,"question":"Continue?",
                "status":"pending","response_type":"approval"}
        }]}),
    );
    app.engine.borrow_mut().load_updates();
}

fn question_on(window: &crate::AppWindow, message: &str, card: &str) -> bool {
    super::rows(window)
        .iter()
        .any(|row| row.id == message && row.artifacts.iter().any(|item| item.id == card))
}

enum Mark {
    Dot,
    Name,
    RoomHeading,
    RoomNumber,
    RoomTotal,
}

// Mike is the only unread row in this stage. Locate the decorative
// circle by type, keeping the spoken description on the row itself.
fn visible_marks(window: &crate::AppWindow, mark: Mark) -> Vec<Rect> {
    ElementQuery::from_root(window)
        .match_predicate(move |e| {
            let matches = match mark {
                Mark::Dot => e.type_name().is_some_and(|s| s == "UnreadDot"),
                Mark::Name => e.accessible_id().is_some_and(|s| s == "chat-row-name:mike"),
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

fn largest(out: &str, compact: bool) -> Stage {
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
            let dots = visible_marks(window, Mark::Dot);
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
                matches!((row, &dots[..], &labels[..]), (Some(row), [dot], [label])
                    if within(dot, &row) && within(label, &row) && dot.2 >= 4.0 && dot.3 >= 4.0
                    && (!compact || label.0 + label.2 <= dot.0 + 1.0)),
                &format!(
                    "{name} has one visible dot and a name inside the row {row:?}, dots {dots:?}, names {labels:?}"
                ),
            );
            let rooms = ElementQuery::from_root(window)
                .match_predicate(|e| e.accessible_id().is_some_and(|id| id == "list-rooms"))
                .find_first()
                .map(|e| rect(&e));
            let headings = visible_marks(window, Mark::RoomHeading);
            let numbers = visible_marks(window, Mark::RoomNumber);
            check(
                matches!((rooms, &headings[..], &numbers[..]), (Some(row), [heading], [number])
                    if within(heading, &row) && within(number, &row) && heading.2 >= 120.0
                    && heading.3 >= 35.0 && number.1 >= heading.1 + heading.3 - 1.0),
                &format!(
                    "{name} wraps the room heading above the unread count, row {rooms:?}, heading {headings:?}, count {numbers:?}"
                ),
            );
            shot(&folder, &format!("{name}-counts"));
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

fn translated(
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

pub(super) fn unread_check(out: String) {
    let mut stages: Vec<Stage> = vec![
        (
            "loaded",
            Box::new(|app, window, _| {
                if !app
                    .engine
                    .borrow()
                    .conversation("rachel")
                    .is_some_and(|c| c.index_of("r2").is_some())
                {
                    return false;
                }
                for setting in ["fontsize=22", "chromesize=130"] {
                    check(
                        crate::commands::run(&app_now(), window, &format!("pref-set:{setting}")),
                        setting,
                    );
                }
                send("/__control/rich", json!({"session":"rachel", "count":40}));
                headless::press(Key::Escape);
                true
            }),
        ),
        (
            "keyboard",
            Box::new(|app, window, _| {
                if !app
                    .engine
                    .borrow()
                    .conversation("rachel")
                    .is_some_and(|c| c.index_of("rachel-39").is_some())
                    || !report().transcript_focused
                    || (window.global::<crate::Look>().get_unit() - 1.3).abs() > 0.001
                {
                    return false;
                }
                headless::press(Key::End);
                true
            }),
        ),
        (
            "following",
            Box::new(|_, _, _| {
                if !report().reading_the_end() {
                    return false;
                }
                scroll_checks::wheel_up(800.0);
                true
            }),
        ),
        (
            "away from bottom",
            Box::new(|_, _, _| {
                if report().follows || report().at_end {
                    return false;
                }
                upsert("Writing");
                send(
                    "/__control/event",
                    json!({
                        "type":"user-notification", "event":"reply", "session":"rachel", "agent_id":"a1",
                        "source_message_id":"streamed", "notification_id":"streamed-reply", "alert":true,
                        "unread":true, "badge":true, "preview":"Writing", "order_epoch":"fixture",
                        "event_at_ms":1, "event_seq":1, "chat_cursor":{"latest":1,"read_through":0},
                    }),
                );
                true
            }),
        ),
        (
            "streaming",
            Box::new(|app, _, _| {
                if !unread()
                    || !app
                        .engine
                        .borrow()
                        .conversation("rachel")
                        .is_some_and(|c| c.index_of("streamed").is_some())
                {
                    return false;
                }
                upsert("Here is the finished reply.");
                true
            }),
        ),
    ];
    for (tag, label, one, many, controls) in [
        (
            "en",
            "Unread messages",
            "1 unread conversation",
            "123 unread conversations",
            [
                "New chat",
                "Search chats…",
                "Message to Rachel",
                "All",
                "Working",
                "Needs you",
                "Snoozed",
            ],
        ),
        (
            "nb",
            "Uleste meldinger",
            "1 ulest samtale",
            "123 uleste samtaler",
            [
                "Ny samtale",
                "Søk i chatter…",
                "Melding til Rachel",
                "Alle",
                "Jobber",
                "Trenger deg",
                "Slumrer",
            ],
        ),
        (
            "es",
            "Mensajes sin leer",
            "1 conversación sin leer",
            "123 conversaciones sin leer",
            [
                "Nuevo chat",
                "Buscar chats…",
                "Mensaje para Rachel",
                "Todos",
                "Trabajando",
                "Te necesitan",
                "Pospuestos",
            ],
        ),
        (
            "fr",
            "Messages non lus",
            "1 conversation non lue",
            "123 conversations non lues",
            [
                "Nouvelle discussion",
                "Rechercher…",
                "Message à Rachel",
                "Toutes",
                "En cours",
                "À traiter",
                "Reportées",
            ],
        ),
        (
            "hi",
            "बिना पढ़े मैसेज",
            "1 बिना पढ़ी बातचीत",
            "123 बिना पढ़ी बातचीतें",
            [
                "नई चैट",
                "चैट खोजें…",
                "Rachel को मैसेज",
                "सभी",
                "काम कर रहा है",
                "आपके लिए",
                "स्नूज़ की गई",
            ],
        ),
        (
            "zh-Hans",
            "未读消息",
            "1 个未读会话",
            "123 个未读会话",
            [
                "新建对话",
                "搜索聊天…",
                "发给 Rachel 的消息",
                "全部",
                "工作中",
                "待你处理",
                "免打扰",
            ],
        ),
    ] {
        stages.push(translated(&out, tag, label, one, many, controls));
    }
    stages.push((
        "device filter",
        Box::new(|app, _, _| {
            crate::triage::set(app, "mike", "hour");
            same_preview(1);
            true
        }),
    ));
    stages.push((
        "hidden unread",
        Box::new(|app, window, _| {
            if app.engine.borrow().latest_chat_position("mike") != Some(1) {
                return false;
            }
            check_local_filter(app, window, false);
            crate::triage::set(app, "mike", "message");
            same_preview(2);
            true
        }),
    ));
    stages.push((
        "repeated preview",
        Box::new(|app, window, _| {
            if app.engine.borrow().latest_chat_position("mike") != Some(2)
                || window.get_triage_snoozed() != 0
            {
                return false;
            }
            check_local_filter(app, window, true);
            crate::triage::set(app, "mike", "hour");
            window
                .global::<crate::RowMenu>()
                .invoke_opened("mike".into());
            check(
                !window
                    .global::<crate::RowMenu>()
                    .get_snooze_target()
                    .is_empty(),
                "the open menu retained Mike's original owner",
            );
            send(
                "/__control/agent",
                json!({"session":"mike","set":{
                    "agent_id":"other","chat_cursor":{"latest":1,"read_through":0}
                }}),
            );
            true
        }),
    ));
    stages.push((
        "snooze handoff",
        Box::new(|app, window, _| {
            if app.engine.borrow().latest_chat_position("mike") != Some(1) {
                return false;
            }
            window
                .global::<crate::RowMenu>()
                .invoke_pick("mike".into(), "hour".into());
            check(
                !crate::triage::is_snoozed(&app.engine.borrow(), "mike"),
                "choosing an old menu item cannot hide a replacement's reply",
            );
            app.engine.borrow_mut().clear_error();
            check_local_filter(app, window, true);
            send(
                "/__control/event",
                json!({
                    "type":"chat-read","agent_id":"other","session":"mike",
                    "chat_cursor":{"latest":1,"read_through":1}
                }),
            );
            true
        }),
    ));
    stages.push((
        "other chat read",
        Box::new(|app, window, _| {
            if app
                .engine
                .borrow()
                .roster()
                .find("mike")
                .is_none_or(|a| a.unread)
                || description_for(window, "Mike").as_deref() != Some("")
            {
                return false;
            }
            check(
                unread() && !report().reading_the_end(),
                "only Rachel remains unread above the end",
            );
            true
        }),
    ));
    stages.push((
        "focus after choosing a snooze",
        Box::new(|_, window, _| {
            if !report().transcript_focused {
                return false;
            }
            check(
                unread() && !report().reading_the_end() && posts("/chat-read").is_empty(),
                "the menu returned focus to the transcript without consuming the reply",
            );
            window
                .global::<crate::RowMenu>()
                .invoke_opened("mike".into());
            true
        }),
    ));
    stages.push((
        "dismiss a snooze with Escape",
        Box::new(|_, window, _| {
            if window.global::<crate::RowMenu>().get_session().is_empty()
                || report().transcript_focused
            {
                return false;
            }
            headless::press(Key::Escape);
            true
        }),
    ));
    stages.push((
        "end key",
        Box::new(|_, window, _| {
            let menu = window.global::<crate::RowMenu>();
            if !report().transcript_focused || !menu.get_session().is_empty() {
                return false;
            }
            check(
                menu.get_snooze_target().is_empty() && unread() && !report().reading_the_end(),
                "Escape drops the menu target and restores the same reading position",
            );
            send("/__control/chat-read-receipt", json!({"fail":503}));
            send(
                "/__control/chat-read-receipt",
                json!({
                    "order_epoch":"fixture","read_through_ms":2,"read_through_seq":2,
                    "chat_cursor":{"latest":1,"read_through":1}
                }),
            );
            headless::press(Key::End);
            true
        }),
    ));
    let large = out.clone();
    stages.push((
        "read after transient failure",
        Box::new(move |_, window, elapsed| {
            let reads = posts("/chat-read");
            if unread()
                || reads.len() < 2
                || elapsed < Duration::from_millis(1100)
                || row_description(window).as_deref() != Some("")
            {
                return false;
            }
            check(report().reading_the_end(), "End follows the latest reply");
            let expected = json!({"session":"rachel","agent_id":"a1","if_latest":1});
            check(
                reads.len() == 2 && reads.iter().all(|r| r["body"] == expected),
                &format!("one guarded retry after the 503, {} total reads", reads.len()),
            );
            shot(&out, "read");
            decision("former-card", "a2");
            true
        }),
    ));
    stages.push((
        "stale keyboard target",
        Box::new(|app, _, _| {
            if !app
                .engine
                .borrow()
                .attention_items()
                .iter()
                .any(|d| d["id"] == "former-card")
            {
                return false;
            }
            headless::press_with(&[Key::Control], "j");
            true
        }),
    ));
    stages.push((
        "previous owner skipped",
        Box::new(|app, _, _| {
            check(
                app.engine.borrow().selected_session() == "rachel",
                "Ctrl+J skips the previous owner's question",
            );
            decision("replacement-card", "other");
            true
        }),
    ));
    stages.push((
        "replacement keyboard target",
        Box::new(|app, _, _| {
            if !app
                .engine
                .borrow()
                .attention_items()
                .iter()
                .any(|d| d["id"] == "replacement-card")
            {
                return false;
            }
            headless::press_with(&[Key::Control], "j");
            true
        }),
    ));
    stages.push((
        "new owner opened",
        Box::new(|app, _, _| {
            if app.engine.borrow().selected_session() != "mike" {
                return false;
            }
            check(
                posts("/chat-read").len() == 2,
                "Ctrl+J opened the current owner without consuming any new reply",
            );
            headless::press_with(&[Key::Control], "k");
            true
        }),
    ));
    stages.push((
        "keyboard search",
        Box::new(|_, window, elapsed| {
            if !window.get_switcher_open() || elapsed < Duration::from_millis(200) {
                return false;
            }
            headless::type_text("rach");
            true
        }),
    ));
    stages.push((
        "keyboard selection",
        Box::new(|_, window, _| {
            if window.get_switcher_query() != "rach"
                || !window
                    .get_switcher_rows()
                    .row_data(0)
                    .is_some_and(|r| r.label == "Rachel")
            {
                return false;
            }
            headless::press(Key::Return);
            true
        }),
    ));
    stages.push((
        "resize translated sidebar",
        Box::new(|app, window, _| {
            if app.engine.borrow().selected_session() != "rachel" || window.get_switcher_open() {
                return false;
            }
            check(
                posts("/chat-read").len() == 2,
                "Ctrl+K and Enter return to Rachel without repeating a read",
            );
            send(
                "/__control/event",
                json!({
                    "type":"chat-unread","event":"reply","session":"mike","agent_id":"other",
                    "source_message_id":"unseen","unread":true,"badge":true,"alert":false,
                    "chat_cursor":{"latest":2,"read_through":1}
                }),
            );
            crate::settings_view::pick(&app_now(), window, "language", "es");
            for setting in ["explorerwidth=180", "chromesize=180"] {
                check(
                    crate::commands::run(&app_now(), window, &format!("pref-set:{setting}")),
                    setting,
                );
            }
            true
        }),
    ));
    stages.push(largest(&large, false));
    stages.push(largest(&large, true));
    stages.push((
        "compact filter target",
        Box::new(|_, window, elapsed| {
            if elapsed < Duration::from_millis(200)
                || description_for(window, "Mike").as_deref() != Some("")
            {
                return false;
            }
            check(
                visible_marks(window, Mark::Dot).is_empty(),
                "a remote read removes the compact dot and spoken mark together",
            );
            let Some(item) = ElementQuery::from_root(window)
                .match_predicate(|e| {
                    e.size().width > 0.0
                        && e.accessible_id().is_some_and(|id| id == "scope-needs-you")
                })
                .find_first()
            else {
                return false;
            };
            let (x, y, w, h) = rect(&item);
            headless::click(x + w / 2.0, y + h / 2.0);
            true
        }),
    ));
    stages.push((
        "compact filtered list",
        Box::new(|_, window, _| {
            if window.get_scope() != "needs-you"
                || !window.get_chats().iter().any(|row| row.session == "mike")
            {
                return false;
            }
            check(
                !window.get_chats().iter().any(|row| row.session == "rachel"),
                "the largest compact filter shows the pending chat alone",
            );
            headless::press_with(&[Key::Control], "j");
            true
        }),
    ));
    stages.push((
        "compact keyboard",
        Box::new(|app, window, _| {
            if app.engine.borrow().selected_session() != "mike" {
                return false;
            }
            check(
                window.get_explorer_compact() && posts("/chat-read").len() == 2,
                "Ctrl+J at 180% opens the same chat without an extra receipt",
            );
            send(
                "/__control/turns",
                json!({"session":"mike","turns":[
                    {"id":"former-reply","role":"assistant","text":"Original reply","trace_id":"original-question"}
                ]}),
            );
            place_question(app, "other", "original-question");
            true
        }),
    ));
    stages.push((
        "original question displayed",
        Box::new(|app, window, _| {
            if !question_on(window, "former-reply", "original-question") {
                return false;
            }
            check(true, "the original question is attached to its own reply");
            app.engine.borrow_mut().select("rachel");
            crate::pump_now(&app_now());
            true
        }),
    ));
    stages.push((
        "another agent reuses a hidden name",
        Box::new(|app, _, _| {
            if app.engine.borrow().selected_session() != "rachel" {
                return false;
            }
            send("/__control/hold-roster", json!({"hold":true}));
            send(
                "/__control/agent",
                json!({"session":"mike","set":{
                    "agent_id":"last-owner","conversation_id":"later-chat",
                    "chat_cursor":{"latest":0,"read_through":0}
                }}),
            );
            send(
                "/__control/turns",
                json!({"session":"mike","turns":[
                    {"id":"later-reply","role":"assistant","text":"A different chat","trace_id":"new-question"}
                ]}),
            );
            send(
                "/__control/preview",
                json!({"session":"mike","fields":{
                    "conversation_id":"later-chat","head_revision":1,"last_message_id":"later-reply"
                }}),
            );
            // A second, valid preview on the same stream is the barrier.
            send(
                "/__control/preview",
                json!({"session":"rachel","fields":{
                    "status_text":"Preview received","latest_state_ts":1900000000000_i64
                }}),
            );
            true
        }),
    ));
    stages.push((
        "preview before list",
        Box::new(|app, _, _| {
            {
                let engine = app.engine.borrow();
                if !engine
                    .roster()
                    .find("rachel")
                    .is_some_and(|a| a.status_text == "Preview received")
                {
                    return false;
                }
                check(
                    engine.roster().find("mike").is_some_and(|a| {
                        a.agent_id == "other" && a.conversation_id != "later-chat"
                    }),
                    "the replacement preview could not rename the original conversation",
                );
            }
            app.engine.borrow_mut().select("mike");
            app.engine.borrow_mut().refresh_session("mike");
            crate::pump_now(&app_now());
            true
        }),
    ));
    stages.push((
        "log before list",
        Box::new(|app,window,_| {
            let rows=super::rows(window);
            if !rows.iter().any(|r|r.id=="later-reply") {
                return false;
            }
            check(
                app.engine.borrow().transcript_identity("mike").is_none()
                    && !rows.iter().any(|r|r.artifacts.iter().any(|a|a.id=="original-question")),
                "the visible replacement reply has no original decision even before the list catches up",
            );
            crate::chat_menu::open(app,window,&app.active_id());
            check(!window.global::<crate::ChatMenu>().get_snooze_target().is_empty(),
                "the pane menu is bound before the list changes");
            send("/__control/hold-roster",json!({}));
            true
        }),
    ));
    stages.push((
        "pane menu after handoff",
        Box::new(|app,window,_| {
            if !app.engine.borrow().transcript_identity("mike")
                .is_some_and(|(_,a,c)|a=="last-owner" && c=="later-chat") {
                return false;
            }
            crate::chat_menu::pick(app,window,"snooze","hour");
            check(!crate::triage::is_snoozed(&app.engine.borrow(),"mike")
                && !question_on(window,"later-reply","original-question"),
                "the old pane menu cannot snooze the new owner or restore its predecessor's question");
            place_question(app,"last-owner","new-question");
            true
        }),
    ));
    stages.push((
        "current question on current log",
        Box::new(|_, window, _| {
            if !question_on(window, "later-reply", "new-question") {
                return false;
            }
            check(
                !question_on(window, "later-reply", "original-question"),
                "only the new agent's question appears on its displayed reply",
            );
            true
        }),
    ));
    run_stages(stages);
}

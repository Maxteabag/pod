//! The rendered chat, keyboard and accessibility tree share the same unread state.
//! The Host intentionally refuses the first read while its event stream stays up.
use super::{Stage, app_now, check, control, posts, report, run_stages, scroll_checks, shot};
use crate::headless;
use i_slint_backend_testing::{AccessibleRole, ElementQuery};
use serde_json::json;
use slint::{ComponentHandle, platform::Key};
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
    ElementQuery::from_root(window)
        .match_predicate(|e| {
            e.size().width > 0.0
                && e.accessible_role() == Some(AccessibleRole::ListItem)
                && e.accessible_label().is_some_and(|s| s.contains("Rachel"))
        })
        .find_first()
        .map(|e| e.accessible_description().unwrap_or_default().to_string())
}

fn translated(
    out: &str,
    tag: &'static str,
    label: &'static str,
    one: &'static str,
    many: &'static str,
) -> Stage {
    let out = out.to_owned();
    let mut chosen = false;
    (
        tag,
        Box::new(move |_, window, _| {
            if !chosen {
                crate::settings_view::pick(&app_now(), window, "language", tag);
                chosen = true;
                return false;
            }
            if clarp_core::i18n::current() != tag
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
    for (tag, label, one, many) in [
        (
            "en",
            "Unread messages",
            "1 unread conversation",
            "123 unread conversations",
        ),
        (
            "nb",
            "Uleste meldinger",
            "1 ulest samtale",
            "123 uleste samtaler",
        ),
        (
            "es",
            "Mensajes sin leer",
            "1 conversación sin leer",
            "123 conversaciones sin leer",
        ),
        (
            "fr",
            "Messages non lus",
            "1 conversation non lue",
            "123 conversations non lues",
        ),
        (
            "hi",
            "बिना पढ़े मैसेज",
            "1 बिना पढ़ी बातचीत",
            "123 बिना पढ़ी बातचीतें",
        ),
        ("zh-Hans", "未读消息", "1 个未读会话", "123 个未读会话"),
    ] {
        stages.push(translated(&out, tag, label, one, many));
    }
    stages.push((
        "end key",
        Box::new(|_, _, _| {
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
            true
        }),
    ));
    run_stages(stages);
}

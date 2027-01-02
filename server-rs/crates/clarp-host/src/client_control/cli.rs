mod audio;
mod discovery;
mod history;
mod page;
use crate::bound_privacy::Reader;
mod wave2;
use super::*;
use crate::tools::{ToolAnswer, ToolCall};
use jiff::tz::TimeZone;
use queue::Dispatch;

const USAGE: &str = "pod-app [--device ID|ios|desktop|android|all] [--json] [--wait-ms 0..15000]
  devices | state | schema | get KEY | set KEY VALUE | patch JSON
  host list | host add URL [--name NAME] [--pairing-code CODE | --token TOKEN] [--no-activate]
  host switch ID | host edit ID [--name NAME] [--url URL] | host remove ID
  menubar get | menubar set TABS [--pinned-dashboards IDS] | menubar reorder TABS
  menubar add TAB [--index N] | menubar remove TAB | menubar pin-dashboard|unpin-dashboard ID
  theme list|get|set THEME | nav ROUTE | chat open SESSION [--host-id ID]
  audio mute|unmute|speed NUMBER | oracle start [--fresh] [--contact NAME] | oracle stop
  audio find|list [QUERY] [--session SESSION] [--limit N] [--json] (all readable sessions, default 20)
  audio history [TITLE] [--artifact ID] [--day DATE|today|yesterday] [--since TIME] [--until TIME]
    [--limit N] [--json] What the user played, when, and how much of each chapter they have heard.
    TIME is a date, a date and time, or epoch milliseconds, in the Host's time zone. Without a
    time it covers everything ever recorded.
  audio play-artifact ID [--position SEC] [--chapter N] [--speed X] [--background]
    Chapters are zero-based. Updated apps open the player unless --background is set.
    During voice turns acknowledge before play, then stay silent.
  audio pause|resume|stop|status | audio seek SEC|--delta SEC | audio chapter INDEX|--next|--prev
  commands [--category NAME] [--search TEXT] | ui
  ui show                     The page in front: where it is, and every button, switch and field by name.
  ui press ROW | ui switch ROW [on|off] | ui adjust ROW up|down | ui type ROW TEXT
  ui menu ROW [ITEM]          Without ITEM it opens the row's menu.
  ui scroll down|up | ui back
    Each answers with the page as it is then. Name a row as `ui show` does, or by how that begins.
    The list in front is meant; --surface ID names another. They wait up to 15 s for the app.
  open artifact|decision|story|dashboard|media|goal ID | open settings SECTION
  composer get|clear|send [TEXT] | composer set|append TEXT
  chat list | chat search QUERY | chat new [NAME] [--backend B] [--model M] [--cwd PATH] [--persona P]
  chat pin|unpin|snooze|unsnooze|mute|unmute|archive|unarchive SESSION
  theme-studio open|preview [ID] | theme-studio close|reset | theme-studio delete ID
  theme-studio set-token KEY VALUE | theme-studio save [NAME]
  call status|end|mute|unmute|speaker | call start|add|hold|resume|switch|remove SESSION
  app check-update|apply-update|reload|dismiss-sheet|focus-search|copy-diagnostics
  do decision.resolve --params JSON (id, option_id or custom_text, reason quoting the user)
  do ACTION [--params JSON] [--force] | preset list|save NAME [JSON]|apply NAME|delete NAME
  snapshot | rollback | history [--limit N]
Lists accept JSON arrays or comma-separated items. Default target is the most recently seen device.
Inspect state and schema before sending commands. Pending means queued, not applied.";

#[derive(Default)]
struct Args<'a> {
    words: Vec<&'a str>,
    flags: HashMap<&'a str, &'a str>,
}

impl<'a> Args<'a> {
    fn parse(argv: &'a [String]) -> Result<Self> {
        let mut args = Self::default();
        let mut it = argv.iter().map(String::as_str).peekable();
        while let Some(word) = it.next() {
            if word == "--" {
                args.words.extend(it);
                break;
            }
            let Some(flag) = word.strip_prefix("--") else {
                args.words.push(word);
                continue;
            };
            let (key, value) = if let Some(pair) = flag.split_once('=') {
                pair
            } else if matches!(
                flag,
                "json" | "no-activate" | "force" | "background" | "next" | "prev"
            ) || (matches!(flag, "fresh" | "activate")
                && !matches!(it.peek().copied(), Some("true" | "false")))
            {
                (flag, "true")
            } else {
                (
                    flag,
                    it.next()
                        .filter(|s| !s.starts_with("--"))
                        .ok_or_else(|| bad(&format!("missing --{flag} value")))?,
                )
            };
            if args.flags.insert(key, value).is_some() {
                return Err(bad("duplicate option"));
            }
        }
        Ok(args)
    }

    fn number<T: std::str::FromStr>(&mut self, key: &str, default: T) -> Result<T> {
        self.flags.remove(key).map_or(Ok(default), |v| {
            v.parse().map_err(|_| bad(&format!("invalid --{key}")))
        })
    }

    fn done(&self) -> Result<()> {
        if let Some(key) = self.flags.keys().next() {
            return Err(bad(&format!("unexpected option --{key}")));
        }
        Ok(())
    }

    fn host(&mut self, verb: &str, rest: &[&str]) -> Result<Value> {
        let mut params = json!({});
        match (verb, rest) {
            ("add", [url]) => params["url"] = json!(url),
            ("edit" | "switch" | "remove", [id]) => params["host_id"] = json!(id),
            ("add" | "edit" | "switch" | "remove", []) => (),
            _ => return Err(bad(USAGE)),
        }
        for k in ["url", "name", "host-id", "pairing-code", "token"] {
            if let Some(v) = self.flags.remove(k) {
                params[k.replace('-', "_")] = json!(v);
            }
        }
        if verb == "add" {
            text(&params, "url")?;
            let activate = self.number("activate", true)?;
            params["activate"] = json!(activate && self.flags.remove("no-activate").is_none());
        } else if verb == "edit" || params["name"].is_null() {
            text(&params, "host_id")?;
        }
        Ok(params)
    }

    fn action(&mut self) -> Result<(String, Value)> {
        let words = std::mem::take(&mut self.words);
        let (name, params) = match words.as_slice() {
            ["set", key, value] => ("setting.set", json!({"key":key,"value":scalar(value)})),
            ["patch", patch] => ("setting.patch", json!({"patch":object(patch)?})),
            ["theme", "set", theme] => (
                "setting.set",
                json!({"key":"appearance.theme","value":theme}),
            ),
            ["nav", route] | ["nav", "open", route] => ("nav.open", json!({"route":route})),
            ["chat", "open", session] => {
                let mut p = json!({"session":session});
                if let Some(id) = self.flags.remove("host-id") {
                    p["host_id"] = json!(id);
                }
                ("chat.open", p)
            }
            ["audio", "speed", value] => (
                "setting.set",
                json!({"key":"voice.speed","value":
                serde_json::from_str::<serde_json::Number>(value).map_err(|_|bad("invalid speed"))?}),
            ),
            ["audio", "mute"] => ("audio.mute", json!({})),
            ["audio", "unmute"] => ("audio.unmute", json!({})),
            ["audio", rest @ ..] => self.playback(rest)?,
            ["oracle", "start"] => {
                let mut p = json!({"fresh":self.number("fresh",false)?});
                if let Some(contact) = self.flags.remove("contact") {
                    p["contact"] = json!(contact);
                }
                ("oracle.start", p)
            }
            ["oracle", "stop"] => ("oracle.stop", json!({})),
            ["host", verb, rest @ ..] => {
                return Ok((format!("host.{verb}"), self.host(verb, rest)?));
            }
            ["menubar", verb @ ("set" | "reorder"), rest @ ..] => {
                let mut p = json!({"tabs":items(rest,self.flags.remove("tabs"))?});
                if let Some(ids) = self.flags.remove("pinned-dashboards") {
                    p["pinned_dashboards"] = items(&[], Some(ids))?
                }
                return Ok((format!("menubar.{verb}"), p));
            }
            ["menubar", "add", tab] => {
                let mut p = json!({"tab":tab});
                if self.flags.contains_key("index") {
                    p["index"] = json!(self.number("index", 0usize)?);
                }
                ("menubar.add", p)
            }
            ["menubar", "remove", tab] => ("menubar.remove", json!({"tab":tab})),
            ["menubar", "pin-dashboard", id] => {
                ("menubar.pin_dashboard", json!({"dashboard_id":id}))
            }
            ["menubar", "unpin-dashboard", id] => {
                ("menubar.unpin_dashboard", json!({"dashboard_id":id}))
            }
            ["do", action] => (
                *action,
                object(self.flags.remove("params").unwrap_or("{}"))?,
            ),
            ["rollback"] => ("preset.apply", json!({})),
            ["ui", verb, rest @ ..] => return self.page(verb, rest),
            _ => return self.wave2(&words),
        };
        Ok((name.into(), params))
    }
}

fn scalar(s: &str) -> Value {
    serde_json::from_str(s).unwrap_or_else(|_| json!(s))
}

fn object(s: &str) -> Result<Value> {
    let v = scalar(s);
    if !v.is_object() {
        return Err(bad("expected a JSON object"));
    }
    Ok(v)
}

fn items(words: &[&str], option: Option<&str>) -> Result<Value> {
    let list = match (words, option) {
        ([], Some(s)) => s,
        ([s], None) => *s,
        ([], None) => return Err(bad("expected a list")),
        (_, None) => return Ok(json!(words)),
        _ => return Err(bad("duplicate list")),
    };
    if list.starts_with('[') {
        serde_json::from_str::<Vec<String>>(list)
            .map(|v| json!(v))
            .map_err(|_| bad("invalid list"))
    } else {
        Ok(json!(list.split(',').map(str::trim).collect::<Vec<_>>()))
    }
}

fn setting<'a>(state: &'a Value, key: &str) -> Result<&'a Value> {
    key.split('.').try_fold(&state["settings"], |v, k| {
        v.get(k)
            .ok_or_else(|| missing(&format!("unknown setting {key}")))
    })
}

async fn inspect(app: &App, target: &str, args: &mut Args<'_>, readers: &LeftOut) -> Result<Value> {
    let words = args.words.as_slice();
    let (category, search) = if words == ["commands"] {
        (args.flags.remove("category"), args.flags.remove("search"))
    } else {
        (None, None)
    };
    let mut values = serde_json::Map::new();
    for mut d in devices(app, target).await? {
        screen::state_for(readers, &mut d["state"]);
        let s = &d["state"];
        let value = match words {
            ["state"] => {
                let mut state = s.clone();
                for k in ["last_seen_ms", "online", "revision"] {
                    state[k] = d[k].clone();
                }
                state
            }
            ["commands"] => wave2::filtered(s, category, search),
            ["ui"] => s["ui"].clone(),
            ["composer", "get"] => s["ui"]["composer_text"].clone(),
            ["get", key] => setting(s, key)?.clone(),
            ["theme"] | ["theme", "get"] => setting(s, "appearance.theme")?.clone(),
            ["menubar", "get"] => setting(s, "menubar")?.clone(),
            ["host", "list"] => s["hosts"].clone(),
            _ => return Err(bad(USAGE)),
        };
        values.insert(text(&d, "device_id")?.into(), value);
    }
    match values.len() {
        0 => Err(missing("unknown_device")),
        1 => values
            .into_values()
            .next()
            .ok_or_else(|| missing("unknown_device")),
        _ => Ok(Value::Object(values)),
    }
}

async fn execute(
    app: &App,
    call: &ToolCall,
    reader: &Reader,
    args: &mut Args<'_>,
) -> Result<Value> {
    let device = args.flags.remove("device");
    let words = args.words.clone();
    // What is on the page is in the app's answer and nowhere else.
    let on_page = matches!(words.as_slice(), ["ui", _, ..]);
    let wait_ms = args.number("wait-ms", if on_page { 15_000 } else { 0u64 })?;
    let target = device.unwrap_or("all");
    let readers = LeftOut::of(app, reader.clone());
    match words.as_slice() {
        ["audio", "find" | "list", rest @ ..] => return discovery::find(app, reader, args, rest),
        ["audio", "history", rest @ ..] => return history::read(app, reader, args, rest).await,
        ["devices"] => {
            let mut devices = devices(app, target).await?;
            for device in &mut devices {
                screen::state_for(&readers, &mut device["state"]);
            }
            return Ok(json!({ "devices": devices }));
        }
        ["schema"] => return schema::describe(app, target, &readers).await,
        ["theme", "list"] => return Ok(json!(schema::THEMES)),
        ["history"] => {
            let limit = args.number("limit", 20usize)?;
            return queue::history(app, target, limit, false, &readers).await;
        }
        ["preset", "list"] => return presets(app).await,
        ["preset", "delete", name] => {
            args.done()?;
            return preset(app, name, None).await;
        }
        _ => (),
    }
    let target = match device {
        None if matches!(words.as_slice(), ["preset", "save", _, _])
            || (matches!(words.as_slice(), ["preset", "save", _])
                && args.flags.contains_key("settings")) =>
        {
            String::new()
        }
        Some(id) => id.to_owned(),
        None => devices(app, "all")
            .await?
            .into_iter()
            .max_by_key(|d| d["last_seen_ms"].as_i64())
            .and_then(|d| d["device_id"].as_str().map(str::to_owned))
            .ok_or_else(|| missing("no devices"))?,
    };
    let (action, mut params) = match words.as_slice() {
        ["state"]
        | ["commands"]
        | ["ui"]
        | ["composer", "get"]
        | ["get", _]
        | ["theme"]
        | ["theme", "get"]
        | ["host", "list"]
        | ["menubar", "get"] => return inspect(app, &target, args, &readers).await,
        ["snapshot"] => {
            args.done()?;
            return snapshot(app, &target).await;
        }
        ["preset", "save", name, rest @ ..] => {
            let mut p = match rest {
                [raw] => object(raw)?,
                [] => match args.flags.remove("settings") {
                    Some(raw) => object(raw)?,
                    None => {
                        let ds = devices(app, &target).await?;
                        if ds.len() != 1 {
                            return Err(bad("select one device to capture a preset"));
                        }
                        ds[0]["state"]["settings"].clone()
                    }
                },
                _ => return Err(bad(USAGE)),
            };
            if p.get("settings").is_none() {
                p = json!({"settings":p});
            }
            for k in ["route", "host-id"] {
                if let Some(v) = args.flags.remove(k) {
                    p[k.replace('-', "_")] = json!(v);
                }
            }
            args.done()?;
            return preset(app, name, Some(p)).await;
        }
        ["preset", "apply", name] => (
            "preset.apply".into(),
            read(app, PRESETS, name)
                .await?
                .ok_or_else(|| missing("unknown_preset"))?,
        ),
        _ => args.action()?,
    };
    // How the answer is shown goes by them.
    args.words.clone_from(&words);
    let force = matches!(words.as_slice(), ["do", _]) && args.number("force", false)?;
    args.done()?;
    let turn = call
        .env
        .get(crate::turn_identity::TURN_ENV)
        .map(String::as_str);
    let actor = crate::coordination::token_of(app, turn)
        .await?
        .and_then(|(id, _)| crate::coordination::session_of(app, &id))
        .or_else(|| {
            ["POD_SESSION", "CLARP_SESSION", "CLAUDE_PWA_SESSION"]
                .iter()
                .find_map(|key| call.env.get(*key).cloned())
        })
        .unwrap_or_else(|| "pod-app".into());
    let source = attribution::source(app, reader);
    let ask = |action: String, params| {
        let request = Dispatch {
            source: source.clone(),
            target: target.clone(),
            action,
            params,
            actor: actor.clone(),
            wait_ms,
            force,
        };
        let rollback = words == ["rollback"];
        queue::dispatch(app.clone(), request, rollback, turn, &readers)
    };
    if on_page && page::wants_the_list_in_front(&action, &params) {
        let shown = ask(page::SHOW.into(), json!({})).await?;
        match page::in_front(&shown)? {
            Some(surface) => params["surface"] = surface,
            None => return Ok(shown),
        }
    }
    ask(action, params).await
}

pub(crate) async fn tool(app: &App, call: &ToolCall, reader: &Reader) -> ToolAnswer {
    if call.argv.is_empty()
        || call
            .argv
            .iter()
            .take_while(|s| s.as_str() != "--")
            .any(|s| matches!(s.as_str(), "--help" | "-h"))
        || call.argv[0] == "help"
    {
        return ToolAnswer::printed(0, USAGE);
    }
    let mut args = match Args::parse(&call.argv) {
        Ok(v) => v,
        Err(e) => return ToolAnswer::said(2, e.message()),
    };
    let json = args.flags.remove("json").is_some();
    match execute(app, call, reader, &mut args)
        .await
        .and_then(|v| args.done().map(|()| v))
    {
        Err(e) => ToolAnswer::said(2, format!("pod-app: {}", e.message())),
        Ok(value) => {
            let failed = value["ok"] == true
                && value["commands"]
                    .as_array()
                    .is_some_and(|items| items.iter().any(|item| item["status"] == "failed"));
            let shown = if json {
                value.to_string()
            } else if matches!(args.words.as_slice(), ["audio", "find" | "list", ..]) {
                discovery::display(&value)
            } else if matches!(args.words.as_slice(), ["audio", "history", ..]) {
                history::display(&value, &TimeZone::system())
            } else if matches!(args.words.as_slice(), ["ui", _, ..]) {
                page::display(&value)
            } else if let Some(s) = value.as_str() {
                s.into()
            } else {
                format!("{value:#}")
            };
            // A page that the app has not told of yet is no step done, for a caller that goes on.
            let waits = matches!(args.words.as_slice(), ["ui", _, ..])
                && value["commands"]
                    .as_array()
                    .is_some_and(|items| items.iter().any(|item| item["status"] == "pending"));
            let exit = match (failed, waits) {
                (true, _) => 1,
                (_, true) => page::NO_ANSWER,
                _ => 0,
            };
            ToolAnswer::printed(exit, shown)
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn action(words: &[&str]) -> Result<(String, Value)> {
        let argv = words.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let mut args = Args::parse(&argv)?;
        let found = args.action()?;
        args.done()?;
        Ok(found)
    }

    #[test]
    fn playback_rejects_ambiguous_or_invalid_arguments_before_dispatch() {
        for words in [
            &["audio", "seek"][..],
            &["audio", "seek", "-1"],
            &["audio", "seek", "5", "--delta", "2"],
            &["audio", "seek", "--delta", "NaN"],
            &["audio", "chapter", "--next", "--prev"],
            &["audio", "chapter", "2", "--prev"],
            &["audio", "chapter", "1.5"],
            &["audio", "play-artifact", "a", "--speed", "0"],
            &["audio", "play-artifact", "a", "--position", "inf"],
            &["audio", "play-artifact", "a", "--chapter", "-1"],
        ] {
            assert!(action(words).is_err(), "{words:?}");
        }
    }

    #[test]
    fn commands_preserve_types_and_canonical_parameter_names() {
        for (words, name, params) in [
            (
                vec!["set", "flag", "true"],
                "setting.set",
                json!({"key":"flag","value":true}),
            ),
            (
                vec!["set", "word", "hello"],
                "setting.set",
                json!({"key":"word","value":"hello"}),
            ),
            (
                vec!["patch", r#"{"voice":{"speed":1.25}}"#],
                "setting.patch",
                json!({"patch":{"voice":{"speed":1.25}}}),
            ),
            (
                vec![
                    "host",
                    "add",
                    "https://example.org",
                    "--name",
                    "Test",
                    "--pairing-code",
                    "012",
                    "--no-activate",
                ],
                "host.add",
                json!({"url":"https://example.org","name":"Test","pairing_code":"012","activate":false}),
            ),
            (
                vec!["host", "edit", "h", "--name", "Test"],
                "host.edit",
                json!({"host_id":"h","name":"Test"}),
            ),
            (
                vec!["host", "switch", "--name", "Desk"],
                "host.switch",
                json!({"name":"Desk"}),
            ),
            (
                vec!["host", "remove", "h"],
                "host.remove",
                json!({"host_id":"h"}),
            ),
            (
                vec![
                    "menubar",
                    "set",
                    "chats,updates",
                    "--pinned-dashboards",
                    "fleet",
                ],
                "menubar.set",
                json!({"tabs":["chats","updates"],"pinned_dashboards":["fleet"]}),
            ),
            (
                vec!["menubar", "reorder", r#"["updates","chats"]"#],
                "menubar.reorder",
                json!({"tabs":["updates","chats"]}),
            ),
            (
                vec!["menubar", "add", "oracle", "--index", "2"],
                "menubar.add",
                json!({"tab":"oracle","index":2}),
            ),
            (
                vec!["menubar", "pin-dashboard", "fleet"],
                "menubar.pin_dashboard",
                json!({"dashboard_id":"fleet"}),
            ),
            (
                vec!["theme", "set", "zen-dark"],
                "setting.set",
                json!({"key":"appearance.theme","value":"zen-dark"}),
            ),
            (
                vec!["nav", "settings"],
                "nav.open",
                json!({"route":"settings"}),
            ),
            (
                vec!["chat", "open", "alice", "--host-id", "h"],
                "chat.open",
                json!({"session":"alice","host_id":"h"}),
            ),
            (
                vec!["audio", "speed", "1.5"],
                "setting.set",
                json!({"key":"voice.speed","value":1.5}),
            ),
            (
                vec!["oracle", "start", "--fresh", "--contact", "alice"],
                "oracle.start",
                json!({"fresh":true,"contact":"alice"}),
            ),
            (vec!["ui", "show"], "state.refresh", json!({})),
            (vec!["ui", "back"], "nav.back", json!({})),
            (
                vec!["ui", "press", "Send", "--surface", "chat"],
                "ui.row_open",
                json!({"row":"Send","surface":"chat"}),
            ),
            (
                vec!["ui", "switch", "Haptics", "off"],
                "ui.row_toggle",
                json!({"row":"Haptics","on":false}),
            ),
            (
                vec!["ui", "type", "Name", "--", "--Ada"],
                "ui.row_write",
                json!({"row":"Name","text":"--Ada"}),
            ),
            (
                vec!["ui", "menu", "ada", "Mute"],
                "ui.row_menu",
                json!({"row":"ada","title":"Mute"}),
            ),
            (vec!["ui", "scroll", "up"], "ui.scroll", json!({"delta":-1})),
            (
                vec!["do", "custom", "--params", r#"{"a":1}"#],
                "custom",
                json!({"a":1}),
            ),
        ] {
            assert_eq!(action(&words).unwrap(), (name.into(), params), "{words:?}");
        }
        assert!(action(&["ui", "switch", "Haptics", "maybe"]).is_err());
        assert!(action(&["patch", "false"]).is_err());
        assert!(action(&["audio", "speed", "NaN"]).is_err());
        assert!(action(&["nav", "chats", "--typo"]).is_err());
    }
}

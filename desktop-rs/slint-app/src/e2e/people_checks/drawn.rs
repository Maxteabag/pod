//! What somebody shares is really drawn. This walk alone has a display of its
//! own, where the web view of the side panel stands, and looks at what is on
//! it. A page, a film and a recording are made in both kinds of chat and
//! opened by the same press on their card. A page that bob wrote opens its
//! link after a click, makes room while bob calls, leaves the keys for that
//! call to the app, and is gone once it is not the person's to read.

use std::ops::Range;

use slint::ComponentHandle;

use super::calls::{does, enter, is_on_stage, rings, signs, talks};
use super::things::{card, elsewhere, is_open, make, size};
use super::versions::{sent, taken};
use super::*;
use crate::e2e::canvas_media::{PLAY, forget_probe, probed};
use crate::{ArtifactBridge, ArtifactPanelBridge, StageBridge, artifact_panel, commands, panel_webview, people_view};

const PAGE: &str = "Season in colors";
const FILM: &str = "shore.webm";
const SOUND: &str = "round.wav";
const TONIGHT: &str = "Tonight in colors";
const LINK: &str = "https://notes.example.test/fish";

type Color = [u8; 3];
/// A script gives the upper half of a page this color.
const UPPER: Color = [10, 125, 50];
/// The lower half is a link.
const LOWER: Color = [20, 60, 160];
/// The film has nothing else in it.
const SHORE: Color = [210, 105, 30];

fn colors() -> String {
    format!(
        "<style>html,body{{margin:0;height:100%}}#upper,a{{display:block;height:50%}}a{{background:rgb({}, {}, {})}}</style>\
         <div id=upper></div><a href=\"{LINK}\"></a><script>document.getElementById('upper').style.background = 'rgb({}, {}, {})'</script>",
        LOWER[0], LOWER[1], LOWER[2], UPPER[0], UPPER[1], UPPER[2]
    )
}

fn all() -> Vec<Value> {
    let one = |title: &str, url: &str, mime: &str, name: &str| {
        json!({"type": "file", "title": title, "url": url, "mime_type": mime, "file_name": name, "size_bytes": size(url)})
    };
    vec![
        json!({"type": "html_form", "title": PAGE, "summary": "Read only.", "version": 1, "read_only": true, "content": colors(),
            "answer_schema": {"type": "object", "properties": {}}}),
        one("The shore", "/media/shore-webm", "video/webm", FILM),
        one("A round", "/media/v1-wav", "audio/wav", SOUND),
    ]
}

/// What is on the display.
struct Display {
    wide: usize,
    high: usize,
    /// Of one line, in bytes.
    long: usize,
    lines: Vec<u8>,
}

impl Display {
    /// One pixel of so many is looked at, across and down.
    const EACH: usize = 4;

    /// The file in which the display keeps its picture: numbers about it, the
    /// names of colors, then line after line.
    fn now() -> Option<Self> {
        let mut all = std::fs::read(std::env::var_os("CLARP_TEST_DISPLAY")?).ok()?;
        let number = |at: usize| Some(u32::from_be_bytes(all.get(at * 4..at * 4 + 4)?.try_into().ok()?) as usize);
        let (begins, wide, high, long) = (number(0)? + number(19)? * 12, number(4)?, number(5)?, number(12)?);
        (all.len() >= begins + long * high && long >= wide * 4).then(|| Self { wide, high, long, lines: all.split_off(begins) })
    }

    fn at(&self, x: usize, y: usize) -> Color {
        let at = y * self.long + x * 4;
        [self.lines[at + 2], self.lines[at + 1], self.lines[at]]
    }

    /// How many of the pixels that are looked at have this color, and where
    /// the middle of them is.
    fn of(&self, color: Color) -> (usize, (usize, usize)) {
        self.within(color, (0..self.wide, 0..self.high))
    }

    /// The same in a part of the display.
    fn within(&self, color: Color, (columns, rows): (Range<usize>, Range<usize>)) -> (usize, (usize, usize)) {
        let near = |one: Color| one.iter().zip(color).all(|(a, b)| a.abs_diff(b) <= 14);
        let (mut found, mut across, mut down) = (0, 0, 0);
        for y in rows.step_by(Self::EACH) {
            for x in columns.clone().step_by(Self::EACH).filter(|x| near(self.at(*x, y))) {
                (found, across, down) = (found + 1, across + x, down + y);
            }
        }
        (found, (across / found.max(1), down / found.max(1)))
    }

    fn save(&self, path: &str) {
        let picture = image::RgbImage::from_fn(self.wide as u32, self.high as u32, |x, y| image::Rgb(self.at(x as usize, y as usize)));
        check(picture.save(path).is_ok(), &format!("the display is saved as {path}"));
    }
}

/// How much of the display each of these colors has.
fn shares(colors: &[Color]) -> Vec<usize> {
    Display::now().map(|display| colors.iter().map(|color| display.of(*color).0).collect()).unwrap_or_default()
}

/// More than a button or a picture in a list could have.
fn is_drawn(colors: &[Color]) -> bool {
    let shares = shares(colors);
    !shares.is_empty() && shares.iter().all(|share| *share > 1_200)
}

fn nothing_of(colors: &[Color]) -> bool {
    let shares = shares(colors);
    !shares.is_empty() && shares.iter().all(|share| *share < 20)
}

fn keep(out: &str, name: &str) {
    if let Some(display) = Display::now() {
        display.save(&format!("{out}/drawn-{name}.png"));
    }
}

/// What there is to be seen when the walk does not get on.
pub(super) fn stuck(out: &str) {
    let (Some(display), Some(window)) = (Display::now(), crate::window()) else { return };
    let panel = window.global::<ArtifactPanelBridge>();
    let (open, active, hint) = (panel.get_open(), panel.get_webview_active(), panel.get_webview_hint());
    let shares = [UPPER, LOWER, SHORE].map(|color| display.of(color).0);
    println!("     the panel is open: {open}, its web view is there: {active} {hint:?}, the player says {}, the colors have {shares:?}", probed());
    display.save(&format!("{out}/stuck-drawn.png"));
}

/// What the display's own mouse and keyboard do.
fn by_hand(does: &[&str]) -> bool {
    std::process::Command::new("xdotool").args(does).status().is_ok_and(|done| done.success())
}

/// A click in the middle of this color. The page that has it has the keyboard
/// from then on.
fn click_on(color: Color, what: &str) {
    let (x, y) = Display::now().map(|display| display.of(color).1).unwrap_or_default();
    let clicked = by_hand(&["mousemove", &x.to_string(), &y.to_string(), "click", "1"]);
    check(clicked, &format!("{what} is clicked at {x}, {y}"));
}

/// The page has the keyboard, and this is pressed there.
fn press_there(keys: &'static str) -> Stage {
    when(format!("{keys} is pressed in the page"), |_, _| true, move |_, _| check(by_hand(&["key", keys]), "the page has the keyboard"))
}

/// The card is pressed, which is the same for what an agent made.
fn press_card(window: &AppWindow, title: &str) {
    let card = card(window, title).unwrap_or_default();
    check(!card.action.is_empty(), &format!("{title} can be opened"));
    // What the player before this one said of itself does not count.
    forget_probe();
    window.global::<ArtifactBridge>().invoke_open(card.id);
}

fn close(app: &App, window: &AppWindow) {
    artifact_panel::close(app, window);
}

pub(super) fn walk(out: &str) -> Vec<Stage> {
    let mut steps = vec![everybody(|_, window| {
        // Nobody else gives a window its place on this display.
        window.window().set_size(slint::PhysicalSize::new(1280, 800));
        window.window().set_position(slint::PhysicalPosition::new(0, 0));
        check(panel_webview::is_supported(window), "this window can have a web view");
    })];
    for side in Side::BOTH {
        steps.push(make(side, all));
        steps.push(when(format!("{side:?}: the chat is asked for"), |_, _| true, move |app, _| people_view::put_in_front(app, &side.chat())));
        for part in [page(side, out), film(side, out), sound(side)] {
            steps.extend(part);
        }
    }
    steps.extend(called(out));
    steps.push(when("bob takes the page back", |_, window| is_open(window) && is_drawn(&[UPPER, LOWER]), |_, _| taken()));
    steps.push(gone(out));
    steps
}

fn page(side: Side, out: &str) -> Vec<Stage> {
    let (drawn, name) = (out.to_owned(), format!("page-{side:?}").to_lowercase());
    vec![
        when(format!("{side:?}: the chat has the page"), |_, window| card(window, PAGE).is_some(), |_, window| {
            // Its pointer is drawn too, and would cover some of the page.
            check(by_hand(&["mousemove", "2", "2"]), "the mouse is out of the way");
            press_card(window, PAGE);
        }),
        when(format!("{side:?}: the page is drawn on the side panel"), |_, window| is_open(window) && is_drawn(&[UPPER, LOWER]), move |_, window| {
            check(window.global::<ArtifactPanelBridge>().get_webview_active() && panel_webview::is_alive(), "by its web view");
            same("how much of the display the page has", json!(shares(&[UPPER, LOWER])));
            keep(&drawn, &name);
            click_on(LOWER, "the link");
        }),
        when(format!("{side:?}: the click opens the link in the browser"), move |_, _| {
            // The agent's page has done that before.
            elsewhere().iter().filter(|url| *url == LINK).count() == if side == Side::Agent { 1 } else { 2 }
        }, |app, window| {
            check(is_drawn(&[UPPER, LOWER]), "and the page stays where it is");
            close(app, window);
        }),
        when(format!("{side:?}: the page is gone with the panel"), |_, window| !is_open(window) && nothing_of(&[UPPER, LOWER]), |_, _| {}),
    ]
}

/// What the page with the film or the recording says of it. It is muted.
fn plays(long: f64) -> bool {
    let page = artifact_panel::test_media_page(&format!("{{ {PLAY} }}"));
    let told = probed();
    let number = |name: &str| told[name].as_f64().unwrap_or_default();
    page.is_some() && (number("duration") - long).abs() < 0.3 && number("position") > 0.3 && number("error") == 0.0
}

fn film(side: Side, out: &str) -> Vec<Stage> {
    let (drawn, name) = (out.to_owned(), format!("film-{side:?}").to_lowercase());
    vec![
        when(format!("{side:?}: the chat has the film"), |_, window| card(window, FILM).is_some(), |_, window| press_card(window, FILM)),
        when(format!("{side:?}: the film plays on the side panel"), |_, window| is_open(window) && plays(3.0) && is_drawn(&[SHORE]), move |app, window| {
            same("how wide the film is", probed()["width"].clone());
            keep(&drawn, &name);
            read_in_parts(side, FILM);
            close(app, window);
        }),
    ]
}

fn sound(side: Side) -> Vec<Stage> {
    vec![
        when(format!("{side:?}: the chat has the recording"), |_, window| card(window, SOUND).is_some() && !is_open(window), |_, window| press_card(window, SOUND)),
        when(format!("{side:?}: the recording plays on the side panel"), |_, window| is_open(window) && plays(2.0), move |app, window| {
            check(probed()["width"].as_f64().unwrap_or_default() == 0.0, "there is nothing to be seen in it");
            read_in_parts(side, SOUND);
            close(app, window);
        }),
        when(format!("{side:?}: the player is gone with the panel"), |_, window| !is_open(window) && artifact_panel::test_media_page("0").is_none(), |_, _| {}),
    ]
}

/// The app reads it, with its own sign-in, as the player asks for it. The
/// page of the player knows neither the one nor the other.
fn read_in_parts(side: Side, name: &str) {
    let page = artifact_panel::test_media_page("0").unwrap_or_default();
    check(page.starts_with("http://127.0.0.1:") && !page.contains("access-") && !page.contains("/v1/"), &format!("{name}: its player has an address of this computer, and no more: {page}"));
    if side == Side::Person {
        let begins = |entry: &Value, what: &str, with: &str| entry[what].as_str().is_some_and(|told| told.starts_with(with));
        let parts = asked("alpha").iter().any(|entry| begins(entry, "path", "/v1/media/") && begins(entry, "range", "bytes="));
        check(parts, &format!("{name}: org-alpha gives it in parts"));
    }
}

/// The page fills the window, or stands beside the chat.
fn fill(window: &AppWindow, whole: bool) {
    let panel = window.global::<ArtifactPanelBridge>();
    panel.set_fullscreen(whole);
    panel.invoke_fullscreen_changed(whole);
}

/// The page fills the window, whatever room calls leave it.
fn fills(window: &AppWindow) -> bool {
    // Beside the chat it has less than half of the window.
    artifact_panel::is_fullscreen(window) && shares(&[UPPER, LOWER]).iter().sum::<usize>() > 1_280 * 800 / 2 / Display::EACH.pow(2)
}

/// The bar and the cards of calls stand somewhere, and nothing of the page
/// is there.
fn is_clear(window: &AppWindow) -> bool {
    let (place, scale) = (window.global::<StageBridge>().get_layer(), window.window().scale_factor());
    let part = |from: f32, long: f32| (from * scale) as usize..((from + long) * scale) as usize;
    place.height > 0.0 && Display::now().is_some_and(|display| {
        [UPPER, LOWER].iter().all(|color| display.within(*color, (part(place.x, place.width), part(place.y, place.height))).0 == 0)
    })
}

/// bob calls while a page fills the window, and both are told that the call
/// is written down. The web view is drawn over everything in the window, so
/// it has to make room.
fn called(out: &str) -> Vec<Stage> {
    let (ringing, talking) = (out.to_owned(), out.to_owned());
    vec![
        when("bob shares one more page", |_, window| !is_open(window), |_, _| {
            org_does("alpha", "call_rules", json!({"standing": {"alice": "always", "bob": "always"}}));
            sent(json!({"title": TONIGHT, "artifact_kind": "html_form", "content_type": "text/html", "content": colors()}), "And tonight");
        }),
        when("the chat has it", |_, window| card(window, TONIGHT).is_some(), |_, window| press_card(window, TONIGHT)),
        when("it is drawn too", |_, window| is_open(window) && is_drawn(&[UPPER, LOWER]), |_, window| fill(window, true)),
        when("it fills the window", |_, window| fills(window), |_, _| {
            does("bob", "start");
        }),
        when("bob calls, and the whole card can be seen over the page", |app, window| drawn(&rings(app)).is_some() && is_clear(window) && fills(window), move |_, window| {
            check(!panel_webview::hides_calls(window), "the app knows that it can");
            keep(&ringing, "page-while-it-rings");
            click_on(UPPER, "the page");
        }),
        press_there("ctrl+alt+y"),
        when("the call is answered, and its page is there and not behind the other", |_, window| is_on_stage(window) && !artifact_panel::is_fullscreen(window), |_, _| enter()),
        when("the sign is seen there", |_, window| talks(window) && drawn("call-sign:stage").is_some() && signs() == [true], |app, window| {
            commands::run(app, window, "chats");
        }),
        when("the page is beside the chat again", |_, window| window.get_surface() == "chats" && is_open(window) && is_drawn(&[UPPER, LOWER]), |_, window| fill(window, true)),
        when("the bar with the sign can be seen over it", |_, window| drawn("call-sign:bar").is_some() && is_clear(window) && fills(window), move |_, _| {
            check(signs() == [true], &format!("nobody was told that it went: {:?}", signs()));
            keep(&talking, "page-during-a-call");
            click_on(UPPER, "the page");
        }),
        press_there("ctrl+alt+k"),
        when("the call is over, and the page has the whole room again", |_, window| window.global::<StageBridge>().get_layer().height == 0.0 && fills(window), |_, window| fill(window, false)),
    ]
}

fn gone(out: &str) -> Stage {
    let out = out.to_owned();
    when("nothing of it is on the display", |_, window| !is_open(window) && nothing_of(&[UPPER, LOWER]), move |_, _| {
        check(!panel_webview::is_alive(), "the web view is gone");
        keep(&out, "taken-back");
    })
}

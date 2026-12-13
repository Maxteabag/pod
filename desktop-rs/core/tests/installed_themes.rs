//! Exercise normal config discovery in fresh processes without changing the
//! test runner's environment or sharing its lazily initialized theme catalog.
use clarp_core::{dirs, prefs, reading_theme as reading, settings::Settings};
use serde_json::{Value, json};
use std::{env, fs, process::Command};

const PASS: &str = "CLARP_TEST_THEME_PASS";
const DARK: &str = "test-slate-dark";
const LIGHT: &str = "test-slate-light";

#[test]
fn installed_themes_and_studio_survive_restarts_independently() {
    if let Ok(pass) = env::var(PASS) {
        session(&pass);
        return;
    }
    let home = env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    fs::create_dir(&home).unwrap();
    for pass in ["install", "restart", "removed"] {
        let output = Command::new(env::current_exe().unwrap())
            .env("XDG_CONFIG_HOME", &home)
            .env(PASS, pass)
            .args([
                "--exact",
                "installed_themes_and_studio_survive_restarts_independently",
                "--nocapture",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{pass}: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
    }
    fs::remove_dir_all(home).unwrap();
}

fn session(pass: &str) {
    let config = dirs::app_config_dir().unwrap();
    let folder = config.join("themes");
    let file = folder.join("slate.json");
    let mut settings = Settings::at(config.join("settings.json"));
    reading::restore(settings.get(reading::CUSTOM_KEY)).unwrap();
    if pass == "install" {
        fs::create_dir_all(&folder).unwrap();
        let mut dark = json!(reading::theme("terminal"));
        dark["id"] = json!(DARK);
        dark["label"] = json!("Custom");
        let mut light = json!(reading::theme("swiss-editorial"));
        light["id"] = json!(LIGHT);
        light["label"] = json!("Test Slate Light");
        fs::write(&file, json!([dark, light]).to_string()).unwrap();
        let ids: Vec<_> = reading::options()
            .into_iter()
            .map(|t| t["id"].clone())
            .collect();
        assert!(ids.ends_with(&[json!(DARK), json!(LIGHT)]));
        assert_eq!(ids.len(), reading::themes().len() + 2);
        assert!(prefs::set_text(&mut settings, "readingtheme", reading::CUSTOM_ID).is_err());
        let mut snapshot = settings.studio_snapshot();
        settings
            .apply_studio(&json!(reading::theme("paper")), &mut snapshot, false)
            .unwrap();
        prefs::set_text(&mut settings, "readingtheme", DARK).unwrap();
        prefs::set_text(&mut settings, "fontsize", "18").unwrap();
    }
    assert_eq!(reading::effective(reading::CUSTOM_ID)["label"], "Paper");
    if pass == "removed" {
        assert_eq!(settings.get(prefs::THEME_KEY), Some(&json!(LIGHT)));
        assert_eq!(prefs::theme_of(&settings), reading::default_theme_id());
        assert_eq!(
            reading::paint(LIGHT),
            reading::paint(reading::default_theme_id())
        );
        assert_eq!(
            reading::grammar(LIGHT),
            reading::grammar(reading::default_theme_id())
        );
        assert_eq!(reading::effective(DARK)["id"], reading::default_theme_id());
        settings.set(prefs::INTERACTION_MODE_KEY, "keyboard");
        assert_eq!(prefs::theme_of(&settings), "terminal");
        assert!(
            prefs::problems(&settings)
                .iter()
                .any(|line| line.contains(LIGHT) && line.contains("Terminal"))
        );
        return;
    }
    assert_eq!(prefs::theme_of(&settings), DARK);
    assert_eq!(prefs::number_of(&settings, "fontsize"), 18.0);
    assert_eq!(prefs::export(&settings)[prefs::THEME_KEY], DARK);
    let choices = &prefs::schema()["properties"][prefs::THEME_KEY]["enum"];
    assert!(choices.as_array().unwrap().ends_with(&[
        json!(DARK),
        json!(LIGHT),
        json!(reading::CUSTOM_ID)
    ]));
    assert!(prefs::problems(&settings).is_empty());
    for (id, base, light) in [(DARK, "terminal", false), (LIGHT, "swiss-editorial", true)] {
        assert_eq!(reading::normalized_theme_id(id), id);
        assert_eq!(reading::style(id, |_| true)["light"], light);
        assert_eq!(reading::grammar(id), reading::grammar(base));
        assert_eq!(reading::paint(id), reading::paint(base));
    }
    if pass == "restart" {
        // An installed label must not hijack the reserved Studio id.
        prefs::set_text(&mut settings, "readingtheme", reading::CUSTOM_ID).unwrap();
        assert_eq!(prefs::theme_of(&settings), reading::CUSTOM_ID);
        prefs::set_text(&mut settings, "readingtheme", LIGHT).unwrap();
        assert_eq!(prefs::theme_of(&settings), LIGHT);
        assert_eq!(prefs::number_of(&settings, "fontsize"), 16.0);
        assert_eq!(prefs::number_of(&settings, "radius"), 0.0);
        assert_eq!(
            settings.get(prefs::THEME_KEY).and_then(Value::as_str),
            Some(LIGHT)
        );
        fs::remove_file(file).unwrap();
    }
}

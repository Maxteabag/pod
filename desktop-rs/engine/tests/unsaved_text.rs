//! What somebody wrote in an artifact's text and has not saved yet: it is
//! there again after a restart, and goes with the organization it is from.

use std::path::PathBuf;

use clarp_core::chat_key::{ChatKey, UserId};
use clarp_core::org_client::OrgKey;
use clarp_core::settings::Settings;
use clarp_engine::{Config, Engine, TextOf, Unsaved};

/// A folder of its own, gone with the test.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("unsaved-text-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    /// The app, started again with what it had saved. There is no Host.
    fn app(&self) -> Engine {
        let config = Config {
            base_url: "http://127.0.0.1:1".into(),
            token: "probe-token".into(),
            settings: Settings::at(self.0.join("settings.json")),
            workspace_store: None,
            keyring: false,
            transcript_cache: None,
            form_events: None,
        };
        Engine::new(config, || {}).unwrap()
    }

    fn saved(&self) -> String {
        std::fs::read_to_string(self.0.join("settings.json")).unwrap_or_default()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn written(text: &str, base: u64) -> Unsaved {
    Unsaved { text: text.to_owned(), base, clash: false }
}

fn org(name: &str) -> OrgKey {
    OrgKey::new(name, &format!("https://{name}.example.test"))
}

fn own(id: &str) -> TextOf {
    TextOf::own("clarp-server-1", id)
}

fn shared(org: &OrgKey, id: &str) -> TextOf {
    TextOf::shared(org, &UserId::new("usr_alice").unwrap(), id)
}

#[test]
fn what_was_written_and_not_saved_is_there_after_a_restart() {
    let folder = Folder::new("restart");
    let (plan, notes, page) = (own("plan"), own("notes"), shared(&org("org-alpha"), "plan"));
    let clash = Unsaved { clash: true, ..written("# Plan\n\nMine.\n", 7) };
    {
        let mut app = folder.app();
        assert_eq!(app.unsaved_text(&plan), None);
        app.keep_unsaved_text(&plan, Some(written("# Pl", 3)));
        app.keep_unsaved_text(&plan, Some(written("# Plan", 3)));
        app.keep_unsaved_text(&page, Some(clash.clone()));
        // Somebody took every word away: that is something they wrote too.
        app.keep_unsaved_text(&notes, Some(written("", 1)));
        assert_eq!(app.unsaved_text(&plan), Some(written("# Plan", 3)), "what was written last counts at once");
    }
    {
        let mut app = folder.app();
        assert_eq!(app.unsaved_text(&plan), Some(written("# Plan", 3)));
        assert_eq!(app.unsaved_text(&notes), Some(written("", 1)));
        assert_eq!(app.unsaved_text(&page), Some(clash), "the same name elsewhere is another text");
        app.keep_unsaved_text(&plan, None);
        assert_eq!(app.unsaved_text(&plan), None, "it was saved");
    }
    let app = folder.app();
    assert_eq!((app.unsaved_text(&plan), app.unsaved_text(&notes)), (None, Some(written("", 1))));
}

#[test]
fn what_was_written_in_an_organizations_text_goes_with_the_organization() {
    let folder = Folder::new("left");
    let (alpha, beta) = (org("org-alpha"), org("org-beta"));
    let (saved, waiting, namesake, mine) = (shared(&alpha, "plan"), shared(&alpha, "notes"), shared(&beta, "plan"), own("plan"));
    let bob = ChatKey::Teammate { org: alpha.clone(), user: UserId::new("usr_bob").unwrap() };
    for left in [true, false] {
        {
            let mut app = folder.app();
            for text in [&saved, &namesake, &mine] {
                app.keep_unsaved_text(text, Some(written("marker words", 2)));
            }
            app.set_draft(&bob, "not sent yet");
        }
        let mut app = folder.app();
        app.keep_unsaved_text(&waiting, Some(written("marker words", 2)));
        // Most of a text is what others wrote, so it does not stay where
        // nobody is signed in. Words for a teammate do until the person leaves.
        if left { app.forget_drafts_of(&alpha) } else { app.forget_texts_of(&alpha) }
        assert_eq!((app.unsaved_text(&saved), app.unsaved_text(&waiting)), (None, None));
        assert!(app.unsaved_text(&namesake).is_some() && app.unsaved_text(&mine).is_some());
        assert_eq!(app.draft(&bob).is_empty(), left);
        drop(app);
        assert_eq!(folder.saved().matches("marker words").count(), 2, "nothing of it is left on the disk");
    }
    let names = ["org-alpha", "org-beta", "usr_alice", "plan", "notes"];
    assert!(!names.iter().any(|name| folder.saved().contains(name)), "nobody is named in the file");
}

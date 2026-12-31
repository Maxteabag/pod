//! Ports of tst_native_core::paneTreeSplitsClosesNavigatesAndZooms and
//! paneWorkspacePersistenceIsAsyncAndConflictSafe (the async half runs in the
//! Qt adapter; here writes are flushed synchronously).

use clarp_core::chat_key::Session;
use clarp_core::panes::{Content, FileWorkspaceStore, PaneTree, WorkspaceStore};
use serde_json::{Value, json};

fn session_of(pane: &PaneTree) -> String {
    pane.active_session().to_string()
}

fn chat(session: &str) -> Session {
    Session::new(session)
}

#[test]
fn pane_tree_splits_closes_navigates_and_zooms() {
    let mut panes = PaneTree::new();
    panes.set_active_chat(&chat("rachel"));
    let first = panes.active_pane_id().to_owned();
    assert_eq!((panes.pane_count(), session_of(&panes).as_str()), (1, "rachel"));

    panes.split_active("vertical", &chat("bella"));
    assert_eq!((panes.pane_count(), session_of(&panes).as_str()), (2, "bella"));
    assert_eq!(panes.root_node()["direction"], "vertical");
    panes.split_active("horizontal", &chat("adam"));
    assert_eq!((panes.pane_count(), session_of(&panes).as_str()), (3, "adam"));
    panes.navigate("left");
    assert_eq!(session_of(&panes), "rachel");

    // Complete a 2x2 grid. Directional movement follows the rendered
    // rectangles and stops at the outer edge rather than wrapping.
    panes.split_active("horizontal", &chat("omar"));
    assert_eq!((panes.pane_count(), session_of(&panes).as_str()), (4, "omar"));
    for (direction, expected) in [("right", "adam"), ("up", "bella"), ("left", "rachel"), ("left", "rachel")] {
        panes.navigate(direction);
        assert_eq!(session_of(&panes), expected, "after {direction}");
    }

    panes.toggle_zoom();
    assert_eq!(panes.zoomed_pane_id(), panes.active_pane_id());
    assert_eq!(panes.display_root()["kind"], "leaf");
    panes.navigate("down");
    assert_eq!(session_of(&panes), "omar");
    assert_eq!(panes.zoomed_pane_id(), panes.active_pane_id());
    panes.toggle_zoom();
    assert!(panes.zoomed_pane_id().is_empty());

    panes.close_pane(&first);
    assert_eq!(panes.pane_count(), 3);
    panes.equalize();
    panes.resize_active(0.1);
    let ratio = panes.root_node()["ratio"].as_f64().unwrap();
    assert!((0.15..=0.85).contains(&ratio));

    let mut grid = PaneTree::new();
    grid.set_active_chat(&chat("root"));
    grid.split_active("vertical", &chat("right"));
    grid.split_active("horizontal", &chat("right-bottom"));
    grid.navigate("left");
    grid.split_active("horizontal", &chat("left-bottom"));
    for pass in [("vertical", "column"), ("horizontal", "row")] {
        let ids: Vec<String> = grid.pane_layout().iter().map(|p| p.id.clone()).collect();
        for id in ids {
            grid.focus_pane(&id);
            grid.split_active(pass.0, &chat(pass.1));
        }
    }
    assert_eq!(grid.pane_count(), 16);
    let pane_at = |grid: &PaneTree, column: f64, row: f64| {
        let (tx, ty) = ((column + 0.5) / 4.0, (row + 0.5) / 4.0);
        grid.pane_layout()
            .iter()
            .map(|p| {
                let cx = p.x + p.width / 2.0;
                let cy = p.y + p.height / 2.0;
                ((cx - tx).abs() + (cy - ty).abs(), p.id.clone())
            })
            .min_by(|a, b| a.0.partial_cmp(&b.0).unwrap())
            .unwrap()
            .1
    };
    let start = pane_at(&grid, 1.0, 1.0);
    grid.focus_pane(&start);
    for (direction, column, row) in [("right", 2.0, 1.0), ("down", 2.0, 2.0), ("left", 1.0, 2.0)] {
        grid.navigate(direction);
        assert_eq!(grid.active_pane_id(), pane_at(&grid, column, row), "after {direction}");
    }

    let mut irregular = PaneTree::new();
    irregular.set_active_chat(&chat("top-left"));
    irregular.split_active("horizontal", &chat("bottom"));
    let bottom = irregular.active_pane_id().to_owned();
    irregular.navigate("up");
    irregular.split_active("vertical", &chat("top-right"));
    irregular.focus_pane(&bottom);
    irregular.navigate("right");
    assert_eq!(irregular.active_pane_id(), bottom);
    irregular.navigate("left");
    assert_eq!(irregular.active_pane_id(), bottom);
}

#[test]
fn prev_and_next_cycle_and_workspaces_switch() {
    let mut panes = PaneTree::new();
    panes.set_active_chat(&chat("a"));
    panes.split_active("vertical", &chat("b"));
    panes.navigate("next");
    assert_eq!(panes.active_session(), "a");
    panes.navigate("prev");
    assert_eq!(panes.active_session(), "b");

    let main = panes.active_workspace().to_owned();
    panes.create_workspace("  Review  ");
    let review = panes.active_workspace().to_owned();
    assert_eq!(panes.pane_count(), 1);
    assert!(panes.workspaces().iter().any(|w| w["name"] == "Review"));
    // Hidden workspaces keep their panes in the view layout, not shown.
    let hidden = panes.view_layout().iter().filter(|p| !p.shown).count();
    assert_eq!(hidden, 2);
    panes.switch_workspace(&main);
    assert_eq!(panes.pane_count(), 2);
    assert_eq!(panes.active_session(), "b");
    panes.move_active_to_workspace(&review);
    assert_eq!(panes.active_workspace(), review);
    assert_eq!(panes.active_session(), "b");
    assert_eq!(panes.pane_count(), 2, "moved into the review workspace's split");
}

#[test]
fn a_workspace_closes_to_its_neighbour_but_the_last_stays() {
    let mut panes = PaneTree::new();
    panes.set_active_chat(&chat("a"));
    let main = panes.active_workspace().to_owned();
    panes.close_workspace(&main);
    assert_eq!(panes.workspaces().len(), 1, "the last workspace stays");
    panes.create_workspace("Review");
    let review = panes.active_workspace().to_owned();
    panes.set_active_chat(&chat("b"));
    panes.split_active("vertical", &chat("c"));
    panes.switch_workspace(&main);
    // Closing a hidden one leaves the active alone.
    panes.close_workspace(&review);
    assert_eq!(panes.workspaces().len(), 1);
    assert_eq!(panes.active_workspace(), main);
    assert_eq!(panes.active_session(), "a");
    // Closing the active one opens a neighbour with its layout.
    panes.create_workspace("Second");
    let second = panes.active_workspace().to_owned();
    panes.close_workspace(&second);
    assert_eq!(panes.workspaces().len(), 1);
    assert_eq!(panes.active_workspace(), main);
    assert_eq!(panes.active_session(), "a");
    assert!(panes.view_layout().iter().all(|p| p.shown), "no hidden panes of a closed workspace remain");
}

#[test]
fn saved_state_round_trips_and_rejects_malformed_trees() {
    let mut panes = PaneTree::new();
    panes.set_active_chat(&chat("a"));
    panes.split_active("horizontal", &chat("b"));
    panes.toggle_zoom();
    let state = panes.save_state();
    let mut restored = PaneTree::new();
    assert!(restored.load_state(&state));
    assert_eq!(restored.root_node(), panes.root_node());
    assert_eq!(restored.zoomed_pane_id(), panes.zoomed_pane_id());
    // New ids continue past the restored ones.
    restored.split_active("vertical", &chat("c"));
    assert!(!state["root"].to_string().contains(restored.active_pane_id()));

    let bad = |root: Value, active: &str| {
        json!({"root": root, "activePaneId": active}).as_object().cloned().unwrap()
    };
    let mut target = PaneTree::new();
    assert!(!target.load_state(&bad(json!({"id": "nope", "kind": "leaf"}), "nope")));
    assert!(!target.load_state(&bad(json!({"id": "pane-1", "kind": "leaf"}), "pane-2")));
    let duplicate = json!({"id": "split-1", "kind": "split", "first": {"id": "pane-1", "kind": "leaf"},
                           "second": {"id": "pane-1", "kind": "leaf"}});
    assert!(!target.load_state(&bad(duplicate, "pane-1")));
    let mut deep = json!({"id": "pane-99", "kind": "leaf"});
    for i in 0..9 {
        deep = json!({"id": format!("split-{i}"), "kind": "split", "first": deep, "second": {"id": format!("pane-{}", 50 + i), "kind": "leaf"}});
    }
    assert!(!target.load_state(&bad(deep, "pane-99")), "deeper than 8 levels is rejected");
}

fn temp_store() -> (FileWorkspaceStore, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("clarp-panes-{}", uuid_like()));
    (FileWorkspaceStore::new(dir.join("workspaces.json")), dir)
}

/// Unique per test: macOS's clock moves in microseconds, so two tests
/// starting together got one folder and one's cleanup removed the other's.
fn uuid_like() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{}-{}-{n}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())
}

fn saved_session(encoded: &str) -> String {
    let document: Value = serde_json::from_str(encoded).unwrap_or(Value::Null);
    let active = document["active"].as_str().unwrap_or_default().to_owned();
    document["states"][active]["root"]["session"].as_str().unwrap_or_default().to_owned()
}

#[test]
fn pane_workspace_persistence_is_conflict_safe() {
    let (store, dir) = temp_store();
    {
        let mut first = PaneTree::persisted(&store, true);
        first.set_active_chat(&chat("scoped-alpha"));
        first.create_workspace("Scoped review");
        first.set_active_chat(&chat("scoped-beta"));
        first.flush_writes(&store);
    }
    {
        let second = PaneTree::persisted(&store, true);
        assert_eq!(second.workspaces().len(), 2);
        assert_eq!(saved_session(&store.read_collection()), "scoped-beta");
        assert_eq!(second.active_session(), "scoped-beta");
        let empty = PaneTree::persisted(&store, false);
        assert_eq!(empty.workspaces().len(), 1, "an empty startup does not restore");
    }
    std::fs::remove_dir_all(&dir).unwrap();

    let mut panes = PaneTree::persisted(&store, true);
    panes.set_active_chat(&chat("alpha"));
    panes.flush_writes(&store);
    assert_eq!(saved_session(&store.read_collection()), "alpha");
    assert!(panes.workspace_save_warning().is_empty());

    let external = json!({"version": 1, "active": "workspace-1", "names": {"workspace-1": "Other window"},
        "states": {"workspace-1": {"activePaneId": "pane-1",
            "root": {"id": "pane-1", "kind": "leaf", "session": "external"}}}}).to_string();
    store.set_collection(&external).unwrap();

    panes.set_active_chat(&chat("beta"));
    panes.flush_writes(&store);
    assert!(panes.workspace_save_warning().contains("recovery"), "{}", panes.workspace_save_warning());
    assert!(panes.take_signals().contains(&clarp_core::panes::Signal::WorkspaceSaveWarningChanged));
    assert_eq!(saved_session(&store.read_collection()), "external");
    let recovery = store.recovery();
    assert_eq!(recovery.len(), 1);
    assert_eq!(saved_session(recovery.values().next().unwrap().as_str().unwrap()), "beta");

    panes.save_workspace_layout_instead();
    panes.flush_writes(&store);
    assert_eq!(saved_session(&store.read_collection()), "beta");
    assert!(panes.workspace_save_warning().is_empty());
    assert!(store.recovery().is_empty(), "a successful save drops the recovery copy");

    // A held lock keeps the layout in recovery instead of overwriting.
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .open(dir.join("workspaces.json.workspace-save.held"))
        .unwrap();
    lock.lock().unwrap();
    panes.set_active_chat(&chat("gamma"));
    panes.flush_writes(&store);
    assert_eq!(saved_session(&store.read_collection()), "beta");
    assert!(panes.workspace_save_warning().contains("recovery"));
    assert_eq!(saved_session(store.recovery().values().next().unwrap().as_str().unwrap()), "gamma");
    // A holder that ended without tidying up leaves its file, and that alone
    // never stops a layout from being saved.
    drop(lock);
    assert!(dir.join("workspaces.json.workspace-save.held").exists());
    std::fs::write(dir.join("workspaces.json.workspace-save.lock"), "").unwrap();
    panes.set_active_chat(&chat("delta"));
    panes.flush_writes(&store);
    assert_eq!(saved_session(&store.read_collection()), "delta");
    assert!(panes.workspace_save_warning().is_empty(), "{}", panes.workspace_save_warning());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_queued_layout_replaces_an_older_one_while_a_write_is_in_flight() {
    let (store, dir) = temp_store();
    let mut panes = PaneTree::persisted(&store, true);
    panes.set_active_chat(&chat("one"));
    let first = panes.next_write().expect("a write is queued");
    assert!(panes.next_write().is_none(), "one write at a time");
    panes.set_active_chat(&chat("two"));
    panes.set_active_chat(&chat("three"));
    let result = store.write(&first);
    panes.finish_write(&result);
    let second = panes.next_write().expect("the newest layout is queued");
    assert_eq!(saved_session(&second.encoded), "three");
    assert_eq!(second.expected_collection, first.encoded, "expects what it just wrote");
    panes.finish_write(&store.write(&second));
    assert_eq!(saved_session(&store.read_collection()), "three");
    assert!(panes.workspace_save_warning().is_empty());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn dismissing_a_layout_conflict_accepts_the_newer_layout_and_saves_normally_after() {
    let (store, dir) = temp_store();
    let mut panes = PaneTree::persisted(&store, true);
    panes.set_active_chat(&chat("alpha"));
    panes.flush_writes(&store);

    // Another window saves while this one is open (two windows for a while).
    let external = json!({"version": 1, "active": "workspace-1", "names": {"workspace-1": "Other window"},
        "states": {"workspace-1": {"activePaneId": "pane-1",
            "root": {"id": "pane-1", "kind": "leaf", "session": "external"}}}}).to_string();
    store.set_collection(&external).unwrap();
    panes.set_active_chat(&chat("beta"));
    panes.flush_writes(&store);
    assert!(!panes.workspace_save_warning().is_empty(), "the conflict is reported");
    panes.take_signals();

    // Dismissed: the warning goes, the other window's layout stays saved.
    panes.dismiss_workspace_save_warning();
    assert!(panes.workspace_save_warning().is_empty(), "{}", panes.workspace_save_warning());
    assert!(panes.take_signals().contains(&clarp_core::panes::Signal::WorkspaceSaveWarningChanged));
    panes.flush_writes(&store);
    assert_eq!(saved_session(&store.read_collection()), "external", "dismissing overwrites nothing");

    // The other window is gone: this window's next change saves as usual.
    panes.set_active_chat(&chat("gamma"));
    panes.flush_writes(&store);
    assert!(panes.workspace_save_warning().is_empty(), "no new conflict: {}", panes.workspace_save_warning());
    assert_eq!(saved_session(&store.read_collection()), "gamma");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn move_active_swaps_pane_across_neighbors_and_keeps_focus_on_moved_pane() {
    let mut panes = PaneTree::new();
    panes.set_active_chat(&chat("alpha"));
    let left_id = panes.active_pane_id().to_owned();
    panes.split_active("vertical", &chat("beta"));
    let right_id = panes.active_pane_id().to_owned();

    // Move right pane ("beta") left into alpha's slot.
    assert!(panes.move_active("left"));
    assert_eq!(panes.active_pane_id(), right_id, "focus follows the moved pane");
    let layout = panes.pane_layout();
    let beta = layout.iter().find(|p| p.id == right_id).unwrap();
    let alpha = layout.iter().find(|p| p.id == left_id).unwrap();
    assert!(beta.x < alpha.x, "beta is now on the left");

    // Moving left again at outer edge is a clean no-op.
    assert!(!panes.move_active("left"));

    // Move it back right.
    assert!(panes.move_active("right"));
    let layout = panes.pane_layout();
    let beta = layout.iter().find(|p| p.id == right_id).unwrap();
    let alpha = layout.iter().find(|p| p.id == left_id).unwrap();
    assert!(beta.x > alpha.x, "beta moved back right");
}

#[test]
fn artifact_pane_opens_to_right_of_opener_moves_and_closes_cleanly() {
    let (store, dir) = temp_store();
    let mut panes = PaneTree::persisted(&store, false);
    panes.set_active_chat(&chat("chat-a"));
    let pane_a = panes.active_pane_id().to_owned();
    panes.split_active("vertical", &chat("chat-b"));
    let pane_b = panes.active_pane_id().to_owned();

    // Focus pane_a (left) and open an artifact from it: should split directly to pane_a's right.
    panes.focus_pane(&pane_a);
    let art_id = panes.open_artifact_pane(&pane_a);
    assert!(panes.active_is_artifact());
    assert_eq!(panes.active_pane_id(), art_id);
    let layout = panes.pane_layout();
    let a_rect = layout.iter().find(|p| p.id == pane_a).unwrap();
    let art_rect = layout.iter().find(|p| p.id == art_id).unwrap();
    let b_rect = layout.iter().find(|p| p.id == pane_b).unwrap();
    assert!(art_rect.x > a_rect.x, "artifact opens to right of opener");
    assert!(art_rect.x < b_rect.x, "artifact stays beside opener, left of chat-b");

    // Artifact pane is movable just like any other pane!
    assert!(panes.move_active("right"));
    let layout = panes.pane_layout();
    let art_rect = layout.iter().find(|p| p.id == art_id).unwrap();
    let b_rect = layout.iter().find(|p| p.id == pane_b).unwrap();
    assert!(art_rect.x > b_rect.x, "artifact moved right of chat-b");

    // Ephemeral artifact panes are stripped from persisted workspaces.json.
    panes.flush_writes(&store);
    assert!(!store.read_collection().contains("artifact"), "persisted layout omits ephemeral artifact panes");

    // Closing artifact panes removes it cleanly.
    assert!(panes.close_artifact_panes());
    assert!(panes.find_artifact_pane().is_none());
    assert_eq!(panes.pane_count(), 2);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_active_artifact_names_the_chat_beside_it_to_type_in() {
    let mut panes = PaneTree::new();
    panes.set_active_chat(&chat("first"));
    let first = panes.active_pane_id().to_owned();
    assert_eq!(panes.chat_beside_artifact(), None, "it is a chat");
    panes.split_active("vertical", &chat("second"));
    let second = panes.active_pane_id().to_owned();

    panes.open_artifact_pane(&second);
    assert_eq!(panes.chat_beside_artifact(), Some(second.clone()));
    panes.focus_pane(&second);
    assert_eq!(panes.chat_beside_artifact(), None);

    // Moved to the far left, it has no chat on that side.
    panes.open_artifact_pane(&second);
    assert!(panes.move_active("left") && panes.move_active("left"));
    assert_eq!(panes.chat_beside_artifact(), Some(first));
}

#[test]
fn closing_a_zoomed_artifact_returns_to_its_own_chat() {
    for direction in ["vertical", "horizontal"] {
        let mut panes = PaneTree::new();
        panes.set_active_chat(&chat("first"));
        panes.split_active(direction, &chat("second"));
        let owner = panes.active_pane_id().to_owned();
        let layout = panes.pane_layout();
        let reader = panes.open_artifact_pane(&owner);
        panes.toggle_zoom();
        assert_eq!(panes.zoomed_pane_id(), reader);
        assert!(panes.close_artifact_panes());
        assert_eq!(panes.pane_layout(), layout);
        assert_eq!(panes.zoomed_pane_id(), "");
        assert_eq!(panes.active_pane_id(), owner);
        assert_eq!(panes.active_session(), "second");
    }
}

#[test]
fn temporary_reader_zoom_ends_after_focus_moves_but_manual_zoom_stays() {
    for manual in [false, true] {
        let mut panes = PaneTree::new();
        panes.set_active_chat(&chat("first"));
        panes.split_active("vertical", &chat("second"));
        let owner = panes.active_pane_id().to_owned();
        let reader = panes.open_artifact_pane(&owner);
        panes.zoom_compact_reader();
        assert_eq!(panes.zoomed_pane_id(), reader);
        panes.navigate("left");
        assert_eq!(panes.zoomed_pane_id(), owner);
        if manual {
            panes.toggle_zoom();
            panes.toggle_zoom();
        }
        assert!(panes.close_artifact_panes());
        assert_eq!(panes.active_pane_id(), owner);
        assert_eq!(panes.zoomed_pane_id(), if manual { owner.as_str() } else { "" });
    }
}

#[test]
fn reader_zoom_belongs_to_one_workspace_and_is_never_saved_as_chat_zoom() {
    let (store, dir) = temp_store();
    let mut panes = PaneTree::persisted(&store, false);
    let main = panes.active_workspace().to_owned();
    panes.set_active_chat(&chat("first"));
    panes.split_active("vertical", &chat("second"));
    let owner = panes.active_pane_id().to_owned();
    panes.open_artifact_pane(&owner);
    panes.zoom_compact_reader();
    panes.navigate("left");
    for hidden in [false, true] {
        if hidden {
            panes.create_workspace("Other");
            panes.set_active_chat(&chat("third"));
            panes.toggle_zoom();
        }
        panes.flush_writes(&store);
        let doc: Value = serde_json::from_str(&store.read_collection()).unwrap();
        assert_eq!(doc["states"][&main]["zoomedPaneId"], "");
        assert!(!doc["states"][&main]["root"].to_string().contains("artifact"));
    }
    let other = panes.active_workspace().to_owned();
    panes.switch_workspace(&main);
    assert_eq!(panes.zoomed_pane_id(), owner);
    assert!(panes.close_artifact_panes());
    assert_eq!(panes.zoomed_pane_id(), "");
    panes.switch_workspace(&other);
    assert_eq!(panes.zoomed_pane_id(), panes.active_pane_id());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_hidden_reader_never_replaces_a_chat_layout_on_restart() {
    for (depth, manual) in [(1, true), (8, false)] {
        let (store, dir) = temp_store();
        let mut panes = PaneTree::persisted(&store, false);
        let main = panes.active_workspace().to_owned();
        panes.set_active_chat(&chat("first"));
        for i in 0..depth {
            panes.split_active("vertical", &chat(&format!("nested-{i}")));
        }
        let layout = panes.pane_layout();
        let owner = panes.active_pane_id().to_owned();
        panes.open_artifact_pane(&owner);
        panes.zoom_compact_reader();
        if depth == 8 {
            assert!(!PaneTree::new().load_state(&panes.save_state()), "saved input keeps the depth limit");
        }
        panes.navigate("left");
        if manual {
            panes.toggle_zoom();
            panes.toggle_zoom();
        }
        panes.create_workspace("Other");
        panes.set_active_chat(&chat("remote"));
        panes.flush_writes(&store);
        let mut resumed = PaneTree::persisted(&store, true);
        assert_eq!(resumed.workspaces().len(), 2);
        assert_eq!(resumed.active_session(), "remote");
        resumed.switch_workspace(&main);
        assert!(resumed.find_artifact_pane().is_none());
        assert_eq!(resumed.active_pane_id(), owner);
        assert_eq!(resumed.zoomed_pane_id(), if manual { owner.as_str() } else { "" });
        if manual {
            resumed.toggle_zoom();
        }
        assert_eq!(resumed.pane_layout(), layout);
        panes.switch_workspace(&main);
        assert_eq!(panes.active_pane_id(), owner);
        assert!(panes.find_artifact_pane().is_some(), "the live reader survives a tab switch");
        assert!(panes.close_artifact_panes());
        assert_eq!(panes.zoomed_pane_id(), if manual { owner.as_str() } else { "" });
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn a_temporary_reader_can_swap_slots_only_if_the_saved_tree_still_fits() {
    let mut panes = PaneTree::new();
    panes.set_active_chat(&chat("start"));
    let left = panes.active_pane_id().to_owned();
    panes.split_active("vertical", &chat("right-top"));
    panes.split_active("horizontal", &chat("right-bottom"));
    panes.focus_pane(&left);
    for i in 0..7 {
        panes.split_active("vertical", &chat(&format!("chat-{i}")));
    }
    let owner = panes.active_pane_id().to_owned();
    let reader = panes.open_artifact_pane(&owner);
    let after = panes.root_node();
    assert!(!panes.move_active("right"), "collapsing the right branch cannot lift chats in the left branch");
    assert_eq!(panes.root_node(), after);
    assert_eq!(panes.active_pane_id(), reader);
    panes.split_active("horizontal", &chat("overflow"));
    assert_eq!(panes.root_node(), after);
    assert!(panes.move_active("left"), "the sibling swap keeps the same saved depth");
    assert!(panes.move_active("left"), "collapsing the parent lifts both of its deepest chats");
}

#[test]
fn moving_a_chat_cannot_turn_an_extra_reader_level_into_a_saved_split() {
    let (store, dir) = temp_store();
    let mut panes = PaneTree::persisted(&store, false);
    let main = panes.active_workspace().to_owned();
    panes.set_active_chat(&chat("first"));
    for i in 0..8 {
        panes.split_active("vertical", &chat(&format!("nested-{i}")));
    }
    let layout = panes.pane_layout();
    let owner = panes.active_pane_id().to_owned();
    panes.open_artifact_pane(&owner);
    panes.zoom_compact_reader();
    panes.create_workspace("Other");
    panes.set_active_chat(&chat("moving"));
    let from = panes.active_workspace().to_owned();
    panes.move_active_to_workspace(&main);
    assert_eq!(panes.active_workspace(), from);
    assert_eq!(panes.active_session(), "moving");
    panes.flush_writes(&store);
    let mut restored = PaneTree::persisted(&store, true);
    assert_eq!(restored.workspaces().len(), 2);
    assert_eq!(restored.active_session(), "moving");
    restored.switch_workspace(&main);
    assert_eq!(restored.pane_layout(), layout);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn move_active_and_toggle_split_flip_between_horizontal_and_vertical() {
    let mut panes = PaneTree::new();
    panes.set_active_chat(&chat("top"));
    let first_id = panes.active_pane_id().to_owned();
    panes.split_active("horizontal", &chat("bottom"));
    let second_id = panes.active_pane_id().to_owned();

    // Currently stacked top/bottom. Pressing "right" flips the horizontal split
    // into a side-by-side vertical split with the active pane on the right.
    assert!(panes.move_active("right"));
    assert_eq!(panes.active_pane_id(), second_id);
    let layout = panes.pane_layout();
    let a = layout.iter().find(|p| p.id == first_id).unwrap();
    let b = layout.iter().find(|p| p.id == second_id).unwrap();
    assert!(b.x > a.x, "bottom pane moved to right side-by-side");
    assert_eq!(a.y, b.y, "both panes now share top y");

    // Flipping back with toggle_split restores a horizontal (top/bottom) split.
    assert!(panes.toggle_split());
    let layout = panes.pane_layout();
    let a = layout.iter().find(|p| p.id == first_id).unwrap();
    let b = layout.iter().find(|p| p.id == second_id).unwrap();
    assert!(b.y > a.y, "toggle_split flipped back to top/bottom");
}

#[test]
fn a_blank_pane_is_in_view_until_a_chat_fills_it_or_another_pane_is_zoomed() {
    let mut panes = PaneTree::new();
    panes.open_artifact_pane("");
    assert!(panes.shows(&Content::Empty) && panes.shows(&Content::Artifact), "the reader is beside a blank pane");
    assert!(panes.visible_sessions().is_empty(), "neither is a chat");
    panes.toggle_zoom();
    assert!(!panes.shows(&Content::Empty), "only the zoomed reader is on screen");
    panes.toggle_zoom();
    panes.fill_reader_companion(&Session::default(), &chat("rachel"));
    assert!(!panes.shows(&Content::Empty));
    assert!(panes.shows(&Content::from(&chat("rachel"))));
}

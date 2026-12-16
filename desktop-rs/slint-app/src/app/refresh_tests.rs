use super::refresh::resolve_compact_width;

#[test]
fn compact_sidebar_width_stays_frozen_while_traversing_or_hovering() {
    // Initial computation always runs before width is initialized, even if
    // the sidebar is already focused or under the pointer.
    assert_eq!(
        resolve_compact_width(200.0, 168.0, false, true),
        Some(168.0),
        "initial compact width computes even when list is held"
    );

    // Once initialized, keyboard focus or pointer hover freezes width updates
    // so arrow-key traversal never jumps the sidebar column.
    assert_eq!(
        resolve_compact_width(168.0, 214.0, true, true),
        None,
        "compact width stays frozen while traversing or hovering the sidebar"
    );

    // Sub-0.5px jitter is ignored even when released.
    assert_eq!(
        resolve_compact_width(168.0, 168.3, true, false),
        None,
        "sub-half-pixel delta does not trigger a layout update"
    );

    // Leaving the sidebar lets the deferred width update catch up cleanly.
    assert_eq!(
        resolve_compact_width(168.0, 214.0, true, false),
        Some(214.0),
        "compact width catches up once sidebar focus/hover leaves"
    );

    // Resetting initialized (e.g. toggling compact mode in Settings) allows
    // immediate recomputation even if held.
    assert_eq!(
        resolve_compact_width(214.0, 182.0, false, true),
        Some(182.0),
        "re-initializing compact width after settings change bypasses hold"
    );
}

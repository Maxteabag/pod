//! Each regression has an independent geometry counterexample. The runtime
//! probes feed the same predicates with Slint layout and shaped text.
use beauty_compiler::geometry::{Box2, desktop::*};

fn surface(bounds: Box2, radius: f32) -> Surface {
    Surface { bounds, radius }
}

#[test]
fn a_small_process_corner_must_show_the_card_through_the_fill() {
    let paper = [241, 238, 232];
    let fill = [234, 229, 220];
    let rounded = [238, 234, 226];
    // Both 1x captures begin at diagonal step zero under the regular
    // stroke threshold. Only the rounded one blends with the card.
    assert!(stroke_pixel(rounded, fill, paper, None));
    assert!(stroke_pixel(fill, fill, paper, None));
    assert!(corner_tip(2., rounded, fill, paper));
    assert!(!corner_tip(2., fill, fill, paper));
    assert!(!corner_tip(2., [235, 230, 221], fill, paper));
    assert!(corner_tip(1., [235, 231, 222], fill, paper));
    assert!(!corner_tip(1., fill, fill, paper));
    assert!(!corner_tip(2., [245, 242, 238], fill, paper));
    assert!(corner_tip(2., [40, 39, 35], [44, 43, 39], [36, 35, 32]));
    assert!(corner_tip(4., paper, fill, paper));
    assert!(corner_tip(0., fill, fill, paper));
    assert!(!corner_tip(0., paper, fill, paper));
}

#[test]
fn a_nearby_frame_is_not_the_selected_tab_rim() {
    let paper = [255, 254, 247];
    let accent = [101, 38, 173];
    let frame = [146, 118, 172];
    let selected = |pixel| stroke_pixel(pixel, accent, paper, Some(frame));
    // Both observed outer corners used to count as the first selected pixel.
    for edge in [frame, [152, 125, 173], [154, 127, 174]] {
        assert!(stroke_pixel(edge, accent, paper, None));
        assert!(!selected(edge));
    }
    for rim in [accent, [177, 145, 209], [124, 69, 183]] {
        assert!(selected(rim));
    }
    assert!(!selected(paper));
    assert!(!selected([230, 219, 234]));
}

#[test]
fn settings_values_leave_the_name_visible_at_both_widths() {
    let view = Box2(284., 144., 452., 500.);
    let title = Box2(296., 150., 150., 20.);
    let scope = Box2(454., 151., 48., 18.);
    let tail = Box2(296., 174., 410., 34.);
    let fits = |name, badge, value, inline| {
        setting_result(view, name, (131., 19.), badge, value, inline, 1.25)
    };
    assert!(fits(title, scope, tail, false));
    assert!(fits(title, scope, Box2(520., 150., 150., 20.), true));
    assert!(!fits(
        Box2(296., 150., 13., 20.),
        Box2(317., 151., 48., 18.),
        Box2(379., 150., 322., 20.),
        false
    ));
    assert!(!fits(title, scope, tail, true));
    assert!(!fits(title, scope, Box2(296., 169., 410., 34.), false));
    assert!(!fits(title, scope, Box2(296., 174., 460., 34.), false));
    assert!(!fits(title, scope, Box2(306., 174., 410., 34.), false));
    assert!(!fits(title, Box2(439., 150., 46., 18.), tail, false));
}

#[test]
fn settings_descriptions_and_chevrons_stay_in_their_own_result() {
    let row = Box2(284., 148., 452., 87.);
    let title = Box2(296., 156., 347., 18.);
    let scope = Box2(657., 158., 38., 14.);
    let note = Box2(296., 176., 405., 16.);
    let value = Box2(296., 194., 405., 33.);
    let arrow = Box2(708., 148., 16., 87.);
    let fits = |note, value, arrow| {
        setting_annotations(row, [title, scope, value], Some(note), Some(arrow), 1.25)
    };
    assert!(fits(note, value, arrow));
    assert!(!fits(Box2(296., 170., 405., 16.), value, arrow));
    assert!(!fits(Box2(296., 176., 405., 23.), value, arrow));
    assert!(!fits(note, Box2(296., 194., 405., 44.), arrow));
    assert!(!fits(note, value, Box2(699., 148., 16., 87.)));
    assert!(!fits(note, value, Box2(708., 149., 16., 87.)));
    let inline = Box2(700., 160., 16., 20.);
    let edge = Box2(722., 148., 10., 87.);
    assert!(fits(Box2(296., 176., 400., 16.), inline, edge));
    assert!(!fits(note, inline, edge));
}

#[test]
fn effort_labels_do_not_fit_in_a_single_shrinking_strip() {
    let widths = [43., 22., 49., 28., 35., 25., 32., 65.];
    let pack = |columns: usize| {
        let cell = (326. + 6.) / columns as f32 - 6.;
        std::array::from_fn::<_, 8, _>(|i| {
            let x = (i % columns) as f32 * (cell + 6.);
            let y = (i / columns) as f32 * 38.;
            (Box2(x, y, cell, 32.), (widths[i], 15.))
        })
    };
    let mut fitting = pack(3);
    assert!(effort_grid(&fitting));
    // Independent of wrapping, one missing pixel of padding is a defect.
    fitting[7].0.2 = widths[7] + 15.;
    assert!(!effort_grid(&fitting));
    assert!(!effort_grid(&pack(8)));
    assert!(!effort_grid(&[pack(3)[0]; 2]));
    assert!(!effort_grid(&[]));
}

#[test]
fn both_settings_tabs_share_the_tracks_effective_corner_centers() {
    let track = |r| surface(Box2(16., 24., 344., 36.), r);
    let tabs = |r| [20., 190.].map(|x| surface(Box2(x, 28., 166., 28.), r));
    for scale in [1., 1.25, 2.] {
        for (outer, inner) in [(0., 0.), (3., 0.), (12., 8.), (16., 12.), (40., 14.)] {
            assert!(scope_tabs(track(outer), tabs(inner), scale));
        }
        for index in 0..2 {
            let mut wrong = tabs(12.);
            wrong[index].radius = 6.;
            assert!(!scope_tabs(track(16.), wrong, scale));
            wrong[index] = tabs(12.)[index];
            wrong[index].bounds.1 += 1.;
            assert!(!scope_tabs(track(16.), wrong, scale));
        }
        assert!(!scope_tabs(track(f32::NAN), tabs(0.), scale));
    }
}

#[test]
fn a_wrench_aligned_with_copy_can_still_be_outside_the_pill() {
    let reply = Box2(20., 12., 420., 80.);
    let pill = surface(Box2(356., 20., 56., 30.), 16.);
    let buttons = [359., 385.].map(|x| surface(Box2(x, 23., 24., 24.), 12.));
    let detached = surface(Box2(359., 23., 24., 24.), 12.);
    for scale in [1., 1.25, 2.] {
        assert!(reply_actions(reply, pill, &buttons, scale));
        assert_eq!(pill.clearance(buttons[1]), 3.);
        // The old reply-bounds and equal-center tests still pass.
        let copy_only = surface(Box2(356., 20., 30., 30.), 16.);
        assert!(reply.shows(Some(buttons[1].bounds), scale));
        assert!(!reply_actions(reply, copy_only, &buttons, scale));
        assert!(!reply_actions(reply, pill, &[buttons[0], detached], scale));
        assert!(!reply_actions(reply, pill, &[buttons[0]], scale));
        let square = surface(buttons[1].bounds, 0.);
        assert!(pill.bounds.shows(Some(square.bounds), scale));
        assert!(pill.clearance(square) < 0.);
        assert!(!reply_actions(reply, pill, &[buttons[0], square], scale));
    }
}

#[test]
fn a_narrow_reply_keeps_copy_and_work_together_above_panel_and_save() {
    let reply = Box2(268., 50., 89., 260.);
    let pill = surface(Box2(276., 54., 68., 68.), 16.);
    let button = |x, y| surface(Box2(x, y, 30., 30.), 12.);
    let grid = [
        button(279., 57.),
        button(279., 89.),
        button(311., 89.),
        button(311., 57.),
    ];
    for scale in [1., 1.25, 2.] {
        assert!(reply_actions(reply, pill, &grid, scale));
        let mut overlap = grid;
        overlap[1] = overlap[0];
        assert!(!reply_actions(reply, pill, &overlap, scale));
        let mut detached = grid;
        detached[3].bounds.0 += 10.;
        assert!(!reply_actions(reply, pill, &detached, scale));
        assert!(!reply_actions(
            reply,
            surface(Box2(213., 54., 140., 38.), 16.),
            &grid,
            scale
        ));
    }
}

#[test]
fn work_frame_clears_the_full_scrollbar_track() {
    let chat = Box2(260., 46., 700., 322.);
    let old = Box2(266., 195.33, 688., 115.);
    for scale in [1., 1.25, 2.] {
        // The thumb at x=953 painted over the right edge of this box.
        assert!(!work_clearance(chat, old, 14., scale));
        assert!(work_clearance(chat, old, 0., scale));
        for track in [14., 40.] {
            let good = Box2(262., 195.33, 696. - track, 115.);
            assert!(work_clearance(chat, good, track, scale));
            for left in [261., 263.] {
                let shifted = Box2(left, good.1, good.2, good.3);
                assert!(!work_clearance(chat, shifted, track, scale));
            }
        }
    }
}

#[test]
fn vertical_reply_actions_fit_alongside_the_reply() {
    let reply = Box2(20., 12., 420., 80.);
    let pill = surface(Box2(444., 16., 30., 56.), 16.);
    let buttons = [19., 45.].map(|y| surface(Box2(447., y, 24., 24.), 12.));
    assert!(reply_actions(reply, pill, &buttons, 1.));
    assert!(!reply_actions(Box2(20., 12., 420., 48.), pill, &buttons, 1.));
    assert!(!reply_actions(Box2(20., 12., 425., 80.), pill, &buttons, 1.));
}

#[test]
fn opened_work_has_four_outer_arcs_and_no_turns_at_the_joins() {
    let clip = |y| Box2(48., y, 400., 60.);
    let band = |y, shift, height, radius| WorkBand {
        clip: clip(y),
        row: clip(y).pad(-6.),
        paint: surface(Box2(48., y - shift, 400., height), radius),
    };
    let only = band(40., 0., 60., 22.);
    let top = band(40., 0., 82., 22.);
    let mid = band(100., 1., 62., 0.);
    let bottom = band(160., 22., 82., 22.);
    for scale in [1., 1.25, 2.] {
        assert!(expanded_work(&[only], 16., scale));
        assert!(expanded_work(&[top, mid, bottom], 16., scale));
        for bad in [
            band(40., 0., 60., 0.),  // straight strokes instead of arcs
            band(40., 0., 60., 16.), // missing inset
            band(40., 0., 82., 16.),
            band(40., 0., 60., 22.), // curve closes at the join
        ] {
            assert!(!expanded_work(&[bad, mid, bottom], 16., scale));
        }
        let no_bottom_arc = band(160., 22., 82., 0.);
        assert!(!expanded_work(&[top, mid, no_bottom_arc], 16., scale));
        assert!(!expanded_work(
            &[top, band(100., 0., 60., 0.), bottom],
            16.,
            scale
        ));
        assert!(!expanded_work(&[band(40., 0., 60., 0.)], 16., scale));
    }
}

#[test]
fn opened_work_in_logs_keeps_square_bands_and_continuous_joins() {
    let band = |index: usize, radius| {
        let clip = Box2(48., 40. + 60. * index as f32, 400., 60.);
        let top = if index == 0 { 0. } else { 1. };
        let bottom = if index == 2 { 0. } else { 1. };
        WorkBand {
            clip,
            row: clip.pad(-6.),
            paint: surface(
                Box2(clip.0, clip.1 - top, clip.2, clip.3 + top + bottom),
                radius,
            ),
        }
    };
    for scale in [1., 1.25, 2.] {
        assert!(expanded_work(
            &[band(0, 0.), band(1, 0.), band(2, 0.)],
            0.,
            scale
        ));
        assert!(!expanded_work(
            &[band(0, 6.), band(1, 0.), band(2, 6.)],
            0.,
            scale
        ));
    }
}

#[test]
fn busy_ink_requires_an_accent_arc_with_a_clear_center() {
    let ink = [44, 191, 203];
    let mark = Box2(0., 0., 16., 16.);
    for scale in [1., 1.25, 2.] {
        let shape = |min: f32, max: f32, tone| {
            mark.spinner_ink(scale, ink, |x, y| {
                let axis = |p: u32| (p as f32 + 0.5) / scale - 8.;
                let distance = axis(x).hypot(axis(y));
                Some(if (min..max).contains(&distance) {
                    tone
                } else {
                    [21, 30, 44]
                })
            })
            .unwrap()
        };
        assert!(shape(5., 7., ink).is_arc());
        assert!(!shape(0., 4., ink).is_arc());
        assert!(!shape(0., 7., ink).is_arc());
        assert!(!shape(5., 7., [210, 90, 36]).is_arc());
        assert!(!shape(0., 0., ink).is_arc());
    }
    assert!(mark.spinner_ink(1., ink, |_, _| None).is_none());
}

#[cfg(feature = "slint-audit")]
mod source {
    use beauty_compiler::purity::inspect;
    const REPLY: &str = include_str!("../../slint-app/ui/transcript/row.slint");
    const SETTINGS: &str = include_str!("../../slint-app/ui/settings.slint");
    const PICKER: &str = include_str!("../../slint-app/ui/composer/popovers.slint");

    fn reject(original: &str, before: &str, after: &str, rule: &str) {
        inspect(original).unwrap();
        let bad = original.replacen(before, after, 1);
        assert_ne!(bad, original);
        let cause = inspect(&bad).unwrap_err();
        assert!(cause.contains(rule), "{cause}");
        eprintln!("Rejected {before:?} → {after:?} by {rule}");
    }

    #[test]
    fn effort_requires_measured_reflow() {
        reject(
            PICKER,
            "effort-grid := PickerGrid",
            "effort-grid := HorizontalLayout",
            "effort choices",
        );
        let strip = "component ComposerModelMenuBody inherits Rectangle {
            HorizontalLayout { for level in MentionBridge.effort-labels: PickerOption { label: level; } }
        }";
        let error = inspect(strip).unwrap_err();
        assert!(
            error.contains("effort choices") && error.contains("dynamic choices"),
            "{error}"
        );
        reject(
            include_str!("../../slint-app/ui/composer/picker_grid.slint"),
            "measure.preferred-width + 2 * Space.room",
            "measure.preferred-width",
            "measured grid",
        );
    }
    #[test]
    fn scope_tabs_share_the_track_inset() {
        // The original track had an anonymous frame, 4px of padding
        // and a 6px height deduction. Independent tab tokens survived.
        let old = r#"component Settings inherits Rectangle {
            Rectangle {
                border-radius: Design.control;
                scope-track := HorizontalLayout {
                    padding: Space.tight;
                    client-tab := Rectangle { height: parent.height - Grid.u3; border-radius: Design.chip; }
                    host-tab := Rectangle { height: parent.height - Grid.u3; border-radius: Design.chip; }
                }
            }
        }"#;
        assert!(inspect(old).unwrap_err().contains("scope tabs"));
        reject(
            SETTINGS,
            "Look.inner-radius(scope-frame.border-radius, scope-frame.height, Space.tight)",
            "Design.chip",
            "scope tabs",
        );
        reject(
            SETTINGS,
            "scope-track := HorizontalLayout {\n                        padding: Space.tight;",
            "scope-track := HorizontalLayout { padding: Space.room;",
            "scope tabs",
        );
    }
    #[test]
    fn attribution_must_fit_the_version_and_link() {
        reject(
            SETTINGS,
            "AboutSlint {",
            "AboutSlint { max-height: Grid.u30;",
            "attribution panel",
        );
    }
    #[test]
    fn assistant_work_owns_one_wrench_in_the_shared_action() {
        inspect(REPLY).unwrap();
        let action = REPLY
            .split_once("component ReplyAction inherits")
            .unwrap()
            .1;
        let start = action.find("Image {").unwrap();
        let end = action.find("hit := TooltipArea").unwrap();
        let icon = action[start..end].trim_end();
        let wrench = r#"@image-url("../icons/work.svg")"#;
        let save = r#"@image-url("../icons/artifacts.svg")"#;
        assert!(icon.contains(wrench) && icon.contains(save));

        let fallback = format!(r#"root.kind == "msg-save-artifact" ? {save} : {wrench}"#);
        let explicit = format!(r#"root.kind == "work" ? {wrench} : {save}"#);
        assert!(icon.contains(&fallback));
        inspect(&REPLY.replacen(&fallback, &explicit, 1)).unwrap();
        // Leave the button, tooltip, accessibility label and hit area intact.
        let extra = format!("Image {{ source: {wrench}; }}");
        let mut accepted = Vec::new();
        for (name, replacement) in [
            ("missing", String::new()),
            ("all roles show Work", extra.clone()),
            ("duplicate", format!("{icon} {extra}")),
            (
                "duplicate alias",
                format!("{icon} {}", extra.replace("image-url", "image_url")),
            ),
            (
                "nested duplicate",
                format!("{icon} Rectangle {{ {extra} }}"),
            ),
            ("repeated", format!("for item in 2: {icon}")),
            (
                "missing on Work",
                format!(r#"if root.kind != "work": {icon}"#),
            ),
            ("two wrench branches", icon.replace(save, wrench)),
            (
                "swapped with Save",
                icon.replace(&format!("{save} : {wrench}"), &format!("{wrench} : {save}")),
            ),
        ] {
            let changed = REPLY.replacen(icon, &replacement, 1);
            assert_ne!(changed, REPLY, "missing mutation: {name}");
            match inspect(&changed) {
                Ok(()) => accepted.push(name),
                Err(reason) => assert!(reason.contains("one wrench"), "{name}: {reason}"),
            }
        }
        assert!(accepted.is_empty(), "audit accepted {accepted:?}");
    }

    #[test]
    fn work_is_not_a_confirmation_or_a_second_spelling_of_the_same_asset() {
        let mut missed = Vec::new();
        for (name, before, after) in [
            (
                "confirmed Work",
                r#"&& root.saved);"#,
                r#"&& root.saved) || root.kind == "work";"#,
            ),
            (
                "path alias",
                "hit := TooltipArea {",
                r#"Image { source: @image-url("../icons/./work.svg"); } hit := TooltipArea {"#,
            ),
        ] {
            let bad = REPLY.replacen(before, after, 1);
            assert_ne!(bad, REPLY, "missing fixture: {name}");
            match inspect(&bad) {
                Ok(()) => missed.push(name),
                Err(message) => assert!(message.contains("one wrench"), "{name}: {message}"),
            }
        }
        assert!(missed.is_empty(), "audit accepted {missed:?}");
    }

    #[test]
    fn work_dispatch_allows_equivalent_conditions() {
        let check = r#"root.kind == "msg-panel" ? @image-url("../icons/expand.svg")"#;
        let source = REPLY.replacen(
            "property <bool> confirmed:",
            r#"property <image> panel-icon: @image-url("../icons/expand.svg"); property <bool> confirmed:"#,
            1,
        );
        for other in [
            r#"(root.kind == "msg-panel") ? @image-url("../icons/expand.svg")"#,
            r#""msg-panel" == root.kind ? @image-url("../icons/expand.svg")"#,
            r#"root.kind == "msg-panel" ? root.panel-icon"#,
        ] {
            let variant = source.replacen(check, other, 1);
            assert_ne!(variant, source, "missing fixture");
            inspect(&variant).unwrap();
        }
    }

    #[test]
    fn confirmation_order_does_not_change_the_work_icon() {
        let reordered = REPLY
            .replacen(
                r#"root.kind == "msg-copy" && root.copied"#,
                r#"root.copied && root.kind == "msg-copy""#,
                1,
            )
            .replacen(
                r#"root.kind == "msg-save-artifact" && root.saved"#,
                r#"root.saved && "msg-save-artifact" == root.kind"#,
                1,
            );
        assert!(reordered.contains(r#"root.copied && root.kind == "msg-copy""#));
        assert!(reordered.contains(r#"root.saved && "msg-save-artifact" == root.kind"#));
        inspect(&reordered).unwrap();
        let routed_to_work = reordered.replacen(
            r#"root.copied && root.kind == "msg-copy""#,
            r#"root.copied && root.kind == "work""#,
            1,
        );
        assert!(inspect(&routed_to_work).unwrap_err().contains("one wrench"));
    }

    #[test]
    fn action_ownership_includes_show_work_and_excludes_the_user_gutter() {
        let twice = REPLY.matches(r#"@image-url("../icons/work.svg")"#).count();
        assert_eq!(twice, 2);
        reject(
            REPLY,
            r#": @image-url("../icons/work.svg");"#,
            r#": @image-url("../icons/copy.svg");"#,
            "reply actions",
        );
        reject(
            REPLY,
            "kind: root.action(index);",
            "kind: root.action(index); x: parent.width;",
            "reply actions",
        );
        for (old, new) in [
            ("!inside-grid.paired || index == 0 ? index : index == 3 ? 1 : index + 1", "index"),
            ("Math.mod(self.slot, root.columns) * inside-grid.step", "0px"),
            ("y: root.inset + Math.floor(self.slot / root.columns) * inside-grid.step;", "y: 0px;"),
        ] {
            reject(REPLY, old, new, "reply actions");
        }
        reject(
            REPLY,
            "if root.terminal-prompt && !root.leading-copy: Image {",
            r#"Rectangle {
                Image { source: @image-url("../icons/work.svg"); }
            }
            if root.terminal-prompt && !root.leading-copy: Image {"#,
            "outside the floating pill",
        );
        reject(
            REPLY,
            "if root.user-work && !root.measuring: Rectangle {",
            "if !root.measuring: Rectangle {",
            "outside the floating pill",
        );
    }

    #[test]
    fn live_titles_do_not_reserve_an_empty_second_line_or_outline_tonal_rows() {
        let cards = include_str!("../../slint-app/ui/transcript/cards.slint");
        reject(
            cards,
            "height: Grid.u10 * ChatText.scale;",
            "height: Grid.u10 * ChatText.scale + (root.live.reserve ? root.secondary-height + Space.tight : 0px);",
            "live title",
        );
        let stroke = "root.selected || (root.calm-accordion && !Design.borderless && !Design.log)";
        reject(
            cards,
            stroke,
            "root.selected || root.calm-accordion",
            "borderless work row",
        );
        reject(
            cards,
            stroke,
            "(root.selected || (root.calm-accordion && !Design.log)) && !Design.borderless",
            "keyboard selection",
        );
    }

    #[test]
    fn live_outline_accepts_equivalent_conditions_but_requires_all_states() {
        let cards = include_str!("../../slint-app/ui/transcript/cards.slint");
        let width = "root.selected || (root.calm-accordion && !Design.borderless && !Design.log) ? Grid.pixel : 0px";
        for equivalent in [
            "root.selected ? Grid.pixel : (root.calm-accordion && !Design.borderless && !Design.log ? Grid.pixel : 0px)",
            "(!Design.log && !Design.borderless && root.calm-accordion) || root.selected ? Grid.pixel : 0px",
            "!(root.selected || (root.calm-accordion && !Design.borderless && !Design.log)) ? 0px : Grid.pixel",
        ] {
            let changed = cards.replacen(width, equivalent, 1);
            assert_ne!(changed, cards);
            inspect(&changed).unwrap();
        }
        for wrong in [
            "root.selected ? Grid.pixel : 0px",
            "root.selected || (root.calm-accordion && !Design.borderless) ? Grid.pixel : 0px",
            "!Design.log && (root.selected || (root.calm-accordion && !Design.borderless)) ? Grid.pixel : 0px",
            "root.selected ? Grid.pixel : (Design.borderless ? 0px : Grid.pixel)",
            "root.selected ? Grid.pixel : (root.calm-accordion ? Grid.pixel : 0px)",
        ] {
            reject(cards, width, wrong, "borderless work row");
        }
    }

    #[test]
    fn log_rows_cannot_keep_the_card_radius_or_fill() {
        let cards = include_str!("../../slint-app/ui/transcript/cards.slint");
        reject(
            cards,
            "border-radius: Design.log ? 0px : root.calm-accordion",
            "border-radius: root.calm-accordion",
            "square, transparent chrome",
        );
        reject(
            cards,
            "surface-target: Design.log || (root.calm-accordion && Design.sheet)",
            "surface-target: root.calm-accordion && Design.sheet",
            "square, transparent chrome",
        );
        reject(
            REPLY,
            "!Design.log && (self.is-top || self.is-bottom)",
            "self.is-top || self.is-bottom",
            "opened work",
        );
        reject(
            REPLY,
            "Design.borderless || Design.log ? 0px : Grid.pixel",
            "Design.borderless ? 0px : Grid.pixel",
            "opened work",
        );
        reject(
            REPLY,
            "background: Design.log ? transparent : Palette.raised.transparentize(",
            "background: Palette.raised.transparentize(",
            "opened work",
        );
    }

    #[test]
    fn live_title_height_still_applies_through_a_text_alias() {
        let cards = include_str!("../../slint-app/ui/transcript/cards.slint");
        let alias = cards.replace("root.live.title", "root.caption").replacen(
            "in property <LiveRow> live;",
            "in property <LiveRow> live; property <string> caption: root.live.title;",
            1,
        );
        assert!(alias.contains("text: root.caption;"));
        let timing = r#"if root.stacked && root.live.meta != "": timing"#;
        for body in [
            "Text { text: root.live.title; }",
            "Text { text: root.caption; }",
            r#"Text { text: root.tiny ? root.live.title : ""; }"#,
            "Rectangle { Text { text: root.caption; } }",
            "Rectangle { for letter in root.live.letters: Text { text: letter; } }",
        ] {
            let row = format!(
                "if root.tiny: HorizontalLayout {{ height: Grid.u10 * ChatText.scale; {body} }} {timing}"
            );
            inspect(&alias.replacen(timing, &row, 1)).unwrap();
            reject(
                &alias,
                timing,
                &row.replace("Grid.u10", "Grid.u20"),
                "live title",
            );
        }
        // The outer row remains correct while the inner title grows.
        let nested = format!(
            "if root.tiny: HorizontalLayout {{ height: Grid.u10 * ChatText.scale;
                Rectangle {{ height: parent.height;
                    HorizontalLayout {{ height: parent.height; Text {{ text: root.caption; }} }}
                }}
            }} {timing}"
        );
        let wrapped = alias.replacen(timing, &nested, 1);
        reject(
            &wrapped,
            "height: parent.height; Text { text: root.caption;",
            "height: Grid.u20 * ChatText.scale; Text { text: root.caption;",
            "live title",
        );
        reject(
            &wrapped,
            "Rectangle { height: parent.height;",
            "Rectangle { height: Grid.u20 * ChatText.scale;",
            "live title",
        );
        reject(
            &alias,
            "height: Grid.u10 * ChatText.scale;",
            "height: Grid.u10 * ChatText.scale + root.secondary-height;",
            "live title",
        );
    }

    #[test]
    fn work_box_cannot_replace_its_clipped_arcs_with_four_straight_edges() {
        reject(
            REPLY,
            "border-radius: band.radius;",
            "border-radius: 0px;",
            "opened work",
        );
        reject(
            REPLY,
            "band.is-top ? 0px : -band.seam",
            "0px",
            "opened work",
        );
        reject(
            REPLY,
            "band.is-bottom ? 0px : band.seam",
            "0px",
            "opened work",
        );
    }
}

#[test]
fn the_contour_rejects_a_cut_between_the_diagonal_and_tangent() {
    let panel = surface(Box2(10., 10., 120., 80.), 24.);
    for scale in [1., 1.25, 2.] {
        let painted = |x: i32, y: i32| {
            let dx = ((x as f32 + 0.5) / scale - 70.).abs() - 36.;
            let dy = ((y as f32 + 0.5) / scale - 50.).abs() - 16.;
            let distance = dx.max(0.).hypot(dy.max(0.));
            (23.0..24.).contains(&distance)
        };
        let intact = panel.breaks(scale, painted).unwrap();
        assert_eq!(intact.disconnected, [false; 4]);
        assert_eq!(intact.edges, [0; 4]);
        let missing = panel
            .breaks(scale, |x, y| {
                painted(x, y)
                    && !(y < (15. * scale) as i32
                        && (20. * scale..28. * scale).contains(&(x as f32)))
            })
            .unwrap();
        assert!(missing.disconnected[0]);
        assert_eq!(missing.edges, [0; 4]);
        if scale == 1. {
            // The rest of the arc and the whole top edge are present.
            assert!(painted(32, 10));
            let nick = panel
                .breaks(scale, |x, y| painted(x, y) && (x, y) != (32, 10))
                .unwrap();
            assert_eq!(nick.disconnected, [true, false, false, false]);
            assert_eq!(nick.edges, [0; 4]);
        }
        let cut = panel
            .breaks(scale, |x, y| painted(x, y) && y != (40. * scale) as i32)
            .unwrap();
        assert_eq!(cut.edges, [0, 0, 1, 1]);
        assert_eq!(cut.disconnected, [false; 4]);
        assert!(
            panel
                .breaks(scale, |x, y| painted(x, y) && y > (12. * scale) as i32)
                .unwrap()
                .edges[0]
                > 0
        );
    }
}

#[test]
fn the_fractional_scope_frame_ends_at_its_absolute_bottom() {
    let track = surface(Box2(340., 50., 383., 30.), 0.);
    let ink = |x, y| {
        (425..904).contains(&x)
            && (63..100).contains(&y)
            && (x == 425 || x == 903 || y == 63 || y == 99)
    };
    assert_eq!(track.breaks(1.25, ink).unwrap().edges, [0; 4]);
    assert_eq!(
        track
            .breaks(1.25, |x, y| ink(x, y) && y != 98)
            .unwrap()
            .edges,
        [0, 0, 1, 1]
    );
}

#[test]
fn live_row_requires_real_subtitle_ink_and_each_painted_edge() {
    let panel = Box2(8., 5., 160., 53.);
    let line = Box2(38., 35., 120., 17.);
    let paper = [25, 27, 36];
    let accent = [225, 127, 136];
    let muted = [177, 174, 168];
    let hairline = [81, 55, 64];
    let expected = Some([225, 127, 136, 71]);
    for scale in [1., 1.25, 2.] {
        let px = |v: f32| (v * scale).round() as i32;
        let frame = |top, bottom, subtitle| {
            move |x, y| {
                Some(if y == px(5.) {
                    top
                } else if y == px(58.) - 1 {
                    bottom
                } else if (px(40.)..px(111.)).contains(&x)
                    && x % 3 == 0
                    && ((px(11.)..px(19.)).contains(&y)
                        || (subtitle && (px(39.) + (x / 3) % 3..px(48.)).contains(&y)))
                {
                    muted
                } else {
                    paper
                })
            }
        };
        let with_text = frame(hairline, hairline, true);
        let empty = frame(paper, paper, false);
        assert!(live_subtitle(panel, line, scale, muted, with_text));
        assert!(!live_subtitle(panel, line, scale, muted, empty));
        assert!(live_subtitle_over(
            panel, line, scale, muted, with_text, empty
        ));
        assert!(!live_subtitle_over(
            panel, line, scale, muted, with_text, with_text
        ));
        // An opaque decoration covers the Text. Three bars of changing
        // widths can satisfy the stroke count even with no glyphs visible.
        let bars = |x, y| {
            let end = if y < px(44.) { 71. } else { 69. };
            if (px(41.)..px(47.)).contains(&y)
                && ((px(40.)..px(48.)).contains(&x)
                    || (px(52.)..px(60.)).contains(&x)
                    || (px(62.)..px(end)).contains(&x))
            {
                Some(muted)
            } else {
                empty(x, y)
            }
        };
        assert!(!live_subtitle_over(panel, line, scale, muted, bars, bars));
        for (thickness, stray, taper) in [
            (1, false, false),
            (4, false, false),
            (1, true, false),
            (4, false, true),
        ] {
            let rule = |x: i32, y: i32| {
                let inset = if taper { (y - px(41.)).abs() } else { 0 };
                if (stray && x == px(65.) && y == px(41.) + 3)
                    || ((px(39.) + inset..px(157.) - inset).contains(&x)
                        && (px(41.)..px(41.) + thickness).contains(&y))
                {
                    Some(muted)
                } else {
                    empty(x, y)
                }
            };
            assert!(!live_subtitle(panel, line, scale, muted, rule));
        }
        assert!(!live_subtitle(
            panel,
            Box2(38., 10., 120., 17.),
            scale,
            muted,
            empty
        ));
        assert_eq!(
            live_edges(panel, scale, expected, with_text),
            Some([100, 100])
        );
        assert_eq!(live_edges(panel, scale, expected, empty), Some([0, 0]));
        assert_eq!(
            live_edges(panel, scale, expected, frame(paper, hairline, false)),
            Some([0, 100])
        );
        assert_eq!(live_edges(panel, scale, None, empty), Some([100, 100]));
        assert_eq!(live_edges(panel, scale, None, with_text), Some([0, 0]));
        let focus = Some([225, 127, 136, 255]);
        assert_eq!(
            live_edges(panel, scale, focus, frame(accent, accent, false)),
            Some([100, 100])
        );
        assert_eq!(live_edges(panel, scale, focus, with_text), Some([0, 0]));
    }
}

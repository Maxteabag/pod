//! Scroll tracks take real space, including over a list item's hit target.
//! The window probe checks the rendered contours and wheel/drag endpoints.
use super::{K, Node, binding, elements, expression, kind, length, matches, named};

fn inset(element: &Node, edge: &str, minimum: f32) -> bool {
    binding(element, edge)
        .as_deref()
        .and_then(length)
        .is_some_and(|n| n >= minimum)
}

fn list_view(element: &Node, component: &str, report: &mut impl FnMut(&str)) {
    // The same gutter must clear both the track and its rounded frame.
    let margin = if component == "ProcessPopover" {
        8.
    } else {
        6.
    };
    let reserved = match component {
        "SelectBox" => "parent.width-2*self.x-(root.model.length>8?Space.large:0px)",
        "KeymapEditor" => {
            "parent.width-2*self.x-(root.rows.length*Grid.u18>self.height?Space.large:0px)"
        }
        _ => "Math.max(0px,parent.width-2*self.x)",
    };
    let rail = elements(element).next().is_some_and(|parent| {
        parent
            .children()
            .filter_map(|n| n.child_node(K::Element))
            .any(|n| kind(&n) == "ListScrollbar" && inset(&n, "margin", margin))
    });
    if !rail
        || !inset(element, "x", margin)
        || !inset(element, "y", margin)
        || !matches(
            element,
            &[
                ("vertical-scrollbar-policy", "always-off"),
                ("width", reserved),
            ],
        )
    {
        report("reserve the list scrollbar gutter outside every action and inside the frame");
    }
    if component == "SelectBox" && !expression(element).contains("Look.reveal(") {
        report("reveal the selected choice when its list opens");
    }
    if component == "KeymapEditor"
        && !expression(element).contains("changedvisible-height=>{root.reveal-current()")
    {
        report("keep the current key binding in view as the editor resizes");
    }
    if component == "ProcessPopover"
        && !element.descendants().any(|child| {
            child.kind() == K::Element
                && named(&child, "process-scroll-col")
                && matches(
                    &child,
                    &[(
                        "width",
                        "Math.max(0px,process-scroll.visible-width-Space.large)",
                    )],
                )
        })
    {
        report("keep process rows and stop actions out of the scrollbar");
    }
}

pub(super) fn check(element: &Node, component: &str, ty: &str, report: &mut impl FnMut(&str)) {
    if ty == "SelectBox"
        && matches!(component, "NewSessionHub" | "StartAgentDialog")
        && !matches(element, &[("focus-on-open", "true")])
    {
        report("restore launch keys to the selector that opened the popup");
    }
    if ty == "SelectBox" {
        // Catalog labels need not be unique. A plain string preference
        // can keep using its displayed value as the key.
        let source = binding(element, "model");
        let catalog = match source.as_deref() {
            Some("LaunchHub.model-labels") => Some(("LaunchHub", "model")),
            Some("LaunchHub.effort-labels") => Some(("LaunchHub", "effort")),
            Some("StartAgent.backend-labels") => Some(("StartAgent", "backend")),
            Some("StartAgent.model-labels") => Some(("StartAgent", "model")),
            Some("StartAgent.effort-labels") => Some(("StartAgent", "effort")),
            Some("ProfileBridge.models") => Some(("ProfileBridge", "model")),
            Some("ProfileBridge.efforts") => Some(("ProfileBridge", "effort")),
            _ => None,
        };
        if let Some((bridge, kind)) = catalog {
            let uses = |prop: &str, field: &str| {
                binding(element, prop).is_some_and(|v| v == format!("{bridge}.{field}"))
            };
            if !uses("option-ids", &format!("{kind}-ids"))
                || (kind != "backend" && !uses("source-id", "choice-provider"))
                || (kind == "effort" && !uses("parent-id", "choice-model"))
            {
                report("bind catalog choices to their IDs and owner");
            }
        }
    }
    if component == "SelectBox" && elements(element).next().is_none() {
        let source = expression(element);
        if ![
            "root.option-ids[choice.index]==choice.id",
            "root.model[choice.index]==choice.label",
            "root.source-id==choice.source-id",
            "root.parent-id==choice.parent-id",
            "root.enabled&&root.is-current(choice)",
            "self.choose(choices.preview)",
            "if(event.kind==PointerEventKind.down&&event.button==PointerEventButton.left){self.pressed-choice=root.choice-at(idx)}",
            "menu-keys.choose(self.pressed-choice)",
        ]
        .iter()
        .all(|test| source.contains(test))
        {
            report("verify preview identity before accepting a catalog selection");
        }
        if !source.contains("if(root.focus-on-open){focus-scope.focus()}")
            || binding(element, "focus-on-open").is_some_and(|v| v != "false")
        {
            report("keep pointer focus opt-in for dialogs with their own cursor");
        }
    }
    match (component, ty) {
        ("NewSessionHub", "ProviderMark" | "SelectBox") => {
            if !elements(element).any(|p| {
                kind(&p) == "Flickable"
                    && matches(&p, &[("height", "parent.height")])
                    && binding(&p, "content-height").is_some()
                    && elements(&p)
                        .next()
                        .is_some_and(|frame| matches(&frame, &[("min-height", "0px")]))
            }) {
                report("let launch choices scroll before they displace the actions");
            }
        }
        ("StartAgentDialog", "Field") if named(element, "workspace") => {
            // Scrolling to y=0 can leave only Name visible on short windows.
            let reveal = elements(element).last().is_some_and(|dialog| {
                dialog.children().any(|node| {
                    node.kind() == K::Function && {
                        let action = expression(&node);
                        action.contains("StartAgent.workspace-chosen(")
                            && action.contains("workspace.focus()")
                            && action.contains("workspace.cursor-to-end()")
                            && action.contains("form.reveal(workspace.y,workspace.height)")
                    }
                })
            });
            if !reveal || !matches(element, &[("follow-caret", "true")]) {
                report("reveal the selected workspace and its path ending");
            }
        }
        ("Field", "TextInput") if named(element, "inner") => {
            // The outer field also clips, but allows panned text to paint
            // over the padding. Check the input's immediate viewport.
            let inset_clip = elements(element).next().is_some_and(|parent| {
                kind(&parent) == "Rectangle"
                    && matches(&parent, &[("clip", "true")])
                    && ["x", "width"].iter().all(|edge| {
                        binding(&parent, edge).is_some_and(|v| v.contains("Design.input-inset"))
                    })
            });
            if !inset_clip {
                report("clip the panned input inside both field insets");
            }
            let follows = binding(element, "x")
                .is_some_and(|x| x.contains("Look.reveal(") && x.contains("self.caret-x"));
            if !follows
                || !binding(element, "width").is_some_and(|w| w.contains("self.preferred-width"))
                || !expression(element).contains("self.caret-x=position.x")
            {
                report("keep the caret and long folder names inside the text viewport");
            }
        }
        ("StartAgentDialog", "FolderGrid")
            if !expression(element).contains("chosen(path)=>{root.choose-folder(path)}") =>
        {
            report("route both folder lists through the workspace reveal");
        }
        ("FolderGrid", "LinkButton")
            if !matches(
                element,
                &[("text", "folder.label"), ("hint", "folder.path")],
            ) || !expression(element).contains("clicked=>{root.chosen(folder.path)}") =>
        {
            report("display, disclose and choose the same folder");
        }
        ("NewSessionHub" | "StartAgentDialog", "TextButton")
            if matches(element, &[("primary", "true")]) =>
        {
            if elements(element).any(|p| matches!(kind(&p).as_str(), "ScrollView" | "Flickable")) {
                report("keep the launch action outside the scrolling fields");
            }
        }
        ("NewSessionHub", "Flickable") if named(element, "body") => {
            let instant = element.children().any(|node| {
                node.kind() == K::Function
                    && node
                        .child_node(K::DeclaredIdentifier)
                        .is_some_and(|id| expression(&id) == "reveal")
                    && expression(&node)
                        .contains("self.scroll-to({x:0px,y:-offset},ScrollBehavior.instant)")
            });
            if !instant {
                report("replace pending focus motion when revealing launch fields");
            }
            if !element.descendants().any(|node| {
                node.kind() == K::Element
                    && kind(&node) == "Field"
                    && matches(
                        &node,
                        &[
                            ("search-icon", "true"),
                            ("navigation", "root.contact-request"),
                        ],
                    )
                    && expression(&node).contains("changednavigation=>{body.reveal(self.area)}")
            }) {
                report("reveal contact search when keyboard navigation returns");
            }
        }
        ("NewSessionHub", "ListView") if named(element, "cards") => {
            let body = expression(element);
            if !body.contains("Look.reveal(") || !body.contains("changedvisible-height=>") {
                report("reveal the selected contact when the available height changes");
            }
        }
        ("InstantCanvas", "ScrollView") if named(element, "stage") => {
            if !binding(element, "height")
                .is_some_and(|h| h.contains("root.height-self.y-Space.normal"))
            {
                report("keep a gap between the final starter and the composer");
            }
            let separate = element.descendants().any(|n| {
                n.kind() == K::Element
                    && named(&n, "greeting")
                    && matches(&n, &[("x", "0px"), ("width", "root.stage-w")])
            });
            if !separate
                || !binding(element, "width").is_some_and(|width| {
                    width
                        .strip_prefix("root.stage-w+")
                        .and_then(length)
                        .is_some_and(|space| space >= 16.)
                })
            {
                report("reserve a scrollbar gutter beside the chat starters");
            }
        }
        ("StartAgentDialog", "CheckPill") => {
            let grid = elements(element).next();
            if !grid.is_some_and(|g| {
                kind(&g) == "ChoiceGrid"
                    && binding(&g, "minimum").is_some_and(|v| v.contains("names.preferred-width"))
                    && binding(&g, "cell-height")
                        .is_some_and(|v| v.contains("lines.preferred-height"))
                    && matches(
                        element,
                        &[("cell-width", "parent.span"), ("text", "server.name")],
                    )
            }) {
                report("fit the full MCP name before sharing a row");
            }
        }
        ("SelectBox", "PopupWindow") => {
            if !element.descendants().any(|child| {
                if child.kind() != K::Element || kind(&child) != "FocusScope" {
                    return false;
                }
                let source = expression(&child);
                [
                    "self.focus()",
                    "Key.DownArrow",
                    "Key.UpArrow",
                    "Key.Return",
                    "Key.Escape",
                ]
                .iter()
                .all(|key| source.contains(key))
            }) {
                report("keep keyboard navigation inside the open selector");
            }
            if !matches(
                element,
                &[(
                    "height",
                    "Math.min(8,root.model.length)*Grid.u16+Space.room",
                )],
            ) {
                report("size the choice popup by whole rows and both frame insets");
            }
        }
        ("SelectBox", "ScrollView")
        | ("KeymapEditor", "ListView")
        | ("ProcessPopover", "ScrollView") => list_view(element, component, report),
        ("ListScrollbar", "Rectangle") if elements(element).next().is_none() => {
            if !matches(
                element,
                &[
                    ("width", "Space.gutter"),
                    ("end-inset", "root.height>=Grid.u32?Space.large:Space.tight"),
                    ("travel", "root.span-thumb.height"),
                ],
            ) {
                report("reserve thumb travel even in a short list");
            }
        }
        ("ProcessPopover", "Text")
            if binding(element, "text").as_deref() == Some("root.confirm") =>
        {
            if !elements(element)
                .next()
                .is_some_and(|p| kind(&p) == "VerticalLayout")
                || binding(element, "wrap").as_deref() != Some("word-wrap")
            {
                report("give process confirmation text a full line above its actions");
            }
        }
        ("Pane", "PaneJumpButton") => {
            if !binding(element, "x").is_some_and(|x| {
                x.contains("transcript.scrollbar-space+Space.small") && x.contains("-Math.max(")
            }) {
                report("keep Jump to latest clear of the expanded scrollbar");
            }
        }
        ("ListScrollbar", "Rectangle") if named(element, "thumb") => {
            if !matches(
                element,
                &[
                    ("background", "Palette.muted"),
                    ("y", "root.end-inset+root.travel*root.position"),
                ],
            ) {
                report("use verified thumb ink and keep the arrow slots clear");
            }
        }
        ("TranscriptScrollbar", "Rectangle") if named(element, "thumb") => {
            if !matches(
                element,
                &[
                    ("height", "root.thumb-height"),
                    ("y", "root.end-inset+root.travel*root.scroll-place"),
                    ("x", "parent.width-root.end-inset-self.width"),
                    (
                        "border-radius",
                        "Look.inner-radius(parent.border-radius,parent.width,root.end-inset)",
                    ),
                ],
            ) {
                report("inset both ends of the chat thumb and use the drag travel");
            }
        }
        ("TranscriptScrollbar", "Rectangle") if elements(element).next().is_none() => {
            if !matches(
                element,
                &[
                    ("end-inset", "Math.min(Space.tight,self.height/2)"),
                    ("span", "self.height-2*self.end-inset"),
                    ("travel", "self.span-self.thumb-height"),
                    (
                        "thumb-height",
                        "Math.min(self.span,Math.max(Grid.u12,self.span*root.visible-height/Math.max(Grid.pixel,root.total)))",
                    ),
                ],
            ) {
                report("derive chat scrollbar travel from the inset span");
            }
        }
        ("TranscriptScrollbar", "TouchArea") if named(element, "bar") => {
            if !expression(element).contains("root.range/Math.max(Grid.pixel,root.travel)") {
                report("seek with the same travel that positions the chat thumb");
            }
        }
        ("Transcript", "TranscriptScrollbar") => {
            if !matches(element, &[("y", "list.y"), ("height", "list.height")]) {
                report("let the groove cover the viewport without a second inset");
            }
        }
        ("ArtifactPanelCanvasHeader", _)
            if binding(element, "key-id").as_deref() == Some("\"export-audio-overview\"") =>
        {
            if ty != "PanelMenuRow" || !matches(element, &[("room", "options.width")]) {
                report("wrap the audio action inside the export menu");
            }
        }
        ("FlowAction", "Text") if named(element, "caption") => {
            let wrapped = matches(
                element,
                &[
                    ("wrap", "word-wrap"),
                    ("width", "Math.max(0px,root.width-self.x-Space.normal)"),
                ],
            );
            let sized = elements(element).any(|a| matches(&a,&[
                ("height","Math.max(root.button-height,caption.preferred-height+2*Space.tight)"),
                ("width","Math.min(root.room,caption.preferred-width+root.leading+2*Space.normal)"),
            ]));
            if !wrapped || !sized {
                report("fit the entire wrapped action label and its margins");
            }
        }
        _ => (),
    }
}

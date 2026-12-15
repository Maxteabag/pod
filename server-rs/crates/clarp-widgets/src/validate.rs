use crate::{
    ActionKind, Checked, Command, Error, MAX_DEPTH, MAX_NODES, MAX_SPEC_BYTES, Node,
    WidgetManifest, WidgetNode, WidgetSpec,
};

impl WidgetManifest {
    pub fn validate(&self) -> Result<(), Error> {
        if self.title.trim().is_empty() {
            return Err(Error::Invalid("widget title is required"));
        }
        symbol(&self.icon)?;
        if (1..60).contains(&self.refresh_interval_sec) {
            return Err(Error::Invalid(
                "refresh_interval_sec must be 0 or at least 60",
            ));
        }
        if self.spec.is_none() && self.command.is_none() {
            return Err(Error::Invalid("widget needs spec or command"));
        }
        for command in [&self.command, &self.action_command].into_iter().flatten() {
            let valid = match command {
                Command::Shell(text) => !text.trim().is_empty() && !text.contains('\0'),
                Command::Argv(args) => {
                    args.first().is_some_and(|arg| !arg.trim().is_empty())
                        && args.iter().all(|arg| !arg.contains('\0'))
                }
            };
            if !valid {
                return Err(Error::Invalid("invalid widget command"));
            }
        }
        self.initial_spec()?;
        Ok(())
    }

    pub(crate) fn initial_spec(&self) -> Result<Option<WidgetSpec>, Error> {
        self.spec
            .as_ref()
            .map(|raw| WidgetSpec::parse(raw.get().as_bytes()))
            .transpose()
    }
}

impl WidgetSpec {
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() > MAX_SPEC_BYTES {
            return Err(Error::TooLarge);
        }
        let spec: Self = serde_json::from_slice(bytes)
            .map_err(|_| Error::Invalid("invalid Widget DSL v1 JSON"))?;
        if spec.version != 1 {
            return Err(Error::Invalid("widget spec version must be 1"));
        }
        if let Some(theme) = &spec.theme {
            for color in [
                &theme.background,
                &theme.background_end,
                &theme.foreground,
                &theme.muted,
                &theme.accent,
            ] {
                hex(color.as_deref())?;
            }
        }
        for layout in [&spec.small, &spec.medium, &spec.large, &spec.body]
            .into_iter()
            .flatten()
        {
            validate_node(layout, 1, &mut 0)?;
        }
        Ok(spec)
    }
}

pub(crate) fn binding_key(text: &str) -> Option<&str> {
    text.strip_prefix("{{state.")
        .and_then(|rest| rest.strip_suffix("}}"))
        .filter(|key| !key.is_empty() && !key.contains(['{', '}']))
}

fn hex(color: Option<&str>) -> Result<(), Error> {
    if color.is_none_or(|color| {
        color.strip_prefix('#').is_some_and(|digits| {
            matches!(digits.len(), 3 | 4 | 6 | 8) && digits.bytes().all(|b| b.is_ascii_hexdigit())
        })
    }) {
        Ok(())
    } else {
        Err(Error::Invalid("widget color must be hex"))
    }
}

fn palette(color: Option<&str>) -> Result<(), Error> {
    match color {
        Some("foreground" | "muted" | "accent") => Ok(()),
        _ => hex(color),
    }
}

fn symbol(name: &str) -> Result<(), Error> {
    if name
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        Ok(())
    } else {
        Err(Error::Invalid("invalid widget SF Symbol"))
    }
}

fn safe_url(input: &str) -> Result<(), Error> {
    const PREFIXES: &[&str] = &[
        "https://",
        "http://",
        "mailto:",
        "tel:",
        "clarp://",
        "pod://",
        "zoommtg://",
        "msteams://",
    ];
    let allowed = PREFIXES.iter().any(|prefix| {
        input
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
            && input.len() > prefix.len()
    });
    if !allowed
        || input
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
        || url::Url::parse(input).is_err()
    {
        return Err(Error::Invalid("invalid or unsupported widget URL"));
    }
    Ok(())
}

fn validate_node(node: &WidgetNode, depth: usize, count: &mut usize) -> Result<(), Error> {
    *count += 1;
    if depth > MAX_DEPTH || *count > MAX_NODES {
        return Err(Error::Invalid(
            "widget layout exceeds depth 12 or 200 nodes",
        ));
    }
    hex(node.background.as_deref())?;
    hex(node.border_color.as_deref())?;
    match &node.content {
        Node::Vstack { children, .. }
        | Node::Hstack { children, .. }
        | Node::Zstack { children, .. } => {
            for child in children {
                validate_node(child, depth + 1, count)?;
            }
        }
        Node::Icon { name, color, .. } => {
            symbol(name)?;
            palette(color.as_deref())?;
        }
        Node::Text { color, .. } | Node::Countdown { color, .. } | Node::Bars { color, .. } => {
            palette(color.as_deref())?;
        }
        Node::Divider { color } => hex(color.as_deref())?,
        Node::Badge { icon, color, .. } => {
            if let Some(icon) = icon {
                symbol(icon)?;
            }
            hex(color.as_deref())?;
        }
        Node::Progress {
            value,
            color,
            track_color,
            ..
        } => {
            if !(0.0..=1.0).contains(value) {
                return Err(Error::Invalid("widget progress must be between 0 and 1"));
            }
            palette(color.as_deref())?;
            hex(track_color.as_deref())?;
        }
        Node::DotGrid { columns, items, .. } => {
            if *columns == 0 {
                return Err(Error::Invalid("widget dot_grid needs at least one column"));
            }
            for dot in items {
                hex(dot.color.as_deref())?;
            }
        }
        Node::Button {
            icon,
            color,
            action_kind,
            url,
            ..
        } => {
            if let Some(icon) = icon {
                symbol(icon)?;
            }
            hex(color.as_deref())?;
            if let Some(url) = url {
                safe_url(url)?;
            } else if matches!(action_kind, ActionKind::OpenUrl) {
                return Err(Error::Invalid("open_url widget button needs url"));
            }
        }
        Node::Toggle {
            checked: Checked::Binding(text),
            ..
        } if binding_key(text).is_none() => {
            return Err(Error::Invalid(
                "widget toggle requires a Boolean or {{state.key}}",
            ));
        }
        _ => {}
    }
    Ok(())
}

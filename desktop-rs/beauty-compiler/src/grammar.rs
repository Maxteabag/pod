//! Physical limits shared by generated themes and user imports.
use serde::Deserialize;

macro_rules! vocabulary {
    ($ty:ident: $($variant:ident => $value:literal),+) => {
        #[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
        pub enum $ty { $(#[serde(rename=$value)] $variant),+ }
        impl $ty {
            pub const fn token(self) -> &'static str {
                match self { $(Self::$variant => $value),+ }
            }
        }
    };
}
vocabulary!(Material: Flat => "flat", Lifted => "lifted", Recessed => "recessed", Glass => "glass");
vocabulary!(Rhythm: Compact => "compact", Regular => "regular", Airy => "airy");
vocabulary!(Stream: Log => "log", Editorial => "editorial", Bubble => "bubble", Tactile => "tactile");
vocabulary!(Avatar: Round => "round", Soft => "soft", Tile => "tile");
vocabulary!(Chrome: Sans => "sans", Serif => "serif", Mono => "mono");

vocabulary!(PanelChrome: Borderless => "borderless", Hairline => "hairline", Framed => "framed");
vocabulary!(ComposerStyle: Floating => "floating", Docked => "docked", Sheet => "sheet");
vocabulary!(SidebarStyle: Floating => "floating", Ruled => "ruled", Slot => "slot");
vocabulary!(DisplayFace: Sans => "sans", Serif => "serif", Grotesque => "grotesque", Mono => "mono", PaperMono => "paper-mono");
vocabulary!(Texture: None => "none", PaperGrain => "paper-grain", DotGrid => "dot-grid",
    Linen => "linen", FineNoise => "fine-noise", AmbientGlow => "ambient-glow");
vocabulary!(GradientKind: Linear => "linear", Radial => "radial",
    Reeded => "reeded", Frosted => "frosted", Faceted => "faceted");

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Gradient {
    pub kind: GradientKind,
    #[serde(deserialize_with = "stops")]
    pub stops: [crate::color::Rgb; 3],
}

fn stops<'de, D: serde::Deserializer<'de>>(d: D) -> Result<[crate::color::Rgb; 3], D::Error> {
    use serde::de::Error;
    let colors = <[String; 3]>::deserialize(d)?;
    let mut result = [[0; 3]; 3];
    for (i, hex) in colors.iter().enumerate() {
        result[i] = crate::color::parse_rgb(hex).ok_or_else(|| {
            D::Error::custom(format!(
                "backdropGradient.stops[{i}] must be opaque #RRGGBB"
            ))
        })?;
    }
    Ok(result)
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Grammar {
    pub material: Material,
    pub rhythm: Rhythm,
    pub stream: Stream,
    pub chrome: Chrome,
    pub avatar: Avatar,
    pub weight: u16,
    pub tracking: f64,
    pub stroke: u8,
    pub inset: u8,
    pub inner: u8,
    pub duration: u16,
    pub damping: f64,
    pub ratio: f64,
    pub leading: f64,
    pub ui_leading: f64,
    pub target: u8,
    pub panel_chrome: PanelChrome,
    pub composer_style: ComposerStyle,
    pub sidebar_style: SidebarStyle,
    pub display_face: DisplayFace,
    pub texture: Texture,
    pub surface_opacity: f64,
    pub backdrop_gradient: Option<Gradient>,
}

impl DisplayFace {
    pub const fn family(self) -> &'static str {
        match self {
            Self::Sans => "Figtree",
            Self::Grotesque => "Space Grotesk",
            Self::Mono => "IBM Plex Mono",
            Self::PaperMono => "Paper Mono",
            Self::Serif => "Lora",
        }
    }
}

impl Grammar {
    /// Fill only new fields, preserving the exact source document in Studio.
    /// V1 presets keep their declared stroke and text hierarchy.
    pub(crate) fn parse(input: &serde_json::Value) -> Result<Self, String> {
        let mut value = input.clone();
        let fields = value.as_object_mut().ok_or("grammar must be an object")?;
        let stroke = fields.get("stroke").and_then(|n| n.as_u64());
        let mode = match stroke {
            Some(0) => "borderless",
            Some(2) => "framed",
            _ => "hairline",
        };
        let face = match fields.get("chrome").and_then(|v| v.as_str()) {
            Some("mono") => "mono",
            Some("serif") => "serif",
            _ => "sans",
        };
        for (key, default) in [
            ("panelChrome", mode),
            ("sidebarStyle", "floating"),
            ("composerStyle", "floating"),
            ("texture", "none"),
            ("displayFace", face),
        ] {
            fields.entry(key).or_insert_with(|| default.into());
        }
        fields.entry("surfaceOpacity").or_insert_with(|| 1.0.into());
        serde_json::from_value(value).map_err(|e| format!("grammar · {e}"))
    }

    pub fn clearance(self) -> u8 {
        self.inset.max((self.stroke + 4).next_multiple_of(2))
    }

    /// Measured outer radius follows the actual control inset.
    pub fn composer_radius(self) -> u8 {
        self.inner + self.clearance()
    }

    pub fn duration_ms(self, reduced: bool) -> u16 {
        if reduced { 0 } else { self.duration }
    }

    /// Scale the base message gap before snapping it to the preference's grid.
    pub fn stream_spacing_factor(self) -> f64 {
        let density = match self.rhythm {
            Rhythm::Compact => 0.75,
            Rhythm::Regular => 1.0,
            Rhythm::Airy => 1.35,
        };
        let spacing = match self.stream {
            Stream::Log => 0.5,
            Stream::Bubble => 0.85,
            Stream::Tactile => 1.0,
            Stream::Editorial => 1.15,
        };
        density * spacing
    }

    pub fn validate(self, radius: u64) -> Result<(), String> {
        for (key, value, min, max) in [
            ("weight", f64::from(self.weight), 500., 800.),
            ("tracking", self.tracking, -0.5, 1.),
            ("stroke", f64::from(self.stroke), 0., 2.),
            ("surfaceOpacity", self.surface_opacity, 0.70, 1.),
            ("duration", f64::from(self.duration), 80., 400.),
            ("damping", self.damping, 0.8, 1.2),
            ("ratio", self.ratio, 1.125, 1.333),
            ("leading", self.leading, 1.35, 1.6),
            ("uiLeading", self.ui_leading, 1.2, 1.4),
        ] {
            if !(min..=max).contains(&value) {
                return Err(format!("grammar.{key} is {value}, expected {min}..={max}"));
            }
        }
        for (key, px, min, max) in [
            ("inner", self.inner, 0, 16),
            ("inset", self.inset, 0, 8),
            ("target", self.target, 32, 48),
        ] {
            if !(min..=max).contains(&px) || px % 2 != 0 {
                return Err(format!(
                    "grammar.{key} is {px}px, expected even {min}..={max}px"
                ));
            }
        }
        let expected = match self.panel_chrome {
            PanelChrome::Borderless => 0,
            PanelChrome::Hairline => 1,
            PanelChrome::Framed => 2,
        };
        if self.stroke != expected {
            return Err(format!(
                "grammar.panelChrome {} requires stroke {expected}, got {}",
                self.panel_chrome.token(),
                self.stroke
            ));
        }
        let outer = self.inner + self.inset;
        if radius != u64::from(outer) {
            return Err(format!(
                "radius {radius}px must equal inner {} + inset {} = {outer}px",
                self.inner, self.inset
            ));
        }
        if self.clearance() < self.stroke + 4
            || self.composer_radius() - self.inner != self.clearance()
        {
            return Err("composer radius must leave four clear pixels after the frame".into());
        }
        self.prove_row()
    }

    /// In sidebar.slint, search and the square New chat action share
    /// a row. Padding is 8 on each end and the gap is 6. Scope buttons
    /// have a 24px minimum and switch to icons before their labels elide.
    /// Width is tightest at each mode's left endpoint. Vertical demand
    /// increases monotonically with Look.unit over 0.85 through 1.5.
    fn prove_row(self) -> Result<(), String> {
        let target = f64::from(self.target);
        let line = (11. * 1.5 * self.ratio * self.ui_leading).ceil();
        let needed = line + 2. * f64::from(self.stroke) + 2.;
        if needed > target {
            return Err(format!(
                "SectionHeader needs {needed}px at 150%, grammar.target is {target}px"
            ));
        }
        for (mode, width) in [("compact", 120.), ("narrow", 180.), ("wide", 300.)] {
            let search = width - 2. * 8. - 6. - target;
            // Outer list padding plus the widest inset.
            let inset = if width < 180. { 4. } else { 8. + 10. };
            let scope = (width - 2. * inset - 2. * 4. - 3. * 2.) / 4.;
            if search < target || scope < 24. {
                return Err(format!(
                    "{mode} sidebar leaves {search}px for search and {scope}px per filter"
                ));
            }
        }
        Ok(())
    }
}

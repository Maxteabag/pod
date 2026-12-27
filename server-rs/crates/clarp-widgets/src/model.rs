use serde::{Deserialize, Serialize};
use serde_json::{Value, value::RawValue};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WidgetSize {
    Small,
    Medium,
    Large,
}

fn sizes() -> Vec<WidgetSize> {
    vec![WidgetSize::Small, WidgetSize::Medium, WidgetSize::Large]
}

fn widget_icon() -> String {
    "square.grid.2x2.fill".into()
}

const fn refresh_interval() -> u64 {
    900
}

const fn order() -> i64 {
    1000
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Command {
    Shell(String),
    Argv(Vec<String>),
}

#[derive(Debug, Deserialize, Serialize)]
pub struct WidgetManifest {
    pub title: String,
    pub subtitle: Option<String>,
    #[serde(default = "widget_icon")]
    pub icon: String,
    #[serde(default = "sizes")]
    pub sizes: Vec<WidgetSize>,
    #[serde(default = "refresh_interval")]
    pub refresh_interval_sec: u64,
    #[serde(default = "order")]
    pub order: i64,
    // Preserve the wire bytes so even whitespace in an uploaded spec counts.
    pub spec: Option<Box<RawValue>>,
    pub command: Option<Command>,
    pub action_command: Option<Command>,
}

#[derive(Debug, Deserialize)]
pub struct UpsertOptions {
    // An explicit null is a JSON state value. An omitted state preserves existing state.
    #[serde(default, deserialize_with = "present_state")]
    pub state: Option<Value>,
    pub publish_to_session: Option<String>,
}

fn present_state<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(de).map(Some)
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ActionRequest {
    pub action: String,
    #[serde(default = "empty_object")]
    pub payload: Value,
}

fn empty_object() -> Value {
    Value::Object(Default::default())
}

#[derive(Debug, Deserialize)]
pub struct PublishRequest {
    pub session: String,
    pub caption: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct WidgetIdentity {
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub icon: String,
    pub sizes: Vec<WidgetSize>,
    pub refresh_interval_sec: u64,
    pub order: i64,
    pub updated_at: u64,
    pub has_command: bool,
    pub has_action_command: bool,
}

#[derive(Debug, Serialize)]
pub struct WidgetSummary {
    #[serde(flatten)]
    pub identity: WidgetIdentity,
    pub theme: Option<WidgetTheme>,
    /// The agent whose words are in it, for the Host alone: it says who may read them.
    #[serde(skip)]
    pub maker: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct WidgetDetail {
    #[serde(flatten)]
    pub identity: WidgetIdentity,
    pub generated_at: u64,
    pub stale: bool,
    pub error: Option<String>,
    pub spec: Option<WidgetSpec>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WidgetSpec {
    pub version: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<WidgetTheme>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub small: Option<WidgetNode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub medium: Option<WidgetNode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub large: Option<WidgetNode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<WidgetNode>,
}

impl WidgetSpec {
    pub fn layout(&self, size: WidgetSize) -> Option<&WidgetNode> {
        let preferred = match size {
            WidgetSize::Small => &self.small,
            WidgetSize::Medium => &self.medium,
            WidgetSize::Large => &self.large,
        };
        [
            preferred,
            &self.body,
            &self.medium,
            &self.small,
            &self.large,
        ]
        .into_iter()
        .find_map(Option::as_ref)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WidgetTheme {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background_end: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gradient_angle: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub foreground: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub muted: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<Font>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border_style: Option<Border>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub padding: Option<f64>,
}

macro_rules! choices {
    ($name:ident, $case:literal, $($variant:ident),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Deserialize, Serialize)]
        #[serde(rename_all = $case)]
        pub enum $name { $($variant),+ }
    };
}

choices!(Font, "snake_case", System, Serif, Mono, Rounded);
choices!(Border, "snake_case", None, Subtle, Airmail, Retro, Card);
choices!(MaxWidth, "snake_case", Fill);
choices!(VerticalAlign, "snake_case", Top, Center, Bottom);
choices!(HorizontalAlign, "snake_case", Leading, Center, Trailing);
choices!(
    OverlayAlign,
    "camelCase",
    Center,
    Leading,
    Trailing,
    Top,
    Bottom,
    TopLeading,
    TopTrailing,
    BottomLeading,
    BottomTrailing,
    FirstTextBaseline,
    LastTextBaseline,
    LeadingFirstTextBaseline,
    TrailingFirstTextBaseline,
    LeadingLastTextBaseline,
    TrailingLastTextBaseline
);
choices!(Weight, "snake_case", Regular, Medium, Semibold, Bold, Heavy);
choices!(CountdownStyle, "snake_case", Timer, Relative, Date, Time);
choices!(Tone, "snake_case", Positive, Negative, Neutral);
choices!(ProgressStyle, "snake_case", Bar, Ring);
choices!(DotState, "snake_case", Done, Today, Todo, Accent, Empty);
choices!(ButtonStyle, "snake_case", Filled, Tinted, Outline, Plain);
choices!(
    ActionKind,
    "snake_case",
    Action,
    OpenUrl,
    OpenAgent,
    PromptAgent,
    Refresh
);

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Checked {
    Bool(bool),
    Binding(String),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Dot {
    pub state: DotState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WidgetNode {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub padding: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub corner_radius: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_width: Option<MaxWidth>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_height: Option<MaxWidth>,
    #[serde(flatten)]
    pub content: Node,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Node {
    Vstack {
        #[serde(skip_serializing_if = "Option::is_none")]
        spacing: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        align: Option<HorizontalAlign>,
        children: Vec<WidgetNode>,
    },
    Hstack {
        #[serde(skip_serializing_if = "Option::is_none")]
        spacing: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        align: Option<VerticalAlign>,
        children: Vec<WidgetNode>,
    },
    Zstack {
        #[serde(skip_serializing_if = "Option::is_none")]
        align: Option<OverlayAlign>,
        children: Vec<WidgetNode>,
    },
    Spacer {
        #[serde(skip_serializing_if = "Option::is_none")]
        min_length: Option<f64>,
    },
    Divider {
        #[serde(skip_serializing_if = "Option::is_none")]
        color: Option<String>,
    },
    Text {
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        size: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        weight: Option<Weight>,
        #[serde(skip_serializing_if = "Option::is_none")]
        color: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        font: Option<Font>,
        #[serde(skip_serializing_if = "Option::is_none")]
        lines: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        align: Option<HorizontalAlign>,
        #[serde(skip_serializing_if = "Option::is_none")]
        strikethrough: Option<bool>,
    },
    Icon {
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        size: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        color: Option<String>,
    },
    Badge {
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        icon: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        color: Option<String>,
    },
    Countdown {
        target_epoch: i64,
        #[serde(skip_serializing_if = "Option::is_none")]
        style: Option<CountdownStyle>,
        #[serde(skip_serializing_if = "Option::is_none")]
        size: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        weight: Option<Weight>,
        #[serde(skip_serializing_if = "Option::is_none")]
        color: Option<String>,
    },
    Metric {
        value: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        delta: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        delta_tone: Option<Tone>,
        #[serde(skip_serializing_if = "Option::is_none")]
        size: Option<f64>,
    },
    Progress {
        value: f64,
        #[serde(skip_serializing_if = "Option::is_none")]
        style: Option<ProgressStyle>,
        #[serde(skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        color: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        track_color: Option<String>,
    },
    Bars {
        values: Vec<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        labels: Option<Vec<String>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        highlight_last: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        color: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        height: Option<f64>,
    },
    DotGrid {
        columns: u64,
        items: Vec<Dot>,
        #[serde(skip_serializing_if = "Option::is_none")]
        dot_size: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        spacing: Option<f64>,
    },
    Button {
        label: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        icon: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        style: Option<ButtonStyle>,
        #[serde(skip_serializing_if = "Option::is_none")]
        size: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        height: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        color: Option<String>,
        action_kind: ActionKind,
        #[serde(skip_serializing_if = "Option::is_none")]
        action: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        payload: Option<Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        session: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        prompt: Option<String>,
    },
    Toggle {
        label: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        subtitle: Option<String>,
        checked: Checked,
        action: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        payload: Option<Value>,
    },
}

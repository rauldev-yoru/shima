//! View schema v1 (`"shima": "view/1"`): what a plugin sends with `ui/update` (a full snapshot)
//! and the alert it sends with `alert/raise`. Closed component set, semantic tones only.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

pub const VIEW_SCHEMA: &str = "view/1";
pub const ALERT_SCHEMA: &str = "alert/1";

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct View {
    pub shima: String,
    #[serde(default)]
    pub plugin: String,
    pub rev: u64,
    #[serde(default)]
    pub locale: Option<String>,
    #[serde(default)]
    pub stale_after_s: Option<u32>,
    #[serde(default)]
    pub pill: Option<Pill>,
    #[serde(default)]
    pub pages: Vec<Page>,
}

/// Closed pill content of one plugin; only the owner's is shown.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Pill {
    /// 0-100; 0 = a fallback claim (the built-in clock): it owns the pill only while no other
    /// plugin claims it, and never counts in `+N`. A plugin that wants no pill sends no `Pill`.
    #[serde(default)]
    pub relevance: u8,
    #[serde(default)]
    pub leading: Option<Node>,
    #[serde(default)]
    pub center: Option<Node>,
    #[serde(default)]
    pub trailing: Option<Node>,
    #[serde(default)]
    pub minimal: Option<Node>,
    #[serde(default)]
    pub action: Option<Action>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Page {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub icon: Option<IconRef>,
    #[serde(default)]
    pub attention: bool,
    #[serde(default)]
    pub body: Vec<Node>,
}

/// Decorative icon inside another component (the component carries the accessible name).
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct IconRef {
    pub glyph: String,
    #[serde(default)]
    pub tone: Tone,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    #[default]
    Neutral,
    Secondary,
    Tertiary,
    Ok,
    Info,
    Warn,
    Crit,
    Accent,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TextStyle {
    Caption,
    Footnote,
    #[default]
    Body,
    Headline,
    Title,
    Display,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Weight {
    #[default]
    Regular,
    Medium,
    Semibold,
    Bold,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
}

/// One node of the tree. `fallback` (any node) replaces a type this host doesn't know; without
/// it the unknown node is dropped by validation.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub id: Option<String>,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Kind {
    Text(Text),
    Icon(Icon),
    Badge(Badge),
    Dot(Dot),
    Progress(Progress),
    Ring(Ring),
    Time(Time),
    Row(Row),
    Kv(Kv),
    Button(Button),
    NowPlaying(NowPlaying),
    Image(Image),
    Empty(Empty),
    Stack(Stack),
    Section(Section),
    Spacer(Spacer),
    Divider(Divider),
    #[serde(skip)]
    Unknown(String),
}

const KNOWN: [&str; 17] =
    ["text", "icon", "badge", "dot", "progress", "ring", "time", "row", "kv", "button", "now_playing", "image", "empty", "stack", "section", "spacer", "divider"];

impl<'de> Deserialize<'de> for Node {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Node::from_value(Value::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

/// Plugins written in Rust (the `shima-plugin` SDK) send the same types they are validated as.
impl Serialize for Node {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut v = serde_json::to_value(&self.kind).map_err(serde::ser::Error::custom)?;
        if let (Some(id), Some(m)) = (&self.id, v.as_object_mut()) {
            m.insert("id".into(), id.clone().into());
        }
        v.serialize(s)
    }
}

/// Positional id of a node without an explicit `id`: `<page>/<i>` for body nodes, then one
/// segment per level. Diff and layout both build ids with it, so dirty ids match `NodeBox` ids.
pub fn node_path(parent: &str, seg: impl std::fmt::Display) -> String {
    format!("{parent}/{seg}")
}

impl Node {
    fn from_value(mut v: Value) -> Result<Node, serde_json::Error> {
        let id = v.get("id").and_then(Value::as_str).map(str::to_owned);
        let ty = v.get("type").and_then(Value::as_str).unwrap_or_default().to_owned();
        if KNOWN.contains(&ty.as_str()) {
            return Ok(Node { id, kind: Kind::deserialize(v)? });
        }
        match v.get_mut("fallback").map(Value::take) {
            Some(fb) => {
                let mut n = Node::from_value(fb)?;
                n.id = n.id.or(id);
                Ok(n)
            }
            None => Ok(Node { id, kind: Kind::Unknown(ty) }),
        }
    }

    pub fn type_name(&self) -> &str {
        match &self.kind {
            Kind::Text(_) => "text",
            Kind::Icon(_) => "icon",
            Kind::Badge(_) => "badge",
            Kind::Dot(_) => "dot",
            Kind::Progress(_) => "progress",
            Kind::Ring(_) => "ring",
            Kind::Time(_) => "time",
            Kind::Row(_) => "row",
            Kind::Kv(_) => "kv",
            Kind::Button(_) => "button",
            Kind::NowPlaying(_) => "now_playing",
            Kind::Image(_) => "image",
            Kind::Empty(_) => "empty",
            Kind::Stack(_) => "stack",
            Kind::Section(_) => "section",
            Kind::Spacer(_) => "spacer",
            Kind::Divider(_) => "divider",
            Kind::Unknown(t) => t,
        }
    }

    /// Accessible name: explicit `label`/`alt`, else the visible text.
    pub fn label(&self) -> Option<&str> {
        match &self.kind {
            Kind::Text(t) => Some(&t.text),
            Kind::Icon(i) => i.label.as_deref(),
            Kind::Badge(b) => b.label.as_deref().or(Some(&b.text)),
            Kind::Dot(d) => d.label.as_deref(),
            Kind::Progress(p) => p.label.as_deref(),
            Kind::Ring(r) => r.label.as_deref(),
            Kind::Row(r) => r.label.as_deref().or(Some(&r.title)),
            Kind::Button(b) => b.label.as_deref().or(b.text.as_deref()),
            Kind::NowPlaying(n) => Some(&n.title),
            Kind::Image(i) => i.alt.as_deref(),
            Kind::Empty(e) => Some(&e.text),
            Kind::Section(s) => s.title.as_deref(),
            _ => None,
        }
    }

    /// Child nodes with their [`node_path`] segment.
    pub fn children(&self) -> Vec<(String, &Node)> {
        fn indexed(v: &[Node]) -> Vec<(String, &Node)> {
            v.iter().enumerate().map(|(i, n)| (i.to_string(), n)).collect()
        }
        match &self.kind {
            Kind::Stack(s) => indexed(&s.children),
            Kind::Section(s) => s.trailing.as_deref().map(|t| ("trailing".to_owned(), t)).into_iter().chain(indexed(&s.children)).collect(),
            Kind::Row(r) => indexed(&r.accessories),
            Kind::Kv(k) => k.items.iter().enumerate().filter_map(|(i, it)| it.accessory.as_deref().map(|a| (i.to_string(), a))).collect(),
            _ => Vec::new(),
        }
    }
}

fn one() -> u8 {
    1
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Text {
    pub text: String,
    #[serde(default)]
    pub style: TextStyle,
    #[serde(default)]
    pub tone: Tone,
    #[serde(default)]
    pub weight: Weight,
    #[serde(default = "one")]
    pub max_lines: u8,
    #[serde(default)]
    pub align: Align,
    #[serde(default)]
    pub max_chars: Option<u16>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Icon {
    pub glyph: String,
    #[serde(default)]
    pub tone: Tone,
    #[serde(default = "Icon::default_size")]
    pub size: u8,
    #[serde(default)]
    pub label: Option<String>,
}

impl Icon {
    fn default_size() -> u8 {
        16
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Badge {
    pub text: String,
    #[serde(default)]
    pub tone: Tone,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Dot {
    pub tone: Tone,
    #[serde(default)]
    pub pulse: bool,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Progress {
    /// 0..=1; `null`/absent = indeterminate.
    #[serde(default)]
    pub value: Option<f32>,
    #[serde(default)]
    pub tone: Tone,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub segments: Option<u8>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Ring {
    pub value: f32,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub tone: Tone,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeFormat {
    #[default]
    Relative,
    Elapsed,
    Countdown,
    /// The user's short time without seconds (Windows' own format).
    Clock,
    /// The user's long date.
    Date,
}

/// Rendered and advanced by the host: plugins never publish once per second.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Time {
    #[serde(default)]
    pub since: Option<String>,
    #[serde(default)]
    pub until: Option<String>,
    #[serde(default)]
    pub format: TimeFormat,
    #[serde(default)]
    pub tone: Tone,
    #[serde(default)]
    pub style: TextStyle,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Row {
    pub title: String,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub icon: Option<IconRef>,
    #[serde(default)]
    pub accessories: Vec<Node>,
    #[serde(default)]
    pub action: Option<Action>,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Kv {
    pub items: Vec<KvItem>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct KvItem {
    pub k: String,
    pub v: String,
    #[serde(default)]
    pub tone: Tone,
    #[serde(default)]
    pub accessory: Option<Box<Node>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ButtonStyle {
    #[default]
    Neutral,
    Primary,
    Danger,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Button {
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub icon: Option<IconRef>,
    pub action: Action,
    #[serde(default)]
    pub style: ButtonStyle,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct NowPlaying {
    pub title: String,
    #[serde(default)]
    pub artist: Option<String>,
    #[serde(default)]
    pub art: Option<Image>,
    #[serde(default)]
    pub position_s: Option<f64>,
    #[serde(default)]
    pub duration_s: Option<f64>,
    #[serde(default)]
    pub playing: bool,
    /// Playback speed the host advances `position_s` with while `playing` (default 1).
    #[serde(default)]
    pub rate: Option<f64>,
    /// One line shown under the artist, as sent (the simple mode: the plugin updates it).
    #[serde(default)]
    pub lyric_line: Option<String>,
    /// Synced lyrics the host advances itself, on the same clock as `position_s` (see
    /// [`crate::lyrics`]): one frame per line change, none while paused.
    #[serde(default)]
    pub lyrics: Option<Lyrics>,
    /// `command` ids sent back to the plugin by the transport buttons.
    #[serde(default)]
    pub prev: Option<String>,
    #[serde(default)]
    pub toggle: Option<String>,
    #[serde(default)]
    pub next: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Lyrics {
    /// Sorted by `t_ms`; an empty `text` marks an instrumental part.
    pub lines: Vec<LyricLine>,
    /// Added to the playback position before a line is picked: > 0 shows the lines earlier.
    #[serde(default)]
    pub offset_ms: i32,
    /// While playing, the line being sung replaces the plugin's pill `center` (when this view owns
    /// the pill); gaps and pauses show the `center` again.
    #[serde(default)]
    pub pill: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct LyricLine {
    /// Where the line starts, in ms of the track.
    pub t_ms: u32,
    pub text: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageShape {
    Square,
    #[default]
    Rounded,
    Circle,
}

/// Local bytes only (`data:` base64 or `plugin://` file); the host never fetches URLs.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Image {
    pub src: String,
    #[serde(default = "Image::default_size")]
    pub size: u8,
    #[serde(default)]
    pub shape: ImageShape,
    #[serde(default)]
    pub alt: Option<String>,
}

impl Image {
    fn default_size() -> u8 {
        32
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Empty {
    pub text: String,
    #[serde(default)]
    pub icon: Option<IconRef>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub enum Dir {
    #[default]
    #[serde(rename = "v")]
    V,
    #[serde(rename = "h")]
    H,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Gap {
    Xs,
    #[default]
    S,
    M,
    L,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Stack {
    #[serde(default)]
    pub dir: Dir,
    #[serde(default)]
    pub gap: Gap,
    #[serde(default)]
    pub align: Align,
    pub children: Vec<Node>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Section {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub trailing: Option<Box<Node>>,
    pub children: Vec<Node>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Spacer {
    #[serde(default)]
    pub size: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Divider {}

/// What a click does. Always user-initiated; the host validates and performs it.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    OpenUrl {
        url: String,
    },
    OpenUri {
        uri: String,
    },
    /// `sensitive` (a one-time code, a token): kept out of Windows' clipboard history and cloud
    /// sync.
    Copy {
        text_to_copy: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        sensitive: bool,
    },
    Command {
        id: String,
    },
    OpenPage {
        page: String,
    },
    Host {
        verb: HostVerb,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HostVerb {
    Dismiss,
    Mute,
    Snooze,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Warn,
    Crit,
}

/// `alert/raise` params.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct AlertSpec {
    #[serde(default)]
    pub shima: Option<String>,
    pub key: String,
    pub severity: Severity,
    #[serde(default)]
    pub since: Option<String>,
    #[serde(default)]
    pub ttl_s: Option<u32>,
    #[serde(default)]
    pub sticky: Option<bool>,
    #[serde(default)]
    pub cooldown_s: Option<u32>,
    #[serde(default)]
    pub icon: Option<IconRef>,
    pub title: String,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub actions: Vec<AlertAction>,
}

/// One button of an alert: `{id, text, kind, ...}`, the action's fields beside its own. A
/// `command` keeps its opaque id in `command` (the alert action's `id` names the button), and
/// without it the button's `id` is the command id.
#[derive(Clone, Debug, PartialEq)]
pub struct AlertAction {
    pub id: String,
    pub text: String,
    pub action: Action,
}

impl<'de> Deserialize<'de> for AlertAction {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let Value::Object(mut m) = Value::deserialize(d)? else { return Err(D::Error::custom("alert action must be an object")) };
        let mut field = |k: &'static str| match m.remove(k) {
            Some(Value::String(s)) => Ok(s),
            Some(_) => Err(D::Error::custom(format!("alert action `{k}` must be a string"))),
            None => Err(D::Error::missing_field(k)),
        };
        let (id, text) = (field("id")?, field("text")?);
        // Both `Action::Command` and the button are named `id`: the command's moves to `command`.
        if m.get("kind").and_then(Value::as_str) == Some("command") {
            let cmd = m.remove("command").unwrap_or_else(|| Value::String(id.clone()));
            m.insert("id".into(), cmd);
        }
        let action = Action::deserialize(Value::Object(m)).map_err(D::Error::custom)?;
        Ok(AlertAction { id, text, action })
    }
}

impl Serialize for AlertAction {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut v = serde_json::to_value(&self.action).map_err(serde::ser::Error::custom)?;
        let m = v.as_object_mut().ok_or_else(|| serde::ser::Error::custom("action is not an object"))?;
        if let Some(cmd) = m.remove("id").filter(|c| c.as_str() != Some(&self.id)) {
            m.insert("command".into(), cmd);
        }
        m.insert("id".into(), self.id.clone().into());
        m.insert("text".into(), self.text.clone().into());
        v.serialize(s)
    }
}

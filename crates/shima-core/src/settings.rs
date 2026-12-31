//! Settings: the restricted JSON Schema 2020-12 subset a manifest declares under `settings`, the
//! host-side validator (no JSON Schema engine: this subset is all the settings UI can draw), the
//! per-plugin `settings.json` (values plus the reserved `muted` list the host enforces) and the
//! island's global settings (quiet hours).
//!
//! Subset: `{"type": "object", "properties": {...}, "required": [...]}` with flat properties of
//! type `string` (`minLength`, `maxLength`, `enum`, `format: "uri"`, `writeOnly: true` = a secret
//! kept by the host in DPAPI, never in `settings.json`), `integer` / `number` (`minimum`,
//! `maximum`) and `boolean`, each with optional `title`, `description` and `default`. Anything
//! else is rejected, like unknown manifest fields.

use crate::alerts::{MuteRule, QueueConfig, QuietHours};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Reserved key of `settings.json`: the user's alert mutes for the plugin.
pub const MUTED: &str = "muted";
const MAX_FIELDS: usize = 32;
const MAX_OPTIONS: usize = 32;
const MAX_TITLE_CHARS: usize = 64;
const MAX_DESCRIPTION_CHARS: usize = 512;
/// Characters of a text setting.
pub const MAX_TEXT_CHARS: usize = 8 * 1024;
/// Bytes of a secret (OAuth tokens and JWTs fit).
pub const MAX_SECRET_BYTES: usize = 16 * 1024;
const MAX_MUTES: usize = 64;
const MAX_MUTE_PATTERN_CHARS: usize = 128;

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Text {
        min_len: usize,
        max_len: usize,
        uri: bool,
    },
    /// `writeOnly` string: stored by the host (DPAPI), fetched by the plugin with `secrets/get`.
    Secret,
    Integer {
        min: Option<i64>,
        max: Option<i64>,
    },
    Number {
        min: Option<f64>,
        max: Option<f64>,
    },
    Boolean,
    Choice(Vec<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub key: String,
    /// `title`, or the key.
    pub title: String,
    pub description: Option<String>,
    pub kind: Kind,
    pub default: Option<Value>,
    pub required: bool,
}

/// Why a value is refused; the settings UI turns it into a message.
#[derive(Clone, Debug, PartialEq)]
pub enum FieldError {
    Required,
    WrongType,
    TooShort(usize),
    TooLong(usize),
    BelowMin(f64),
    AboveMax(f64),
    NotAnOption,
    NotUri,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Schema {
    /// In manifest order.
    pub fields: Vec<Field>,
}

/// The `settings` document as written (deserialized straight from the manifest's text so the
/// property order survives); [`Schema::from_doc`] validates it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchemaDoc {
    #[serde(rename = "type")]
    ty: String,
    #[serde(default)]
    properties: Ordered,
    #[serde(default)]
    required: Vec<String>,
}

/// A JSON object's entries in document order (the form follows the manifest; serde_json's `Map`
/// sorts its keys).
#[derive(Default)]
struct Ordered(Vec<(String, Value)>);

impl<'de> Deserialize<'de> for Ordered {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = Ordered;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut m: A) -> Result<Ordered, A::Error> {
                let mut v = Vec::new();
                while let Some(e) = m.next_entry()? {
                    v.push(e);
                }
                Ok(Ordered(v))
            }
        }
        d.deserialize_map(V)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RawField {
    #[serde(rename = "type")]
    ty: String,
    title: Option<String>,
    description: Option<String>,
    default: Option<Value>,
    #[serde(rename = "enum")]
    options: Option<Vec<String>>,
    format: Option<String>,
    write_only: Option<bool>,
    min_length: Option<usize>,
    max_length: Option<usize>,
    minimum: Option<f64>,
    maximum: Option<f64>,
}

/// A settings (and secret) key: `^[A-Za-z][A-Za-z0-9_-]{0,63}$` and not a Windows device name,
/// so it can also name a file (`<key>.bin`).
pub fn key_ok(k: &str) -> bool {
    k.len() <= 64 && k.starts_with(|c: char| c.is_ascii_alphabetic()) && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') && !device_name(k)
}

/// `con`, `prn`, `aux`, `nul`, `com0`-`com9`, `lpt0`-`lpt9` (and the superscript-digit
/// spellings Windows also reserves), any case: `nul.bin` or a folder `con` opens the device, so
/// a secret written there is lost without an error.
pub fn device_name(stem: &str) -> bool {
    let s = stem.to_ascii_lowercase();
    let port =
        s.strip_prefix("com").or_else(|| s.strip_prefix("lpt")).is_some_and(|n| n.chars().count() == 1 && n.chars().all(|c| c.is_ascii_digit() || "¹²³".contains(c)));
    matches!(s.as_str(), "con" | "prn" | "aux" | "nul") || port
}

/// `scheme:rest`, no whitespace or control characters.
fn uri_ok(s: &str) -> bool {
    let Some((scheme, rest)) = s.split_once(':') else { return false };
    let scheme_ok = scheme.starts_with(|c: char| c.is_ascii_alphabetic()) && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
    scheme_ok && !rest.is_empty() && !s.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn field(key: &str, raw: RawField, required: bool) -> Result<Field, String> {
    let bad = |why: &str| Err(format!("settings.{key}: {why}"));
    let text_only = raw.options.is_some() || raw.format.is_some() || raw.write_only.is_some() || raw.min_length.is_some() || raw.max_length.is_some();
    let numeric_only = raw.minimum.is_some() || raw.maximum.is_some();
    if raw.title.as_ref().is_some_and(|t| t.trim().is_empty() || t.chars().count() > MAX_TITLE_CHARS)
        || raw.description.as_ref().is_some_and(|d| d.chars().count() > MAX_DESCRIPTION_CHARS)
    {
        return bad(&format!("title 1-{MAX_TITLE_CHARS} characters, description at most {MAX_DESCRIPTION_CHARS}"));
    }
    let kind = match raw.ty.as_str() {
        "string" if numeric_only => return bad("minimum/maximum apply to integer and number"),
        "string" if raw.write_only == Some(true) => {
            if raw.default.is_some() || raw.options.is_some() || raw.format.is_some() || raw.min_length.is_some() || raw.max_length.is_some() {
                return bad("a writeOnly secret takes only title, description and required");
            }
            Kind::Secret
        }
        "string" if raw.write_only.is_some() => return bad("writeOnly must be true when present"),
        "string" => match (raw.options, raw.format.as_deref()) {
            (Some(o), None) if raw.min_length.is_none() && raw.max_length.is_none() => {
                let unique = o.iter().enumerate().all(|(i, x)| !o[..i].contains(x));
                if o.is_empty() || o.len() > MAX_OPTIONS || !unique || o.iter().any(|x| x.is_empty() || x.chars().count() > MAX_TITLE_CHARS) {
                    return bad(&format!("enum: 1-{MAX_OPTIONS} unique non-empty strings"));
                }
                Kind::Choice(o)
            }
            (Some(_), _) => return bad("enum takes no format, minLength or maxLength"),
            (None, f @ (None | Some("uri"))) => {
                let (min_len, max_len) = (raw.min_length.unwrap_or(0), raw.max_length.unwrap_or(MAX_TEXT_CHARS));
                if min_len > max_len || max_len > MAX_TEXT_CHARS {
                    return bad(&format!("minLength <= maxLength <= {MAX_TEXT_CHARS}"));
                }
                Kind::Text { min_len, max_len, uri: f.is_some() }
            }
            (None, Some(f)) => return bad(&format!("format {f:?} unsupported (only uri)")),
        },
        "integer" | "number" if text_only => return bad("string keywords on a number"),
        "integer" => {
            let int = |v: Option<f64>| match v {
                Some(x) if x.fract() != 0.0 || x.abs() > 9.0e15 => Err(()),
                v => Ok(v.map(|x| x as i64)),
            };
            match (int(raw.minimum), int(raw.maximum)) {
                (Ok(min), Ok(max)) if min.zip(max).is_none_or(|(a, b)| a <= b) => Kind::Integer { min, max },
                _ => return bad("integer bounds must be whole numbers, minimum <= maximum"),
            }
        }
        "number" if raw.minimum.zip(raw.maximum).is_some_and(|(a, b)| a > b) => return bad("minimum <= maximum"),
        "number" => Kind::Number { min: raw.minimum, max: raw.maximum },
        "boolean" if text_only || numeric_only => return bad("boolean takes only title, description, default and required"),
        "boolean" => Kind::Boolean,
        other => return bad(&format!("type {other:?} unsupported (string, integer, number, boolean)")),
    };
    let f = Field { key: key.to_owned(), title: raw.title.unwrap_or_else(|| key.to_owned()), description: raw.description, kind, default: raw.default, required };
    if let Some(d) = &f.default
        && let Err(e) = f.check(d)
    {
        return bad(&format!("default {d} is invalid ({e:?})"));
    }
    Ok(f)
}

impl Schema {
    /// A `settings` document from its JSON text.
    pub fn parse(json: &str) -> Result<Schema, String> {
        Schema::from_doc(serde_json::from_str(json).map_err(|e| format!("settings: {e}"))?)
    }

    pub fn from_doc(raw: SchemaDoc) -> Result<Schema, String> {
        if raw.ty != "object" {
            return Err("settings: type must be \"object\"".into());
        }
        if raw.properties.0.len() > MAX_FIELDS {
            return Err(format!("settings: at most {MAX_FIELDS} properties"));
        }
        let mut fields: Vec<Field> = Vec::new();
        for (key, v) in raw.properties.0 {
            if !key_ok(&key) || key.eq_ignore_ascii_case(MUTED) || fields.iter().any(|f| f.key.eq_ignore_ascii_case(&key)) {
                return Err(format!("settings: property {key:?} must match ^[A-Za-z][A-Za-z0-9_-]{{0,63}}$, be unique ignoring case and not be {MUTED:?} (reserved)"));
            }
            let raw: RawField = serde_json::from_value(v).map_err(|e| format!("settings.{key}: {e}"))?;
            fields.push(field(&key, raw, false)?);
        }
        for r in &raw.required {
            match fields.iter_mut().find(|f| &f.key == r) {
                Some(f) => f.required = true,
                None => return Err(format!("settings: required {r:?} is not a property")),
            }
        }
        Ok(Schema { fields })
    }

    pub fn field(&self, key: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.key == key)
    }

    /// Keys the plugin may read with `secrets/get` (its `writeOnly` fields).
    pub fn secret_keys(&self) -> impl Iterator<Item = &str> {
        self.fields.iter().filter(|f| f.kind == Kind::Secret).map(|f| f.key.as_str())
    }

    /// The values the plugin gets (`initialize.settings`, `settings/changed`): each non-secret
    /// field's stored value, else its default. Stored keys the schema no longer has are dropped;
    /// every invalid or missing required field is reported.
    pub fn effective(&self, stored: &Map<String, Value>) -> Result<Map<String, Value>, Vec<(String, FieldError)>> {
        let (mut out, mut errors) = (Map::new(), Vec::new());
        for f in self.fields.iter().filter(|f| f.kind != Kind::Secret) {
            match stored.get(&f.key).or(f.default.as_ref()) {
                Some(v) => match f.check(v) {
                    Ok(()) => {
                        out.insert(f.key.clone(), v.clone());
                    }
                    Err(e) => errors.push((f.key.clone(), e)),
                },
                None if f.required => errors.push((f.key.clone(), FieldError::Required)),
                None => {}
            }
        }
        if errors.is_empty() { Ok(out) } else { Err(errors) }
    }
}

impl Field {
    /// Validate one value against this field.
    pub fn check(&self, v: &Value) -> Result<(), FieldError> {
        match (&self.kind, v) {
            (Kind::Text { min_len, max_len, uri }, Value::String(s)) => {
                let n = s.chars().count();
                if n < *min_len || (self.required && n == 0) {
                    Err(if n == 0 { FieldError::Required } else { FieldError::TooShort(*min_len) })
                } else if n > *max_len {
                    Err(FieldError::TooLong(*max_len))
                } else if *uri && n > 0 && !uri_ok(s) {
                    Err(FieldError::NotUri)
                } else {
                    Ok(())
                }
            }
            (Kind::Secret, Value::String(s)) if s.len() > MAX_SECRET_BYTES => Err(FieldError::TooLong(MAX_SECRET_BYTES)),
            (Kind::Secret, Value::String(_)) | (Kind::Boolean, Value::Bool(_)) => Ok(()),
            (Kind::Choice(o), Value::String(s)) => o.contains(s).then_some(()).ok_or(FieldError::NotAnOption),
            (Kind::Integer { min, max }, Value::Number(n)) => match n.as_i64() {
                Some(i) => bounds(i as f64, min.map(|m| m as f64), max.map(|m| m as f64)),
                None => Err(FieldError::WrongType),
            },
            (Kind::Number { min, max }, Value::Number(n)) => bounds(n.as_f64().unwrap_or(f64::NAN), *min, *max),
            _ => Err(FieldError::WrongType),
        }
    }

    /// A value typed by the user (settings form, CLI) for this field. Empty text = unset
    /// (`None`), which [`Schema::effective`] turns into the default or a `Required` error.
    pub fn parse_input(&self, text: &str) -> Result<Option<Value>, FieldError> {
        let t = text.trim();
        let value = match &self.kind {
            _ if t.is_empty() => return Ok(None),
            Kind::Text { .. } | Kind::Secret | Kind::Choice(_) => Value::String(text.to_owned()),
            Kind::Integer { .. } => t.parse::<i64>().map(Value::from).map_err(|_| FieldError::WrongType)?,
            Kind::Number { .. } => t.parse::<f64>().ok().and_then(serde_json::Number::from_f64).map(Value::Number).ok_or(FieldError::WrongType)?,
            Kind::Boolean => match t {
                "true" => Value::Bool(true),
                "false" => Value::Bool(false),
                _ => return Err(FieldError::WrongType),
            },
        };
        self.check(&value).map(|()| Some(value))
    }
}

fn bounds(x: f64, min: Option<f64>, max: Option<f64>) -> Result<(), FieldError> {
    match (min, max) {
        _ if !x.is_finite() => Err(FieldError::WrongType),
        (Some(m), _) if x < m => Err(FieldError::BelowMin(m)),
        (_, Some(m)) if x > m => Err(FieldError::AboveMax(m)),
        _ => Ok(()),
    }
}

/// `prefix*` or an exact key: no `/` (alert keys never have one), `*` only at the end.
pub fn mute_pattern_ok(p: &str) -> bool {
    let body = p.strip_suffix('*').unwrap_or(p);
    !p.is_empty() && p.chars().count() <= MAX_MUTE_PATTERN_CHARS && !body.contains(['*', '/']) && !p.chars().any(char::is_control)
}

/// `settings.json` of one plugin: the stored values and the reserved [`MUTED`] list.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PluginSettings {
    #[serde(default)]
    pub muted: Vec<MuteRule>,
    #[serde(flatten)]
    pub values: Map<String, Value>,
}

impl PluginSettings {
    /// Unreadable or invalid parts fall back to empty: a hand-edited file never blocks the island.
    pub fn parse(bytes: &[u8]) -> PluginSettings {
        let mut s: PluginSettings = serde_json::from_slice(bytes).unwrap_or_default();
        s.muted.retain(|m| mute_pattern_ok(&m.pattern));
        s.muted.truncate(MAX_MUTES);
        s
    }

    /// Mutes still in force at `now_ms` (expired ones are dropped when the file is next saved).
    pub fn live_mutes(&self, now_ms: i64) -> Vec<MuteRule> {
        self.muted.iter().filter(|m| m.until_ms.is_none_or(|u| now_ms < u)).cloned().collect()
    }

    /// What the plugin receives: the effective values plus the live mutes under [`MUTED`].
    pub fn for_plugin(&self, schema: &Schema, now_ms: i64) -> Result<Value, Vec<(String, FieldError)>> {
        let mut out = schema.effective(&self.values)?;
        out.insert(MUTED.into(), serde_json::to_value(self.live_mutes(now_ms)).unwrap_or_default());
        Ok(Value::Object(out))
    }

    /// Add a mute (replacing one with the same pattern); `false` when the pattern is invalid or
    /// the list is full.
    pub fn add_mute(&mut self, rule: MuteRule, now_ms: i64) -> bool {
        if !mute_pattern_ok(&rule.pattern) {
            return false;
        }
        self.muted.retain(|m| m.pattern != rule.pattern && m.until_ms.is_none_or(|u| now_ms < u));
        if self.muted.len() >= MAX_MUTES {
            return false;
        }
        self.muted.push(rule);
        true
    }
}

/// `HH:MM` (24 h) to minutes since midnight.
pub fn parse_hhmm(s: &str) -> Option<u16> {
    let (h, m) = s.trim().split_once(':')?;
    let (h, m) = (h.parse::<u16>().ok()?, m.parse::<u16>().ok()?);
    (h < 24 && m < 60 && s.trim().len() == 5).then_some(h * 60 + m)
}

/// Global quiet hours as the user typed them (`HH:MM`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuietSpan {
    pub start: String,
    pub end: String,
}

/// `%APPDATA%\Shima\settings.json`: settings of the island itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IslandSettings {
    #[serde(default)]
    pub quiet_hours: Option<QuietSpan>,
    #[serde(default = "yes")]
    pub crit_bypasses_quiet: bool,
    /// Plugin ids in the order the user gave them ("Subir" / "Bajar"): first wins a tie on the
    /// pill and, at the same severity, the banner.
    #[serde(default)]
    pub plugin_order: Vec<String>,
    /// Built-in plugins the user turned off (they have no consent record to keep it in).
    #[serde(default)]
    pub disabled_builtins: Vec<String>,
    #[serde(default, skip_serializing_if = "StyleSetting::is_unset")]
    pub style: StyleSetting,
}

/// "Estilo": where the island sits and its silhouette; the layout inside is the same.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Style {
    /// Flush with the top edge of the monitor, flared top corners.
    Notch,
    /// Floating a few DIPs below the edge, all corners rounded. The default until the notch
    /// gets out of the way of maximized windows' title bars (F7e).
    #[default]
    Island,
}

impl Style {
    /// Its name in `settings.json`, the settings CLI and the island's `state`.
    pub fn as_str(self) -> &'static str {
        match self {
            Style::Notch => "notch",
            Style::Island => "island",
        }
    }

    pub fn from_name(name: &str) -> Option<Style> {
        [Style::Notch, Style::Island].into_iter().find(|s| s.as_str() == name)
    }
}

/// The style as the file holds it. Unset (never picked) follows the build's default, so a later
/// default reaches users who never chose. A name this build doesn't know (a newer Shima's) acts
/// as the default but is written back unchanged: saving any other setting must not erase it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct StyleSetting(Option<String>);

impl StyleSetting {
    pub fn get(&self) -> Style {
        self.0.as_deref().and_then(Style::from_name).unwrap_or_default()
    }

    pub fn set(&mut self, style: Style) {
        self.0 = Some(style.as_str().to_owned());
    }

    fn is_unset(&self) -> bool {
        self.0.is_none()
    }
}

impl From<Style> for StyleSetting {
    fn from(style: Style) -> Self {
        StyleSetting(Some(style.as_str().to_owned()))
    }
}

/// Any JSON value: a non-string can't be a style, and failing here would drop the whole file
/// (quiet hours and plugin order with it).
impl<'de> Deserialize<'de> for StyleSetting {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(StyleSetting(serde_json::Value::deserialize(d)?.as_str().map(str::to_owned)))
    }
}

fn yes() -> bool {
    true
}

impl Default for IslandSettings {
    fn default() -> Self {
        IslandSettings { quiet_hours: None, crit_bypasses_quiet: true, plugin_order: Vec::new(), disabled_builtins: Vec::new(), style: StyleSetting::default() }
    }
}

impl IslandSettings {
    pub fn parse(bytes: &[u8]) -> IslandSettings {
        serde_json::from_slice(bytes).unwrap_or_default()
    }

    /// The alert queue's configuration; quiet hours that don't parse (or are empty) are off.
    pub fn queue_config(&self) -> QueueConfig {
        let quiet = self
            .quiet_hours
            .as_ref()
            .and_then(|q| Some(QuietHours { start_min: parse_hhmm(&q.start)?, end_min: parse_hhmm(&q.end)? }))
            .filter(|q| q.start_min != q.end_min);
        QueueConfig { quiet, crit_bypasses_quiet: self.crit_bypasses_quiet }
    }

    /// Every plugin present in the user's order: the saved order (ids still present), then
    /// installed plugins it doesn't name, by id, then built-ins it doesn't name. A plugin the
    /// user installed was picked on purpose, so it outranks a built-in until moved.
    pub fn order(&self, installed: &[&str], builtins: &[&str]) -> Vec<String> {
        let present = |id: &str| installed.contains(&id) || builtins.contains(&id);
        // Sorted like `Store::discover` (folder name = id) whatever order the caller loaded them
        // in: the island appends plugins found after it started, the settings window doesn't.
        let mut unnamed = installed.to_vec();
        unnamed.sort_unstable();
        let mut out: Vec<String> = Vec::new();
        for id in self.plugin_order.iter().map(String::as_str).filter(|id| present(id)).chain(unnamed).chain(builtins.iter().copied()) {
            if !out.iter().any(|o| o == id) {
                out.push(id.to_owned());
            }
        }
        out
    }

    /// Move `id` one place up (or down) in [`Self::order`] and keep the whole order; `false` when
    /// it is not there or already at that end.
    pub fn move_plugin(&mut self, id: &str, up: bool, installed: &[&str], builtins: &[&str]) -> bool {
        let mut order = self.order(installed, builtins);
        let Some(i) = order.iter().position(|o| o == id) else { return false };
        let j = if up { i.checked_sub(1) } else { Some(i + 1).filter(|&j| j < order.len()) };
        let Some(j) = j else { return false };
        order.swap(i, j);
        self.plugin_order = order;
        true
    }
}

/// A source's place in `order` (1 = first) for ties on the pill and the banner. Host sources
/// (`@…`, never a plugin id: see [`crate::manifest::id_ok`]) come first; a plugin missing from
/// the order comes last.
pub fn rank_in(order: &[String], source: &str) -> u32 {
    if source.starts_with('@') {
        return 0;
    }
    order.iter().position(|o| o == source).map_or(u32::MAX, |i| i as u32 + 1)
}

/// The `(installed, builtins)` ids that [`IslandSettings::order`] takes, from `(id, built-in?)`
/// pairs in discovery order.
pub fn split_builtins<'a>(plugins: impl IntoIterator<Item = (&'a str, bool)>) -> (Vec<&'a str>, Vec<&'a str>) {
    let (builtins, installed): (Vec<_>, Vec<_>) = plugins.into_iter().partition(|&(_, b)| b);
    (installed.into_iter().map(|(id, _)| id).collect(), builtins.into_iter().map(|(id, _)| id).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alerts::MuteFor;
    use serde_json::json;

    fn schema() -> Schema {
        Schema::parse(
            r#"{"type": "object", "required": ["url"], "properties": {
            "url": {"type": "string", "format": "uri", "title": "URL"},
            "interval": {"type": "integer", "minimum": 5, "maximum": 3600, "default": 30},
            "ratio": {"type": "number", "maximum": 1.0},
            "mode": {"type": "string", "enum": ["a", "b"], "default": "a"},
            "name": {"type": "string", "minLength": 2, "maxLength": 4},
            "on": {"type": "boolean", "default": true},
            "token": {"type": "string", "writeOnly": true}
        }}"#,
        )
        .unwrap()
    }

    #[test]
    fn schema_keeps_manifest_order_and_rejects_what_the_ui_cannot_draw() {
        let s = schema();
        assert_eq!(s.fields.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(), ["url", "interval", "ratio", "mode", "name", "on", "token"]);
        assert_eq!(s.secret_keys().collect::<Vec<_>>(), ["token"]);
        assert!(s.field("url").unwrap().required);
        for bad in [
            json!({"type": "array"}),
            json!({"type": "object", "properties": {"x": {"type": "object"}}}),
            json!({"type": "object", "properties": {"x": {"type": "string", "pattern": "a+"}}}),
            json!({"type": "object", "properties": {"x": {"type": "string", "format": "email"}}}),
            json!({"type": "object", "properties": {"x": {"type": "string", "writeOnly": true, "default": "s"}}}),
            json!({"type": "object", "properties": {"x": {"type": "integer", "minimum": 1.5}}}),
            json!({"type": "object", "properties": {"x": {"type": "integer", "default": 99, "maximum": 10}}}),
            json!({"type": "object", "properties": {"muted": {"type": "boolean"}}}),
            json!({"type": "object", "properties": {"a": {"type": "boolean"}, "A": {"type": "boolean"}}}),
            json!({"type": "object", "required": ["nope"], "properties": {}}),
        ] {
            assert!(Schema::parse(&bad.to_string()).is_err(), "{bad}");
        }
    }

    #[test]
    fn effective_values_take_defaults_drop_secrets_and_report_each_bad_field() {
        let s = schema();
        let stored = json!({"url": "https://x.example/a", "interval": 60, "token": "never sent", "gone": 1});
        let eff = s.effective(stored.as_object().unwrap()).unwrap();
        assert_eq!(Value::Object(eff), json!({"url": "https://x.example/a", "interval": 60, "mode": "a", "on": true}));
        let stored = json!({"url": "not a uri", "interval": 2, "ratio": 2.0, "mode": "c", "name": "x", "on": "yes"});
        let errs = s.effective(stored.as_object().unwrap()).unwrap_err();
        assert_eq!(
            errs,
            [
                ("url".into(), FieldError::NotUri),
                ("interval".into(), FieldError::BelowMin(5.0)),
                ("ratio".into(), FieldError::AboveMax(1.0)),
                ("mode".into(), FieldError::NotAnOption),
                ("name".into(), FieldError::TooShort(2)),
                ("on".into(), FieldError::WrongType),
            ]
        );
        assert_eq!(s.effective(&Map::new()).unwrap_err(), [("url".into(), FieldError::Required)]);
    }

    #[test]
    fn typed_input_parses_per_kind() {
        let s = schema();
        assert_eq!(s.field("interval").unwrap().parse_input(" 45 "), Ok(Some(json!(45))));
        assert_eq!(s.field("interval").unwrap().parse_input("4.5"), Err(FieldError::WrongType));
        assert_eq!(s.field("name").unwrap().parse_input("abcde"), Err(FieldError::TooLong(4)));
        assert_eq!(s.field("on").unwrap().parse_input("false"), Ok(Some(json!(false))));
        assert_eq!(s.field("interval").unwrap().parse_input(""), Ok(None));
    }

    #[test]
    fn plugin_settings_keep_mutes_beside_values_and_hand_out_live_ones() {
        let mut p = PluginSettings::parse(br#"{"interval": 60, "muted": [{"pattern": "a/b", "until": null}, {"pattern": "disk*", "until": 100}]}"#);
        assert_eq!(p.muted.len(), 1, "an invalid pattern is dropped");
        assert!(p.add_mute(MuteRule::new("oom", MuteFor::Forever, 0), 50));
        assert!(!p.add_mute(MuteRule::new("x*y", MuteFor::OneHour, 50), 50));
        let s = schema();
        let mut with_url = p.clone();
        with_url.values.insert("url".into(), json!("example://open"));
        let v = with_url.for_plugin(&s, 200).unwrap();
        assert_eq!(v[MUTED], json!([{"pattern": "oom", "until": null}]), "the expired disk* mute is not handed out");
        let round = PluginSettings::parse(serde_json::to_string(&p).unwrap().as_bytes());
        assert_eq!(round, p);
    }

    #[test]
    fn quiet_hours_come_from_hhmm_and_bad_ones_are_off() {
        let s = IslandSettings::parse(br#"{"quietHours": {"start": "22:30", "end": "07:00"}, "critBypassesQuiet": false}"#);
        assert_eq!(s.queue_config(), QueueConfig { quiet: Some(QuietHours { start_min: 22 * 60 + 30, end_min: 7 * 60 }), crit_bypasses_quiet: false });
        assert!(IslandSettings::parse(br#"{"quietHours": {"start": "24:00", "end": "7:00"}}"#).queue_config().quiet.is_none());
        assert!(IslandSettings::parse(b"").crit_bypasses_quiet, "crit passes by default");
    }

    #[test]
    fn the_style_defaults_to_the_island_and_a_newer_shimas_style_survives_a_save() {
        let unset = IslandSettings::parse(b"");
        assert_eq!(unset.style.get(), Style::Island, "the island until F7e");
        assert!(!serde_json::to_string(&unset).unwrap().contains("style"), "never picked: a later default reaches it");
        assert_eq!(IslandSettings::parse(br#"{"style": "notch"}"#).style.get(), Style::Notch);
        assert!(!IslandSettings::parse(br#"{"style": 3, "critBypassesQuiet": false}"#).crit_bypasses_quiet, "a bad style keeps the file");
        let mut newer = IslandSettings::parse(br#"{"style": "lip", "critBypassesQuiet": false}"#);
        assert_eq!((newer.style.get(), newer.crit_bypasses_quiet), (Style::Island, false), "an unknown style acts as the default");
        newer.plugin_order.push("a".into());
        assert!(serde_json::to_string(&newer).unwrap().contains(r#""style":"lip""#), "and is written back unchanged");
        newer.style.set(Style::Notch);
        assert!(serde_json::to_string(&newer).unwrap().contains(r#""style":"notch""#));
        for style in [Style::Notch, Style::Island] {
            assert_eq!(serde_json::to_value(style).unwrap(), style.as_str(), "one name in the file, the CLI and the state");
        }
    }

    #[test]
    fn the_plugin_order_keeps_the_users_moves_and_puts_new_plugins_before_built_ins() {
        let mut s = IslandSettings { plugin_order: vec!["gone".into(), "b".into()], ..IslandSettings::default() };
        assert_eq!(s.order(&["a", "b"], &["clock"]), ["b", "a", "clock"]);
        assert_eq!(s.order(&["z", "b", "a"], &["clock"]), ["b", "a", "z", "clock"], "unnamed ones by id, not by load order");
        assert!(s.move_plugin("clock", true, &["a", "b"], &["clock"]));
        assert_eq!(s.order(&["a", "b", "new"], &["clock"]), ["b", "clock", "a", "new"]);
        assert!(!s.move_plugin("b", true, &["a", "b"], &["clock"]), "already first");
    }

    #[test]
    fn host_sources_rank_first_and_a_plugin_missing_from_the_order_last() {
        let order = ["a".to_owned(), "b".to_owned()];
        assert_eq!([rank_in(&order, "@shima"), rank_in(&order, "b"), rank_in(&order, "gone")], [0, 2, u32::MAX]);
    }
}

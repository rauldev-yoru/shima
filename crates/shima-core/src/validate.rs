//! Strict validation of plugin input. An invalid snapshot is rejected whole (the host keeps the
//! last good one); unknown node types without a fallback are dropped with a warning.

use crate::icons;
use crate::view::*;
use base64::Engine;
use std::collections::HashSet;
use std::fmt;

pub const MAX_VIEW_BYTES: usize = 32 * 1024;
pub const MAX_ALERT_BYTES: usize = 4 * 1024;
pub const MAX_NODES: usize = 200;
pub const MAX_DEPTH: usize = 4;
pub const MAX_PAGES: usize = 3;
pub const MAX_ROWS_PER_PAGE: usize = 12;
pub const MAX_BUTTONS_PER_PAGE: usize = 3;
pub const MAX_KV_ITEMS: usize = 8;
pub const MAX_ACCESSORIES: usize = 2;
pub const MAX_ALERT_ACTIONS: usize = 3;
pub const MAX_TEXT_BYTES: usize = 1024;
pub const MAX_URI_BYTES: usize = 2048;
pub const MAX_COPY_BYTES: usize = 4096;
pub const MAX_IMAGE_BYTES: usize = 256 * 1024;
pub const MAX_IMAGE_PX: u32 = 128;
/// Explicit ids (nodes, pages, alert actions) and `command` ids.
pub const MAX_ID_BYTES: usize = 128;
/// `now_playing.rate`: players offer 1/16x to 16x; NaN and infinities fail the range too. The floor
/// keeps the host's "next shown second" (1000 ms / rate) a few seconds away, not at infinity.
pub const MIN_RATE: f64 = 1.0 / 16.0;
pub const MAX_RATE: f64 = 16.0;
/// `now_playing.lyrics`: lines, the whole object as JSON (room for art beside it in a view), one
/// line's text and the offset.
pub const MAX_LYRIC_LINES: usize = 300;
pub const MAX_LYRICS_BYTES: usize = 16 * 1024;
pub const MAX_LYRIC_TEXT_BYTES: usize = 200;
pub const MAX_LYRICS_OFFSET_MS: u32 = 30_000;
const BADGE_MAX_CHARS: usize = 4;
const RING_MAX_CHARS: usize = 6;
/// Schemes that hand control to the shell, a browser context, a help/archive viewer or a remote
/// terminal; never allowed in `open_uri`, even when a manifest lists them (nor `ms-*` and
/// `microsoft-*`: `microsoft-edge:` opens any http URL past `open_url`'s https-only rule).
const DENIED_SCHEMES: [&str; 19] = [
    "file",
    "javascript",
    "data",
    "vbscript",
    "shell",
    "search-ms",
    "search",
    "http",
    "https",
    "its",
    "mk",
    "hcp",
    "res",
    "about",
    "jar",
    "ldap",
    "telnet",
    "rlogin",
    "tn3270",
];
/// Markup a plugin's `icon.svg` may not contain: D2D draws `use` (fan-out within a few KiB) and
/// base64 `image`s (decoded inside D2D, past the image caps); DTDs/entities, styles, scripts and
/// foreign content have no place in a monochrome glyph.
const SVG_DENIED: [&str; 9] = ["<!doctype", "<!entity", "<use", "<image", "href", "url(", "<style", "<foreignobject", "<script"];
/// ShellExecute passes the URI to its handler as `"%1"`: these would end the quoted argument or
/// start new ones.
const URI_FORBIDDEN: &str = "\"\\<>^`{|}";

/// URI schemes `open_uri` may use: the plugin manifest's `uriSchemes`, or `None` = any scheme
/// [`scheme_allowed`] accepts (built-in content without a manifest, fixtures).
pub type Schemes<'a> = Option<&'a [&'a str]>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Invalid {
    TooLarge { size: usize, cap: usize },
    Json(String),
    Schema(String),
    TooManyNodes,
    TooDeep(String),
    TooManyPages,
    TooManyRows(String),
    TooManyButtons(String),
    TooManyItems(String),
    TextTooLong(String),
    MissingLabel(String),
    MissingId(String),
    DuplicateId(String),
    BadValue(String),
    BadAction(String),
    BadImage(String),
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Invalid::TooLarge { size, cap } => write!(f, "payload is {size} bytes (cap {cap})"),
            Invalid::Json(e) => write!(f, "invalid JSON: {e}"),
            Invalid::Schema(s) => write!(f, "unsupported schema {s:?} (expected {VIEW_SCHEMA})"),
            Invalid::TooManyNodes => write!(f, "more than {MAX_NODES} nodes"),
            Invalid::TooDeep(at) => write!(f, "{at}: deeper than {MAX_DEPTH}"),
            Invalid::TooManyPages => write!(f, "more than {MAX_PAGES} pages"),
            Invalid::TooManyRows(p) => write!(f, "page {p}: more than {MAX_ROWS_PER_PAGE} rows"),
            Invalid::TooManyButtons(p) => write!(f, "page {p}: more than {MAX_BUTTONS_PER_PAGE} buttons"),
            Invalid::TooManyItems(at) => write!(f, "{at}: too many items"),
            Invalid::TextTooLong(at) => write!(f, "{at}: text too long (caps count UTF-8 bytes)"),
            Invalid::MissingLabel(at) => write!(f, "{at}: needs an accessible label"),
            Invalid::MissingId(at) => write!(f, "{at}: needs an id"),
            Invalid::DuplicateId(id) => write!(f, "duplicate id {id:?}"),
            Invalid::BadValue(at) => write!(f, "{at}: bad value"),
            Invalid::BadAction(at) => write!(f, "{at}: action not allowed"),
            Invalid::BadImage(at) => write!(f, "{at}: bad image"),
        }
    }
}

/// A view that passed validation, with unknown nodes already removed.
#[derive(Clone, Debug, PartialEq)]
pub struct Validated {
    pub view: View,
    pub warnings: Vec<String>,
}

/// Parse and validate a `ui/update` snapshot.
pub fn parse_view(bytes: &[u8], schemes: Schemes) -> Result<Validated, Invalid> {
    if bytes.len() > MAX_VIEW_BYTES {
        return Err(Invalid::TooLarge { size: bytes.len(), cap: MAX_VIEW_BYTES });
    }
    let mut view: View = serde_json::from_slice(bytes).map_err(|e| Invalid::Json(e.to_string()))?;
    if view.shima != VIEW_SCHEMA {
        return Err(Invalid::Schema(view.shima));
    }
    let mut w = Walker { schemes, ..Default::default() };
    w.view(&mut view)?;
    Ok(Validated { view, warnings: w.warnings })
}

/// Parse and validate an `alert/raise` payload.
pub fn parse_alert(bytes: &[u8], schemes: Schemes) -> Result<AlertSpec, Invalid> {
    if bytes.len() > MAX_ALERT_BYTES {
        return Err(Invalid::TooLarge { size: bytes.len(), cap: MAX_ALERT_BYTES });
    }
    let a: AlertSpec = serde_json::from_slice(bytes).map_err(|e| Invalid::Json(e.to_string()))?;
    if a.shima.as_deref().is_some_and(|s| s != ALERT_SCHEMA) {
        return Err(Invalid::Schema(a.shima.unwrap_or_default()));
    }
    for (at, s) in [("key", Some(&a.key)), ("title", Some(&a.title)), ("body", a.body.as_ref()), ("label", a.label.as_ref())] {
        text_cap(at, s.map(String::as_str))?;
    }
    // The queue keys alerts as `<plugin>/<key>`.
    if a.key.is_empty() || a.key.contains('/') || a.title.is_empty() {
        return Err(Invalid::BadValue("alert".into()));
    }
    if a.since.as_deref().is_some_and(|s| crate::time::parse_iso(s).is_none()) {
        return Err(Invalid::BadValue("alert.since".into()));
    }
    if a.actions.len() > MAX_ALERT_ACTIONS {
        return Err(Invalid::TooManyItems("alert.actions".into()));
    }
    let mut ids = HashSet::new();
    for act in &a.actions {
        id("alert.action", &act.id)?;
        if !ids.insert(act.id.as_str()) {
            return Err(Invalid::DuplicateId(act.id.clone()));
        }
        text_cap("alert.action", Some(&act.text))?;
        action("alert.action", &act.action, None, schemes)?;
    }
    Ok(a)
}

fn text_cap(at: &str, s: Option<&str>) -> Result<(), Invalid> {
    match s {
        Some(s) if s.len() > MAX_TEXT_BYTES => Err(Invalid::TextTooLong(at.into())),
        _ => Ok(()),
    }
}

/// Explicit ids: 1-[`MAX_ID_BYTES`] bytes without '/', which joins the positional ids the host
/// derives (`<page>/<i>/...`), nor ':', which names the host's own boxes (`host:settings`,
/// `tab:<plugin>`, `banner:*`), so an explicit id can't collide with either.
fn id(at: &str, s: &str) -> Result<(), Invalid> {
    if s.is_empty() || s.len() > MAX_ID_BYTES || s.contains(['/', ':']) {
        return Err(Invalid::BadValue(at.into()));
    }
    Ok(())
}

/// Components that fit inline next to a row title or a kv value.
fn inline_kind(n: &Node) -> bool {
    matches!(n.kind, Kind::Badge(_) | Kind::Time(_) | Kind::Dot(_) | Kind::Text(_))
}

/// A well-formed URI scheme outside [`DENIED_SCHEMES`], `ms-*` and `microsoft-*`: what
/// `open_uri` may use and what a plugin manifest may declare. At least two characters: the shell
/// takes `c:/...` for a drive path and opens the file.
pub fn scheme_allowed(scheme: &str) -> bool {
    let s = scheme.to_ascii_lowercase();
    let well_formed = s.len() >= 2 && s.starts_with(|c: char| c.is_ascii_alphabetic()) && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
    well_formed && !s.starts_with("ms-") && !s.starts_with("microsoft-") && !DENIED_SCHEMES.contains(&s.as_str())
}

/// A plugin's `icon.svg` the island may hand to D2D: UTF-8 without [`SVG_DENIED`] markup (the
/// size cap is the host's, applied while reading).
pub fn icon_svg(b: &[u8]) -> bool {
    let Ok(s) = std::str::from_utf8(b) else { return false };
    let l = s.to_ascii_lowercase();
    !SVG_DENIED.iter().any(|t| l.contains(t))
}

/// The same rules again for an action about to run (a click): the host never acts on a value it
/// didn't check right before.
pub fn check_action(a: &Action, schemes: Schemes) -> Result<(), Invalid> {
    action("action", a, None, schemes)
}

fn action(at: &str, a: &Action, pages: Option<&[String]>, schemes: Schemes) -> Result<(), Invalid> {
    let bad = || Err(Invalid::BadAction(at.into()));
    let unsafe_chars = |s: &str| s.chars().any(|c| c.is_control() || c.is_whitespace() || URI_FORBIDDEN.contains(c));
    match a {
        Action::OpenUrl { url } => {
            let host = url.strip_prefix("https://").map(|r| r.split(['/', '?', '#']).next().unwrap_or(""));
            if url.len() > MAX_URI_BYTES || unsafe_chars(url) || host.is_none_or(|h| h.is_empty() || h.contains('@')) {
                return bad();
            }
        }
        Action::OpenUri { uri } => {
            let scheme = uri.split_once(':').map(|(s, _)| s).unwrap_or_default();
            let declared = schemes.is_none_or(|list| list.iter().any(|s| s.eq_ignore_ascii_case(scheme)));
            if uri.len() > MAX_URI_BYTES || unsafe_chars(uri) || !scheme_allowed(scheme) || !declared {
                return bad();
            }
        }
        Action::Copy { text_to_copy, .. } if text_to_copy.len() > MAX_COPY_BYTES => return bad(),
        Action::Command { id } if id.is_empty() || id.len() > MAX_ID_BYTES => return bad(),
        Action::OpenPage { page } if pages.is_some_and(|p| !p.contains(page)) => return bad(),
        _ => {}
    }
    Ok(())
}

/// The path of a `plugin://<path>` source: relative, `/`-separated, without empty or `..`
/// segments. The host reads it from the plugin's own folder.
pub fn plugin_file(src: &str) -> Option<&str> {
    let rest = src.strip_prefix("plugin://")?;
    let ok = !rest.is_empty() && !rest.starts_with('/') && !rest.contains('\\') && rest.split('/').all(|p| p != ".." && !p.is_empty());
    ok.then_some(rest)
}

/// Decoded bytes of an image `src` (`data:image/png|jpeg;base64,...`). `plugin://` files are
/// read by the host from the plugin folder, so they yield `None` here.
pub fn decode_image_src(src: &str) -> Result<Option<Vec<u8>>, Invalid> {
    let bad = || Invalid::BadImage(src.chars().take(32).collect());
    if src.starts_with("plugin://") {
        return plugin_file(src).map(|_| None).ok_or_else(bad);
    }
    let data = ["data:image/png;base64,", "data:image/jpeg;base64,"].iter().find_map(|p| src.strip_prefix(p)).ok_or_else(bad)?;
    if data.len() > MAX_IMAGE_BYTES * 4 / 3 + 4 {
        return Err(bad());
    }
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|_| bad())?;
    image_ok(&bytes).then_some(Some(bytes)).ok_or_else(bad)
}

fn image_ok(bytes: &[u8]) -> bool {
    bytes.len() <= MAX_IMAGE_BYTES && image_dims(bytes).is_some_and(|(w, h)| w <= MAX_IMAGE_PX && h <= MAX_IMAGE_PX)
}

/// A `plugin://` file's bytes as the `data:` source the painter draws, when they are a PNG or a
/// JPEG within [`MAX_IMAGE_BYTES`] and [`MAX_IMAGE_PX`].
pub fn image_data_src(bytes: &[u8]) -> Option<String> {
    let mime = if bytes.starts_with(b"\x89PNG") { "png" } else { "jpeg" };
    image_ok(bytes).then(|| format!("data:image/{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)))
}

/// Width and height from a PNG IHDR or a JPEG SOF marker.
fn image_dims(b: &[u8]) -> Option<(u32, u32)> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") && b.len() >= 24 && &b[12..16] == b"IHDR" {
        let be = |i: usize| u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        return Some((be(16), be(20)));
    }
    if !b.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut i = 2;
    while i + 9 < b.len() {
        if b[i] != 0xFF {
            return None;
        }
        // Any number of 0xFF fill bytes may precede a marker.
        while b.get(i + 1) == Some(&0xFF) {
            i += 1;
        }
        if i + 9 >= b.len() {
            return None;
        }
        let marker = b[i + 1];
        let len = u16::from_be_bytes([b[i + 2], b[i + 3]]) as usize;
        if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
            let h = u16::from_be_bytes([b[i + 5], b[i + 6]]) as u32;
            let w = u16::from_be_bytes([b[i + 7], b[i + 8]]) as u32;
            return Some((w, h));
        }
        i += 2 + len;
    }
    None
}

/// Lyrics within their caps: sorted, plain single-line text, a bounded offset.
fn lyrics_ok(at: &str, l: &Lyrics) -> Result<(), Invalid> {
    // Bytes, like every text cap of the host (JSON Schema's `maxLength` counts characters: the
    // schema says so for this field).
    if let Some(i) = l.lines.iter().position(|x| x.text.len() > MAX_LYRIC_TEXT_BYTES) {
        return Err(Invalid::TextTooLong(format!("{at}.lyrics.lines[{i}].text")));
    }
    let size = serde_json::to_vec(l).map_or(usize::MAX, |b| b.len());
    let ok = l.lines.len() <= MAX_LYRIC_LINES
        && size <= MAX_LYRICS_BYTES
        && l.offset_ms.unsigned_abs() <= MAX_LYRICS_OFFSET_MS
        && l.lines.windows(2).all(|w| w[0].t_ms <= w[1].t_ms)
        && l.lines.iter().all(|x| !x.text.chars().any(char::is_control));
    if ok { Ok(()) } else { Err(Invalid::BadValue(format!("{at}.lyrics"))) }
}

/// Allowed node types per pill slot.
fn slot_allows(slot: &str, ty: &str) -> bool {
    match slot {
        "leading" | "minimal" => matches!(ty, "icon" | "dot" | "ring" | "image"),
        "center" => matches!(ty, "text" | "time" | "now_playing"),
        _ => matches!(ty, "badge" | "dot" | "ring" | "time" | "text" | "icon"),
    }
}

#[derive(Default)]
struct Walker<'s> {
    schemes: Schemes<'s>,
    nodes: usize,
    ids: HashSet<String>,
    warnings: Vec<String>,
    pages: Vec<String>,
    rows: usize,
    buttons: usize,
}

impl Walker<'_> {
    fn view(&mut self, v: &mut View) -> Result<(), Invalid> {
        text_cap("plugin", Some(&v.plugin))?;
        // F2b keys plugins by the transport's identity; '/' would still break `<plugin>/<key>`.
        if v.plugin.contains('/') {
            return Err(Invalid::BadValue("plugin".into()));
        }
        if v.pages.len() > MAX_PAGES {
            return Err(Invalid::TooManyPages);
        }
        self.pages = v.pages.iter().map(|p| p.id.clone()).collect();
        if let Some(p) = &mut v.pill {
            if p.relevance > 100 {
                return Err(Invalid::BadValue("pill.relevance".into()));
            }
            if let Some(a) = &p.action {
                action("pill.action", a, Some(&self.pages), self.schemes)?;
            }
            for (slot, node) in [("leading", &mut p.leading), ("center", &mut p.center), ("trailing", &mut p.trailing), ("minimal", &mut p.minimal)] {
                let at = format!("pill.{slot}");
                let unknown = match node {
                    Some(n) => {
                        self.node(&at, n, 1)?;
                        let unknown = matches!(n.kind, Kind::Unknown(_));
                        if !unknown && !slot_allows(slot, n.type_name()) {
                            return Err(Invalid::BadValue(at));
                        }
                        unknown
                    }
                    None => false,
                };
                if unknown {
                    *node = None;
                }
            }
        }
        for page in &mut v.pages {
            id("page.id", &page.id)?;
            self.unique(&format!("page:{}", page.id))?;
            text_cap("page.title", Some(&page.title))?;
            self.icon_ref(&page.icon);
            (self.rows, self.buttons) = (0, 0);
            self.children(&page.id, &mut page.body, 1)?;
            if self.rows > MAX_ROWS_PER_PAGE {
                return Err(Invalid::TooManyRows(page.id.clone()));
            }
            if self.buttons > MAX_BUTTONS_PER_PAGE {
                return Err(Invalid::TooManyButtons(page.id.clone()));
            }
        }
        Ok(())
    }

    fn unique(&mut self, id: &str) -> Result<(), Invalid> {
        if !self.ids.insert(id.to_owned()) {
            return Err(Invalid::DuplicateId(id.to_owned()));
        }
        Ok(())
    }

    fn icon_ref(&mut self, i: &Option<IconRef>) {
        if let Some(i) = i
            && icons::codepoint(&i.glyph).is_none()
        {
            self.warnings.push(format!("unknown glyph {:?} drawn as Puzzle", i.glyph));
        }
    }

    /// Validate `list` in place, dropping unknown nodes.
    fn children(&mut self, at: &str, list: &mut Vec<Node>, depth: usize) -> Result<(), Invalid> {
        for n in list.iter_mut() {
            self.node(at, n, depth)?;
        }
        list.retain(|n| !matches!(n.kind, Kind::Unknown(_)));
        Ok(())
    }

    fn node(&mut self, parent: &str, n: &mut Node, depth: usize) -> Result<(), Invalid> {
        let at = format!("{parent}/{}", n.id.as_deref().unwrap_or(n.type_name()));
        if let Kind::Unknown(t) = &n.kind {
            self.warnings.push(format!("{at}: unknown type {t:?} dropped"));
            return Ok(());
        }
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err(Invalid::TooManyNodes);
        }
        if depth > MAX_DEPTH {
            return Err(Invalid::TooDeep(at));
        }
        if let Some(nid) = &n.id {
            id(&at, nid)?;
            self.unique(nid)?;
        }
        let needs_label = |l: &Option<String>| if l.as_deref().is_none_or(str::is_empty) { Err(Invalid::MissingLabel(at.clone())) } else { Ok(()) };
        let unit = |v: f32| if (0.0..=1.0).contains(&v) { Ok(()) } else { Err(Invalid::BadValue(at.clone())) };
        match &mut n.kind {
            Kind::Text(t) => {
                text_cap(&at, Some(&t.text))?;
                if !(1..=3).contains(&t.max_lines) || t.max_chars == Some(0) {
                    return Err(Invalid::BadValue(at.clone()));
                }
            }
            Kind::Icon(i) => {
                needs_label(&i.label)?;
                if ![16, 20, 24, 32].contains(&i.size) {
                    return Err(Invalid::BadValue(at.clone()));
                }
                self.icon_ref(&Some(IconRef { glyph: i.glyph.clone(), tone: i.tone }));
            }
            Kind::Badge(b) => {
                if b.text.is_empty() || b.text.chars().count() > BADGE_MAX_CHARS {
                    return Err(Invalid::BadValue(at.clone()));
                }
            }
            Kind::Dot(d) => needs_label(&d.label)?,
            Kind::Progress(p) => {
                needs_label(&p.label)?;
                if let Some(v) = p.value {
                    unit(v)?;
                }
                if p.segments.is_some_and(|s| !(2..=12).contains(&s)) {
                    return Err(Invalid::BadValue(at.clone()));
                }
            }
            Kind::Ring(r) => {
                needs_label(&r.label)?;
                unit(r.value)?;
                if r.text.as_ref().is_some_and(|t| t.chars().count() > RING_MAX_CHARS) {
                    return Err(Invalid::BadValue(at.clone()));
                }
            }
            Kind::Time(t) => {
                let instant = t.since.as_deref().or(t.until.as_deref());
                let parsed = instant.map(crate::time::parse_iso);
                if parsed == Some(None) || (instant.is_none() && !matches!(t.format, TimeFormat::Clock | TimeFormat::Date)) {
                    return Err(Invalid::BadValue(at.clone()));
                }
            }
            Kind::Row(r) => {
                self.rows += 1;
                if n.id.is_none() {
                    return Err(Invalid::MissingId(at.clone()));
                }
                for s in [Some(&r.title), r.subtitle.as_ref(), r.label.as_ref()] {
                    text_cap(&at, s.map(String::as_str))?;
                }
                self.icon_ref(&r.icon);
                if let Some(a) = &r.action {
                    action(&at, a, Some(&self.pages), self.schemes)?;
                }
                self.children(&at, &mut r.accessories, depth + 1)?;
                if r.accessories.len() > MAX_ACCESSORIES || !r.accessories.iter().all(inline_kind) {
                    return Err(Invalid::TooManyItems(at.clone()));
                }
            }
            Kind::Kv(k) => {
                if k.items.is_empty() || k.items.len() > MAX_KV_ITEMS {
                    return Err(Invalid::TooManyItems(at.clone()));
                }
                for item in &mut k.items {
                    text_cap(&at, Some(&item.k))?;
                    text_cap(&at, Some(&item.v))?;
                    if let Some(acc) = &mut item.accessory {
                        self.node(&at, acc, depth + 1)?;
                    }
                    if item.accessory.as_ref().is_some_and(|a| matches!(a.kind, Kind::Unknown(_))) {
                        item.accessory = None;
                    }
                    if item.accessory.as_deref().is_some_and(|a| !inline_kind(a)) {
                        return Err(Invalid::BadValue(at.clone()));
                    }
                }
            }
            Kind::Button(b) => {
                self.buttons += 1;
                if n.id.is_none() {
                    return Err(Invalid::MissingId(at.clone()));
                }
                if b.text.is_none() {
                    needs_label(&b.label)?;
                }
                text_cap(&at, b.text.as_deref())?;
                self.icon_ref(&b.icon);
                action(&at, &b.action, Some(&self.pages), self.schemes)?;
            }
            Kind::NowPlaying(np) => {
                for s in [Some(&np.title), np.artist.as_ref(), np.lyric_line.as_ref()] {
                    text_cap(&at, s.map(String::as_str))?;
                }
                // The transport buttons send these back as `command` actions.
                for cmd in [&np.prev, &np.toggle, &np.next].into_iter().flatten() {
                    action(&at, &Action::Command { id: cmd.clone() }, None, None)?;
                }
                if let Some(art) = &np.art {
                    decode_image_src(&art.src)?;
                }
                if let Some(l) = &np.lyrics {
                    lyrics_ok(&at, l)?;
                }
                let bad_rate = np.rate.is_some_and(|r| !(MIN_RATE..=MAX_RATE).contains(&r));
                if np.position_s.is_some_and(|p| !p.is_finite() || p < 0.0) || np.duration_s.is_some_and(|d| !d.is_finite() || d <= 0.0) || bad_rate {
                    return Err(Invalid::BadValue(at.clone()));
                }
            }
            Kind::Image(i) => {
                needs_label(&i.alt)?;
                if ![16, 24, 32, 48, 64].contains(&i.size) {
                    return Err(Invalid::BadValue(at.clone()));
                }
                decode_image_src(&i.src)?;
            }
            Kind::Empty(e) => {
                text_cap(&at, Some(&e.text))?;
                self.icon_ref(&e.icon);
            }
            Kind::Stack(s) => self.children(&at, &mut s.children, depth + 1)?,
            Kind::Section(s) => {
                text_cap(&at, s.title.as_deref())?;
                if let Some(t) = &mut s.trailing {
                    self.node(&at, t, depth + 1)?;
                    if !matches!(t.kind, Kind::Badge(_) | Kind::Button(_)) {
                        return Err(Invalid::BadValue(at.clone()));
                    }
                }
                self.children(&at, &mut s.children, depth + 1)?;
            }
            Kind::Spacer(s) => {
                if s.size.is_some_and(|v| !(0.0..=32.0).contains(&v)) {
                    return Err(Invalid::BadValue(at.clone()));
                }
            }
            Kind::Divider(_) | Kind::Unknown(_) => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn view(body: serde_json::Value) -> serde_json::Value {
        json!({"shima": "view/1", "plugin": "p", "rev": 1, "pages": [{"id": "main", "title": "Main", "body": body}]})
    }

    fn check(v: serde_json::Value) -> Result<Validated, Invalid> {
        parse_view(&serde_json::to_vec(&v).unwrap(), None)
    }

    fn text(s: &str) -> serde_json::Value {
        json!({"type": "text", "text": s})
    }

    #[test]
    fn unknown_type_uses_fallback_or_is_dropped() {
        let v = check(view(json!([
            {"type": "chart", "id": "c1", "fallback": {"type": "text", "text": "no chart"}},
            {"type": "sparkline"},
            text("kept"),
        ])))
        .unwrap();
        let body = &v.view.pages[0].body;
        assert_eq!(body.len(), 2);
        assert_eq!(body[0].id.as_deref(), Some("c1"));
        assert!(matches!(&body[0].kind, Kind::Text(t) if t.text == "no chart"));
        assert_eq!(v.warnings.len(), 1);
    }

    #[test]
    fn size_node_and_depth_caps() {
        let big = "x".repeat(MAX_VIEW_BYTES);
        assert!(matches!(check(view(json!([text(&big)]))), Err(Invalid::TooLarge { cap: MAX_VIEW_BYTES, .. })));
        let many: Vec<_> = (0..=MAX_NODES).map(|_| text("a")).collect();
        assert_eq!(check(view(json!(many))), Err(Invalid::TooManyNodes));
        let mut deep = text("leaf");
        for _ in 0..MAX_DEPTH {
            deep = json!({"type": "stack", "children": [deep]});
        }
        assert!(matches!(check(view(json!([deep]))), Err(Invalid::TooDeep(_))));
    }

    #[test]
    fn rows_per_page_cap() {
        let rows: Vec<_> = (0..=MAX_ROWS_PER_PAGE).map(|i| json!({"type": "row", "id": format!("r{i}"), "title": "t"})).collect();
        assert_eq!(check(view(json!(rows))), Err(Invalid::TooManyRows("main".into())));
    }

    #[test]
    fn non_text_elements_need_a_label() {
        for n in [
            json!({"type": "icon", "glyph": "Warning"}),
            json!({"type": "dot", "tone": "ok"}),
            json!({"type": "ring", "value": 0.5}),
            json!({"type": "progress", "value": 0.5}),
            json!({"type": "button", "id": "b", "icon": {"glyph": "Copy"}, "action": {"kind": "command", "id": "x"}}),
        ] {
            assert!(matches!(check(view(json!([n]))), Err(Invalid::MissingLabel(_))), "{n}");
        }
    }

    #[test]
    fn ids_are_unique() {
        let r = check(view(json!([{"type": "text", "id": "a", "text": "1"}, {"type": "text", "id": "a", "text": "2"}])));
        assert_eq!(r, Err(Invalid::DuplicateId("a".into())));
    }

    #[test]
    fn actions_are_restricted() {
        let btn = |a: serde_json::Value| view(json!([{"type": "button", "id": "b", "text": "Go", "action": a}]));
        assert!(check(btn(json!({"kind": "open_url", "url": "https://example.org/x"}))).is_ok());
        assert!(check(btn(json!({"kind": "open_uri", "uri": "demo://open/1"}))).is_ok());
        for bad in [
            json!({"kind": "open_url", "url": "http://example.org"}),
            json!({"kind": "open_url", "url": "https://user@evil"}),
            json!({"kind": "open_uri", "uri": "ms-settings:privacy"}),
            json!({"kind": "open_uri", "uri": "file:///C:/x"}),
            json!({"kind": "open_uri", "uri": "c:/Users/u/Downloads/x.exe"}),
            json!({"kind": "open_uri", "uri": "microsoft-edge:http://example.org"}),
            json!({"kind": "open_uri", "uri": "telnet://example.org"}),
            json!({"kind": "open_uri", "uri": "demo://x\" --evil"}),
            json!({"kind": "open_uri", "uri": "demo://a b"}),
            json!({"kind": "open_url", "url": "https://example.org/a\\b"}),
            json!({"kind": "open_page", "page": "missing"}),
        ] {
            assert!(matches!(check(btn(bad.clone())), Err(Invalid::BadAction(_))), "{bad}");
        }
    }

    #[test]
    fn open_uri_takes_only_the_manifest_schemes_when_given() {
        let v = |uri: &str| serde_json::to_vec(&view(json!([{"type": "button", "id": "b", "text": "Go", "action": {"kind": "open_uri", "uri": uri}}]))).unwrap();
        let declared: &[&str] = &["demo", "file"];
        assert!(parse_view(&v("DEMO://open/1"), Some(declared)).is_ok());
        assert!(matches!(parse_view(&v("vscode://x"), Some(declared)), Err(Invalid::BadAction(_))));
        assert!(matches!(parse_view(&v("file:///C:/x"), Some(declared)), Err(Invalid::BadAction(_))));
    }

    #[test]
    fn explicit_ids_are_short_and_cannot_mimic_positional_or_host_ids() {
        for bad in [
            json!({"shima": "view/1", "rev": 1, "pages": [{"id": "main", "title": "M", "body": [{"type": "text", "id": "main/0", "text": "x"}]}]}),
            json!({"shima": "view/1", "rev": 1, "pages": [{"id": "main", "title": "M", "body": [{"type": "text", "id": "host:settings", "text": "x"}]}]}),
            json!({"shima": "view/1", "rev": 1, "pages": [{"id": "a/b", "title": "M"}]}),
            json!({"shima": "view/1", "rev": 1, "pages": [{"id": "x".repeat(MAX_ID_BYTES + 1), "title": "M"}]}),
            json!({"shima": "view/1", "plugin": "a/b", "rev": 1}),
        ] {
            assert!(matches!(check(bad.clone()), Err(Invalid::BadValue(_))), "{bad}");
        }
    }

    #[test]
    fn minor_field_rules() {
        let kv_button = json!([{"type": "kv", "items": [{"k": "a", "v": "b",
            "accessory": {"type": "button", "id": "x", "text": "Go", "action": {"kind": "command", "id": "x"}}}]}]);
        assert!(matches!(check(view(kv_button)), Err(Invalid::BadValue(_))));
        assert!(matches!(check(view(json!([{"type": "text", "text": "x", "max_chars": 0}]))), Err(Invalid::BadValue(_))));
        let np = json!([{"type": "now_playing", "title": "t", "toggle": ""}]);
        assert!(matches!(check(view(np)), Err(Invalid::BadAction(_))));
        // A lyric line's cap counts UTF-8 bytes, not characters: 66 kanji fit, 67 (201 B) don't.
        let lyric = |text: String| view(json!([{"type": "now_playing", "id": "np", "title": "t", "lyrics": {"lines": [{"t_ms": 0, "text": text}]}}]));
        assert!(check(lyric("漢".repeat(66))).is_ok());
        assert_eq!(check(lyric("漢".repeat(67))), Err(Invalid::TextTooLong("main/np.lyrics.lines[0].text".into())));
    }

    #[test]
    fn pill_slots_only_take_fitting_components() {
        let pill = |slot: &str, n: serde_json::Value| {
            let mut v = json!({"shima": "view/1", "rev": 1, "pill": {"relevance": 10}});
            v["pill"][slot] = n;
            v
        };
        assert!(check(pill("center", text("2 esperan"))).is_ok());
        assert_eq!(check(pill("leading", text("x"))), Err(Invalid::BadValue("pill.leading".into())));
        // A state glyph on the right (music's pause).
        assert!(check(pill("trailing", json!({"type": "icon", "glyph": "Pause", "size": 16, "label": "Paused"}))).is_ok());
    }

    #[test]
    fn images_are_local_and_capped() {
        // 1x1 PNG.
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
        assert_eq!(decode_image_src(&format!("data:image/png;base64,{png}")).unwrap().map(|b| image_dims(&b)), Some(Some((1, 1))));
        assert_eq!(decode_image_src("plugin://art/cover.png"), Ok(None));
        let one = base64::engine::general_purpose::STANDARD.decode(png).unwrap();
        assert_eq!(image_data_src(&one), Some(format!("data:image/png;base64,{png}")));
        assert_eq!(image_data_src(b"GIF89a"), None, "PNG and JPEG only");
        for bad in ["https://example.org/a.png", "plugin://../secret.png", "data:image/png;base64,!!"] {
            assert!(decode_image_src(bad).is_err(), "{bad}");
        }
        // 0xFF fill bytes before the SOF marker: 3x2 px.
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xFF, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x00, 0x02, 0x00, 0x03];
        jpeg.resize(32, 0);
        assert_eq!(image_dims(&jpeg), Some((3, 2)));
    }

    #[test]
    fn plugin_svgs_with_references_dtds_or_scripts_are_refused() {
        assert!(icon_svg(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M1 1h14v14H1z"/></svg>"#));
        for bad in [
            &br#"<!DOCTYPE svg [<!ENTITY a "x">]><svg/>"#[..],
            br##"<svg><defs><g id="a"/></defs><USE href="#a"/></svg>"##,
            br#"<svg><image href="data:image/png;base64,AAAA"/></svg>"#,
            br##"<svg><path style="fill:url(#g)"/></svg>"##,
            b"<svg>\xff</svg>",
        ] {
            assert!(!icon_svg(bad), "{}", String::from_utf8_lossy(bad));
        }
    }

    #[test]
    fn alert_payload_is_validated() {
        let ok = json!({"shima": "alert/1", "key": "oom:1", "severity": "crit", "title": "OOM",
            "actions": [{"id": "open", "text": "Abrir", "kind": "open_url", "url": "https://example.org/"}]});
        let parse = |v: &serde_json::Value| parse_alert(&serde_json::to_vec(v).unwrap(), None);
        let a = parse(&ok).unwrap();
        assert_eq!(a.severity, Severity::Crit);
        let mut bad = ok.clone();
        bad["actions"][0]["url"] = json!("javascript:alert(1)");
        assert!(matches!(parse(&bad), Err(Invalid::BadAction(_))));
        let mut slash = ok.clone();
        slash["key"] = json!("disk/sda");
        assert!(matches!(parse(&slash), Err(Invalid::BadValue(_))));
        let mut dup = ok.clone();
        let act = ok["actions"][0].clone();
        dup["actions"] = json!([act.clone(), act]);
        assert_eq!(parse(&dup), Err(Invalid::DuplicateId("open".into())));
    }

    #[test]
    fn alert_command_actions_parse_and_round_trip() {
        let a = json!({"key": "job", "severity": "warn", "title": "Job failed", "actions": [
            {"id": "retry", "text": "Retry", "kind": "command"},
            {"id": "logs", "text": "Logs", "kind": "command", "command": "logs:job/42"},
            {"id": "site", "text": "Site", "kind": "open_url", "url": "https://example.org/"}]});
        let spec = parse_alert(&serde_json::to_vec(&a).unwrap(), None).unwrap();
        let cmds: Vec<_> = spec.actions.iter().map(|x| (x.id.as_str(), &x.action)).collect();
        assert_eq!(cmds[0], ("retry", &Action::Command { id: "retry".into() }), "without `command` the button's id is the command id");
        assert_eq!(cmds[1], ("logs", &Action::Command { id: "logs:job/42".into() }));
        let back = serde_json::to_value(&spec).unwrap();
        assert_eq!(back["actions"][0], a["actions"][0]);
        assert_eq!(back["actions"][1], a["actions"][1]);
        assert_eq!(back["actions"][2], a["actions"][2]);
        assert_eq!(parse_alert(&serde_json::to_vec(&back).unwrap(), None).unwrap(), spec);
        let empty = json!({"key": "k", "severity": "warn", "title": "t", "actions": [{"id": "x", "text": "X", "kind": "command", "command": ""}]});
        assert!(matches!(parse_alert(&serde_json::to_vec(&empty).unwrap(), None), Err(Invalid::BadAction(_))));
    }
}

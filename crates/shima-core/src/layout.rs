//! Layout engine: turns a validated view (or an alert) into a flat display list in DIPs for one
//! surface. Text is measured through [`TextMeasure`] (DirectWrite on Windows, a fake in tests),
//! so the Windows renderer only paints what this module decided.

use crate::alerts::MuteFor;
use crate::icons;
use crate::lyrics;
use crate::theme::{Rgba, Theme, contrast, font_size, gap};
use crate::time::{self, Clock, Lang, LocalFormat};
use crate::validate::{MAX_RATE, MIN_RATE};
use crate::view::*;
use std::collections::HashMap;
use std::sync::Arc;

pub const PILL_W: f32 = 180.0;
pub const PILL_H: f32 = 34.0;
pub const PAGE_W: f32 = 380.0;
pub const PAGE_MIN_H: f32 = 132.0;
pub const PAGE_MAX_H: f32 = 360.0;
pub const PAGE_R: f32 = 26.0;
pub const BANNER_W: f32 = 340.0;
pub const BANNER_H: f32 = 48.0;
pub const BANNER_EXPANDED_H: f32 = 96.0;
const PAD: f32 = 16.0;
/// Measured for a lyric row's height: Latin, kanji and kana, so a fallback font's taller line fits.
const LINE_SAMPLE: &str = "Ag漢あ";
const ROW_H: f32 = 36.0;
const TAB_H: f32 = 28.0;
const BODY_TOP: f32 = 48.0;
const BODY_BOTTOM: f32 = 14.0;
/// Alert actions the hovered banner shows (the rest stay on the plugin's page).
pub const BANNER_ACTIONS: usize = 2;
/// A `dot` with `pulse` pulses this many times when it appears, then stays still.
const PULSE_MS: i64 = 900;
const PULSE_CYCLES: i64 = 3;
/// An indeterminate `progress` sweeps while visible, at most this long, then holds still.
pub const INDETERMINATE_MS: i64 = 30_000;
const SWEEP_MS: i64 = 1_200;
/// Box ids of the host's own controls.
pub const SETTINGS_ID: &str = "host:settings";
/// The pill nobody owns (its box, for the control pipe's `boxes`).
pub const EMPTY_PILL_ID: &str = "pill/empty";
pub const BANNER_OPEN_ID: &str = "banner:open";
pub const CONFIRM_OPEN_ID: &str = "confirm:open";
pub const CONFIRM_CANCEL_ID: &str = "confirm:cancel";

/// What a click on a box does: a plugin's action, or one of the host's controls.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Action(Action),
    Tab(usize),
    Settings,
    /// The banner itself: open the expanded view on its plugin.
    OpenAlert,
    Snooze,
    MuteMenu,
    Mute(MuteFor),
    /// Leave the banner's mute menu.
    Back,
    Dismiss,
    /// The first-use question of an `open_uri` scheme: open (and remember) or cancel.
    Confirm(bool),
}

/// Plugin actions with a host verb are the host's banner controls.
fn target_of(a: &Action) -> Target {
    match a {
        Action::Host { verb: HostVerb::Dismiss } => Target::Dismiss,
        Action::Host { verb: HostVerb::Mute } => Target::MuteMenu,
        Action::Host { verb: HostVerb::Snooze } => Target::Snooze,
        a => Target::Action(a.clone()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Font {
    pub size: f32,
    pub weight: Weight,
}

impl Font {
    pub fn of(style: TextStyle, weight: Weight) -> Self {
        Self { size: font_size(style), weight }
    }
}

/// Size of a text block: at most `max_lines` lines of `max_w`, ellipsized beyond.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Measured {
    pub w: f32,
    pub h: f32,
    pub truncated: bool,
}

pub trait TextMeasure {
    fn measure(&self, text: &str, font: Font, max_w: f32, max_lines: u8) -> Measured;
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w: w.max(0.0), h: h.max(0.0) }
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    /// `o` lies inside `self` (with `tol` DIPs of slack).
    pub fn contains(&self, o: &Rect, tol: f32) -> bool {
        o.x >= self.x - tol && o.y >= self.y - tol && o.right() <= self.right() + tol && o.bottom() <= self.bottom() + tol
    }
    #[cfg(test)]
    pub fn intersects(&self, o: &Rect) -> bool {
        self.x < o.right() && o.x < self.right() && self.y < o.bottom() && o.y < self.bottom()
    }
}

/// One drawing primitive. Colours are resolved; `bg` is the opaque colour under text/glyphs
/// (for the contrast check).
#[derive(Clone, Debug, PartialEq)]
pub enum Prim {
    Fill {
        rect: Rect,
        radius: f32,
        color: Rgba,
    },
    Circle {
        cx: f32,
        cy: f32,
        r: f32,
        color: Rgba,
    },
    /// Stroked arc; `from`/`sweep` in turns, clockwise from 12 o'clock.
    Arc {
        cx: f32,
        cy: f32,
        r: f32,
        width: f32,
        from: f32,
        sweep: f32,
        color: Rgba,
    },
    Text {
        rect: Rect,
        text: String,
        font: Font,
        align: Align,
        max_lines: u8,
        color: Rgba,
        bg: Rgba,
    },
    Glyph {
        rect: Rect,
        cp: u32,
        size: f32,
        color: Rgba,
        bg: Rgba,
    },
    Image {
        rect: Rect,
        src: String,
        shape: ImageShape,
    },
    /// Outline drawn inside `rect` (high-contrast controls).
    Stroke {
        rect: Rect,
        radius: f32,
        width: f32,
        color: Rgba,
    },
    /// A plugin's monochrome SVG icon, tinted `color` (a glyph falls in if it can't be drawn).
    Svg {
        rect: Rect,
        svg: Arc<[u8]>,
        color: Rgba,
        bg: Rgba,
    },
}

impl Prim {
    pub fn bounds(&self) -> Rect {
        match self {
            Prim::Fill { rect, .. }
            | Prim::Text { rect, .. }
            | Prim::Glyph { rect, .. }
            | Prim::Image { rect, .. }
            | Prim::Stroke { rect, .. }
            | Prim::Svg { rect, .. } => *rect,
            Prim::Circle { cx, cy, r, .. } => Rect::new(cx - r, cy - r, 2.0 * r, 2.0 * r),
            Prim::Arc { cx, cy, r, width, .. } => {
                let o = r + width / 2.0;
                Rect::new(cx - o, cy - o, 2.0 * o, 2.0 * o)
            }
        }
    }

    fn shift(&mut self, dy: f32) {
        match self {
            Prim::Fill { rect, .. }
            | Prim::Text { rect, .. }
            | Prim::Glyph { rect, .. }
            | Prim::Image { rect, .. }
            | Prim::Stroke { rect, .. }
            | Prim::Svg { rect, .. } => rect.y += dy,
            Prim::Circle { cy, .. } | Prim::Arc { cy, .. } => *cy += dy,
        }
    }
}

/// Where a node landed: for hit testing, accessibility names and dirty rects.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeBox {
    pub id: String,
    pub rect: Rect,
    pub label: Option<String>,
    pub target: Option<Target>,
}

/// A laid-out surface. Coordinates are DIPs relative to the shape's top-left corner.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Frame {
    pub w: f32,
    pub h: f32,
    pub radius: f32,
    pub prims: Vec<Prim>,
    pub boxes: Vec<NodeBox>,
    /// Content areas; nothing may be drawn outside them.
    pub slots: Vec<Rect>,
    /// When a host-advanced value (time, playback position) changes next (Unix ms).
    pub next_change: Option<i64>,
    /// Body nodes that didn't fit the maximum height, or fixed-size nodes in a column narrower than
    /// them, were left out.
    pub overflow: bool,
    /// Something in it moves at this animation time (a pulse, a sweep): draw it again next frame.
    pub animating: bool,
}

impl Frame {
    /// Lowest text/glyph contrast against what is under it.
    pub fn min_contrast(&self) -> f32 {
        self.prims
            .iter()
            .filter_map(|p| match p {
                Prim::Text { color, bg, .. } | Prim::Glyph { color, bg, .. } | Prim::Svg { color, bg, .. } => Some(contrast(*color, *bg)),
                _ => None,
            })
            .fold(f32::INFINITY, f32::min)
    }

    /// The first box with a target under (x, y) (DIPs from the surface's top-left corner).
    pub fn hit(&self, x: f32, y: f32) -> Option<&NodeBox> {
        self.boxes.iter().find(|b| b.target.is_some() && x >= b.rect.x && y >= b.rect.y && x < b.rect.right() && y < b.rect.bottom())
    }
}

pub struct Ctx<'a> {
    pub theme: &'a Theme,
    pub measure: &'a dyn TextMeasure,
    pub clock: Clock,
    /// How `clock` and `date` time nodes read (the user's OS formats in the island).
    pub local: &'a dyn LocalFormat,
    /// When the laid-out view arrived (playback position is interpolated from it).
    pub received_ms: i64,
    pub lang: Lang,
    /// Box id under the mouse.
    pub hover: Option<&'a str>,
    /// The animation clock (pulses, sweeps); `None` = reduced motion or a still picture (selftest).
    pub anim: Option<Anim<'a>>,
}

/// Animation time of what is on screen.
#[derive(Clone, Copy, Debug)]
pub struct Anim<'a> {
    /// Ms since the surface appeared.
    pub t: i64,
    /// Ms since a node (by id, else its path) changed while on screen: a pulse that arrives on a
    /// page already shown starts its own cycles.
    pub changed: &'a HashMap<String, i64>,
}

impl Anim<'_> {
    fn at(&self, key: &str) -> i64 {
        self.changed.get(key).copied().unwrap_or(self.t)
    }
}

/// One tab of the expanded surface: one per plugin.
#[derive(Clone, Debug)]
pub struct TabSpec<'a> {
    pub id: &'a str,
    pub title: String,
    pub glyph: Option<&'a str>,
    pub svg: Option<Arc<[u8]>>,
    pub attention: bool,
}

/// The plugin's tab: its name, plus the page shown when it has several (once when that page is
/// named like the plugin: "Homelab · Homelab" reads as a glitch); its SVG, else the first page's
/// glyph.
pub fn plugin_tab<'a>(id: &'a str, name: &str, view: Option<&'a View>, page: Option<&Page>, svg: Option<Arc<[u8]>>) -> TabSpec<'a> {
    let pages = view.map_or(&[][..], |v| &v.pages[..]);
    let same = |p: &Page| p.title.trim().to_lowercase() == name.trim().to_lowercase();
    let title = match page {
        Some(p) if pages.len() > 1 && !same(p) => format!("{name} · {}", p.title),
        _ => name.to_owned(),
    };
    let glyph = pages.first().and_then(|p| p.icon.as_ref()).map(|i| i.glyph.as_str());
    TabSpec { id, title, glyph, svg, attention: pages.iter().any(|p| p.attention) }
}

/// Under the tab row: the active page, or the base `empty` design (plugin stopped, failed, …).
pub enum Body<'a> {
    Page { view: &'a View, page: &'a Page, stale: bool },
    Empty { glyph: &'a str, tone: Tone, text: &'a str },
}

/// The hovered banner's extra row: its actions, or the mute durations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BannerState {
    pub expanded: bool,
    pub mute_menu: bool,
    /// The alert's source keeps mute rules (a plugin); the host's own alerts have none to keep.
    pub mutable: bool,
}

struct Builder<'a> {
    ctx: &'a Ctx<'a>,
    lang: Lang,
    f: Frame,
    bg: Rgba,
}

fn truncate_chars(s: &str, max: Option<u16>) -> String {
    match max {
        Some(m) if s.chars().count() > m as usize => s.chars().take(m.saturating_sub(1) as usize).chain(['…']).collect(),
        _ => s.to_owned(),
    }
}

fn mmss(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// Width a component draws at regardless of the width it is given.
fn min_width(n: &Node) -> f32 {
    match &n.kind {
        Kind::Icon(i) => i.size as f32,
        Kind::Image(i) => i.size as f32,
        Kind::Ring(_) => 48.0,
        Kind::Empty(_) => 32.0,
        Kind::Button(_) => 28.0,
        Kind::Badge(_) => 18.0,
        Kind::Dot(_) => 8.0,
        // Art, transport controls and a minimal title column.
        Kind::NowPlaying(_) => 200.0,
        _ => 0.0,
    }
}

impl<'a> Builder<'a> {
    fn new(ctx: &'a Ctx<'a>, lang: Lang, w: f32, h: f32, radius: f32) -> Self {
        Self { ctx, lang, f: Frame { w, h, radius, ..Default::default() }, bg: ctx.theme.bg }
    }

    fn theme(&self) -> &Theme {
        self.ctx.theme
    }

    fn measure(&self, s: &str, font: Font, max_w: f32, max_lines: u8) -> Measured {
        self.ctx.measure.measure(s, font, max_w.max(1.0), max_lines.max(1))
    }

    fn next(&mut self, t: Option<i64>) {
        if let Some(t) = t {
            self.f.next_change = Some(self.f.next_change.map_or(t, |n| n.min(t)));
        }
    }

    fn fill(&mut self, rect: Rect, radius: f32, color: Rgba) {
        self.f.prims.push(Prim::Fill { rect, radius, color });
    }

    fn text(&mut self, rect: Rect, text: &str, font: Font, align: Align, max_lines: u8, color: Rgba) {
        self.f.prims.push(Prim::Text { rect, text: text.to_owned(), font, align, max_lines, color, bg: self.bg });
    }

    /// Single-line text vertically centred on `cy`, at most `max_w` wide; returns its width.
    fn line(&mut self, (x, cy, max_w): (f32, f32, f32), s: &str, font: Font, align: Align, color: Rgba) -> f32 {
        let m = self.measure(s, font, max_w, 1);
        let w = if align == Align::Start { m.w } else { max_w };
        self.text(Rect::new(x, cy - m.h / 2.0, w, m.h), s, font, align, 1, color);
        m.w
    }

    fn glyph(&mut self, rect: Rect, name: &str, size: f32, color: Rgba) {
        self.f.prims.push(Prim::Glyph { rect, cp: icons::resolve(name), size, color, bg: self.bg });
    }

    fn mark(&mut self, n: &Node, path: &str, rect: Rect, target: Option<Target>) {
        let id = n.id.clone().unwrap_or_else(|| path.to_owned());
        self.f.boxes.push(NodeBox { id, rect, label: n.label().map(str::to_owned), target });
    }

    /// A `time` node's box: what it reads now is its name (screen readers, the pipe's `boxes`).
    fn read_as(&mut self, n: &Node, path: &str, rect: Rect, text: String) {
        self.f.boxes.push(NodeBox { id: n.id.clone().unwrap_or_else(|| path.to_owned()), rect, label: Some(text), target: None });
    }

    fn boxed(&mut self, id: String, rect: Rect, label: &str, target: Target) {
        self.f.boxes.push(NodeBox { id, rect, label: Some(label.to_owned()), target: Some(target) });
    }

    fn hovered(&self, id: &str) -> bool {
        self.ctx.hover == Some(id)
    }

    /// A filled control; outlined in high contrast (its fill is the background there), thicker
    /// when hovered.
    fn chip(&mut self, rect: Rect, radius: f32, fill: Rgba, hot: bool) {
        self.fill(rect, radius, fill);
        if self.theme().hc {
            let width = if hot { 2.0 } else { 1.0 };
            self.f.prims.push(Prim::Stroke { rect, radius, width, color: self.theme().text });
        }
    }

    /// A hovered control's fill.
    fn lift(&self, c: Rgba) -> Rgba {
        if self.theme().hc { c } else { Rgba::hex(0xFFFFFF).alpha(0.08).over(c) }
    }

    /// A status dot; `pulse` breathes a halo while the animation time is in its first cycles.
    fn dot(&mut self, key: &str, cx: f32, cy: f32, d: &Dot) {
        let color = self.theme().tone(d.tone);
        if let Some(t) = self.ctx.anim.map(|a| a.at(key)).filter(|&t| d.pulse && t < PULSE_MS * PULSE_CYCLES) {
            let p = (t % PULSE_MS) as f32 / PULSE_MS as f32;
            self.f.prims.push(Prim::Circle { cx, cy, r: 4.0 + 2.0 * p, color: color.alpha(0.5 * (1.0 - p)) });
            self.f.animating = true;
        }
        self.f.prims.push(Prim::Circle { cx, cy, r: 4.0, color });
    }

    fn icon(&mut self, rect: Rect, glyph: Option<&str>, svg: Option<&Arc<[u8]>>, color: Rgba) {
        match svg {
            Some(svg) => self.f.prims.push(Prim::Svg { rect, svg: svg.clone(), color, bg: self.bg }),
            None => self.glyph(rect, glyph.unwrap_or("Puzzle"), rect.h, color),
        }
    }

    fn time_text(&mut self, t: &Time) -> String {
        let (text, next) = time::format(t, self.ctx.clock, self.lang, self.ctx.local);
        self.next(next);
        text
    }

    // ------------------------------------------------------------ flow (expanded page body)

    /// Lay `n` out at (x, y) with width `w`; returns its height.
    fn node(&mut self, n: &Node, path: &str, x: f32, y: f32, w: f32) -> f32 {
        if w + 0.01 < min_width(n) {
            // A fixed-size component would spill out of a narrow column: leave it out.
            self.f.overflow = true;
            return 0.0;
        }
        let th = *self.theme();
        let h = match &n.kind {
            Kind::Text(t) => {
                let s = truncate_chars(&t.text, t.max_chars);
                let font = Font::of(t.style, t.weight);
                let m = self.measure(&s, font, w, t.max_lines);
                self.text(Rect::new(x, y, w, m.h), &s, font, t.align, t.max_lines, th.tone(t.tone));
                m.h
            }
            Kind::Icon(i) => {
                let s = i.size as f32;
                self.glyph(Rect::new(x, y, s, s), &i.glyph, s, th.tone(i.tone));
                s
            }
            Kind::Badge(b) => {
                self.badge(x, y, b, w);
                18.0
            }
            Kind::Dot(d) => {
                self.dot(n.id.as_deref().unwrap_or(path), x + 4.0, y + 6.0, d);
                12.0
            }
            Kind::Progress(p) => {
                self.progress(n.id.as_deref().unwrap_or(path), Rect::new(x, y + 4.0, w, 4.0), p);
                12.0
            }
            Kind::Ring(r) => self.ring(x, y, w, r),
            Kind::Time(t) => {
                let s = self.time_text(t);
                let font = Font::of(t.style, Weight::Regular);
                let m = self.measure(&s, font, w, 1);
                self.text(Rect::new(x, y, w, m.h), &s, font, Align::Start, 1, th.tone(t.tone));
                self.read_as(n, path, Rect::new(x, y, w, m.h), s);
                return m.h;
            }
            Kind::Row(r) => {
                self.row(n, path, x, y, w, r);
                ROW_H
            }
            Kind::Kv(k) => self.kv(path, x, y, w, k),
            Kind::Button(b) => {
                let bw = self.button_width(b.text.as_deref(), b.icon.is_some(), w);
                self.button(n, path, Rect::new(x, y, bw, 28.0), b, b.style);
                28.0
            }
            // Its controls are named after its explicit id, like a button's box.
            Kind::NowPlaying(np) => self.now_playing(n.id.as_deref().unwrap_or(path), x, y, w, np),
            Kind::Image(i) => {
                let s = i.size as f32;
                self.f.prims.push(Prim::Image { rect: Rect::new(x, y, s, s), src: i.src.clone(), shape: i.shape });
                s
            }
            Kind::Empty(e) => self.empty(x, y, w, e.icon.as_ref().map_or("Info", |i| i.glyph.as_str()), Tone::Tertiary, &e.text),
            Kind::Stack(s) => self.stack(path, x, y, w, s),
            Kind::Section(s) => self.section(path, x, y, w, s),
            Kind::Spacer(s) => s.size.unwrap_or(8.0),
            Kind::Divider(_) => {
                self.fill(Rect::new(x, y + 4.0, w, 1.0), 0.0, th.rim.over(th.bg));
                9.0
            }
            Kind::Unknown(_) => 0.0,
        };
        if !matches!(n.kind, Kind::Row(_) | Kind::Button(_)) {
            self.mark(n, path, Rect::new(x, y, w, h), None);
        }
        h
    }

    /// The base `empty` design: a large glyph over one or two centred lines.
    fn empty(&mut self, x: f32, y: f32, w: f32, glyph: &str, tone: Tone, text: &str) -> f32 {
        let th = *self.theme();
        self.glyph(Rect::new(x + (w - 32.0) / 2.0, y + 12.0, 32.0, 32.0), glyph, 32.0, th.tone(tone));
        let font = Font::of(TextStyle::Body, Weight::Regular);
        let m = self.measure(text, font, w, 2);
        self.text(Rect::new(x, y + 52.0, w, m.h), text, font, Align::Center, 2, th.secondary);
        52.0 + m.h + 12.0
    }

    fn badge_width(&self, b: &Badge) -> f32 {
        let m = self.measure(&b.text, Font::of(TextStyle::Caption, Weight::Semibold), 64.0, 1);
        (m.w + 12.0).max(18.0)
    }

    fn badge(&mut self, x: f32, y: f32, b: &Badge, max_w: f32) -> f32 {
        let th = *self.theme();
        let w = self.badge_width(b).min(max_w);
        let fill = th.fill(b.tone);
        self.chip(Rect::new(x, y, w, 18.0), 9.0, fill, false);
        let saved = std::mem::replace(&mut self.bg, fill);
        self.line((x + 6.0, y + 9.0, w - 12.0), &b.text, Font::of(TextStyle::Caption, Weight::Semibold), Align::Center, th.on_fill(b.tone));
        self.bg = saved;
        w
    }

    fn progress(&mut self, key: &str, r: Rect, p: &Progress) {
        let th = *self.theme();
        let color = if p.tone == Tone::Neutral { th.accent } else { th.tone(p.tone) };
        let track = th.fill(Tone::Neutral);
        let n = p.segments.unwrap_or(1).max(1) as usize;
        let seg_w = (r.w - 2.0 * (n as f32 - 1.0)) / n as f32;
        for i in 0..n {
            let sx = r.x + i as f32 * (seg_w + 2.0);
            self.fill(Rect::new(sx, r.y, seg_w, r.h), r.h / 2.0, track);
            let filled = match p.value {
                Some(v) => (v * n as f32 - i as f32).clamp(0.0, 1.0) * seg_w,
                None => 0.0,
            };
            if filled > 0.0 {
                self.fill(Rect::new(sx, r.y, filled.max(r.h), r.h), r.h / 2.0, color);
            }
        }
        if p.value.is_none() {
            // Indeterminate: a segment sweeping while visible (bounded), else held mid-track.
            let seg = r.w * 0.3;
            let left = match self.ctx.anim.map(|a| a.at(key)).filter(|&t| t < INDETERMINATE_MS) {
                Some(t) => {
                    self.f.animating = true;
                    r.x - seg + (t % SWEEP_MS) as f32 / SWEEP_MS as f32 * (r.w + seg)
                }
                None => r.x + r.w * 0.35,
            };
            let (l, rr) = (left.max(r.x), (left + seg).min(r.right()));
            if rr - l > 0.5 {
                self.fill(Rect::new(l, r.y, rr - l, r.h), r.h / 2.0, color);
            }
        }
    }

    fn ring_arcs(&mut self, cx: f32, cy: f32, radius: f32, width: f32, r: &Ring) {
        let th = *self.theme();
        let color = if r.tone == Tone::Neutral { th.accent } else { th.tone(r.tone) };
        self.f.prims.push(Prim::Arc { cx, cy, r: radius, width, from: 0.0, sweep: 1.0, color: th.fill(Tone::Neutral) });
        if r.value > 0.0 {
            self.f.prims.push(Prim::Arc { cx, cy, r: radius, width, from: 0.0, sweep: r.value, color });
        }
    }

    fn ring(&mut self, x: f32, y: f32, w: f32, r: &Ring) -> f32 {
        let th = *self.theme();
        let (cx, cy) = (x + w / 2.0, y + 24.0);
        self.ring_arcs(cx, cy, 22.0, 4.0, r);
        if let Some(t) = &r.text {
            self.line((cx - 19.0, cy, 38.0), t, Font::of(TextStyle::Caption, Weight::Semibold), Align::Center, th.text);
        }
        let label = r.label.as_deref().unwrap_or_default();
        let font = Font::of(TextStyle::Caption, Weight::Regular);
        let m = self.measure(label, font, w, 1);
        self.text(Rect::new(x, y + 52.0, w, m.h), label, font, Align::Center, 1, th.secondary);
        52.0 + m.h
    }

    /// Width of an inline accessory (row accessories, kv accessory).
    fn inline_width(&self, n: &Node, max_w: f32) -> f32 {
        match &n.kind {
            Kind::Badge(b) => self.badge_width(b),
            Kind::Dot(_) => 8.0,
            Kind::Time(t) => {
                let (s, _) = time::format(t, self.ctx.clock, self.lang, self.ctx.local);
                self.measure(&s, Font::of(TextStyle::Caption, Weight::Regular), max_w, 1).w
            }
            Kind::Text(t) => self.measure(&t.text, Font::of(TextStyle::Caption, t.weight), max_w, 1).w,
            _ => 0.0,
        }
    }

    /// Place an inline accessory ending at `right`, centred on `cy`; returns its width.
    fn inline(&mut self, n: &Node, path: &str, right: f32, cy: f32, max_w: f32) -> f32 {
        let th = *self.theme();
        let w = self.inline_width(n, max_w).min(max_w);
        let x = right - w;
        match &n.kind {
            Kind::Badge(b) => {
                self.badge(x, cy - 9.0, b, w);
            }
            Kind::Dot(d) => self.dot(n.id.as_deref().unwrap_or(path), x + 4.0, cy, d),
            Kind::Time(t) => {
                let s = self.time_text(t);
                let tone = if t.tone == Tone::Neutral { Tone::Secondary } else { t.tone };
                self.line((x, cy, w), &s, Font::of(TextStyle::Caption, Weight::Regular), Align::End, th.tone(tone));
                self.read_as(n, path, Rect::new(x, cy - 9.0, w, 18.0), s);
                return w;
            }
            Kind::Text(t) => {
                let tone = if t.tone == Tone::Neutral { Tone::Secondary } else { t.tone };
                self.line((x, cy, w), &t.text, Font::of(TextStyle::Caption, t.weight), Align::End, th.tone(tone));
            }
            _ => return 0.0,
        }
        self.mark(n, path, Rect::new(x, cy - 9.0, w, 18.0), None);
        w
    }

    fn row(&mut self, n: &Node, path: &str, x: f32, y: f32, w: f32, r: &Row) {
        let th = *self.theme();
        let cy = y + ROW_H / 2.0;
        let saved = self.bg;
        if r.action.is_some() && self.hovered(n.id.as_deref().unwrap_or(path)) {
            self.chip(Rect::new(x, y, w, ROW_H), 8.0, th.hover, true);
            self.bg = th.hover;
        }
        let mut tx = x;
        if let Some(i) = &r.icon {
            self.glyph(Rect::new(x, cy - 10.0, 20.0, 20.0), &i.glyph, 16.0, th.tone(i.tone));
            tx = x + 28.0;
        }
        let mut right = x + w;
        for (i, a) in r.accessories.iter().enumerate().rev() {
            let aw = self.inline(a, &node_path(path, i), right, cy, 96.0);
            right -= aw + 8.0;
        }
        let tw = right - tx;
        let title_font = Font::of(TextStyle::Body, Weight::Medium);
        match &r.subtitle {
            Some(sub) => {
                let mt = self.measure(&r.title, title_font, tw, 1);
                let sub_font = Font::of(TextStyle::Caption, Weight::Regular);
                let ms = self.measure(sub, sub_font, tw, 1);
                let top = cy - (mt.h + ms.h) / 2.0;
                self.text(Rect::new(tx, top, tw, mt.h), &r.title, title_font, Align::Start, 1, th.text);
                self.text(Rect::new(tx, top + mt.h, tw, ms.h), sub, sub_font, Align::Start, 1, th.secondary);
            }
            None => {
                self.line((tx, cy, tw), &r.title, title_font, Align::Start, th.text);
            }
        }
        self.bg = saved;
        self.mark(n, path, Rect::new(x, y, w, ROW_H), r.action.as_ref().map(target_of));
    }

    fn kv(&mut self, path: &str, x: f32, y: f32, w: f32, k: &Kv) -> f32 {
        let th = *self.theme();
        let font = Font::of(TextStyle::Footnote, Weight::Regular);
        let kw = (w * 0.38).floor();
        let mut yy = y;
        for (i, item) in k.items.iter().enumerate() {
            let cy = yy + 10.0;
            self.line((x, cy, kw - 8.0), &item.k, font, Align::Start, th.secondary);
            let aw = match &item.accessory {
                Some(a) => self.inline(a, &node_path(path, i), x + w, cy, 96.0) + 8.0,
                None => 0.0,
            };
            self.line((x + kw, cy, w - kw - aw), &item.v, font, Align::Start, th.tone(item.tone));
            yy += 22.0;
        }
        yy - y - 2.0
    }

    fn button_width(&self, text: Option<&str>, icon: bool, max_w: f32) -> f32 {
        let text_w = text.map_or(0.0, |t| self.measure(t, Font::of(TextStyle::Body, Weight::Semibold), max_w, 1).w);
        let icon_w = if icon { 16.0 } else { 0.0 };
        let both = if icon && text.is_some() { 6.0 } else { 0.0 };
        (24.0 + text_w + icon_w + both).max(28.0).min(max_w)
    }

    /// A button's pill: lifted while hovered; `ghost` = no fill until hovered (icon controls).
    fn button_face(&mut self, id: &str, r: Rect, text: Option<&str>, glyph: Option<&str>, style: ButtonStyle, ghost: bool) {
        let th = *self.theme();
        let (fill, fg) = match style {
            ButtonStyle::Neutral => (th.fill(Tone::Neutral), th.text),
            ButtonStyle::Primary => (th.accent, th.bg),
            ButtonStyle::Danger => (th.crit, th.bg),
        };
        let hot = self.hovered(id);
        let fill = match (hot, ghost) {
            (true, _) => self.lift(fill),
            (false, true) => self.bg,
            (false, false) => fill,
        };
        if !ghost || hot {
            self.chip(r, r.h / 2.0, fill, hot);
        }
        let saved = std::mem::replace(&mut self.bg, fill);
        let cy = r.y + r.h / 2.0;
        let mut x = r.x + 12.0;
        if let Some(g) = glyph {
            let cx = if text.is_none() { r.x + (r.w - 16.0) / 2.0 } else { x };
            self.glyph(Rect::new(cx, cy - 8.0, 16.0, 16.0), g, 16.0, fg);
            x += 22.0;
        }
        if let Some(t) = text {
            self.line((x, cy, r.right() - 12.0 - x), t, Font::of(TextStyle::Body, Weight::Semibold), Align::Start, fg);
        }
        self.bg = saved;
    }

    fn button(&mut self, n: &Node, path: &str, r: Rect, b: &Button, style: ButtonStyle) {
        let id = n.id.clone().unwrap_or_else(|| path.to_owned());
        self.button_face(&id, r, b.text.as_deref(), b.icon.as_ref().map(|i| i.glyph.as_str()), style, false);
        self.mark(n, path, r, Some(target_of(&b.action)));
    }

    /// A host control (gear, banner controls, confirmation answers).
    fn control(&mut self, id: &str, r: Rect, (text, glyph): (Option<&str>, Option<&str>), style: ButtonStyle, label: &str, target: Target) {
        self.button_face(id, r, text, glyph, style, text.is_none());
        self.boxed(id.to_owned(), r, label, target);
    }

    fn now_playing(&mut self, path: &str, x: f32, y: f32, w: f32, np: &NowPlaying) -> f32 {
        let th = *self.theme();
        match &np.art {
            Some(art) => self.f.prims.push(Prim::Image { rect: Rect::new(x, y, 48.0, 48.0), src: art.src.clone(), shape: art.shape }),
            None => {
                let fill = th.fill(Tone::Neutral);
                self.fill(Rect::new(x, y, 48.0, 48.0), 8.0, fill);
                let saved = std::mem::replace(&mut self.bg, fill);
                self.glyph(Rect::new(x + 12.0, y + 12.0, 24.0, 24.0), "MusicNote", 24.0, th.secondary);
                self.bg = saved;
            }
        }
        // Transport controls, right-aligned: previous, play/pause, next.
        let es = self.lang == Lang::Es;
        let toggle = match (np.playing, es) {
            (true, true) => ("Pause", "Pausar"),
            (true, false) => ("Pause", "Pause"),
            (false, true) => ("Play", "Reproducir"),
            (false, false) => ("Play", "Play"),
        };
        let controls = [
            ("Previous", if es { "Anterior" } else { "Previous" }, &np.prev),
            (toggle.0, toggle.1, &np.toggle),
            ("Next", if es { "Siguiente" } else { "Next" }, &np.next),
        ];
        let mut cx = x + w - 84.0;
        for (glyph, label, cmd) in controls {
            if let Some(id) = cmd {
                self.glyph(Rect::new(cx + 4.0, y + 14.0, 20.0, 20.0), glyph, 20.0, th.text);
                self.boxed(node_path(path, glyph), Rect::new(cx, y + 10.0, 28.0, 28.0), label, Target::Action(Action::Command { id: id.clone() }));
            }
            cx += 28.0;
        }
        let tx = x + 60.0;
        let tw = w - 60.0 - 92.0;
        let mut ty = y + 2.0;
        let lines: [(Option<&String>, TextStyle, Weight, Rgba); 3] = [
            (Some(&np.title), TextStyle::Body, Weight::Semibold, th.text),
            (np.artist.as_ref(), TextStyle::Footnote, Weight::Regular, th.secondary),
            (np.lyric_line.as_ref(), TextStyle::Caption, Weight::Regular, th.tertiary),
        ];
        for (s, style, weight, color) in lines {
            if let Some(s) = s {
                let font = Font::of(style, weight);
                let m = self.measure(s, font, tw, 1);
                self.text(Rect::new(tx, ty, tw, m.h), s, font, Align::Start, 1, color);
                ty += m.h;
            }
        }
        let mut h = (ty - y).max(48.0);
        if let Some(dur) = np.duration_s {
            let (ms, rate, ended) = self.playback(np);
            let pos = ms as f64 / 1000.0;
            if np.playing && !ended {
                // The shown second turns over after (1000 - ms % 1000) media ms.
                self.next(Some(self.after_media(1000 - ms.rem_euclid(1000), rate)));
            }
            let font = Font::of(TextStyle::Caption, Weight::Regular);
            let cy = y + 62.0;
            let lw = self.line((x, cy, 40.0), &mmss(pos), font, Align::Start, th.tertiary);
            let total = mmss(dur);
            let rw = self.measure(&total, font, 40.0, 1).w;
            self.line((x + w - rw, cy, rw), &total, font, Align::Start, th.tertiary);
            let bar = Rect::new(x + lw + 8.0, cy - 2.0, w - lw - rw - 16.0, 4.0);
            let p = Progress { value: Some((pos / dur) as f32), tone: Tone::Neutral, label: None, segments: None };
            self.progress(path, bar, &p);
            h = 72.0;
        }
        if let Some(l) = &np.lyrics {
            h += 8.0 + self.lyrics(x, y + h + 8.0, w, np, l);
        }
        h
    }

    /// The playback position shown now (ms), the rate it advances at and whether it reached the
    /// end: `position_s` plus the time since the view arrived × rate while playing, never past the
    /// duration. The end is judged before the cut to whole ms, which leaves a position held at the
    /// end 1 ms short of it for some durations (64.002 s): nothing would end, and a timer would
    /// keep firing for a change that never comes.
    fn playback(&self, np: &NowPlaying) -> (i64, f64, bool) {
        // Clamped again although validated: a view built in-process skips validation, and an
        // out-of-range rate would put the next frame at infinity (and the sum past i64).
        let rate = np.rate.filter(|r| r.is_finite()).unwrap_or(1.0).clamp(MIN_RATE, MAX_RATE);
        let mut pos = np.position_s.unwrap_or(0.0);
        if np.playing {
            pos += self.ctx.clock.now_ms.saturating_sub(self.ctx.received_ms).max(0) as f64 / 1000.0 * rate;
        }
        let ended = np.duration_s.is_some_and(|d| pos >= d);
        let pos = np.duration_s.map_or(pos, |d| pos.min(d));
        ((pos * 1000.0) as i64, rate, ended)
    }

    /// The wall time `media_ms` of playback from now, at `rate`.
    fn after_media(&self, media_ms: i64, rate: f64) -> i64 {
        self.ctx.clock.now_ms.saturating_add((media_ms as f64 / rate).ceil() as i64)
    }

    /// Where `np`'s lyrics are now; while playing, the next frame falls on their next change.
    fn cue(&mut self, np: &NowPlaying, l: &Lyrics) -> lyrics::Cue {
        let (ms, rate, ended) = self.playback(np);
        let media = ms.saturating_add(i64::from(l.offset_ms));
        let c = lyrics::cue(&l.lines, media);
        if let Some(n) = c.next_ms.filter(|_| np.playing && !ended) {
            self.next(Some(self.after_media(n - media, rate)));
        }
        c
    }

    /// The line being sung of the first playing `now_playing` whose lyrics go on the pill.
    fn sung_line(&mut self, v: &View) -> Option<String> {
        let (np, l) = lyrics::pill_source(v).filter(|(np, _)| np.playing)?;
        let c = self.cue(np, l);
        c.index.filter(|_| c.singing).map(|i| l.lines[i].text.trim().to_owned())
    }

    /// The page's lyrics: the previous line dimmed, the one being sung (up to two lines, centred
    /// in a band of two; `…` in a gap) and the next one dimmed. Its height is the same for every
    /// line, so a line change never resizes the page.
    fn lyrics(&mut self, x: f32, y: f32, w: f32, np: &NowPlaying, l: &Lyrics) -> f32 {
        let th = *self.theme();
        let c = self.cue(np, l);
        let current = c.index.filter(|_| c.singing).map(|i| l.lines[i].text.trim());
        let prev = lyrics::sung_near(&l.lines, if c.singing { c.index } else { c.index.map(|i| i + 1) }, true);
        let next = lyrics::sung_near(&l.lines, c.index, false);
        let (small, big) = (Font::of(TextStyle::Footnote, Weight::Regular), Font::of(TextStyle::Body, Weight::Semibold));
        // Line heights with a CJK sample: the fallback fonts' lines are taller than the UI font's.
        let (sh, bh) = (self.measure(LINE_SAMPLE, small, w, 1).h, self.measure(LINE_SAMPLE, big, w, 1).h);
        if let Some(p) = prev {
            self.text(Rect::new(x, y, w, sh), p, small, Align::Start, 1, th.tertiary);
        }
        let cy = y + sh + 2.0;
        let (t, lines, color) = current.map_or(("…", 1, th.tertiary), |t| (t, 2, th.text));
        let h = self.measure(t, big, w, lines).h.min(2.0 * bh);
        self.text(Rect::new(x, cy + (2.0 * bh - h) / 2.0, w, h), t, big, Align::Start, lines, color);
        let ny = cy + 2.0 * bh + 2.0;
        if let Some(n) = next {
            self.text(Rect::new(x, ny, w, sh), n, small, Align::Start, 1, th.tertiary);
        }
        ny + sh - y
    }

    fn stack(&mut self, path: &str, x: f32, y: f32, w: f32, s: &Stack) -> f32 {
        let g = gap(s.gap);
        let n = s.children.len();
        if n == 0 {
            return 0.0;
        }
        match s.dir {
            Dir::V => {
                let mut yy = y;
                for (i, c) in s.children.iter().enumerate() {
                    yy += self.node(c, &node_path(path, i), x, yy, w) + g;
                }
                yy - y - g
            }
            Dir::H => {
                let cw = (w - g * (n as f32 - 1.0)) / n as f32;
                let mut spans = Vec::with_capacity(n);
                for (i, c) in s.children.iter().enumerate() {
                    let (p0, b0) = (self.f.prims.len(), self.f.boxes.len());
                    let h = self.node(c, &node_path(path, i), x + i as f32 * (cw + g), y, cw);
                    spans.push((p0, b0, h));
                }
                let max_h = spans.iter().map(|s| s.2).fold(0.0, f32::max);
                for (i, &(p0, b0, h)) in spans.iter().enumerate() {
                    let dy = match s.align {
                        Align::Start => 0.0,
                        Align::Center => (max_h - h) / 2.0,
                        Align::End => max_h - h,
                    };
                    let (p1, b1) = spans.get(i + 1).map_or((self.f.prims.len(), self.f.boxes.len()), |s| (s.0, s.1));
                    if dy > 0.0 {
                        self.f.prims[p0..p1].iter_mut().for_each(|p| p.shift(dy));
                        self.f.boxes[b0..b1].iter_mut().for_each(|b| b.rect.y += dy);
                    }
                }
                max_h
            }
        }
    }

    fn section(&mut self, path: &str, x: f32, y: f32, w: f32, s: &Section) -> f32 {
        let th = *self.theme();
        let mut header: f32 = 0.0;
        let mut title_w = w;
        if let Some(t) = &s.trailing {
            let tpath = node_path(path, "trailing");
            match &t.kind {
                Kind::Badge(b) => {
                    let bw = self.badge_width(b);
                    self.badge(x + w - bw, y, b, bw);
                    self.mark(t, &tpath, Rect::new(x + w - bw, y, bw, 18.0), None);
                    title_w -= bw + 8.0;
                    header = 18.0;
                }
                Kind::Button(b) => {
                    let bw = self.button_width(b.text.as_deref(), b.icon.is_some(), w / 2.0);
                    self.button(t, &tpath, Rect::new(x + w - bw, y, bw, 28.0), b, b.style);
                    title_w -= bw + 8.0;
                    header = 28.0;
                }
                _ => {}
            }
        }
        if let Some(title) = &s.title {
            let font = Font::of(TextStyle::Footnote, Weight::Semibold);
            let m = self.measure(title, font, title_w, 1);
            header = header.max(m.h);
            self.text(Rect::new(x, y + (header - m.h) / 2.0, title_w, m.h), title, font, Align::Start, 1, th.secondary);
        }
        let mut yy = y + if header > 0.0 { header + 4.0 } else { 0.0 };
        for (i, c) in s.children.iter().enumerate() {
            yy += self.node(c, &node_path(path, i), x, yy, w) + 2.0;
        }
        yy - y - if s.children.is_empty() { 0.0 } else { 2.0 }
    }

    // ------------------------------------------------------------ fixed slots (pill)

    /// Fit `n` into the fixed rect `r` (centred vertically).
    fn slot(&mut self, n: &Node, path: &str, r: Rect) {
        let th = *self.theme();
        let cy = r.y + r.h / 2.0;
        self.f.slots.push(r);
        match &n.kind {
            Kind::Icon(i) => {
                let s = (i.size as f32).min(r.h - 4.0).min(20.0);
                self.glyph(Rect::new(r.x + (r.w - s) / 2.0, cy - s / 2.0, s, s), &i.glyph, s, th.tone(i.tone));
            }
            Kind::Dot(d) => self.dot(n.id.as_deref().unwrap_or(path), r.x + r.w / 2.0, cy, d),
            Kind::Ring(ring) => {
                let d = r.w.min(r.h) - 8.0;
                self.ring_arcs(r.x + r.w / 2.0, cy, d / 2.0, 3.0, ring);
            }
            Kind::Image(i) => {
                let s = (i.size as f32).min(r.h - 6.0);
                self.f.prims.push(Prim::Image { rect: Rect::new(r.x + (r.w - s) / 2.0, cy - s / 2.0, s, s), src: i.src.clone(), shape: i.shape });
            }
            Kind::Badge(b) => {
                let bw = self.badge_width(b).min(r.w);
                self.badge(r.x + (r.w - bw) / 2.0, cy - 9.0, b, bw);
            }
            Kind::Text(t) => {
                let s = truncate_chars(&t.text, t.max_chars);
                self.line((r.x, cy, r.w), &s, Font::of(t.style, Weight::Semibold), t.align, th.tone(t.tone));
            }
            Kind::Time(t) => {
                let s = self.time_text(t);
                self.line((r.x, cy, r.w), &s, Font::of(t.style, Weight::Semibold), Align::Center, th.tone(t.tone));
                self.read_as(n, path, r, s);
                return;
            }
            Kind::NowPlaying(np) => {
                self.glyph(Rect::new(r.x, cy - 8.0, 16.0, 16.0), "MusicNote", 16.0, th.secondary);
                self.line((r.x + 22.0, cy, r.w - 22.0), &np.title, Font::of(TextStyle::Body, Weight::Semibold), Align::Start, th.text);
            }
            _ => {}
        }
        self.mark(n, path, r, None);
    }
}

/// Closed pill. `owner` is the arbitration winner; `others` the other claimants (`+N`);
/// `listed` live alerts off the banner (info ones only ever show here) light a badge dot.
/// Without an owner (the built-in clock disabled and no plugin claiming it) the pill stays an
/// empty capsule of the same size: still there to hover, and no spring when an owner arrives.
pub fn pill(owner: Option<&View>, others: usize, listed: usize, ctx: &Ctx) -> Frame {
    let lang = owner.map_or(ctx.lang, |v| v.locale.as_deref().map_or(ctx.lang, |l| Lang::from_locale(Some(l))));
    let mut b = Builder::new(ctx, lang, PILL_W, PILL_H, PILL_H / 2.0);
    let mut inner = Rect::new(12.0, 0.0, PILL_W - 24.0, PILL_H);
    if listed > 0 {
        let r = Rect::new(inner.right() - 8.0, 0.0, 8.0, PILL_H);
        b.f.slots.push(r);
        b.f.prims.push(Prim::Circle { cx: r.x + 4.0, cy: PILL_H / 2.0, r: 3.0, color: ctx.theme.accent });
        let label = if lang == Lang::Es { format!("{listed} alertas") } else { format!("{listed} alerts") };
        b.f.boxes.push(NodeBox { id: "pill/alerts".into(), rect: r, label: Some(label), target: None });
        inner.w -= 12.0;
    }
    let Some(p) = owner.and_then(|v| v.pill.as_ref()) else {
        b.f.boxes.push(NodeBox { id: EMPTY_PILL_ID.into(), rect: inner, label: Some("Shima".into()), target: None });
        return b.f;
    };
    let has_compact = p.leading.is_some() || p.center.is_some() || p.trailing.is_some();
    if !has_compact {
        if let Some(m) = &p.minimal {
            b.slot(m, "pill/minimal", Rect::new((PILL_W - 28.0) / 2.0, 3.0, 28.0, 28.0));
        }
        return b.f;
    }
    let mut right = inner.right();
    if others > 0 {
        let r = Rect::new(right - 22.0, 0.0, 22.0, PILL_H);
        b.f.slots.push(r);
        b.line((r.x, PILL_H / 2.0, r.w), &format!("+{others}"), Font::of(TextStyle::Caption, Weight::Semibold), Align::End, ctx.theme.secondary);
        right = r.x - 4.0;
    }
    if let Some(t) = &p.trailing {
        let w = match &t.kind {
            Kind::Badge(badge) => b.badge_width(badge).min(40.0),
            Kind::Time(_) | Kind::Text(_) => 40.0,
            _ => 28.0,
        };
        b.slot(t, "pill/trailing", Rect::new(right - w, 3.0, w, 28.0));
        right -= w + 6.0;
    }
    let mut left = inner.x;
    if let Some(l) = &p.leading {
        b.slot(l, "pill/leading", Rect::new(left, 3.0, 28.0, 28.0));
        left += 34.0;
    }
    if let Some(c) = &p.center {
        // The line being sung of the owner's lyrics, in place of its center (same box id).
        let sung = owner.and_then(|v| b.sung_line(v)).map(|text| Node {
            id: c.id.clone(),
            kind: Kind::Text(Text { text, style: TextStyle::Body, tone: Tone::Neutral, weight: Weight::Semibold, max_lines: 1, align: Align::Start, max_chars: None }),
        });
        b.slot(sung.as_ref().unwrap_or(c), "pill/center", Rect::new(left, 0.0, right - left, PILL_H));
    }
    b.f
}

/// Expanded surface: tab row (one tab per plugin, the settings gear at its end) + the body.
/// Height grows with the content up to [`PAGE_MAX_H`]; body nodes that don't fit are left out
/// (no scrolling).
pub fn page(tabs: &[TabSpec], active: usize, body: Body, ctx: &Ctx) -> Frame {
    let lang = match &body {
        Body::Page { view, .. } => view.locale.as_deref().map_or(ctx.lang, |l| Lang::from_locale(Some(l))),
        Body::Empty { .. } => ctx.lang,
    };
    let es = lang == Lang::Es;
    let mut b = Builder::new(ctx, lang, PAGE_W, PAGE_MAX_H, PAGE_R);
    let th = *ctx.theme;
    let bar = Rect::new(PAD, 10.0, PAGE_W - 2.0 * PAD, TAB_H);
    b.f.slots.push(bar);
    let gear = Rect::new(bar.right() - TAB_H, bar.y, TAB_H, TAB_H);
    b.control(SETTINGS_ID, gear, (None, Some("Settings")), ButtonStyle::Neutral, if es { "Ajustes de Shima" } else { "Shima settings" }, Target::Settings);
    let mut right = gear.x - 6.0;
    if matches!(body, Body::Page { stale: true, .. }) {
        let font = Font::of(TextStyle::Caption, Weight::Regular);
        let label = if es { "desactualizado" } else { "stale" };
        let w = b.measure(label, font, 120.0, 1).w;
        b.line((right - w, bar.y + TAB_H / 2.0, w), label, font, Align::Start, th.tertiary);
        b.glyph(Rect::new(right - w - 18.0, bar.y + 7.0, 14.0, 14.0), "Clock", 14.0, th.tertiary);
        right -= w + 26.0;
    }
    let font = Font::of(TextStyle::Footnote, Weight::Semibold);
    let has_icon = |t: &TabSpec| t.glyph.is_some() || t.svg.is_some();
    let full: Vec<f32> = tabs.iter().map(|t| 20.0 + b.measure(&t.title, font, 160.0, 1).w + if has_icon(t) { 22.0 } else { 0.0 }).collect();
    let compact = full.iter().sum::<f32>() + 4.0 * tabs.len() as f32 > right - bar.x;
    let mut x = bar.x;
    for (i, t) in tabs.iter().enumerate() {
        let icon_only = compact && i != active;
        let w = if icon_only { 36.0 } else { full[i] };
        if x + w > right {
            b.f.overflow = true;
            break;
        }
        let r = Rect::new(x, bar.y, w, TAB_H);
        let id = format!("tab:{}", t.id);
        let hot = b.hovered(&id);
        let (color, fill) = match (i == active, hot) {
            (true, _) => (th.text, if hot { b.lift(th.fill(Tone::Neutral)) } else { th.fill(Tone::Neutral) }),
            (false, true) => (th.text, th.hover),
            (false, false) => (th.secondary, th.bg),
        };
        if i == active || hot {
            b.chip(r, TAB_H / 2.0, fill, hot);
        }
        let saved = std::mem::replace(&mut b.bg, fill);
        let mut tx = x + 10.0;
        if has_icon(t) || icon_only {
            b.icon(Rect::new(tx, bar.y + 6.0, 16.0, 16.0), t.glyph, t.svg.as_ref(), color);
            tx += 22.0;
        }
        if !icon_only {
            b.line((tx, bar.y + TAB_H / 2.0, r.right() - 10.0 - tx), &t.title, font, Align::Start, color);
        }
        b.bg = saved;
        if t.attention {
            b.f.prims.push(Prim::Circle { cx: r.right() - 5.0, cy: r.y + 5.0, r: 3.0, color: th.warn });
        }
        b.boxed(id, r, &t.title, Target::Tab(i));
        x += w + 4.0;
    }
    let body_w = PAGE_W - 2.0 * PAD;
    let mut y = BODY_TOP;
    match body {
        Body::Page { page, .. } => {
            let limit = PAGE_MAX_H - BODY_BOTTOM;
            for (i, n) in page.body.iter().enumerate() {
                let (p0, b0, next0, anim0) = (b.f.prims.len(), b.f.boxes.len(), b.f.next_change, b.f.animating);
                let h = b.node(n, &node_path(&page.id, i), PAD, y, body_w);
                if y + h > limit {
                    b.f.prims.truncate(p0);
                    b.f.boxes.truncate(b0);
                    (b.f.next_change, b.f.animating) = (next0, anim0);
                    b.f.overflow = true;
                    break;
                }
                y += h + 8.0;
            }
            if !page.body.is_empty() {
                y -= 8.0;
            }
        }
        Body::Empty { glyph, tone, text } => y += b.empty(PAD, y, body_w, glyph, tone, text),
    }
    b.f.h = (y + BODY_BOTTOM).clamp(PAGE_MIN_H, PAGE_MAX_H);
    b.f.slots.push(Rect::new(PAD, BODY_TOP, body_w, b.f.h - BODY_TOP - BODY_BOTTOM));
    b.f
}

fn default_glyph(s: Severity) -> (&'static str, Tone) {
    match s {
        Severity::Info => ("Info", Tone::Info),
        Severity::Warn => ("Warning", Tone::Warn),
        // A full-size glyph like warn's triangle: crit must read at least as loud.
        Severity::Crit => ("Error", Tone::Crit),
    }
}

/// Alert banner: icon, title, one body line and `+N` waiting. Hovered (`expanded`) it adds a row
/// with up to [`BANNER_ACTIONS`] of the alert's actions and the host's snooze / mute / dismiss,
/// or the mute durations.
pub fn banner(a: &AlertSpec, plus_n: usize, st: BannerState, ctx: &Ctx) -> Frame {
    let th = *ctx.theme;
    let es = ctx.lang == Lang::Es;
    let h = if st.expanded { BANNER_EXPANDED_H } else { BANNER_H };
    let mut b = Builder::new(ctx, ctx.lang, BANNER_W, h, BANNER_H / 2.0);
    let band = Rect::new(PAD, 0.0, BANNER_W - 2.0 * PAD, BANNER_H);
    b.f.slots.push(band);
    let cy = BANNER_H / 2.0;
    let (glyph, tone) = default_glyph(a.severity);
    let (glyph, tone) = a.icon.as_ref().map_or((glyph, tone), |i| (i.glyph.as_str(), i.tone));
    b.glyph(Rect::new(PAD, cy - 10.0, 20.0, 20.0), glyph, 20.0, th.tone(tone));
    let mut right = band.right();
    if plus_n > 0 {
        let w = b.line((right - 28.0, cy, 28.0), &format!("+{plus_n}"), Font::of(TextStyle::Caption, Weight::Semibold), Align::End, th.secondary);
        right -= w.max(16.0) + 8.0;
    }
    let tx = PAD + 28.0;
    let tw = right - tx;
    let title_font = Font::of(TextStyle::Body, Weight::Semibold);
    let mt = b.measure(&a.title, title_font, tw, 1);
    match &a.body {
        Some(body) => {
            let font = Font::of(TextStyle::Caption, Weight::Regular);
            let mb = b.measure(body, font, tw, 1);
            let top = cy - (mt.h + mb.h) / 2.0;
            b.text(Rect::new(tx, top, tw, mt.h), &a.title, title_font, Align::Start, 1, th.text);
            b.text(Rect::new(tx, top + mt.h, tw, mb.h), body, font, Align::Start, 1, th.secondary);
        }
        None => {
            b.line((tx, cy, tw), &a.title, title_font, Align::Start, th.text);
        }
    }
    let label = a.label.clone().unwrap_or_else(|| a.title.clone());
    b.f.boxes.push(NodeBox { id: BANNER_OPEN_ID.into(), rect: Rect::new(0.0, 0.0, BANNER_W, BANNER_H), label: Some(label), target: Some(Target::OpenAlert) });
    if !st.expanded {
        return b.f;
    }
    let row = Rect::new(PAD, BANNER_H + 6.0, band.w, 32.0);
    b.f.slots.push(row);
    let y = row.y + 2.0;
    let mut right = row.right();
    if st.mute_menu && st.mutable {
        let mut x = row.x;
        let font = Font::of(TextStyle::Footnote, Weight::Semibold);
        let w = b.line((x, y + 14.0, 80.0), if es { "Silenciar" } else { "Mute" }, font, Align::Start, th.secondary);
        x += w + 10.0;
        let back = Rect::new(right - 28.0, y, 28.0, 28.0);
        b.control("banner:back", back, (None, Some("Back")), ButtonStyle::Neutral, if es { "Volver" } else { "Back" }, Target::Back);
        right = back.x - 8.0;
        let forever = if es { "Siempre" } else { "Always" };
        for (id, text, f) in
            [("banner:mute-1h", "1 h", MuteFor::OneHour), ("banner:mute-8h", "8 h", MuteFor::EightHours), ("banner:mute-forever", forever, MuteFor::Forever)]
        {
            let w = b.button_width(Some(text), false, f32::INFINITY);
            if x + w > right {
                break;
            }
            let label = if es { format!("Silenciar: {text}") } else { format!("Mute: {text}") };
            b.control(id, Rect::new(x, y, w, 28.0), (Some(text), None), ButtonStyle::Neutral, &label, Target::Mute(f));
            x += w + 8.0;
        }
        return b.f;
    }
    let controls: [(&str, &str, &str, &str, Target); 3] = [
        ("banner:dismiss", "Cancel", "Descartar", "Dismiss", Target::Dismiss),
        ("banner:mute", "Mute", "Silenciar…", "Mute…", Target::MuteMenu),
        ("banner:snooze", "Stopwatch", "Posponer 15 min", "Snooze 15 min", Target::Snooze),
    ];
    for (id, glyph, label_es, label_en, target) in controls.into_iter().filter(|c| st.mutable || c.4 != Target::MuteMenu) {
        let r = Rect::new(right - 28.0, y, 28.0, 28.0);
        b.control(id, r, (None, Some(glyph)), ButtonStyle::Neutral, if es { label_es } else { label_en }, target);
        right = r.x - 4.0;
    }
    right -= 4.0;
    let mut x = tx;
    for (i, act) in a.actions.iter().take(BANNER_ACTIONS).enumerate() {
        let w = b.button_width(Some(&act.text), false, f32::INFINITY);
        if x + w > right {
            break;
        }
        let style = if i == 0 { ButtonStyle::Primary } else { ButtonStyle::Neutral };
        let id = format!("action:{}", act.id);
        b.control(&id, Rect::new(x, y, w, 28.0), (Some(&act.text), None), style, &act.text, target_of(&act.action));
        x += w + 8.0;
    }
    b.f
}

/// The first-use question of an `open_uri` scheme (decision Q6), in the island itself: the
/// question, a note, Cancel and Open.
pub fn confirm(question: &str, note: &str, ctx: &Ctx) -> Frame {
    let th = *ctx.theme;
    let es = ctx.lang == Lang::Es;
    let mut b = Builder::new(ctx, ctx.lang, BANNER_W, BANNER_EXPANDED_H, BANNER_H / 2.0);
    let area = Rect::new(PAD + 4.0, 10.0, BANNER_W - 2.0 * PAD - 8.0, BANNER_EXPANDED_H - 20.0);
    b.f.slots.push(area);
    b.glyph(Rect::new(area.x, area.y + 2.0, 18.0, 18.0), "OpenInNewWindow", 18.0, th.accent);
    let tx = area.x + 26.0;
    let font = Font::of(TextStyle::Body, Weight::Semibold);
    b.line((tx, area.y + 11.0, area.right() - tx), question, font, Align::Start, th.text);
    b.line((tx, area.y + 30.0, area.right() - tx), note, Font::of(TextStyle::Caption, Weight::Regular), Align::Start, th.secondary);
    let (open, cancel) = if es { ("Abrir", "Cancelar") } else { ("Open", "Cancel") };
    let y = area.bottom() - 28.0;
    let w = b.button_width(Some(open), false, f32::INFINITY);
    let r = Rect::new(area.right() - w, y, w, 28.0);
    b.control(CONFIRM_OPEN_ID, r, (Some(open), None), ButtonStyle::Primary, open, Target::Confirm(true));
    let cw = b.button_width(Some(cancel), false, f32::INFINITY);
    b.control(CONFIRM_CANCEL_ID, Rect::new(r.x - 8.0 - cw, y, cw, 28.0), (Some(cancel), None), ButtonStyle::Neutral, cancel, Target::Confirm(false));
    b.f
}

/// Text metrics without a font engine, for layout tests here and in the island crate.
#[cfg(any(test, feature = "test-util"))]
pub mod fake {
    use super::*;

    /// Deterministic metrics: ASCII is half an em wide, everything else a full em.
    pub struct FakeMeasure;

    impl TextMeasure for FakeMeasure {
        fn measure(&self, text: &str, font: Font, max_w: f32, max_lines: u8) -> Measured {
            let natural: f32 = text.chars().map(|c| if c.is_ascii() { font.size * 0.55 } else { font.size }).sum();
            let line_h = (font.size * 1.33).ceil();
            let needed = (natural / max_w).ceil().max(1.0) as u8;
            let lines = if max_lines <= 1 { 1 } else { needed.min(max_lines) };
            Measured { w: natural.min(max_w), h: line_h * lines as f32, truncated: needed > lines }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::FakeMeasure;
    use super::*;
    use crate::time::parse_iso;
    use crate::validate::parse_view;
    use serde_json::json;

    const NOW: &str = "2026-12-17T14:40:51-05:00";

    fn ctx<'a>(theme: &'a Theme) -> Ctx<'a> {
        let now = parse_iso(NOW).unwrap();
        Ctx {
            theme,
            measure: &FakeMeasure,
            clock: Clock { now_ms: now, utc_offset_min: -300 },
            local: &crate::time::Plain,
            received_ms: now,
            lang: Lang::Es,
            hover: None,
            anim: None,
        }
    }

    fn view(v: serde_json::Value) -> View {
        parse_view(&serde_json::to_vec(&v).unwrap(), None).unwrap().view
    }

    fn inside_slots(f: &Frame) -> bool {
        f.prims.iter().all(|p| f.slots.iter().any(|s| s.contains(&p.bounds(), 0.01)))
    }

    fn one_page(body: serde_json::Value) -> View {
        view(json!({"shima": "view/1", "rev": 1, "pages": [{"id": "a", "title": "A", "body": body}]}))
    }

    fn page_of(v: &View, c: &Ctx) -> Frame {
        page(&[plugin_tab("p", "P", Some(v), Some(&v.pages[0]), None)], 0, Body::Page { view: v, page: &v.pages[0], stale: false }, c)
    }

    #[test]
    fn pill_places_owner_slots_without_overlap_and_counts_others() {
        let th = Theme::dark();
        let v = view(json!({"shima": "view/1", "rev": 1, "pill": {"relevance": 70,
            "leading": {"type": "icon", "glyph": "Robot", "tone": "warn", "label": "Agentes"},
            "center": {"type": "text", "text": "2 esperan aprobación ahora mismo", "max_chars": 18},
            "trailing": {"type": "badge", "text": "2", "tone": "warn"}}}));
        let f = pill(Some(&v), 2, 1, &ctx(&th));
        let slots = &f.slots;
        for (i, a) in slots.iter().enumerate() {
            assert!(Rect::new(0.0, 0.0, PILL_W, PILL_H).contains(a, 0.0));
            assert!(slots[i + 1..].iter().all(|b| !a.intersects(b)), "slots overlap");
        }
        assert!(f.prims.iter().any(|p| matches!(p, Prim::Text { text, .. } if text == "+2")));
        assert!(f.prims.iter().any(|p| matches!(p, Prim::Text { text, .. } if text.chars().count() == 18 && text.ends_with('…'))));
        assert!(f.boxes.iter().any(|b| b.id == "pill/alerts"), "the badge of a listed alert");
    }

    #[test]
    fn a_pill_without_owner_is_an_empty_capsule_and_a_time_slot_reads_as_its_text() {
        let th = Theme::dark();
        let f = pill(None, 0, 0, &ctx(&th));
        assert!((f.w, f.h) == (PILL_W, PILL_H) && f.prims.is_empty());
        assert_eq!(f.boxes.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), [EMPTY_PILL_ID]);
        let clock = view(json!({"shima": "view/1", "rev": 1, "pill": {"relevance": 0, "center": {"type": "time", "id": "now", "format": "clock"}}}));
        let f = pill(Some(&clock), 0, 0, &ctx(&th));
        assert!(f.boxes.iter().any(|b| b.id == "now" && b.label.as_deref() == Some("14:40")));
        assert_eq!(f.next_change, Some(parse_iso("2026-12-17T14:41:00-05:00").unwrap()));
    }

    #[test]
    fn page_grows_with_content_and_drops_what_does_not_fit() {
        let th = Theme::dark();
        let rows =
            |n: usize| (0..n).map(|i| json!({"type": "row", "id": format!("r{i}"), "title": "Fila", "action": {"kind": "command", "id": "x"}})).collect::<Vec<_>>();
        let small = one_page(json!(rows(1)));
        let f = page_of(&small, &ctx(&th));
        assert_eq!(f.h, PAGE_MIN_H);
        assert!(f.boxes.iter().any(|b| b.id == "r0" && b.target.is_some()));
        let big = one_page(json!(rows(12)));
        let f = page_of(&big, &ctx(&th));
        assert!(f.overflow);
        assert!(f.h <= PAGE_MAX_H);
        assert!(inside_slots(&f));
        let shown = f.boxes.iter().filter(|b| b.id.starts_with('r')).count();
        assert_eq!(shown, ((PAGE_MAX_H - BODY_TOP - BODY_BOTTOM + 8.0) / (ROW_H + 8.0)) as usize);
    }

    #[test]
    fn tabs_are_one_per_plugin_with_the_gear_and_a_click_target_each() {
        let th = Theme::dark();
        let a = view(json!({"shima": "view/1", "rev": 1, "pages": [{"id": "x", "title": "X"}, {"id": "y", "title": "Y"}]}));
        let tabs = [plugin_tab("a", "Alfa", Some(&a), Some(&a.pages[1]), None), plugin_tab("b", "Beta", None, None, None)];
        let f = page(&tabs, 1, Body::Empty { glyph: "Error", tone: Tone::Crit, text: "El plugin «Beta» falló" }, &ctx(&th));
        let targets: Vec<_> = f.boxes.iter().filter_map(|b| b.target.clone().map(|t| (b.id.as_str(), t))).collect();
        assert_eq!(targets, [(SETTINGS_ID, Target::Settings), ("tab:a", Target::Tab(0)), ("tab:b", Target::Tab(1))]);
        assert_eq!(tabs[0].title, "Alfa · Y", "a plugin with several pages names the one shown");
        let h = view(json!({"shima": "view/1", "rev": 1, "pages": [{"id": "a", "title": "Agentes"}, {"id": "h", "title": " homelab "}]}));
        assert_eq!(plugin_tab("h", "Homelab", Some(&h), Some(&h.pages[1]), None).title, "Homelab", "a page named like the plugin: the name once");
        assert!(f.prims.iter().any(|p| matches!(p, Prim::Text { text, .. } if text.contains("falló"))));
        assert!(inside_slots(&f));
    }

    #[test]
    fn hover_lifts_the_row_under_the_mouse() {
        let th = Theme::dark();
        let v = one_page(json!([{"type": "row", "id": "r", "title": "Fila", "action": {"kind": "command", "id": "x"}}]));
        let mut c = ctx(&th);
        let fills = |f: &Frame| f.prims.iter().filter(|p| matches!(p, Prim::Fill { color, .. } if *color == th.hover)).count();
        assert_eq!(fills(&page_of(&v, &c)), 0);
        c.hover = Some("r");
        assert_eq!(fills(&page_of(&v, &c)), 1);
    }

    #[test]
    fn visible_time_sets_the_next_change() {
        let th = Theme::dark();
        let v = one_page(json!([{"type": "time", "until": "2026-12-17T14:41:21-05:00", "format": "countdown"}]));
        let f = page_of(&v, &ctx(&th));
        assert!(f.prims.iter().any(|p| matches!(p, Prim::Text { text, .. } if text == "30 s")));
        assert_eq!(f.next_change, Some(parse_iso(NOW).unwrap() + 1_000));
    }

    #[test]
    fn pulses_and_sweeps_are_bounded_and_off_without_motion() {
        let th = Theme::dark();
        let v = one_page(json!([{"type": "dot", "tone": "crit", "pulse": true, "label": "caído"},
            {"type": "progress", "label": "copiando"}]));
        let mut c = ctx(&th);
        assert!(!page_of(&v, &c).animating, "reduced motion: a still frame");
        let none = HashMap::new();
        let at = |t| Some(Anim { t, changed: &none });
        c.anim = at(100);
        assert!(page_of(&v, &c).animating);
        c.anim = at(PULSE_MS * PULSE_CYCLES + 1);
        assert!(page_of(&v, &c).animating, "the sweep outlives the pulse");
        c.anim = at(INDETERMINATE_MS);
        assert!(!page_of(&v, &c).animating, "then everything holds still");
        // The dot changed 100 ms ago on a page shown long before: it pulses from its own start.
        let changed = HashMap::from([("a/0".to_owned(), 100)]);
        c.anim = Some(Anim { t: INDETERMINATE_MS, changed: &changed });
        assert!(page_of(&v, &c).animating);
    }

    #[test]
    fn expanded_banner_shows_two_actions_and_the_host_controls_or_the_mute_menu() {
        let th = Theme::dark();
        let a: AlertSpec = serde_json::from_value(json!({"key": "oom", "severity": "crit", "title": "OOM", "body": "kernel",
            "actions": [{"id": "open", "text": "Abrir", "kind": "open_url", "url": "https://example.org/"},
                        {"id": "copy", "text": "Copiar", "kind": "copy", "text_to_copy": "x"},
                        {"id": "more", "text": "Más", "kind": "open_page", "page": "p"}]}))
        .unwrap();
        let closed = banner(&a, 1, BannerState::default(), &ctx(&th));
        assert_eq!((closed.h, closed.boxes.len()), (BANNER_H, 1));
        let glyph = |f: &Frame| f.prims.iter().find_map(|p| if let Prim::Glyph { cp, size, .. } = p { Some((*cp, *size)) } else { None });
        assert_eq!(glyph(&closed), Some((icons::resolve("Error"), 20.0)), "crit: a full-size glyph, warn's size");
        let open = banner(&a, 1, BannerState { expanded: true, mute_menu: false, mutable: true }, &ctx(&th));
        assert_eq!(open.h, BANNER_EXPANDED_H);
        let ids: Vec<&str> = open.boxes.iter().map(|b| b.id.as_str()).collect();
        assert_eq!(ids, [BANNER_OPEN_ID, "banner:dismiss", "banner:mute", "banner:snooze", "action:open", "action:copy"]);
        let host = banner(&a, 1, BannerState { expanded: true, mute_menu: true, mutable: false }, &ctx(&th));
        assert!(!host.boxes.iter().any(|b| b.id.starts_with("banner:mute")), "the host keeps no mute rules: no control promises one");
        let menu = banner(&a, 1, BannerState { expanded: true, mute_menu: true, mutable: true }, &ctx(&th));
        let mutes: Vec<_> = menu
            .boxes
            .iter()
            .filter_map(|b| match b.target {
                Some(Target::Mute(f)) => Some(f),
                _ => None,
            })
            .collect();
        assert_eq!(mutes, [MuteFor::OneHour, MuteFor::EightHours, MuteFor::Forever]);
        assert!(inside_slots(&open) && inside_slots(&menu));
    }

    #[test]
    fn the_scheme_question_offers_open_and_cancel() {
        let th = Theme::dark();
        let f = confirm("¿Abrir demo:// de «Hello»?", "Se recordará para este plugin", &ctx(&th));
        assert_eq!(f.hit(f.boxes[0].rect.x + 1.0, f.boxes[0].rect.y + 1.0).map(|b| &b.target), Some(&Some(Target::Confirm(true))));
        assert!(f.boxes.iter().any(|b| b.id == CONFIRM_CANCEL_ID && b.target == Some(Target::Confirm(false))));
        assert!(inside_slots(&f));
    }

    #[test]
    fn now_playing_without_duration_reserves_its_text_lines() {
        let th = Theme::dark();
        let v = one_page(json!([{"type": "now_playing", "title": "Canción", "artist": "Artist", "lyric_line": "letra"}]));
        let f = page_of(&v, &ctx(&th));
        let lyric_bottom = f.prims.iter().find_map(|p| match p {
            Prim::Text { rect, text, .. } if text == "letra" => Some(rect.bottom()),
            _ => None,
        });
        let reserved = f.boxes.iter().find(|b| b.id == "a/0").map(|b| b.rect.bottom());
        assert!(lyric_bottom.unwrap() <= reserved.unwrap());
    }

    #[test]
    fn now_playing_advances_at_its_rate_redraws_when_the_shown_second_turns_and_names_its_controls() {
        let th = Theme::dark();
        let np =
            |rate| one_page(json!([{"type": "now_playing", "id": "np7", "title": "t", "playing": true, "position_s": 0, "duration_s": 60, "rate": rate, "toggle": "t"}]));
        let mut c = ctx(&th);
        c.received_ms -= 10_000;
        let f = page_of(&np(1.5), &c);
        assert!(f.prims.iter().any(|p| matches!(p, Prim::Text { text, .. } if text == "0:15")));
        assert_eq!(f.next_change, Some(c.clock.now_ms + 667), "1000 media ms at 1.5x");
        assert!(f.boxes.iter().any(|b| b.id == "np7/Pause"), "controls are named after the node's id");
        for rate in [0.0, 1e-9, 16.5] {
            let bad = json!({"shima": "view/1", "rev": 1, "pages": [{"id": "a", "title": "A", "body": [{"type": "now_playing", "title": "t", "rate": rate}]}]});
            assert!(parse_view(&serde_json::to_vec(&bad).unwrap(), None).is_err(), "rate {rate}");
        }
        // A rate that skipped validation (a view built in-process) still gives a finite next frame.
        let mut tiny = np(1.0);
        let Kind::NowPlaying(n) = &mut tiny.pages[0].body[0].kind else { panic!() };
        n.rate = Some(1e-300);
        let c = ctx(&th);
        assert_eq!(page_of(&tiny, &c).next_change, Some(c.clock.now_ms + 16_000), "clamped to 1/16x");
    }

    #[test]
    fn a_position_held_at_the_end_has_ended_and_arms_no_timer() {
        let th = Theme::dark();
        // 64.002 s × 1000 is 64001.99999999999: in whole ms a position held at the end stays 1 ms short of it.
        let lines = json!([{"t_ms": 60_000, "text": "última"}, {"t_ms": 70_000, "text": "tras el final"}]);
        let v = view(json!({"shima": "view/1", "rev": 1, "pill": {"relevance": 40, "center": {"type": "text", "text": "Título"}},
            "pages": [{"id": "a", "title": "A", "body": [{"type": "now_playing", "title": "Título", "playing": true, "position_s": 64.002,
                "duration_s": 64.002, "lyrics": {"lines": lines, "offset_ms": 0, "pill": true}}]}]}));
        let mut c = ctx(&th);
        c.received_ms -= 5_000;
        assert_eq!(pill(Some(&v), 0, 0, &c).next_change, None, "the pill's next line never comes");
        assert_eq!(page_of(&v, &c).next_change, None, "nor does the page's next second");
    }

    #[test]
    fn lyrics_advance_on_the_playback_clock_on_the_pill_and_the_page_with_one_frame_per_line() {
        let th = Theme::dark();
        let lines =
            json!([{"t_ms": 10_000, "text": "primera"}, {"t_ms": 12_000, "text": "segunda"}, {"t_ms": 14_000, "text": "tercera"}, {"t_ms": 40_000, "text": "cuarta"}]);
        let v = |playing: bool, pill: bool| {
            view(json!({"shima": "view/1", "rev": 1, "pill": {"relevance": 40, "center": {"type": "text", "text": "Título"}},
                "pages": [{"id": "a", "title": "A", "body": [{"type": "now_playing", "id": "np1", "title": "Título", "playing": playing, "position_s": 10.5,
                    "duration_s": 60, "lyrics": {"lines": lines, "offset_ms": 0, "pill": pill}}]}]}))
        };
        let center = |f: &Frame| f.boxes.iter().find(|b| b.id == "pill/center").and_then(|b| b.label.clone());
        let mut c = ctx(&th);
        // 1.6 s after a view at 0:10.5: "segunda" (from 0:12) is being sung; the next change is "tercera" at 0:14.
        c.received_ms -= 1_600;
        let f = pill(Some(&v(true, true)), 0, 0, &c);
        assert_eq!(center(&f).as_deref(), Some("segunda"));
        assert_eq!(f.next_change, Some(c.clock.now_ms + 1_900), "the pill draws again only at the next line");
        // An offset of +500 ms shows the lines half a second earlier.
        let mut early = v(true, true);
        let Kind::NowPlaying(np) = &mut early.pages[0].body[0].kind else { panic!() };
        np.lyrics.as_mut().unwrap().offset_ms = 500;
        assert_eq!(pill(Some(&early), 0, 0, &c).next_change, Some(c.clock.now_ms + 1_400));
        // Paused, or the setting off: the title and no frame at all.
        for (playing, on) in [(false, true), (true, false)] {
            let f = pill(Some(&v(playing, on)), 0, 0, &c);
            assert_eq!((center(&f).as_deref(), f.next_change), (Some("Título"), None), "playing={playing} pill={on}");
        }
        // 20 s later "tercera" (0:14) is followed by 26 s of music: a gap, the title is back.
        c.received_ms -= 20_000;
        let f = pill(Some(&v(true, true)), 0, 0, &c);
        assert_eq!(center(&f).as_deref(), Some("Título"));
        assert_eq!(f.next_change, Some(c.clock.now_ms + 7_900), "until \"cuarta\" at 0:40");
        // The page: previous dimmed, current, next; the same height in a gap as on a line.
        let texts = |f: &Frame| f.prims.iter().filter_map(|p| if let Prim::Text { text, .. } = p { Some(text.clone()) } else { None }).collect::<Vec<_>>();
        let gap = page_of(&v(true, true), &c);
        assert!(texts(&gap).iter().any(|t| t == "tercera") && texts(&gap).iter().any(|t| t == "cuarta") && texts(&gap).iter().any(|t| t == "…"));
        let mut c = ctx(&th);
        c.received_ms -= 1_600;
        let sung = page_of(&v(true, true), &c);
        let t = texts(&sung);
        assert!(["primera", "segunda", "tercera"].iter().all(|l| t.iter().any(|x| x == l)));
        assert_eq!(sung.h, gap.h, "a line change never resizes the page");
        // The line being sung sits in the middle of its two-row band: no empty row under a short one.
        let rect_of = |f: &Frame, s: &str| f.prims.iter().find_map(|p| if let Prim::Text { text, rect, .. } = p { (text == s).then_some(*rect) } else { None }).unwrap();
        for (f, prev, cur, next) in [(&sung, "primera", "segunda", "tercera"), (&gap, "tercera", "…", "cuarta")] {
            let (p, c, n) = (rect_of(f, prev), rect_of(f, cur), rect_of(f, next));
            assert!(((c.y - (p.y + p.h)) - (n.y - (c.y + c.h))).abs() < 0.01, "{cur}: {p:?} {c:?} {n:?}");
        }
        assert!(sung.h >= PAGE_MIN_H && sung.h < PAGE_MAX_H && !sung.overflow && inside_slots(&sung));
        assert_eq!(sung.next_change, Some(c.clock.now_ms + 900), "the shown second turns before the next line");
        // Caps: unsorted, a control character, too long a line, too many lines, too large an offset.
        let line = |t: u32, text: &str| json!({"t_ms": t, "text": text});
        let bad = [
            json!({"lines": [line(2, "b"), line(1, "a")]}),
            json!({"lines": [line(1, "a\u{7}")]}),
            json!({"lines": [line(1, &"x".repeat(201))]}),
            json!({"lines": (0..301).map(|i| line(i, "x")).collect::<Vec<_>>()}),
            json!({"lines": [], "offset_ms": 30_001}),
        ];
        for l in bad {
            let v = json!({"shima": "view/1", "rev": 1, "pages": [{"id": "a", "title": "A", "body": [{"type": "now_playing", "title": "t", "lyrics": l}]}]});
            assert!(parse_view(&serde_json::to_vec(&v).unwrap(), None).is_err(), "{l}");
        }
    }

    #[test]
    fn a_column_narrower_than_a_fixed_size_node_drops_it() {
        let th = Theme::dark();
        let icons: Vec<_> = (0..12).map(|i| json!({"type": "icon", "glyph": "Robot", "size": 32, "label": format!("i{i}")})).collect();
        let v = one_page(json!([{"type": "stack", "dir": "h", "children": icons}]));
        let f = page_of(&v, &ctx(&th));
        assert!(f.overflow);
        assert!(!f.prims.iter().any(|p| matches!(p, Prim::Glyph { rect, .. } if rect.y >= BODY_TOP)));
    }
}

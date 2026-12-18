//! Layout engine: turns a validated view (or an alert) into a flat display list in DIPs for one
//! surface. Text is measured through [`TextMeasure`] (DirectWrite on Windows, a fake in tests),
//! so the Windows renderer only paints what this module decided.

use crate::icons;
use crate::theme::{Rgba, Theme, contrast, font_size, gap};
use crate::time::{self, Clock, Lang};
use crate::view::*;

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
const ROW_H: f32 = 36.0;
const TAB_H: f32 = 28.0;
const BODY_TOP: f32 = 48.0;
const BODY_BOTTOM: f32 = 14.0;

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
}

impl Prim {
    pub fn bounds(&self) -> Rect {
        match self {
            Prim::Fill { rect, .. } | Prim::Text { rect, .. } | Prim::Glyph { rect, .. } | Prim::Image { rect, .. } => *rect,
            Prim::Circle { cx, cy, r, .. } => Rect::new(cx - r, cy - r, 2.0 * r, 2.0 * r),
            Prim::Arc { cx, cy, r, width, .. } => {
                let o = r + width / 2.0;
                Rect::new(cx - o, cy - o, 2.0 * o, 2.0 * o)
            }
        }
    }

    fn shift(&mut self, dy: f32) {
        match self {
            Prim::Fill { rect, .. } | Prim::Text { rect, .. } | Prim::Glyph { rect, .. } | Prim::Image { rect, .. } => rect.y += dy,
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
    pub action: Option<Action>,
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
}

impl Frame {
    /// Lowest text/glyph contrast against what is under it.
    pub fn min_contrast(&self) -> f32 {
        self.prims
            .iter()
            .filter_map(|p| match p {
                Prim::Text { color, bg, .. } | Prim::Glyph { color, bg, .. } => Some(contrast(*color, *bg)),
                _ => None,
            })
            .fold(f32::INFINITY, f32::min)
    }
}

pub struct Ctx<'a> {
    pub theme: &'a Theme,
    pub measure: &'a dyn TextMeasure,
    pub clock: Clock,
    /// When the laid-out view arrived (playback position is interpolated from it).
    pub received_ms: i64,
    pub lang: Lang,
}

/// Tab of the expanded surface (one per page of every plugin).
#[derive(Clone, Copy, Debug)]
pub struct Tab<'a> {
    pub title: &'a str,
    pub icon: Option<&'a IconRef>,
    pub attention: bool,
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

    fn mark(&mut self, n: &Node, path: &str, rect: Rect, action: Option<Action>) {
        let id = n.id.clone().unwrap_or_else(|| path.to_owned());
        self.f.boxes.push(NodeBox { id, rect, label: n.label().map(str::to_owned), action });
    }

    fn boxed(&mut self, id: String, rect: Rect, label: &str, action: Option<Action>) {
        self.f.boxes.push(NodeBox { id, rect, label: Some(label.to_owned()), action });
    }

    fn time_text(&mut self, t: &Time) -> String {
        let (text, next) = time::format(t, self.ctx.clock, self.lang);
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
                self.f.prims.push(Prim::Circle { cx: x + 4.0, cy: y + 6.0, r: 4.0, color: th.tone(d.tone) });
                12.0
            }
            Kind::Progress(p) => {
                self.progress(Rect::new(x, y + 4.0, w, 4.0), p);
                12.0
            }
            Kind::Ring(r) => self.ring(x, y, w, r),
            Kind::Time(t) => {
                let s = self.time_text(t);
                let font = Font::of(t.style, Weight::Regular);
                let m = self.measure(&s, font, w, 1);
                self.text(Rect::new(x, y, w, m.h), &s, font, Align::Start, 1, th.tone(t.tone));
                m.h
            }
            Kind::Row(r) => {
                self.row(n, path, x, y, w, r);
                ROW_H
            }
            Kind::Kv(k) => self.kv(path, x, y, w, k),
            Kind::Button(b) => {
                let bw = self.button_width(b, w);
                self.button(n, path, Rect::new(x, y, bw, 28.0), b, b.style);
                28.0
            }
            Kind::NowPlaying(np) => self.now_playing(path, x, y, w, np),
            Kind::Image(i) => {
                let s = i.size as f32;
                self.f.prims.push(Prim::Image { rect: Rect::new(x, y, s, s), src: i.src.clone(), shape: i.shape });
                s
            }
            Kind::Empty(e) => {
                let glyph = e.icon.as_ref().map_or("Info", |i| i.glyph.as_str());
                self.glyph(Rect::new(x + (w - 32.0) / 2.0, y + 12.0, 32.0, 32.0), glyph, 32.0, th.tertiary);
                let font = Font::of(TextStyle::Body, Weight::Regular);
                let m = self.measure(&e.text, font, w, 2);
                self.text(Rect::new(x, y + 52.0, w, m.h), &e.text, font, Align::Center, 2, th.secondary);
                52.0 + m.h + 12.0
            }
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

    fn badge_width(&self, b: &Badge) -> f32 {
        let m = self.measure(&b.text, Font::of(TextStyle::Caption, Weight::Semibold), 64.0, 1);
        (m.w + 12.0).max(18.0)
    }

    fn badge(&mut self, x: f32, y: f32, b: &Badge, max_w: f32) -> f32 {
        let th = *self.theme();
        let w = self.badge_width(b).min(max_w);
        let fill = th.fill(b.tone);
        self.fill(Rect::new(x, y, w, 18.0), 9.0, fill);
        let saved = std::mem::replace(&mut self.bg, fill);
        self.line((x + 6.0, y + 9.0, w - 12.0), &b.text, Font::of(TextStyle::Caption, Weight::Semibold), Align::Center, th.on_fill(b.tone));
        self.bg = saved;
        w
    }

    fn progress(&mut self, r: Rect, p: &Progress) {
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
            // Indeterminate: a static segment here; the island animates it only while visible.
            self.fill(Rect::new(r.x + r.w * 0.35, r.y, r.w * 0.3, r.h), r.h / 2.0, color);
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
                let (s, _) = time::format(t, self.ctx.clock, self.lang);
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
            Kind::Dot(d) => self.f.prims.push(Prim::Circle { cx: x + 4.0, cy, r: 4.0, color: th.tone(d.tone) }),
            Kind::Time(t) => {
                let s = self.time_text(t);
                let tone = if t.tone == Tone::Neutral { Tone::Secondary } else { t.tone };
                self.line((x, cy, w), &s, Font::of(TextStyle::Caption, Weight::Regular), Align::End, th.tone(tone));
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
        self.mark(n, path, Rect::new(x, y, w, ROW_H), r.action.clone());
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

    fn button_width(&self, b: &Button, max_w: f32) -> f32 {
        let text_w = b.text.as_deref().map_or(0.0, |t| self.measure(t, Font::of(TextStyle::Body, Weight::Semibold), max_w, 1).w);
        let icon_w = if b.icon.is_some() { 16.0 } else { 0.0 };
        let both = if b.icon.is_some() && b.text.is_some() { 6.0 } else { 0.0 };
        (24.0 + text_w + icon_w + both).max(28.0).min(max_w)
    }

    fn button(&mut self, n: &Node, path: &str, r: Rect, b: &Button, style: ButtonStyle) {
        let th = *self.theme();
        let (fill, fg) = match style {
            ButtonStyle::Neutral => (th.fill(Tone::Neutral), th.text),
            ButtonStyle::Primary => (th.accent, th.bg),
            ButtonStyle::Danger => (th.crit, th.bg),
        };
        self.fill(r, r.h / 2.0, fill);
        let saved = std::mem::replace(&mut self.bg, fill);
        let cy = r.y + r.h / 2.0;
        let mut x = r.x + 12.0;
        if let Some(i) = &b.icon {
            let cx = if b.text.is_none() { r.x + (r.w - 16.0) / 2.0 } else { x };
            self.glyph(Rect::new(cx, cy - 8.0, 16.0, 16.0), &i.glyph, 16.0, fg);
            x += 22.0;
        }
        if let Some(t) = &b.text {
            self.line((x, cy, r.right() - 12.0 - x), t, Font::of(TextStyle::Body, Weight::Semibold), Align::Start, fg);
        }
        self.bg = saved;
        self.mark(n, path, r, Some(b.action.clone()));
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
                self.boxed(node_path(path, glyph), Rect::new(cx, y + 10.0, 28.0, 28.0), label, Some(Action::Command { id: id.clone() }));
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
        let Some(dur) = np.duration_s else { return (ty - y).max(48.0) };
        let mut pos = np.position_s.unwrap_or(0.0);
        if np.playing {
            pos += (self.ctx.clock.now_ms - self.ctx.received_ms).max(0) as f64 / 1000.0;
            let ms = (pos * 1000.0) as i64;
            if pos < dur {
                self.next(Some(self.ctx.clock.now_ms + 1000 - ms.rem_euclid(1000)));
            }
        }
        let pos = pos.min(dur);
        let font = Font::of(TextStyle::Caption, Weight::Regular);
        let cy = y + 62.0;
        let lw = self.line((x, cy, 40.0), &mmss(pos), font, Align::Start, th.tertiary);
        let total = mmss(dur);
        let rw = self.measure(&total, font, 40.0, 1).w;
        self.line((x + w - rw, cy, rw), &total, font, Align::Start, th.tertiary);
        let bar = Rect::new(x + lw + 8.0, cy - 2.0, w - lw - rw - 16.0, 4.0);
        let p = Progress { value: Some((pos / dur) as f32), tone: Tone::Neutral, label: None, segments: None };
        self.progress(bar, &p);
        72.0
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
                    let bw = self.button_width(b, w / 2.0);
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
            Kind::Dot(d) => self.f.prims.push(Prim::Circle { cx: r.x + r.w / 2.0, cy, r: 4.0, color: th.tone(d.tone) }),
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

/// Closed pill. `owner` is the arbitration winner; `others` the other claimants (`+N`).
/// Without an owner the pill shows the clock.
pub fn pill(owner: Option<&View>, others: usize, ctx: &Ctx) -> Frame {
    let lang = owner.map_or(ctx.lang, |v| v.locale.as_deref().map_or(ctx.lang, |l| Lang::from_locale(Some(l))));
    let mut b = Builder::new(ctx, lang, PILL_W, PILL_H, PILL_H / 2.0);
    let inner = Rect::new(12.0, 0.0, PILL_W - 24.0, PILL_H);
    let Some(p) = owner.and_then(|v| v.pill.as_ref()) else {
        let clock = Node {
            id: Some("clock".into()),
            kind: Kind::Time(Time { since: None, until: None, format: TimeFormat::Clock, tone: Tone::Neutral, style: TextStyle::Body }),
        };
        b.slot(&clock, "pill/center", inner);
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
        b.slot(c, "pill/center", Rect::new(left, 0.0, right - left, PILL_H));
    }
    b.f
}

/// Tabs for every page of `views`, in order.
pub fn tabs<'v>(views: &[&'v View]) -> Vec<Tab<'v>> {
    views.iter().flat_map(|v| v.pages.iter()).map(|p| Tab { title: &p.title, icon: p.icon.as_ref(), attention: p.attention }).collect()
}

/// Expanded surface: tab row + the active page body. Height grows with the content up to
/// [`PAGE_MAX_H`]; body nodes that don't fit are left out (no scrolling).
pub fn page(tabs: &[Tab], active: usize, view: &View, page: &Page, stale: bool, ctx: &Ctx) -> Frame {
    let lang = view.locale.as_deref().map_or(ctx.lang, |l| Lang::from_locale(Some(l)));
    let mut b = Builder::new(ctx, lang, PAGE_W, PAGE_MAX_H, PAGE_R);
    let th = *ctx.theme;
    let bar = Rect::new(PAD, 10.0, PAGE_W - 2.0 * PAD, TAB_H);
    b.f.slots.push(bar);
    let mut right = bar.right();
    if stale {
        let font = Font::of(TextStyle::Caption, Weight::Regular);
        let label = if lang == Lang::Es { "desactualizado" } else { "stale" };
        let w = b.measure(label, font, 120.0, 1).w;
        b.line((right - w, bar.y + TAB_H / 2.0, w), label, font, Align::Start, th.tertiary);
        b.glyph(Rect::new(right - w - 18.0, bar.y + 7.0, 14.0, 14.0), "Clock", 14.0, th.tertiary);
        right -= w + 26.0;
    }
    let font = Font::of(TextStyle::Footnote, Weight::Semibold);
    let full: Vec<f32> = tabs.iter().map(|t| 20.0 + b.measure(t.title, font, 160.0, 1).w + if t.icon.is_some() { 22.0 } else { 0.0 }).collect();
    let compact = full.iter().sum::<f32>() + 4.0 * tabs.len() as f32 > right - bar.x;
    let mut x = bar.x;
    for (i, t) in tabs.iter().enumerate() {
        let icon_only = compact && i != active && t.icon.is_some();
        let w = if icon_only { 36.0 } else { full[i] };
        if x + w > right {
            b.f.overflow = true;
            break;
        }
        let r = Rect::new(x, bar.y, w, TAB_H);
        let (color, fill) = if i == active { (th.text, th.fill(Tone::Neutral)) } else { (th.secondary, th.bg) };
        if i == active {
            b.fill(r, TAB_H / 2.0, fill);
        }
        let saved = std::mem::replace(&mut b.bg, fill);
        let mut tx = x + 10.0;
        if let Some(icon) = t.icon {
            let gx = if icon_only { x + 10.0 } else { tx };
            b.glyph(Rect::new(gx, bar.y + 6.0, 16.0, 16.0), &icon.glyph, 16.0, color);
            tx += 22.0;
        }
        if !icon_only {
            b.line((tx, bar.y + TAB_H / 2.0, r.right() - 10.0 - tx), t.title, font, Align::Start, color);
        }
        b.bg = saved;
        if t.attention {
            b.f.prims.push(Prim::Circle { cx: r.right() - 5.0, cy: r.y + 5.0, r: 3.0, color: th.warn });
        }
        x += w + 4.0;
    }
    let body_w = PAGE_W - 2.0 * PAD;
    let limit = PAGE_MAX_H - BODY_BOTTOM;
    let mut y = BODY_TOP;
    for (i, n) in page.body.iter().enumerate() {
        let (p0, b0, next0) = (b.f.prims.len(), b.f.boxes.len(), b.f.next_change);
        let h = b.node(n, &node_path(&page.id, i), PAD, y, body_w);
        if y + h > limit {
            b.f.prims.truncate(p0);
            b.f.boxes.truncate(b0);
            b.f.next_change = next0;
            b.f.overflow = true;
            break;
        }
        y += h + 8.0;
    }
    let content_bottom = if page.body.is_empty() { BODY_TOP } else { y - 8.0 };
    b.f.h = (content_bottom + BODY_BOTTOM).clamp(PAGE_MIN_H, PAGE_MAX_H);
    b.f.slots.push(Rect::new(PAD, BODY_TOP, body_w, b.f.h - BODY_TOP - BODY_BOTTOM));
    b.f
}

fn default_glyph(s: Severity) -> (&'static str, Tone) {
    match s {
        Severity::Info => ("Info", Tone::Info),
        Severity::Warn => ("Warning", Tone::Warn),
        Severity::Crit => ("StatusCircleErrorX", Tone::Crit),
    }
}

/// Alert banner: icon, title, one body line and `+N` waiting; `expanded` (hover) adds the
/// alert's action buttons.
pub fn banner(a: &AlertSpec, plus_n: usize, expanded: bool, ctx: &Ctx) -> Frame {
    let th = *ctx.theme;
    let h = if expanded && !a.actions.is_empty() { BANNER_EXPANDED_H } else { BANNER_H };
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
    b.f.boxes.push(NodeBox { id: a.key.clone(), rect: Rect::new(0.0, 0.0, BANNER_W, BANNER_H), label: Some(label), action: None });
    if h > BANNER_H {
        let row = Rect::new(PAD, BANNER_H + 6.0, band.w, 32.0);
        b.f.slots.push(row);
        let mut x = tx;
        for (i, act) in a.actions.iter().enumerate() {
            let btn = Button { text: Some(act.text.clone()), icon: None, action: act.action.clone(), style: ButtonStyle::Neutral, label: None };
            let w = b.button_width(&btn, f32::INFINITY);
            if x + w > row.right() {
                break;
            }
            let style = if i == 0 { ButtonStyle::Primary } else { ButtonStyle::Neutral };
            let node = Node { id: Some(format!("{}/{}", a.key, act.id)), kind: Kind::Button(btn.clone()) };
            b.button(&node, "", Rect::new(x, row.y + 2.0, w, 28.0), &btn, style);
            x += w + 8.0;
        }
    }
    b.f
}

#[cfg(test)]
pub(crate) mod fake {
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
        Ctx { theme, measure: &FakeMeasure, clock: Clock { now_ms: now, utc_offset_min: -300 }, received_ms: now, lang: Lang::Es }
    }

    fn view(v: serde_json::Value) -> View {
        parse_view(&serde_json::to_vec(&v).unwrap(), None).unwrap().view
    }

    fn inside_slots(f: &Frame) -> bool {
        f.prims.iter().all(|p| f.slots.iter().any(|s| s.contains(&p.bounds(), 0.01)))
    }

    #[test]
    fn pill_places_owner_slots_without_overlap_and_counts_others() {
        let th = Theme::dark();
        let v = view(json!({"shima": "view/1", "rev": 1, "pill": {"relevance": 70,
            "leading": {"type": "icon", "glyph": "Robot", "tone": "warn", "label": "Agentes"},
            "center": {"type": "text", "text": "2 esperan aprobación ahora mismo", "max_chars": 18},
            "trailing": {"type": "badge", "text": "2", "tone": "warn"}}}));
        let f = pill(Some(&v), 2, &ctx(&th));
        let slots = &f.slots;
        for (i, a) in slots.iter().enumerate() {
            assert!(Rect::new(0.0, 0.0, PILL_W, PILL_H).contains(a, 0.0));
            assert!(slots[i + 1..].iter().all(|b| !a.intersects(b)), "slots overlap");
        }
        assert!(f.prims.iter().any(|p| matches!(p, Prim::Text { text, .. } if text == "+2")));
        assert!(f.prims.iter().any(|p| matches!(p, Prim::Text { text, .. } if text.chars().count() == 18 && text.ends_with('…'))));
    }

    #[test]
    fn pill_without_owner_shows_the_clock() {
        let th = Theme::dark();
        let f = pill(None, 0, &ctx(&th));
        assert!(f.prims.iter().any(|p| matches!(p, Prim::Text { text, .. } if text == "14:40")));
    }

    #[test]
    fn page_grows_with_content_and_drops_what_does_not_fit() {
        let th = Theme::dark();
        let rows =
            |n: usize| (0..n).map(|i| json!({"type": "row", "id": format!("r{i}"), "title": "Fila", "action": {"kind": "command", "id": "x"}})).collect::<Vec<_>>();
        let small = view(json!({"shima": "view/1", "rev": 1, "pages": [{"id": "a", "title": "A", "body": rows(1)}]}));
        let f = page(&tabs(&[&small]), 0, &small, &small.pages[0], false, &ctx(&th));
        assert_eq!(f.h, PAGE_MIN_H);
        assert!(f.boxes.iter().any(|b| b.id == "r0" && b.action.is_some()));
        let big = view(json!({"shima": "view/1", "rev": 1, "pages": [{"id": "a", "title": "A", "body": rows(12)}]}));
        let f = page(&tabs(&[&big]), 0, &big, &big.pages[0], false, &ctx(&th));
        assert!(f.overflow);
        assert!(f.h <= PAGE_MAX_H);
        assert!(inside_slots(&f));
        let shown = f.boxes.iter().filter(|b| b.id.starts_with('r')).count();
        assert_eq!(shown, ((PAGE_MAX_H - BODY_TOP - BODY_BOTTOM + 8.0) / (ROW_H + 8.0)) as usize);
    }

    #[test]
    fn visible_time_sets_the_next_change() {
        let th = Theme::dark();
        let v = view(json!({"shima": "view/1", "rev": 1, "pages": [{"id": "a", "title": "A", "body": [
            {"type": "time", "until": "2026-12-17T14:41:21-05:00", "format": "countdown"}]}]}));
        let f = page(&tabs(&[&v]), 0, &v, &v.pages[0], false, &ctx(&th));
        assert!(f.prims.iter().any(|p| matches!(p, Prim::Text { text, .. } if text == "30 s")));
        assert_eq!(f.next_change, Some(parse_iso(NOW).unwrap() + 1_000));
    }

    #[test]
    fn expanded_banner_lays_out_actions() {
        let th = Theme::dark();
        let a: AlertSpec = serde_json::from_value(json!({"key": "oom", "severity": "crit", "title": "OOM", "body": "kernel",
            "actions": [{"id": "open", "text": "Abrir", "kind": "open_url", "url": "https://example.org/"},
                        {"id": "mute", "text": "Silenciar", "kind": "host", "verb": "mute"}]}))
        .unwrap();
        let closed = banner(&a, 1, false, &ctx(&th));
        assert_eq!((closed.h, closed.boxes.len()), (BANNER_H, 1));
        let open = banner(&a, 1, true, &ctx(&th));
        assert_eq!(open.h, BANNER_EXPANDED_H);
        assert_eq!(open.boxes.iter().filter(|b| b.action.is_some()).count(), 2);
    }

    fn one_page(body: serde_json::Value) -> View {
        view(json!({"shima": "view/1", "rev": 1, "pages": [{"id": "a", "title": "A", "body": body}]}))
    }

    #[test]
    fn now_playing_without_duration_reserves_its_text_lines() {
        let th = Theme::dark();
        let v = one_page(json!([{"type": "now_playing", "title": "Canción", "artist": "Ado", "lyric_line": "letra"}]));
        let f = page(&tabs(&[&v]), 0, &v, &v.pages[0], false, &ctx(&th));
        let lyric_bottom = f.prims.iter().find_map(|p| match p {
            Prim::Text { rect, text, .. } if text == "letra" => Some(rect.bottom()),
            _ => None,
        });
        let reserved = f.boxes.iter().find(|b| b.id == "a/0").map(|b| b.rect.bottom());
        assert!(lyric_bottom.unwrap() <= reserved.unwrap());
    }

    #[test]
    fn a_column_narrower_than_a_fixed_size_node_drops_it() {
        let th = Theme::dark();
        let icons: Vec<_> = (0..12).map(|i| json!({"type": "icon", "glyph": "Robot", "size": 32, "label": format!("i{i}")})).collect();
        let v = one_page(json!([{"type": "stack", "dir": "h", "children": icons}]));
        let f = page(&tabs(&[&v]), 0, &v, &v.pages[0], false, &ctx(&th));
        assert!(f.overflow);
        assert!(!f.prims.iter().any(|p| matches!(p, Prim::Glyph { .. })));
    }
}

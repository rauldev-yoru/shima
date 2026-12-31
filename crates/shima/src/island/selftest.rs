//! `shima.exe --selftest <out-dir>`: render offscreen (Direct2D on a WIC bitmap, no window, no
//! GPU) and write `selftest.json`; exit 0 only when every check passes.
//!
//! * `cases`: the live island's surfaces composed by `crate::ui` exactly as the window does (pill
//!   with owner, `+N` and badge; tabs with each plugin state, stale, hover and a plugin SVG icon;
//!   banner with its actions and its mute menu; the scheme question; the built-in clock's pill and
//!   page in a 12 h (en-US) and a 24 h (de-DE) locale through Windows' own formatting, checked to
//!   read `2:40 PM` / `14:40`; the empty pill), dark and high contrast.
//! * `matrix`: every `shima-core` fixture (one per component and per surface).
//! * `styles`: the notch and the island silhouettes ([`style_matrix`]) closed, as a banner (with and
//!   without its actions) and open, dark and high contrast, at 96/120/144/192 DPI.
//!
//! The first two at 96 and 144 DPI, laid out with DirectWrite metrics, with these checks:
//!   - `alpha_outside_shape`: painted pixels outside the rounded shape (+1 px antialiasing);
//!   - `outside_slots`: content pixels outside the layout's slots, from a second, unclipped
//!     content-only pass;
//!   - `text_overflow`: texts whose visible lines don't fit the height the layout gave them
//!     (`ellipsized` counts the ones DirectWrite trims with "…", which is allowed);
//!   - `min_contrast`: lowest text/glyph contrast against what is under it (>= 4.5);
//!   - `missing_glyphs`: characters no installed UI font has (they would draw as boxes);
//!   - `severity_glyphs` (once): the crit banner's glyph covers at least 60 % of the pixels of
//!     warn's triangle, so crit never reads quieter than warn.
//!
//! `--selftest <dir> --showcase <file>` renders only the documentation scenes of a showcase file
//! ([`crate::showcase`]) with the same checks, plus the frames of its animations ([`run_showcase`]).
//!
//! Modeled after oyenza-studio's `--selftest` PNG matrix (MIT, see THIRD-PARTY-NOTICES.md).

use super::locale::WinFormat;
use super::paint::{Body, ICON_FAMILY, Painter, TEXT_FAMILY, find_font};
use super::render::{pcwstr, wide};
use crate::builtin::music::{
    self,
    art::Art,
    lyrics::Show,
    model::{Controls, Shown, Snap},
};
use crate::host::{Face, HOST_SOURCE, Health};
use crate::model::{Shape, Style, canvas_dips, shape_drawn, shape_rect_dips, target_shape, top_margin};
use crate::showcase::{Showcase, sequence};
use crate::strings;
use crate::ui::{Question, Scene, Surface, Ui};
use serde_json::{Value, json};
use shima_core::alerts::{AlertQueue, Presence};
use shima_core::fixtures::{all, compose};
use shima_core::icons;
use shima_core::layout::{self, BannerState, Ctx, Font, Frame, PAGE_MAX_H, PAGE_MIN_H, Prim, Rect, TextMeasure};
use shima_core::pill::PillBoard;
use shima_core::theme::{MIN_CONTRAST, Rgba, Theme};
use shima_core::time::{Clock, LocalFormat, Plain, civil, civil_ms, parse_iso};
use shima_core::validate::parse_view;
use shima_core::view::{AlertSpec, Align, LyricLine, TextStyle, View, Weight};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;
use windows::UI::ViewManagement::{UIColorType, UISettings};
use windows::Win32::Foundation::{E_FAIL, GENERIC_WRITE};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::IDWriteFont;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::core::Result;

/// Fonts DirectWrite falls back to for UI text (Latin, symbols, emoji, Japanese, Chinese, Korean).
const FALLBACK_FAMILIES: [&str; 8] =
    ["Segoe UI", "Segoe UI Symbol", "Segoe UI Emoji", "Yu Gothic UI", "Meiryo UI", "Microsoft YaHei UI", "Malgun Gothic", "Segoe UI Historic"];
/// Room around each surface in the PNGs (DIPs), so overdraw would show up.
const MARGIN: f32 = 8.0;
/// The example plugin's icon: the live cases draw it in its tab.
const HELLO_SVG: &[u8] = include_bytes!("../../../../examples/hello/icon.svg");
const NOW: &str = "2026-12-17T14:40:51-05:00";
/// Made-up lyric lines of the music cases: Japanese (kana and kanji), one too long for the pill.
const LYRIC_PREV: &str = "星の降る坂道で";
const LYRIC_JP: &str = "君の名前を呼んだ夜";
const LYRIC_NEXT: &str = "まだ消えない灯り";
const LYRIC_LONG: &str = "とても長い歌詞の行がここに続いていてパスティラには収まらないほど長く長く続いていきます";
/// Locales of the clock cases (their own Windows formats, no user overrides) and how their short
/// time reads at [`NOW`]: starts with, ends with (the space before `PM` may be a narrow one).
const CLOCK_12H: &str = "en-US";
const CLOCK_24H: &str = "de-DE";
const CLOCK_READS: [(&str, &str, &str); 2] = [(CLOCK_12H, "2:40", "PM"), (CLOCK_24H, "14:40", "14:40")];
/// Short time pictures with seconds and quoted text (Windows' TIME_NOSECONDS mangles them, see
/// `minutes_picture`) and what [`CLOCK_12H`] must write for them at 14:05:09.
const TIME_PICTURES: [(&str, &str); 5] =
    [("HH'h'mm'm'ss's'", "14h05m"), ("HH.mm.ss 'Uhr'", "14.05 Uhr"), ("HH 'h' mm 'min' ss 's'", "14 h 05 min"), ("h:mm:ss tt", "2:05 PM"), ("tt h:mm:ss", "PM 2:05")];

fn save_png(wic: &IWICImagingFactory, bmp: &IWICBitmap, path: &Path) -> Result<()> {
    unsafe {
        let stream = wic.CreateStream()?;
        let p = wide(&path.to_string_lossy());
        stream.InitializeFromFilename(pcwstr(&p), GENERIC_WRITE.0)?;
        let enc = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        enc.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        enc.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.ok_or_else(|| windows::core::Error::from_hresult(E_FAIL))?;
        frame.Initialize(None)?;
        let (mut w, mut h) = (0u32, 0u32);
        bmp.GetSize(&mut w, &mut h)?;
        frame.SetSize(w, h)?;
        let mut fmt = GUID_WICPixelFormat32bppBGRA;
        frame.SetPixelFormat(&mut fmt)?;
        frame.WriteSource(bmp, std::ptr::null())?;
        frame.Commit()?;
        enc.Commit()?;
    }
    Ok(())
}

/// PBGRA pixels of a bitmap.
struct Pixels {
    w: u32,
    h: u32,
    data: Vec<u8>,
}

impl Pixels {
    fn read(bmp: &IWICBitmap) -> Result<Self> {
        let (mut w, mut h) = (0u32, 0u32);
        unsafe { bmp.GetSize(&mut w, &mut h)? };
        let mut data = vec![0u8; (w * h * 4) as usize];
        unsafe { bmp.CopyPixels(std::ptr::null(), w * 4, &mut data)? };
        Ok(Self { w, h, data })
    }

    fn alpha(&self, x: u32, y: u32) -> u8 {
        self.data[((y * self.w + x) * 4 + 3) as usize]
    }

    /// Painted pixels whose centre (in DIPs, shifted by `origin`) fails `inside`.
    fn count_outside(&self, scale: f32, origin: f32, inside: impl Fn(f32, f32) -> bool) -> u32 {
        let mut n = 0;
        for y in 0..self.h {
            for x in 0..self.w {
                if self.alpha(x, y) > 0 && !inside((x as f32 + 0.5) / scale - origin, (y as f32 + 0.5) / scale - origin) {
                    n += 1;
                }
            }
        }
        n
    }
}

/// Point inside a w×h rounded rect (radius `r`) grown by `tol`.
fn in_round_rect(x: f32, y: f32, w: f32, h: f32, r: f32, tol: f32) -> bool {
    if x < -tol || y < -tol || x > w + tol || y > h + tol {
        return false;
    }
    let r = r.min(w / 2.0).min(h / 2.0);
    let (cx, cy) = (x.clamp(r, w - r), y.clamp(r, h - r));
    (x - cx).hypot(y - cy) <= r + tol
}

fn in_rect(x: f32, y: f32, r: &Rect, tol: f32) -> bool {
    x >= r.x - tol && y >= r.y - tol && x <= r.right() + tol && y <= r.bottom() + tol
}

struct Offscreen {
    wic: IWICImagingFactory,
    d2d: ID2D1Factory,
}

impl Offscreen {
    /// Software render target on a fresh `w`×`h` px bitmap at `dpi`, cleared to transparent.
    fn render(&self, w: u32, h: u32, dpi: u32, paint: impl FnOnce(&ID2D1RenderTarget, &ID2D1SolidColorBrush) -> Result<()>) -> Result<IWICBitmap> {
        unsafe {
            let bmp = self.wic.CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)?;
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: dpi as f32,
                dpiY: dpi as f32,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let rt = self.d2d.CreateWicBitmapRenderTarget(&bmp, &props)?;
            let brush = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 }, None)?;
            rt.BeginDraw();
            rt.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
            let painted = paint(&rt, &brush);
            rt.EndDraw(None, None)?;
            painted?;
            Ok(bmp)
        }
    }
}

/// Which characters some installed UI font can draw (DirectWrite falls back across these).
struct GlyphCheck {
    text: Vec<IDWriteFont>,
    icon: Option<IDWriteFont>,
    seen: HashMap<(bool, u32), bool>,
}

impl GlyphCheck {
    fn new(p: &Painter) -> Self {
        let text = FALLBACK_FAMILIES.iter().filter_map(|f| find_font(&p.fonts, f)).collect();
        Self { text, icon: find_font(&p.fonts, ICON_FAMILY), seen: HashMap::new() }
    }

    fn has(&mut self, icon: bool, cp: u32) -> bool {
        let (text, icon_font) = (&self.text, &self.icon);
        *self.seen.entry((icon, cp)).or_insert_with(|| {
            let has = |f: &IDWriteFont| unsafe { f.HasCharacter(cp) }.map(|b| b.as_bool()).unwrap_or(false);
            if icon { icon_font.as_ref().is_some_and(has) } else { text.iter().any(has) }
        })
    }

    fn missing(&mut self, frame: &Frame) -> u32 {
        let mut n = 0;
        for p in &frame.prims {
            match p {
                Prim::Text { text, .. } => n += text.chars().filter(|c| !c.is_whitespace() && *c != '…').filter(|c| !self.has(false, *c as u32)).count() as u32,
                Prim::Glyph { cp, .. } => n += u32::from(!self.has(true, *cp)),
                _ => {}
            }
        }
        n
    }
}

#[derive(Default)]
struct TextCheck {
    texts: u32,
    ellipsized: u32,
    overflow: u32,
}

/// Does every text's visible part fit the box the layout gave it (DirectWrite metrics)?
fn check_texts(p: &Painter, frame: &Frame) -> TextCheck {
    let mut c = TextCheck::default();
    for prim in &frame.prims {
        let Prim::Text { rect, text, font, max_lines, .. } = prim else { continue };
        c.texts += 1;
        let Ok(m) = p.metrics(text, *font, rect.w, *max_lines > 1) else {
            c.overflow += 1;
            continue;
        };
        let lines = m.lineCount.max(1);
        let visible = lines.min(u32::from(*max_lines).max(1));
        let trimmed = if *max_lines > 1 { lines > visible } else { m.width > rect.w + 0.5 };
        c.ellipsized += u32::from(trimmed);
        if m.height / lines as f32 * visible as f32 > rect.h + 0.5 {
            c.overflow += 1;
        }
    }
    c
}

/// Windows accent (Settings > Personalization > Colors), for one extra matrix case.
fn system_accent() -> Option<Rgba> {
    let c = UISettings::new().and_then(|s| s.GetColorValue(UIColorType::Accent)).ok()?;
    Some(Rgba { r: c.R as f32 / 255.0, g: c.G as f32 / 255.0, b: c.B as f32 / 255.0, a: 1.0 })
}

fn hex(c: Rgba) -> String {
    format!("#{:02X}{:02X}{:02X}", (c.r * 255.0).round() as u8, (c.g * 255.0).round() as u8, (c.b * 255.0).round() as u8)
}

pub fn run(out: &Path) -> i32 {
    match run_inner(out) {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(e) => {
            let _ = std::fs::write(out.join("selftest-error.txt"), format!("{e}"));
            2
        }
    }
}

/// Render `frame` twice (with the body; content only, unclipped), save the first and run every
/// check on it.
fn check_frame(off: &Offscreen, painter: &Painter, glyphs: &mut GlyphCheck, (name, dpi, theme): (&str, u32, &Theme), frame: &Frame, out: &Path) -> Result<(bool, Value)> {
    let s = dpi as f32 / 96.0;
    let w = ((frame.w + 2.0 * MARGIN) * s).ceil() as u32;
    let h = ((frame.h + 2.0 * MARGIN) * s).ceil() as u32;
    // The content checks don't depend on the silhouette (the clip is the body's rectangle in both
    // styles): one style here, both in [`style_matrix`].
    let body = Body { x: MARGIN, y: MARGIN, shape: Shape { w: frame.w, h: frame.h, r: frame.radius, flare: 0.0 }, style: Style::Island };
    let t0 = Instant::now();
    let full = off.render(w, h, dpi, |rt, brush| painter.draw(rt, brush, frame, theme, (MARGIN, MARGIN), Some(body), 1.0))?;
    let render_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let content = off.render(w, h, dpi, |rt, brush| painter.draw(rt, brush, frame, theme, (MARGIN, MARGIN), None, 1.0))?;
    let px = 1.0 / s;
    let alpha_outside = Pixels::read(&full)?.count_outside(s, MARGIN, |x, y| in_round_rect(x, y, frame.w, frame.h, frame.radius, px));
    let outside_slots = Pixels::read(&content)?.count_outside(s, MARGIN, |x, y| frame.slots.iter().any(|r| in_rect(x, y, r, px)));
    let texts = check_texts(painter, frame);
    let missing = glyphs.missing(frame);
    let contrast = frame.min_contrast();
    let ok = alpha_outside == 0 && outside_slots == 0 && texts.overflow == 0 && missing == 0 && contrast >= MIN_CONTRAST && !frame.overflow;
    let file = format!("{}.png", name.replace('@', "-"));
    save_png(&off.wic, &full, &out.join(&file))?;
    let contrast = if contrast.is_finite() { (contrast * 100.0).round() / 100.0 } else { 0.0 };
    Ok((
        ok,
        json!({"name": name, "file": file, "dpi": dpi, "surface_dip": [frame.w, frame.h], "png_px": [w, h],
               "render_ms": (render_ms * 100.0).round() / 100.0,
               "alpha_outside_shape": alpha_outside, "outside_slots": outside_slots, "texts": texts.texts,
               "ellipsized": texts.ellipsized, "text_overflow": texts.overflow, "min_contrast": contrast,
               "missing_glyphs": missing, "layout_overflow": frame.overflow, "next_change_ms": frame.next_change,
               "svg_icons": frame.prims.iter().filter(|p| matches!(p, Prim::Svg { .. })).count(),
               "accent": hex(theme.accent), "high_contrast": theme.hc, "pass": ok}),
    ))
}

/// The two styles' silhouettes as the window draws them, on a canvas-wide strip that starts at the
/// monitor's top edge (row 0), at 100/125/150/200 %: nothing painted outside the drawn shape
/// (`alpha_outside_shape`, the notch's flares included) and row 0 across the body fully opaque for
/// the notch, empty for the island (`top_row_off`: an anti-aliased seam at the edge counts).
fn style_matrix(off: &Offscreen, painter: &Painter, frames: &[(&str, Surface, Frame, &Theme)], out: &Path) -> Result<Vec<Value>> {
    let (cw, _) = canvas_dips();
    let mut rows = Vec::new();
    for (style, tag) in [(Style::Notch, "notch"), (Style::Island, "island")] {
        for (state, surface, frame, theme) in frames {
            let shape = target_shape(style, *surface, frame.w, frame.h, frame.radius);
            let (l, t, r, b) = shape_rect_dips(shape, style);
            let body = Body { x: l, y: t, shape, style };
            for dpi in [96u32, 120, 144, 192] {
                let s = dpi as f32 / 96.0;
                let (w, h) = ((cw * s).ceil() as u32, ((b + MARGIN) * s).ceil() as u32);
                let bmp = off.render(w, h, dpi, |rt, brush| painter.draw(rt, brush, frame, theme, (l, t), Some(body), 1.0))?;
                let px = Pixels::read(&bmp)?;
                let outside = px.count_outside(s, 0.0, |x, y| shape_drawn(shape, style, x, y, 1.0 / s));
                let want = if style == Style::Notch { 255 } else { 0 };
                let top_row_off = (0..px.w).filter(|&x| (l..=r).contains(&((x as f32 + 0.5) / s)) && px.alpha(x, 0) != want).count();
                let name = format!("style-{tag}-{state}@{dpi}");
                let file = format!("{}.png", name.replace('@', "-"));
                save_png(&off.wic, &bmp, &out.join(&file))?;
                let pass = outside == 0 && top_row_off == 0;
                rows.push(json!({"name": name, "file": file, "dpi": dpi, "style": style.as_str(), "shape_dip": [shape.w, shape.h, shape.r, shape.flare],
                                 "png_px": [w, h], "alpha_outside_shape": outside, "top_row_off": top_row_off, "pass": pass}));
            }
        }
    }
    Ok(rows)
}

fn live_view(v: Value) -> Result<View> {
    let bytes = serde_json::to_vec(&v).unwrap_or_default();
    parse_view(&bytes, Some(&["shima-demo"])).map(|v| v.view).map_err(|e| windows::core::Error::new(E_FAIL, e.to_string()))
}

/// Plugin icons built to make D2D work on the UI thread: `use` fanning out 8^4 times, a base64
/// `image` D2D would decode past the image caps, a DTD with nested entities.
fn hostile_svg_files() -> [(&'static str, String); 3] {
    let head = r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 16 16">"#;
    let mut defs = r#"<path id="l0" d="M0 0h1v1H0z"/>"#.to_owned();
    for i in 1..=4 {
        defs += &format!(r#"<g id="l{i}">{}</g>"#, format!(r##"<use xlink:href="#l{}"/>"##, i - 1).repeat(8));
    }
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    let entities: String = (1..=6).map(|i| format!(r#"<!ENTITY e{i} "{}">"#, format!("&e{};", i - 1).repeat(8))).collect();
    [
        ("use-cascade", format!(r##"{head}<defs>{defs}</defs><use xlink:href="#l4"/></svg>"##)),
        ("image-base64", format!(r#"{head}<image width="16384" height="16384" href="data:image/png;base64,{png}"/></svg>"#)),
        ("doctype-entity", format!(r#"<!DOCTYPE svg [<!ENTITY e0 "x">{entities}]>{head}<title>&e6;</title></svg>"#)),
    ]
}

/// Each hostile icon goes through the host's real loader from a plugin folder: refused, so its
/// tab draws the fallback glyph (`Puzzle`) and D2D never sees it.
fn hostile_svgs(dir: &Path, theme: &Theme, painter: &Painter) -> Vec<Value> {
    let now = parse_iso(NOW).unwrap_or_default();
    let ctx = Ctx {
        theme,
        measure: painter,
        clock: Clock { now_ms: now, utc_offset_min: -300 },
        local: &Plain,
        received_ms: now,
        lang: strings::lang(),
        hover: None,
        anim: None,
    };
    let puzzle = shima_core::icons::resolve("Puzzle");
    hostile_svg_files()
        .into_iter()
        .map(|(name, svg)| {
            let folder = dir.join(name);
            let written = std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(folder.join(crate::host::ICON_FILE), &svg)).is_ok();
            let loaded = crate::host::load_icon(&folder);
            // Many plugins: inactive tabs show only their icon, so the hostile one shows its
            // fallback; the others and the body use another glyph, so a Puzzle is that fallback.
            let mut tabs = vec![layout::plugin_tab("hostile", "Hostil", None, None, loaded.clone())];
            tabs.extend((0..3).map(|i| layout::TabSpec {
                id: ["a", "b", "c"][i],
                title: "Un plugin de nombre largo".into(),
                glyph: Some("Info"),
                svg: None,
                attention: false,
            }));
            let frame = layout::page(&tabs, 1, layout::Body::Empty { glyph: "Info", tone: shima_core::view::Tone::Tertiary, text: "" }, &ctx);
            let svg_prims = frame.prims.iter().filter(|p| matches!(p, Prim::Svg { .. })).count();
            let tab_glyph = frame.prims.iter().any(|p| matches!(p, Prim::Glyph { cp, .. } if *cp == puzzle));
            let pass = written && loaded.is_none() && svg_prims == 0 && tab_glyph;
            json!({"name": name, "bytes": svg.len(), "loaded": loaded.is_some(), "svg_prims": svg_prims, "puzzle_glyph": tab_glyph, "pass": pass})
        })
        .collect()
}

/// The plugins of the live cases: hello (owner, three buttons, an SVG icon), a second plugin and
/// one failed and one waiting for settings.
struct LiveWorld {
    views: Vec<View>,
    svg: Arc<[u8]>,
}

impl LiveWorld {
    fn new() -> Result<Self> {
        let hello = live_view(json!({"shima": "view/1", "rev": 3, "stale_after_s": 60,
            "pill": {"relevance": 10, "leading": {"type": "dot", "tone": "ok", "pulse": true, "label": "En línea"}, "center": {"type": "text", "text": "Hola"}},
            "pages": [{"id": "main", "title": "Hello", "body": [
                {"type": "kv", "id": "count", "items": [{"k": "Contador", "v": "7"}, {"k": "Saludo", "v": "Hola"}]},
                {"type": "progress", "id": "sync", "label": "Sincronizando"},
                {"type": "stack", "dir": "h", "gap": "s", "children": [
                    {"type": "button", "id": "reset", "text": "Reiniciar", "action": {"kind": "command", "id": "hello.reset"}},
                    {"type": "button", "id": "demo", "text": "Abrir demo", "action": {"kind": "open_uri", "uri": "shima-demo://hello"}},
                    {"type": "button", "id": "copy", "text": "Copiar", "action": {"kind": "copy", "text_to_copy": "hola"}}]}]}]}))?;
        let other = live_view(json!({"shima": "view/1", "rev": 1, "pill": {"relevance": 5, "center": {"type": "text", "text": "x"}},
            "pages": [{"id": "o", "title": "Python", "body": [{"type": "kv", "id": "count", "items": [{"k": "Contador", "v": "2"}]}]}]}))?;
        let mut views = vec![hello, other, crate::builtin::clock::view(true)];
        // The music built-in's own views, its art made by its real pipeline from a 16:9 picture.
        let art = Art::new()?.uri(&test_bmp());
        let art_lyrics = art.clone().ok_or_else(|| windows::core::Error::from_hresult(E_FAIL))?;
        let long = "星の降る坂道 ・ とても長いタイトルのテストです ・ もう一度 星の降る坂道 ・ さらに続くタイトル";
        for (art, title, duration_ms, rate, playing) in [
            (art.clone(), "Shima Test 1", 180_000, 1.0, true),
            (None, "Shima Test 2", 180_000, 1.0, true),
            (art.clone(), "Shima Test (en vivo)", 0, 1.0, true),
            (art.clone(), long, 245_000, 1.0, true),
            (art.clone(), "Shima Test 1,5x", 180_000, 1.5, true),
            (art, "Shima Test 1", 180_000, 1.0, false),
        ] {
            let snap = Snap {
                key: 1,
                app: "Shima.SmtcFixture".into(),
                title: title.into(),
                artist: "Fixture - Topic".into(),
                playing,
                controls: Controls { prev: true, toggle: true, next: true },
                rate,
                position_ms: 30_000,
                duration_ms,
                updated_ms: 0,
                art,
                ..Snap::default()
            };
            let shown = Shown { snap, epoch: 1, pos_ms: 30_000, at_ms: 0, paused_since: (!playing).then_some(0), stale_anchor: None };
            views.push(live_view(
                serde_json::to_value(music::view(Some(&shown), 0, true, true, Show::None)).map_err(|e| windows::core::Error::new(E_FAIL, e.to_string()))?,
            )?);
        }
        // Lyrics at 0:30 (made-up lines): Japanese on the pill and the page, a line too long for the
        // pill, an instrumental gap (the title is back), and the online offer.
        let at = |t_ms: u32, text: &str| LyricLine { t_ms, text: text.into() };
        let jp = [at(25_000, LYRIC_PREV), at(29_000, LYRIC_JP), at(33_000, LYRIC_NEXT), at(37_000, "Shima Test line four")];
        let long = [at(25_000, LYRIC_PREV), at(29_000, LYRIC_LONG), at(33_000, LYRIC_NEXT)];
        let gap = [at(10_000, LYRIC_PREV), at(50_000, LYRIC_NEXT)];
        let snap = Snap {
            key: 1,
            app: "Shima.SmtcFixture".into(),
            title: "Shima Test 1".into(),
            artist: "Fixture - Topic".into(),
            playing: true,
            rate: 1.0,
            duration_ms: 180_000,
            art: Some(art_lyrics.clone()),
            ..Snap::default()
        };
        let shown = Shown { snap, epoch: 1, pos_ms: 30_000, at_ms: 0, paused_since: None, stale_anchor: None };
        for show in [
            Show::Lines { lines: &jp, offset_ms: 0, pill: true, track: 1 },
            Show::Lines { lines: &long, offset_ms: 0, pill: true, track: 1 },
            Show::Lines { lines: &gap, offset_ms: 0, pill: true, track: 1 },
            Show::Offer { track: 1 },
        ] {
            views.push(live_view(serde_json::to_value(music::view(Some(&shown), 0, true, true, show)).map_err(|e| windows::core::Error::new(E_FAIL, e.to_string()))?)?);
        }
        Ok(LiveWorld { views, svg: Arc::from(HELLO_SVG) })
    }

    fn faces(&self, cast: Cast, now: i64) -> Vec<Face<'_>> {
        let face = |id, name, health, view, svg| Face { id, name, health, view, received_ms: now, svg };
        match cast {
            Cast::Demo => vec![
                face("hello", "Hello", Health::Running, Some(&self.views[0]), Some(self.svg.clone())),
                face("hello-py", "Hello (Python)", Health::Running, Some(&self.views[1]), None),
                face("broken", "Roto", Health::Failed, None, None),
                face("needs", "Config", Health::NeedsSettings, None, None),
            ],
            Cast::Clock(_) => vec![face("clock", "Reloj", Health::Running, Some(&self.views[2]), None)],
            Cast::Music(i) => {
                vec![face("clock", "Reloj", Health::Running, Some(&self.views[2]), None), face("music", "Música", Health::Running, Some(&self.views[3 + i]), None)]
            }
            Cast::Nobody => Vec::new(),
        }
    }
}

/// Who a live case has: the demo plugins, only the built-in clock formatted in a fixed locale
/// (Windows' own data for it, not the user's), or nobody (the empty pill).
#[derive(Clone, Copy)]
enum Cast {
    Demo,
    Clock(&'static str),
    /// Only the clock and the music built-in, with its view number `n` (art, no art, no
    /// timeline, a long CJK title, 1.5x, paused; lyrics: Japanese, a long line, a gap, the offer).
    Music(usize),
    Nobody,
}

/// One live case: the UI state, how long after the view arrived (stale), the alerts it has.
struct LiveCase {
    name: &'static str,
    ui: Ui,
    age_ms: i64,
    alerts: Vec<(&'static str, Value)>,
    cast: Cast,
}

/// A 4x4 PNG of one colour (R 0x20, G 0xC0, B 0x60).
const DOT_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAQAAAAECAIAAAAmkwkpAAAAEElEQVR42mNQOJAARwzEcQAEUhQBn9LXsQAAAABJRU5ErkJggg==";

/// `plugin://` sources the host's way (a plugin folder under `dir`, read by the loader, swapped
/// into the view): the file's colour must be drawn, and a missing file the placeholder instead.
fn plugin_image(off: &Offscreen, theme: &Theme, painter: &Painter, dir: &Path) -> Result<Value> {
    use crate::host::images::{Images, load_all};
    use base64::Engine;
    let bad = |e: String| windows::core::Error::new(E_FAIL, e);
    let folder = dir.join("plugin");
    let _ = std::fs::create_dir_all(folder.join("art"));
    let png = base64::engine::general_purpose::STANDARD.decode(DOT_PNG).map_err(|e| bad(e.to_string()))?;
    std::fs::write(folder.join("art").join("dot.png"), png).map_err(|e| bad(e.to_string()))?;
    let srcs = ["plugin://art/dot.png", "plugin://missing.png"];
    let body: Vec<Value> = srcs.iter().map(|s| json!({"type": "image", "src": s, "size": 32, "shape": "square", "alt": s})).collect();
    let mut view = live_view(json!({"shima": "view/1", "rev": 1, "pages": [{"id": "p", "title": "P", "body": body}]}))?;
    let mut images = Images::default();
    let asked = images.apply(&mut view, true);
    let failed: Vec<String> = images.loaded(load_all(&folder, asked)).into_iter().map(|(src, _)| src).collect();
    images.apply(&mut view, true);
    let mut rows = Vec::new();
    for (i, n) in view.pages[0].body.iter().enumerate() {
        let shima_core::view::Kind::Image(img) = &n.kind else { continue };
        let frame =
            Frame { w: 32.0, h: 32.0, prims: vec![Prim::Image { rect: Rect::new(0.0, 0.0, 32.0, 32.0), src: img.src.clone(), shape: img.shape }], ..Frame::default() };
        let bmp = off.render(32, 32, 96, |rt, brush| painter.draw(rt, brush, &frame, theme, (0.0, 0.0), None, 1.0))?;
        save_png(&off.wic, &bmp, &dir.join(format!("image-{i}.png")))?;
        let px = Pixels::read(&bmp)?;
        let at = ((16 * px.w + 16) * 4) as usize;
        rows.push((img.src.starts_with("data:"), px.data[at..at + 4].to_vec()));
    }
    let dot = |c: &[u8]| c[0].abs_diff(0x60) <= 2 && c[1].abs_diff(0xC0) <= 2 && c[2].abs_diff(0x20) <= 2 && c[3] == 255;
    let pass = rows.len() == 2 && rows[0].0 && dot(&rows[0].1) && !rows[1].0 && !dot(&rows[1].1) && failed == ["plugin://missing.png"];
    Ok(
        json!({"swapped": rows.iter().map(|r| r.0).collect::<Vec<_>>(), "center_bgra": rows.iter().map(|r| r.1.clone()).collect::<Vec<_>>(), "failed": failed, "pass": pass}),
    )
}

/// A 16:9 24-bit BMP (a video thumbnail's shape) for the music cases' art.
fn test_bmp() -> Vec<u8> {
    let (w, h) = (160u32, 90u32);
    let mut b = Vec::with_capacity((54 + w * h * 3) as usize);
    b.extend_from_slice(b"BM");
    b.extend_from_slice(&(54 + w * h * 3).to_le_bytes());
    b.extend_from_slice(&[0; 4]);
    for v in [54u32, 40, w, h] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b.extend_from_slice(&[1, 0, 24, 0]);
    b.extend_from_slice(&[0; 24]);
    for y in 0..h {
        for x in 0..w {
            let disc = (x as i32 - 80).pow(2) + (y as i32 - 45).pow(2) < 30 * 30;
            b.extend_from_slice(&if disc { [0x4E, 0xC1, 0xF2] } else { [(y * 255 / h) as u8, 0x40, (x * 255 / w) as u8] });
        }
    }
    b
}

fn live_cases() -> Vec<LiveCase> {
    let page = |tab: &str| Ui { expanded: true, tab: Some(tab.into()), ..Ui::default() };
    let warn = json!({"key": "disk", "severity": "warn", "title": "Disco casi lleno", "body": "C: al 93 %",
        "actions": [{"id": "open", "text": "Abrir", "kind": "open_url", "url": "https://example.org/"},
                    {"id": "copy", "text": "Copiar", "kind": "copy", "text_to_copy": "C:"}]});
    let l = strings::lang();
    let failed = json!({"key": "failed.broken", "severity": "warn", "title": strings::plugin_failed(l, "Roto"), "body": strings::see_plugin(l),
        "icon": {"glyph": "Error", "tone": "warn"}});
    let crit = json!({"key": "oom", "severity": "crit", "title": "Sin memoria", "body": "El servidor mató un proceso"});
    let question = Question { plugin: "hello".into(), name: "Hello".into(), scheme: "shima-demo".into(), uri: "shima-demo://hello".into() };
    vec![
        LiveCase {
            name: "live-pill-owner",
            ui: Ui::default(),
            age_ms: 0,
            alerts: vec![("hello", json!({"key": "note", "severity": "info", "title": "Nota"}))],
            cast: Cast::Demo,
        },
        LiveCase { name: "live-page-tabs", ui: page("hello"), age_ms: 0, alerts: vec![], cast: Cast::Demo },
        LiveCase { name: "live-page-hover", ui: Ui { hover: Some("reset".into()), ..page("hello") }, age_ms: 0, alerts: vec![], cast: Cast::Demo },
        LiveCase { name: "live-page-stale", ui: page("hello"), age_ms: 61_000, alerts: vec![], cast: Cast::Demo },
        LiveCase { name: "live-page-failed", ui: page("broken"), age_ms: 0, alerts: vec![], cast: Cast::Demo },
        LiveCase { name: "live-page-needs-settings", ui: page("needs"), age_ms: 0, alerts: vec![], cast: Cast::Demo },
        LiveCase {
            name: "live-banner-actions",
            ui: Ui { hovering: true, ..Ui::default() },
            age_ms: 0,
            alerts: vec![("hello", warn.clone()), (HOST_SOURCE, failed.clone())],
            cast: Cast::Demo,
        },
        LiveCase { name: "live-banner-mute", ui: Ui { hovering: true, mute_menu: true, ..Ui::default() }, age_ms: 0, alerts: vec![("hello", warn)], cast: Cast::Demo },
        LiveCase { name: "live-banner-crit", ui: Ui::default(), age_ms: 0, alerts: vec![("hello", crit)], cast: Cast::Demo },
        LiveCase { name: "live-banner-host", ui: Ui { hovering: true, ..Ui::default() }, age_ms: 0, alerts: vec![(HOST_SOURCE, failed)], cast: Cast::Demo },
        LiveCase { name: "live-confirm-scheme", ui: Ui { question: Some(question), ..Ui::default() }, age_ms: 0, alerts: vec![], cast: Cast::Demo },
        LiveCase { name: "live-pill-clock-12h", ui: Ui::default(), age_ms: 0, alerts: vec![], cast: Cast::Clock(CLOCK_12H) },
        LiveCase { name: "live-pill-clock-24h", ui: Ui::default(), age_ms: 0, alerts: vec![], cast: Cast::Clock(CLOCK_24H) },
        LiveCase { name: "live-page-clock-12h", ui: page("clock"), age_ms: 0, alerts: vec![], cast: Cast::Clock(CLOCK_12H) },
        LiveCase { name: "live-page-clock-24h", ui: page("clock"), age_ms: 0, alerts: vec![], cast: Cast::Clock(CLOCK_24H) },
        LiveCase { name: "live-pill-empty", ui: Ui::default(), age_ms: 0, alerts: vec![], cast: Cast::Nobody },
        LiveCase { name: "live-pill-music-art", ui: Ui::default(), age_ms: 0, alerts: vec![], cast: Cast::Music(0) },
        LiveCase { name: "live-page-music-art", ui: page("music"), age_ms: 0, alerts: vec![], cast: Cast::Music(0) },
        LiveCase { name: "live-pill-music-no-art", ui: Ui::default(), age_ms: 0, alerts: vec![], cast: Cast::Music(1) },
        LiveCase { name: "live-page-music-no-art", ui: page("music"), age_ms: 0, alerts: vec![], cast: Cast::Music(1) },
        LiveCase { name: "live-page-music-no-duration", ui: page("music"), age_ms: 0, alerts: vec![], cast: Cast::Music(2) },
        LiveCase { name: "live-pill-music-cjk", ui: Ui::default(), age_ms: 0, alerts: vec![], cast: Cast::Music(3) },
        LiveCase { name: "live-page-music-cjk", ui: page("music"), age_ms: 0, alerts: vec![], cast: Cast::Music(3) },
        // 10 s after the view at 1.5x: 0:30 + 0:15 = 0:45.
        LiveCase { name: "live-page-music-rate", ui: page("music"), age_ms: 10_000, alerts: vec![], cast: Cast::Music(4) },
        LiveCase { name: "live-pill-music-paused", ui: Ui::default(), age_ms: 0, alerts: vec![], cast: Cast::Music(5) },
        LiveCase { name: "live-pill-music-lyrics", ui: Ui::default(), age_ms: 0, alerts: vec![], cast: Cast::Music(6) },
        LiveCase { name: "live-page-music-lyrics", ui: page("music"), age_ms: 0, alerts: vec![], cast: Cast::Music(6) },
        LiveCase { name: "live-pill-music-lyrics-long", ui: Ui::default(), age_ms: 0, alerts: vec![], cast: Cast::Music(7) },
        LiveCase { name: "live-page-music-lyrics-long", ui: page("music"), age_ms: 0, alerts: vec![], cast: Cast::Music(7) },
        LiveCase { name: "live-pill-music-lyrics-gap", ui: Ui::default(), age_ms: 0, alerts: vec![], cast: Cast::Music(8) },
        LiveCase { name: "live-page-music-lyrics-gap", ui: page("music"), age_ms: 0, alerts: vec![], cast: Cast::Music(8) },
        LiveCase { name: "live-page-music-offer", ui: page("music"), age_ms: 0, alerts: vec![], cast: Cast::Music(9) },
    ]
}

/// The DirectWrite locale the painter gives `text` (its first character).
fn locale_of(painter: &Painter, text: &str) -> String {
    let Ok(l) = painter.text_layout(text, Font::of(TextStyle::Body, Weight::Semibold), 200.0, 40.0, false, Align::Start) else { return String::new() };
    let mut name = [0u16; 32];
    match unsafe { l.GetLocaleName(0, &mut name, None) } {
        Ok(()) => String::from_utf16_lossy(&name).trim_end_matches('\0').to_owned(),
        Err(e) => format!("error {e}"),
    }
}

/// Compose a live case with `crate::ui`, as the island does.
fn live_frame(world: &LiveWorld, c: &LiveCase, theme: &Theme, painter: &Painter) -> Result<(Surface, Frame)> {
    let now = parse_iso(NOW).ok_or_else(|| windows::core::Error::from_hresult(E_FAIL))?;
    let faces = world.faces(c.cast, now - c.age_ms);
    let mut pills = PillBoard::default();
    for f in &faces {
        pills.set(f.id, f.view.and_then(|v| v.pill.as_ref()).map(|p| p.relevance), now);
    }
    let local: Box<dyn LocalFormat> = match c.cast {
        Cast::Clock(locale) => Box::new(WinFormat::fixed(locale)),
        _ => Box::new(Plain),
    };
    let mut q = AlertQueue::default();
    for (plugin, a) in &c.alerts {
        q.raise(plugin, 0, serde_json::from_value(a.clone()).map_err(|e| windows::core::Error::new(E_FAIL, e.to_string()))?, &[], now);
    }
    let banner = q.banner(now, 12 * 60, Presence::Free).map(|(l, n)| (l.clone(), n));
    let scene = Scene {
        faces: &faces,
        owner: pills.owner(),
        banner: banner.as_ref().map(|(l, n)| (l, *n)),
        listed: q.listed(),
        clock: Clock { now_ms: now, utc_offset_min: -300 },
        local: local.as_ref(),
        theme,
        measure: painter,
        anim: None,
    };
    Ok(c.ui.compose(&scene))
}

/// Alpha-weighted pixels the default banner glyph of `severity` covers, drawn alone at 96 DPI.
fn banner_glyph_coverage(off: &Offscreen, painter: &Painter, theme: &Theme, severity: &str) -> Result<f64> {
    let bad = |e: String| windows::core::Error::new(E_FAIL, e);
    let now = parse_iso(NOW).ok_or_else(|| bad("NOW".into()))?;
    let ctx = Ctx {
        theme,
        measure: painter,
        clock: Clock { now_ms: now, utc_offset_min: -300 },
        local: &Plain,
        received_ms: now,
        lang: strings::lang(),
        hover: None,
        anim: None,
    };
    let a: AlertSpec = serde_json::from_value(json!({"key": "k", "severity": severity, "title": "t"})).map_err(|e| bad(e.to_string()))?;
    let f = layout::banner(&a, 0, BannerState::default(), &ctx);
    let glyph = f.prims.iter().find(|p| matches!(p, Prim::Glyph { .. })).cloned().ok_or_else(|| bad(format!("{severity} banner without a glyph")))?;
    let alone = Frame { w: f.w, h: f.h, prims: vec![glyph], ..Frame::default() };
    let bmp = off.render(f.w.ceil() as u32, f.h.ceil() as u32, 96, |rt, brush| painter.draw(rt, brush, &alone, theme, (0.0, 0.0), None, 1.0))?;
    Ok(Pixels::read(&bmp)?.data.chunks(4).map(|px| f64::from(px[3]) / 255.0).sum())
}

fn run_inner(out: &Path) -> Result<bool> {
    let _ = std::fs::create_dir_all(out);
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
    let off = Offscreen {
        wic: unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)? },
        d2d: unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? },
    };
    let painter = Painter::new()?;
    let mut glyphs = GlyphCheck::new(&painter);
    let mut all_ok = true;
    let mut run = |rows: &mut Vec<Value>, name: &str, dpi: u32, theme: &Theme, frame: &Frame| -> Result<()> {
        let (ok, row) = check_frame(&off, &painter, &mut glyphs, (name, dpi, theme), frame, out)?;
        all_ok &= ok;
        rows.push(row);
        Ok(())
    };

    // Windows' "High Contrast Black" / "White" colours (window, window text, highlight).
    let hc_black = Theme::high_contrast(Rgba::hex(0x000000), Rgba::hex(0xFFFFFF), Rgba::hex(0x1AEBFF));
    let hc_white = Theme::high_contrast(Rgba::hex(0xFFFFFF), Rgba::hex(0x000000), Rgba::hex(0x37006E));
    let dark = Theme::dark();
    let world = LiveWorld::new()?;
    let mut cases = Vec::new();
    let (mut clock_reads, mut music_reads) = (Vec::new(), Vec::new());
    for c in live_cases() {
        let themes: Vec<(&str, &Theme)> = match c.name {
            "live-pill-owner" | "live-page-tabs" | "live-banner-actions" => vec![("", &dark), ("-hc-black", &hc_black), ("-hc-white", &hc_white)],
            _ => vec![("", &dark)],
        };
        for (suffix, theme) in themes {
            let (_, frame) = live_frame(&world, &c, theme, &painter)?;
            for dpi in [96u32, 144] {
                run(&mut cases, &format!("{}{suffix}@{dpi}", c.name), dpi, theme, &frame)?;
            }
            if let (Cast::Clock(locale), Ui { expanded: false, .. }) = (c.cast, &c.ui) {
                // The pill must read what Windows writes for that locale (the box's label is the text).
                let text = frame.boxes.iter().find(|b| b.id == "time").and_then(|b| b.label.clone()).unwrap_or_default();
                let pass = CLOCK_READS.iter().any(|(l, head, tail)| *l == locale && text.starts_with(head) && text.ends_with(tail) && !text.contains(":51"));
                clock_reads.push(json!({"locale": locale, "text": text, "pass": pass}));
            }
            if let Cast::Music(i) = c.cast {
                // What the music cases must show: the art on the pill (an image, not the glyph), the
                // pause glyph on the paused pill only (a page has its own Pause control), and the
                // page's position advanced at the view's rate.
                let texts: Vec<&str> = frame.prims.iter().filter_map(|p| if let Prim::Text { text, .. } = p { Some(text.as_str()) } else { None }).collect();
                let images = frame.prims.iter().filter(|p| matches!(p, Prim::Image { .. })).count();
                let pause = icons::codepoint("Pause");
                let paused = frame.prims.iter().any(|p| matches!(p, Prim::Glyph { cp, .. } if Some(*cp) == pause));
                // Lyrics: the line being sung on the pill (the title in a gap), marked ja-JP when it has
                // kana, cut with an ellipsis when too long; on the page the lines around it, the page
                // inside its height range; the offer's button.
                let center = frame.boxes.iter().find(|b| b.id == "pill/center").and_then(|b| b.label.clone()).unwrap_or_default();
                let locale = locale_of(&painter, &center);
                let ja = locale.eq_ignore_ascii_case("ja-JP");
                let cut = painter.measure(&center, Font::of(TextStyle::Body, Weight::Semibold), frame.slots.last().map_or(0.0, |r| r.w), 1).truncated;
                let page_ok = frame.h >= PAGE_MIN_H && frame.h <= PAGE_MAX_H && !frame.overflow;
                let lyric_buttons = ["lyrics-later", "lyrics-earlier", "lyrics-wrong"].iter().all(|id| frame.boxes.iter().any(|b| b.id == *id));
                let pass = match (c.name, i) {
                    ("live-page-music-rate", _) => texts.contains(&"0:45"),
                    ("live-pill-music-paused", _) => images == 1 && paused,
                    ("live-pill-music-lyrics", _) => center == LYRIC_JP && ja && frame.next_change == Some(parse_iso(NOW).unwrap_or_default() + 3_000),
                    ("live-page-music-lyrics", _) => [LYRIC_PREV, LYRIC_JP, LYRIC_NEXT].iter().all(|l| texts.contains(l)) && page_ok && lyric_buttons,
                    ("live-pill-music-lyrics-long", _) => center == LYRIC_LONG && cut,
                    ("live-page-music-lyrics-long", _) => texts.contains(&LYRIC_LONG) && page_ok,
                    ("live-pill-music-lyrics-gap", _) => center == "Shima Test 1" && frame.next_change == Some(parse_iso(NOW).unwrap_or_default() + 20_000),
                    ("live-page-music-lyrics-gap", _) => texts.contains(&"…") && texts.contains(&LYRIC_PREV) && texts.contains(&LYRIC_NEXT) && page_ok,
                    ("live-page-music-offer", _) => frame.boxes.iter().any(|b| b.id == "lyrics-enable") && page_ok,
                    (_, 1) => images == 0,
                    (_, 2) if c.ui.expanded => !texts.contains(&"0:30"),
                    _ => images == 1,
                } && (c.ui.expanded || paused == (i == 5));
                music_reads
                    .push(json!({"case": c.name, "images": images, "pause_glyph": paused, "center_locale": locale, "center_cut": cut, "page_h": frame.h, "pass": pass}));
            }
        }
    }

    let accent = system_accent();
    let fixtures = all().map_err(|e| windows::core::Error::new(E_FAIL, e))?;
    let mut matrix = Vec::new();
    for (name, fx) in &fixtures {
        let frame = compose(fx, &dark, &painter, &Plain).map_err(|e| windows::core::Error::new(E_FAIL, format!("{name}: {e}")))?;
        for dpi in [96u32, 144] {
            run(&mut matrix, &format!("{name}@{dpi}"), dpi, &dark, &frame)?;
        }
    }
    if let (Some(a), Some((_, fx))) = (accent, fixtures.iter().find(|(n, _)| n == "component-button")) {
        let theme = Theme::dark().with_accent(a);
        let frame = compose(fx, &theme, &painter, &Plain).map_err(|e| windows::core::Error::new(E_FAIL, e))?;
        run(&mut matrix, "component-button-system-accent@96", 96, &theme, &frame)?;
    }
    // The SVG path must really draw (a broken one silently falls back to the Puzzle glyph).
    let icon = Rect::new(0.0, 0.0, 16.0, 16.0);
    let drawn = off.render(16, 16, 96, |rt, brush| painter.svg(rt, brush, HELLO_SVG, icon))?;
    let svg_pixels = Pixels::read(&drawn)?.count_outside(1.0, 0.0, |_, _| false);
    let svg_ok = svg_pixels > 0;
    all_ok &= svg_ok;
    let lc = live_cases();
    let mut style_frames = Vec::new();
    for (state, case, theme) in [
        ("closed", "live-pill-owner", &dark),
        ("banner", "live-banner-crit", &dark),
        ("banner-hover", "live-banner-actions", &dark),
        ("open", "live-page-tabs", &dark),
        ("closed-hc", "live-pill-owner", &hc_black),
        ("open-hc", "live-page-tabs", &hc_black),
    ] {
        let c = lc.iter().find(|c| c.name == case).ok_or_else(|| windows::core::Error::new(E_FAIL, format!("no live case {case}")))?;
        let (surface, frame) = live_frame(&world, c, theme, &painter)?;
        style_frames.push((state, surface, frame, theme));
    }
    let styles = style_matrix(&off, &painter, &style_frames, out)?;
    all_ok &= styles.iter().all(|r| r["pass"] == true);
    let hostile = hostile_svgs(&out.join("hostile-svg"), &dark, &painter);
    all_ok &= hostile.iter().all(|r| r["pass"] == true);
    let plugin_image = plugin_image(&off, &dark, &painter, &out.join("plugin-image"))?;
    all_ok &= plugin_image["pass"] == true;
    let (warn_px, crit_px) = (banner_glyph_coverage(&off, &painter, &dark, "warn")?, banner_glyph_coverage(&off, &painter, &dark, "crit")?);
    let severity_ok = crit_px >= 0.6 * warn_px;
    all_ok &= severity_ok;
    all_ok &= clock_reads.len() == CLOCK_READS.len() && clock_reads.iter().all(|r| r["pass"] == true);
    all_ok &= !music_reads.is_empty() && music_reads.iter().all(|r| r["pass"] == true);
    let (fixed, at) = (WinFormat::fixed(CLOCK_12H), civil(civil_ms(2027, 1, 15, 14, 5, 9, 0)));
    let time_pictures: Vec<Value> = TIME_PICTURES
        .iter()
        .map(|(picture, want)| {
            let text = fixed.time_in(picture, at);
            json!({"picture": picture, "text": text, "pass": text.as_deref() == Some(*want)})
        })
        .collect();
    all_ok &= time_pictures.iter().all(|r| r["pass"] == true);
    let failed = |rows: &[Value]| rows.iter().filter(|r| r["pass"] == false).filter_map(|r| r["name"].as_str().map(str::to_owned)).collect::<Vec<_>>();
    let report = json!({
        "result": if all_ok { "PASS" } else { "FAIL" },
        "text_font": TEXT_FAMILY,
        "icon_font": ICON_FAMILY,
        "icon_font_installed": glyphs.icon.is_some(),
        "svg_renderer": svg_ok,
        "svg_pixels": svg_pixels,
        "hostile_svgs": hostile,
        "plugin_image": plugin_image,
        "severity_glyphs": {"warn_px": warn_px.round(), "crit_px": crit_px.round(), "pass": severity_ok},
        "clock_reads": clock_reads,
        "music_reads": music_reads,
        "time_pictures": time_pictures,
        "system_accent": accent.map(hex),
        "cases_failed": failed(&cases),
        "matrix_failed": failed(&matrix),
        "styles_failed": failed(&styles),
        "cases": cases,
        "matrix": matrix,
        "styles": styles,
    });
    let _ = std::fs::write(out.join("selftest.json"), serde_json::to_string_pretty(&report).unwrap_or_default() + "\n");
    Ok(all_ok)
}

/// `--selftest <out> --showcase <file>`: the documentation scenes (exit codes as [`run`]).
pub fn run_showcase(out: &Path, file: &Path) -> i32 {
    match showcase_inner(out, file) {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(e) => {
            let _ = std::fs::write(out.join("selftest-error.txt"), format!("{e}"));
            2
        }
    }
}

/// A 128 px square 24-bit BMP of made-up album art: a dusk gradient, a sun and its stripes.
fn showcase_art() -> Vec<u8> {
    let n = 128u32;
    let mut b = Vec::with_capacity((54 + n * n * 3) as usize);
    b.extend_from_slice(b"BM");
    b.extend_from_slice(&(54 + n * n * 3).to_le_bytes());
    b.extend_from_slice(&[0; 4]);
    for v in [54u32, 40, n, n] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b.extend_from_slice(&[1, 0, 24, 0]);
    b.extend_from_slice(&[0; 24]);
    let lerp = |a: f32, z: f32, t: f32| (a + (z - a) * t).round().clamp(0.0, 255.0) as u8;
    // Rows go bottom-up in a BMP.
    for row in 0..n {
        let y = n - 1 - row;
        let t = y as f32 / (n - 1) as f32;
        for x in 0..n {
            let (dx, dy) = (x as f32 - 64.0, y as f32 - 70.0);
            let sun = dx.hypot(dy) < 34.0 && !(y > 70 && (y / 6) % 2 == 1);
            let (r, g, bl) = if sun {
                (lerp(255.0, 255.0, t), lerp(214.0, 94.0, (y as f32 - 36.0) / 68.0), lerp(102.0, 120.0, t))
            } else {
                (lerp(44.0, 196.0, t), lerp(24.0, 64.0, t), lerp(92.0, 110.0, t))
            };
            b.extend_from_slice(&[bl, g, r]);
        }
    }
    b
}

fn showcase_inner(out: &Path, file: &Path) -> Result<bool> {
    let bad = |e: String| windows::core::Error::new(E_FAIL, e);
    let _ = std::fs::create_dir_all(out);
    let json = std::fs::read_to_string(file).map_err(|e| bad(format!("{}: {e}", file.display())))?;
    let sc = Showcase::parse(&json).map_err(bad)?;
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
    let off = Offscreen {
        wic: unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)? },
        d2d: unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? },
    };
    let painter = Painter::new()?;
    let mut glyphs = GlyphCheck::new(&painter);
    let dark = Theme::dark();
    let art = Art::new()?.uri(&showcase_art());
    // Plugin icons go through the host's own loader (size cap, refused elements) from a folder.
    let icons = out.join("icons");
    let world = sc
        .world(art, |id, svg| {
            let dir = icons.join(id);
            std::fs::create_dir_all(&dir).ok()?;
            std::fs::write(dir.join(crate::host::ICON_FILE), svg).ok()?;
            crate::host::load_icon(&dir)
        })
        .map_err(bad)?;
    let local: Box<dyn LocalFormat> = match &sc.clock_locale {
        Some(l) => Box::new(WinFormat::fixed(l)),
        None => Box::new(Plain),
    };
    let mut all_ok = true;
    let mut cases = Vec::new();
    let mut frames = HashMap::new();
    for shot in &sc.shots {
        let (surface, frame) = sc.compose(&world, shot, &dark, &painter, local.as_ref()).map_err(bad)?;
        for dpi in [96u32, 144] {
            let (ok, row) = check_frame(&off, &painter, &mut glyphs, (&format!("{}@{dpi}", shot.name), dpi, &dark), &frame, out)?;
            all_ok &= ok;
            cases.push(row);
        }
        frames.insert(shot.name.as_str(), (surface, frame));
    }
    let mut animations = Vec::new();
    for a in &sc.animations {
        let steps: Vec<&(Surface, Frame)> = a.steps.iter().filter_map(|(shot, _)| frames.get(shot.as_str())).collect();
        let targets: Vec<(Shape, u32)> = steps.iter().zip(&a.steps).map(|((u, f), (_, hold))| (target_shape(a.style, *u, f.w, f.h, f.radius), *hold)).collect();
        let (cw, ch) = canvas_dips();
        let s = a.dpi as f32 / 96.0;
        let (w, h) = ((cw * s).ceil() as u32, (ch * s).ceil() as u32);
        let mut list = Vec::new();
        for (i, f) in sequence(&targets, a.fps).iter().enumerate() {
            let frame = &steps[f.step].1;
            let (l, t, _, _) = shape_rect_dips(f.shape, a.style);
            let body = Body { x: l, y: t, shape: f.shape, style: a.style };
            let origin = ((cw - frame.w) / 2.0, top_margin(a.style));
            let bmp = off.render(w, h, a.dpi, |rt, brush| painter.draw(rt, brush, frame, &dark, origin, Some(body), f.alpha))?;
            let name = format!("anim-{}-{i:03}.png", a.name);
            save_png(&off.wic, &bmp, &out.join(&name))?;
            list.push(json!({"file": name, "ms": f.ms, "shot": a.steps[f.step].0, "alpha": (f.alpha * 1000.0).round() / 1000.0,
                             "shape": [f.shape.w, f.shape.h, f.shape.r, f.shape.flare]}));
        }
        animations.push(json!({"name": a.name, "style": a.style, "dpi": a.dpi, "fps": a.fps, "canvas_px": [w, h], "frames": list}));
    }
    let failed: Vec<&str> = cases.iter().filter(|r| r["pass"] == false).filter_map(|r| r["name"].as_str()).collect();
    let report = json!({
        "result": if all_ok { "PASS" } else { "FAIL" },
        "showcase": file.file_name().map(|n| n.to_string_lossy().into_owned()),
        "cases_failed": failed,
        "cases": cases,
        "animations": animations,
    });
    let _ = std::fs::write(out.join("showcase.json"), serde_json::to_string_pretty(&report).unwrap_or_default() + "\n");
    Ok(all_ok)
}

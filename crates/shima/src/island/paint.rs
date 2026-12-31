//! Paints a `shima_core::layout::Frame` with Direct2D/DirectWrite and measures text for the core
//! layout with the same DirectWrite formats, so what the layout reserved is what gets drawn.
//! Icons are Segoe Fluent Icons glyphs (a Windows 11 system font; never bundled) and plugins'
//! monochrome SVGs (Direct2D's SVG renderer, `ID2D1DeviceContext5`), tinted through an opacity
//! mask.

use super::render::wide;
use crate::model::{Seg, Shape, Style, body_radius, notch_outline};
use shima_core::layout::{Font, Frame, Measured, Prim, Rect, TextMeasure};
use shima_core::theme::{Rgba, Theme};
use shima_core::validate::{MAX_IMAGE_PX, decode_image_src};
use shima_core::view::{Align, ImageShape, Tone, Weight};
use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::core::{Error, Interface, PCWSTR, Result, w};
use windows_numerics::{Matrix3x2, Vector2};

pub const TEXT_FAMILY: &str = "Segoe UI";
/// Always present on Windows 11 (the only target); unknown names already map to `Puzzle`.
pub const ICON_FAMILY: &str = "Segoe Fluent Icons";
const LOCALE: &str = "es-pe";

pub fn color(c: Rgba) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: c.r, g: c.g, b: c.b, a: c.a }
}

fn d2d(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F { left: r.x, top: r.y, right: r.right(), bottom: r.bottom() }
}

fn dwrite_weight(w: Weight) -> DWRITE_FONT_WEIGHT {
    match w {
        Weight::Regular => DWRITE_FONT_WEIGHT_NORMAL,
        Weight::Medium => DWRITE_FONT_WEIGHT_MEDIUM,
        Weight::Semibold => DWRITE_FONT_WEIGHT_SEMI_BOLD,
        Weight::Bold => DWRITE_FONT_WEIGHT_BOLD,
    }
}

/// First regular face of `family` in `fonts`, if installed.
pub fn find_font(fonts: &IDWriteFontCollection, family: &str) -> Option<IDWriteFont> {
    let name = wide(family);
    let (mut index, mut exists) = (0u32, windows::core::BOOL(0));
    unsafe {
        fonts.FindFamilyName(PCWSTR(name.as_ptr()), &mut index, &mut exists).ok()?;
        if !exists.as_bool() {
            return None;
        }
        fonts.GetFontFamily(index).and_then(|f| f.GetFirstMatchingFont(DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL)).ok()
    }
}

struct Format {
    format: IDWriteTextFormat,
    ellipsis: IDWriteInlineObject,
}

/// Decoded images and drawn SVG masks of one render target. D2D bitmaps belong to the target
/// that made them, so a new target (another offscreen pass, a recreated device) starts an empty
/// cache.
struct Bitmaps {
    rt: ID2D1RenderTarget,
    /// Hash of `src` (or SVG bytes + size) -> bitmap (`None` = undecodable, so it isn't retried
    /// every frame).
    by_src: HashMap<u64, Option<ID2D1Bitmap>>,
}

/// Where the island's body goes (DIPs: its top-left corner), its shape and style; `None` in
/// [`Painter::draw`] paints only the content.
#[derive(Clone, Copy, Debug)]
pub struct Body {
    pub x: f32,
    pub y: f32,
    pub shape: Shape,
    pub style: Style,
}

const MAX_CACHED_IMAGES: usize = 64;

pub struct Painter {
    dw: IDWriteFactory,
    pub fonts: IDWriteFontCollection,
    formats: RefCell<HashMap<(u32, Weight, bool), Format>>,
    /// Made on first use: most frames have no image or SVG (needs COM on this thread).
    wic: RefCell<Option<IWICImagingFactory>>,
    bitmaps: RefCell<Option<Bitmaps>>,
    /// Keyed so a plugin can't craft `src` collisions.
    src_hasher: RandomState,
    /// Round caps of ring arcs: a factory resource, made once per factory.
    round_caps: RefCell<Option<(ID2D1Factory, ID2D1StrokeStyle)>>,
    /// The last notch silhouettes (factory resources too), keyed by shape and position: content
    /// animating under a still shape redraws every frame. Two, for high contrast's outer and inner.
    notch_paths: RefCell<Vec<(ID2D1Factory, NotchKey, ID2D1PathGeometry)>>,
}

type NotchKey = [u32; 6];
const NOTCH_PATHS: usize = 2;

impl Painter {
    pub fn new() -> Result<Self> {
        unsafe {
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut fonts = None;
            dw.GetSystemFontCollection(&mut fonts, false)?;
            let fonts = fonts.ok_or_else(|| Error::from_hresult(E_FAIL))?;
            Ok(Self {
                dw,
                fonts,
                formats: RefCell::new(HashMap::new()),
                wic: RefCell::new(None),
                bitmaps: RefCell::new(None),
                src_hasher: RandomState::new(),
                round_caps: RefCell::new(None),
                notch_paths: RefCell::new(Vec::with_capacity(NOTCH_PATHS)),
            })
        }
    }

    fn format(&self, size: f32, weight: Weight, icon: bool) -> Result<(IDWriteTextFormat, IDWriteInlineObject)> {
        let key = (size.to_bits(), weight, icon);
        if let Some(f) = self.formats.borrow().get(&key) {
            return Ok((f.format.clone(), f.ellipsis.clone()));
        }
        let family = wide(if icon { ICON_FAMILY } else { TEXT_FAMILY });
        let locale = wide(LOCALE);
        unsafe {
            let format = self.dw.CreateTextFormat(
                PCWSTR(family.as_ptr()),
                None,
                dwrite_weight(weight),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                PCWSTR(locale.as_ptr()),
            )?;
            if icon {
                format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
                format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            }
            let ellipsis = self.dw.CreateEllipsisTrimmingSign(&format)?;
            self.formats.borrow_mut().insert(key, Format { format: format.clone(), ellipsis: ellipsis.clone() });
            Ok((format, ellipsis))
        }
    }

    /// Text layout trimmed with an ellipsis at the box edge (and at the last line when wrapping).
    pub fn text_layout(&self, text: &str, font: Font, w: f32, h: f32, wrap: bool, align: Align) -> Result<IDWriteTextLayout> {
        let (format, ellipsis) = self.format(font.size, font.weight, false)?;
        let s: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let l = self.dw.CreateTextLayout(&s, &format, w.max(1.0), h.max(1.0))?;
            l.SetWordWrapping(if wrap { DWRITE_WORD_WRAPPING_WRAP } else { DWRITE_WORD_WRAPPING_NO_WRAP })?;
            l.SetTextAlignment(match align {
                Align::Start => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::End => DWRITE_TEXT_ALIGNMENT_TRAILING,
            })?;
            let trimming = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
            l.SetTrimming(&trimming, &ellipsis)?;
            // Japanese text (it has kana): the font fallback then gives its kanji Japanese glyph forms.
            if shima_core::lyrics::has_kana(text) {
                l.SetLocaleName(w!("ja-JP"), DWRITE_TEXT_RANGE { startPosition: 0, length: s.len() as u32 })?;
            }
            Ok(l)
        }
    }

    /// Metrics of `text` in one unbounded line (`wrap = false`) or wrapped at `w`.
    pub fn metrics(&self, text: &str, font: Font, w: f32, wrap: bool) -> Result<DWRITE_TEXT_METRICS> {
        let w = if wrap { w } else { 1.0e6 };
        let l = self.text_layout(text, font, w, 1.0e6, wrap, Align::Start)?;
        let mut m = DWRITE_TEXT_METRICS::default();
        unsafe { l.GetMetrics(&mut m)? };
        Ok(m)
    }

    /// Paint `frame` with its top-left corner at `origin` (DIPs), its content at `alpha`. `body`
    /// also paints the island's body (the animated shape) and clips the content to it; without it
    /// only the content is drawn, unclipped (the selftest uses that to catch content escaping its
    /// slots).
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        rt: &ID2D1RenderTarget,
        brush: &ID2D1SolidColorBrush,
        frame: &Frame,
        theme: &Theme,
        origin: (f32, f32),
        body: Option<Body>,
        alpha: f32,
    ) -> Result<()> {
        let (ox, oy) = origin;
        unsafe {
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            if let Some(b) = body {
                let s = b.shape;
                let rect = D2D_RECT_F { left: b.x, top: b.y, right: b.x + s.w, bottom: b.y + s.h };
                match b.style {
                    Style::Island => {
                        let r = body_radius(s);
                        brush.SetColor(&color(theme.bg));
                        rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: r, radiusY: r }, brush);
                        let i = theme.rim_w / 2.0;
                        let inner = D2D_RECT_F { left: rect.left + i, top: rect.top + i, right: rect.right - i, bottom: rect.bottom - i };
                        brush.SetColor(&color(theme.rim));
                        rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: inner, radiusX: r - i, radiusY: r - i }, brush, theme.rim_w, None);
                    }
                    Style::Notch if theme.hc => {
                        // High contrast outlines the sides and the bottom (never the top: it is the
                        // monitor's edge): the body in the rim colour, then the body inset by the
                        // rim on those sides, its flares widened to meet the outer ones.
                        let w = theme.rim_w;
                        self.fill_notch(rt, brush, s, (b.x, b.y), theme.rim)?;
                        let inner = Shape { w: s.w - 2.0 * w, h: s.h - w, r: (s.r - w).max(0.0), flare: s.flare + w };
                        self.fill_notch(rt, brush, inner, (b.x + w, b.y), theme.bg)?;
                    }
                    // No rim: against the wallpaper the body reads by contrast, against a dark
                    // app it melts into the edge like a hardware notch.
                    Style::Notch => self.fill_notch(rt, brush, s, (b.x, b.y), theme.bg)?,
                }
                rt.PushAxisAlignedClip(&rect, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            }
            rt.SetTransform(&Matrix3x2::translation(ox, oy));
        }
        let result = frame.prims.iter().try_for_each(|p| self.prim(rt, brush, p, theme, alpha));
        unsafe {
            rt.SetTransform(&Matrix3x2::identity());
            if body.is_some() {
                rt.PopAxisAlignedClip();
            }
        }
        result
    }

    fn prim(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, p: &Prim, theme: &Theme, alpha: f32) -> Result<()> {
        let color = |c: Rgba| color(c.alpha(alpha));
        unsafe {
            match p {
                Prim::Fill { rect, radius, color: c } => {
                    brush.SetColor(&color(*c));
                    if *radius > 0.0 {
                        rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: d2d(*rect), radiusX: *radius, radiusY: *radius }, brush);
                    } else {
                        rt.FillRectangle(&d2d(*rect), brush);
                    }
                }
                Prim::Circle { cx, cy, r, color: c } => {
                    brush.SetColor(&color(*c));
                    rt.FillEllipse(&D2D1_ELLIPSE { point: Vector2 { X: *cx, Y: *cy }, radiusX: *r, radiusY: *r }, brush);
                }
                Prim::Arc { cx, cy, r, width, from, sweep, color: c } => {
                    brush.SetColor(&color(*c));
                    if *sweep >= 0.999 {
                        rt.DrawEllipse(&D2D1_ELLIPSE { point: Vector2 { X: *cx, Y: *cy }, radiusX: *r, radiusY: *r }, brush, *width, None);
                    } else {
                        self.arc(rt, brush, (*cx, *cy, *r, *width), *from, *sweep)?;
                    }
                }
                Prim::Text { rect, text, font, align, max_lines, color: c, .. } => {
                    let l = self.text_layout(text, *font, rect.w, rect.h, *max_lines > 1, *align)?;
                    brush.SetColor(&color(*c));
                    rt.DrawTextLayout(Vector2 { X: rect.x, Y: rect.y }, &l, brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
                }
                Prim::Glyph { rect, cp, size, color: c, .. } => {
                    let (format, _) = self.format(*size, Weight::Regular, true)?;
                    let ch: Vec<u16> = char::from_u32(*cp).map(|c| c.encode_utf16(&mut [0; 2]).to_vec()).unwrap_or_default();
                    brush.SetColor(&color(*c));
                    rt.DrawText(&ch, &format, &d2d(*rect), brush, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
                }
                Prim::Image { rect, src, shape } => {
                    if self.image(rt, src, *rect, *shape, alpha).is_err() {
                        // A `plugin://` file still loading or unusable: the generic glyph on a plate.
                        brush.SetColor(&color(theme.fill(Tone::Neutral)));
                        rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: d2d(*rect), radiusX: 4.0, radiusY: 4.0 }, brush);
                        let (format, _) = self.format((rect.h * 0.6).max(1.0), Weight::Regular, true)?;
                        let ch: Vec<u16> = char::from_u32(shima_core::icons::FALLBACK).map(|c| c.encode_utf16(&mut [0; 2]).to_vec()).unwrap_or_default();
                        brush.SetColor(&color(theme.secondary));
                        rt.DrawText(&ch, &format, &d2d(*rect), brush, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
                    }
                }
                Prim::Stroke { rect, radius, width, color: c } => {
                    let i = width / 2.0;
                    let inner = D2D_RECT_F { left: rect.x + i, top: rect.y + i, right: rect.right() - i, bottom: rect.bottom() - i };
                    brush.SetColor(&color(*c));
                    rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: inner, radiusX: radius - i, radiusY: radius - i }, brush, *width, None);
                }
                Prim::Svg { rect, svg, color: c, .. } => {
                    brush.SetColor(&color(*c));
                    if self.svg(rt, brush, svg, *rect).is_err() {
                        // Not an SVG Direct2D can draw: the plugin gets the generic glyph.
                        let (format, _) = self.format(rect.h, Weight::Regular, true)?;
                        let ch: Vec<u16> = char::from_u32(shima_core::icons::FALLBACK).map(|c| c.encode_utf16(&mut [0; 2]).to_vec()).unwrap_or_default();
                        rt.DrawText(&ch, &format, &d2d(*rect), brush, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
                    }
                }
            }
        }
        Ok(())
    }

    /// Clockwise arc from `from` for `sweep` turns, starting at 12 o'clock, round caps.
    fn arc(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, (cx, cy, r, width): (f32, f32, f32, f32), from: f32, sweep: f32) -> Result<()> {
        let tau = std::f32::consts::TAU;
        let at = |turns: f32| {
            let a = turns * tau - tau / 4.0;
            Vector2 { X: cx + r * a.cos(), Y: cy + r * a.sin() }
        };
        unsafe {
            let factory = rt.GetFactory()?;
            let path = factory.CreatePathGeometry()?;
            let sink = path.Open()?;
            sink.BeginFigure(at(from), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: at(from + sweep),
                size: D2D_SIZE_F { width: r, height: r },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: if sweep > 0.5 { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL },
            });
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            sink.Close()?;
            rt.DrawGeometry(&path, brush, width, &self.round_caps(&factory)?);
        }
        Ok(())
    }

    /// Fill the notch silhouette ([`notch_outline`]) of `s` with its body's top-left at `at`.
    fn fill_notch(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, s: Shape, at: (f32, f32), fill: Rgba) -> Result<()> {
        let path = self.notch_path(&unsafe { rt.GetFactory()? }, s, at)?;
        unsafe {
            brush.SetColor(&color(fill));
            rt.FillGeometry(&path, brush, None);
        }
        Ok(())
    }

    fn notch_path(&self, factory: &ID2D1Factory, s: Shape, at: (f32, f32)) -> Result<ID2D1PathGeometry> {
        let key = [s.w, s.h, s.r, s.flare, at.0, at.1].map(f32::to_bits);
        let mut cached = self.notch_paths.borrow_mut();
        if let Some((_, _, path)) = cached.iter().find(|(f, k, _)| f.as_raw() == factory.as_raw() && *k == key) {
            return Ok(path.clone());
        }
        let ((x0, y0), segs) = notch_outline(s, at.0, at.1);
        let v = |x: f32, y: f32| Vector2 { X: x, Y: y };
        unsafe {
            let path = factory.CreatePathGeometry()?;
            let sink = path.Open()?;
            sink.BeginFigure(v(x0, y0), D2D1_FIGURE_BEGIN_FILLED);
            for seg in segs {
                match seg {
                    Seg::Line(x, y) => sink.AddLine(v(x, y)),
                    Seg::Arc { x, y, r, cw } => sink.AddArc(&D2D1_ARC_SEGMENT {
                        point: v(x, y),
                        size: D2D_SIZE_F { width: r, height: r },
                        rotationAngle: 0.0,
                        sweepDirection: if cw { D2D1_SWEEP_DIRECTION_CLOCKWISE } else { D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE },
                        arcSize: D2D1_ARC_SIZE_SMALL,
                    }),
                }
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            sink.Close()?;
            if cached.len() == NOTCH_PATHS {
                cached.remove(0);
            }
            cached.push((factory.clone(), key, path.clone()));
            Ok(path)
        }
    }

    fn round_caps(&self, factory: &ID2D1Factory) -> Result<ID2D1StrokeStyle> {
        let mut cached = self.round_caps.borrow_mut();
        if let Some((f, style)) = cached.as_ref()
            && f.as_raw() == factory.as_raw()
        {
            return Ok(style.clone());
        }
        let round = D2D1_STROKE_STYLE_PROPERTIES { startCap: D2D1_CAP_STYLE_ROUND, endCap: D2D1_CAP_STYLE_ROUND, ..Default::default() };
        let style = unsafe { factory.CreateStrokeStyle(&round, None)? };
        *cached = Some((factory.clone(), style.clone()));
        Ok(style)
    }

    fn wic(&self) -> Result<IWICImagingFactory> {
        let mut w = self.wic.borrow_mut();
        if w.is_none() {
            *w = Some(unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)? });
        }
        w.clone().ok_or_else(|| Error::from_hresult(E_FAIL))
    }

    /// `make`'s bitmap for `rt`, made once per target and key (see [`Bitmaps`]).
    fn cached(&self, rt: &ID2D1RenderTarget, key: u64, make: impl FnOnce() -> Result<ID2D1Bitmap>) -> Option<ID2D1Bitmap> {
        let mut cache = self.bitmaps.borrow_mut();
        if cache.as_ref().is_none_or(|c| c.rt.as_raw() != rt.as_raw()) {
            *cache = Some(Bitmaps { rt: rt.clone(), by_src: HashMap::new() });
        }
        let c = cache.as_mut()?;
        if let Some(b) = c.by_src.get(&key) {
            return b.clone();
        }
        if c.by_src.len() >= MAX_CACHED_IMAGES {
            c.by_src.clear();
        }
        let b = make().ok();
        c.by_src.insert(key, b.clone());
        b
    }

    /// A plugin SVG, drawn once per target and size into an offscreen bitmap whose alpha then
    /// masks `brush`: any colours in the file give way to the tone (monochrome by design).
    pub fn svg(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, svg: &[u8], rect: Rect) -> Result<()> {
        let key = self.src_hasher.hash_one((svg, rect.w.to_bits(), rect.h.to_bits()));
        let mask = self.cached(rt, key, || self.svg_mask(rt, svg, rect)).ok_or_else(|| Error::from_hresult(E_FAIL))?;
        unsafe {
            // FillOpacityMask only works on an aliased target.
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
            rt.FillOpacityMask(&mask, brush, D2D1_OPACITY_MASK_CONTENT_GRAPHICS, Some(&d2d(rect)), None);
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
        Ok(())
    }

    fn svg_mask(&self, rt: &ID2D1RenderTarget, svg: &[u8], rect: Rect) -> Result<ID2D1Bitmap> {
        let size = D2D_SIZE_F { width: rect.w, height: rect.h };
        unsafe {
            let target = rt.CreateCompatibleRenderTarget(Some(&size), None, None, D2D1_COMPATIBLE_RENDER_TARGET_OPTIONS_NONE)?;
            let dc: ID2D1DeviceContext5 = target.cast()?;
            let stream = self.wic()?.CreateStream()?;
            stream.InitializeFromMemory(svg)?;
            let doc = dc.CreateSvgDocument(&stream, size)?;
            target.BeginDraw();
            target.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
            dc.DrawSvgDocument(&doc);
            target.EndDraw(None, None)?;
            target.GetBitmap()
        }
    }

    /// PNG/JPEG bytes from the view (validated: [`decode_image_src`] only passes those two).
    fn decode(&self, rt: &ID2D1RenderTarget, src: &str) -> Result<ID2D1Bitmap> {
        let bytes = decode_image_src(src).ok().flatten().ok_or_else(|| Error::from_hresult(E_FAIL))?;
        let wic = self.wic()?;
        let (frame, _) = crate::imaging::first_frame(&wic, &bytes, MAX_IMAGE_PX)?;
        unsafe {
            let conv = wic.CreateFormatConverter()?;
            conv.Initialize(&frame, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
            rt.CreateBitmapFromWicBitmap(&conv, None)
        }
    }

    /// Paint a decoded image through a bitmap brush so the rounded/circle shapes clip it.
    fn image(&self, rt: &ID2D1RenderTarget, src: &str, rect: Rect, shape: ImageShape, alpha: f32) -> Result<()> {
        let bmp = self.cached(rt, self.src_hasher.hash_one(src), || self.decode(rt, src)).ok_or_else(|| Error::from_hresult(E_FAIL))?;
        unsafe {
            let size = bmp.GetSize();
            let bb = rt.CreateBitmapBrush(&bmp, None, None)?;
            bb.SetOpacity(alpha);
            bb.SetTransform(&Matrix3x2 { M11: rect.w / size.width, M12: 0.0, M21: 0.0, M22: rect.h / size.height, M31: rect.x, M32: rect.y });
            match shape {
                ImageShape::Square => rt.FillRectangle(&d2d(rect), &bb),
                ImageShape::Rounded => {
                    let r = rect.w * 0.2;
                    rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: d2d(rect), radiusX: r, radiusY: r }, &bb)
                }
                ImageShape::Circle => {
                    let c = Vector2 { X: rect.x + rect.w / 2.0, Y: rect.y + rect.h / 2.0 };
                    rt.FillEllipse(&D2D1_ELLIPSE { point: c, radiusX: rect.w / 2.0, radiusY: rect.h / 2.0 }, &bb)
                }
            }
        }
        Ok(())
    }
}

impl TextMeasure for Painter {
    fn measure(&self, text: &str, font: Font, max_w: f32, max_lines: u8) -> Measured {
        let wrap = max_lines > 1;
        match self.metrics(text, font, max_w, wrap) {
            Ok(m) => {
                let lines = m.lineCount.max(1);
                let visible = lines.min(max_lines.max(1) as u32);
                let line_h = m.height / lines as f32;
                Measured { w: m.width.min(max_w), h: line_h * visible as f32, truncated: m.width > max_w + 0.01 || lines > visible }
            }
            Err(_) => {
                let w = text.chars().count() as f32 * font.size * 0.6;
                Measured { w: w.min(max_w), h: (font.size * 1.33).ceil(), truncated: w > max_w }
            }
        }
    }
}

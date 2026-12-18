//! `shima.exe --selftest <out-dir>`: render offscreen (Direct2D on a WIC bitmap, no window, no
//! GPU) and write `selftest.json`; exit 0 only when every check passes.
//!
//! * `cases`: the F0 island states (collapsed / expanded / alert / mid-animation) with pixel probes.
//! * `matrix`: every `shima-core` fixture (one per component and per surface) at 96 and 144 DPI,
//!   laid out with DirectWrite metrics, with these checks:
//!   - `alpha_outside_shape`: painted pixels outside the rounded shape (+1 px antialiasing);
//!   - `outside_slots`: content pixels outside the layout's slots, from a second, unclipped
//!     content-only pass;
//!   - `text_overflow`: texts whose visible lines don't fit the height the layout gave them
//!     (`ellipsized` counts the ones DirectWrite trims with "…", which is allowed);
//!   - `min_contrast`: lowest text/glyph contrast against what is under it (>= 4.5);
//!   - `missing_glyphs`: characters no installed UI font has (they would draw as boxes).
//!
//! Modeled after oyenza-studio's `--selftest` PNG matrix (MIT, see THIRD-PARTY-NOTICES.md).

use super::paint::{find_font, Painter, ICON_FAMILY, TEXT_FAMILY};
use super::render::{draw, pcwstr, wide, Fonts, Scene};
use crate::model::{canvas_px, shape_rect_dips, Island, Mode};
use serde_json::{json, Value};
use shima_core::fixtures::{all, compose, Fixture};
use shima_core::layout::{Frame, Prim, Rect};
use shima_core::theme::{Rgba, Theme, MIN_CONTRAST};
use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;
use windows::core::Result;
use windows::Win32::Foundation::{E_FAIL, GENERIC_WRITE};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::IDWriteFont;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::UI::ViewManagement::{UIColorType, UISettings};

/// Fonts DirectWrite falls back to for UI text (Latin, symbols, emoji, Japanese, Chinese, Korean).
const FALLBACK_FAMILIES: [&str; 8] =
    ["Segoe UI", "Segoe UI Symbol", "Segoe UI Emoji", "Yu Gothic UI", "Meiryo UI", "Microsoft YaHei UI", "Malgun Gothic", "Segoe UI Historic"];
/// Room around each surface in the matrix PNGs (DIPs), so overdraw would show up.
const MARGIN: f32 = 8.0;

struct Case {
    name: String,
    dpi: u32,
    scene: Scene,
}

fn f0_cases() -> Vec<Case> {
    let clock = String::from("12:34");
    let mut v = Vec::new();
    for dpi in [96u32, 144] {
        for m in [Mode::Collapsed, Mode::Expanded, Mode::Alert] {
            v.push(Case {
                name: format!("{}@{}", m.as_str(), dpi),
                dpi,
                scene: Scene { shape: m.shape(), mode: m, content_alpha: 1.0, clock: clock.clone() },
            });
        }
        // An animation frame 80 ms into collapsed -> expanded (spring mid-flight).
        let mut i = Island::new();
        i.set_mode(Mode::Expanded);
        for _ in 0..5 {
            i.morph.step(1.0 / 60.0);
        }
        v.push(Case {
            name: format!("expanding-80ms@{dpi}"),
            dpi,
            scene: Scene { shape: i.morph.shape(), mode: Mode::Expanded, content_alpha: i.morph.closeness(i.from), clock: clock.clone() },
        });
    }
    v
}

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

fn f0_case(off: &Offscreen, fonts: &Fonts, c: &Case, out: &Path) -> Result<(bool, Value)> {
    let (w, h) = canvas_px(c.dpi);
    let s = c.dpi as f32 / 96.0;
    let t0 = Instant::now();
    let bmp = off.render(w as u32, h as u32, c.dpi, |rt, brush| {
        draw(rt, brush, fonts, &c.scene);
        Ok(())
    })?;
    let render_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let (l, t, r, b) = shape_rect_dips(c.scene.shape);
    let px = |v: f32| (v * s).round() as u32;
    let (pl, pt, pr, pb) = (px(l), px(t), px(r), px(b));
    let pixels = Pixels::read(&bmp)?;
    let centre = pixels.alpha((pl + pr) / 2, (pt + pb) / 2);
    let outside = pixels.alpha(1, h as u32 - 2);
    let corner = pixels.alpha(pl + 1, pt + 1);
    let ok = centre == 255 && outside == 0 && corner < 64;
    let file = format!("{}.png", c.name.replace('@', "-"));
    save_png(&off.wic, &bmp, &out.join(&file))?;
    Ok((
        ok,
        json!({"name": c.name, "file": file, "dpi": c.dpi, "canvas_px": [w, h], "shape_rect_px": [pl, pt, pr, pb],
               "render_ms": (render_ms * 100.0).round() / 100.0, "centre_alpha": centre, "outside_alpha": outside,
               "corner_alpha": corner, "pass": ok}),
    ))
}

struct MatrixCase<'a> {
    name: String,
    fixture: &'a Fixture,
    dpi: u32,
    theme: Theme,
}

fn matrix_case(off: &Offscreen, painter: &Painter, glyphs: &mut GlyphCheck, c: &MatrixCase, out: &Path) -> Result<(bool, Value)> {
    let fail = |e: String| windows::core::Error::new(E_FAIL, format!("{}: {e}", c.name));
    let t0 = Instant::now();
    let frame = compose(c.fixture, &c.theme, painter).map_err(fail)?;
    let layout_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let s = c.dpi as f32 / 96.0;
    let w = ((frame.w + 2.0 * MARGIN) * s).ceil() as u32;
    let h = ((frame.h + 2.0 * MARGIN) * s).ceil() as u32;
    let t0 = Instant::now();
    let full = off.render(w, h, c.dpi, |rt, brush| painter.draw(rt, brush, &frame, &c.theme, (MARGIN, MARGIN), true))?;
    let render_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let content = off.render(w, h, c.dpi, |rt, brush| painter.draw(rt, brush, &frame, &c.theme, (MARGIN, MARGIN), false))?;
    let px = 1.0 / s;
    let alpha_outside = Pixels::read(&full)?.count_outside(s, MARGIN, |x, y| in_round_rect(x, y, frame.w, frame.h, frame.radius, px));
    let outside_slots = Pixels::read(&content)?.count_outside(s, MARGIN, |x, y| frame.slots.iter().any(|r| in_rect(x, y, r, px)));
    let texts = check_texts(painter, &frame);
    let missing = glyphs.missing(&frame);
    let contrast = frame.min_contrast();
    let ok = alpha_outside == 0 && outside_slots == 0 && texts.overflow == 0 && missing == 0 && contrast >= MIN_CONTRAST && !frame.overflow;
    let file = format!("{}.png", c.name.replace('@', "-"));
    save_png(&off.wic, &full, &out.join(&file))?;
    let contrast = if contrast.is_finite() { (contrast * 100.0).round() / 100.0 } else { 0.0 };
    Ok((
        ok,
        json!({"name": c.name, "file": file, "dpi": c.dpi, "surface_dip": [frame.w, frame.h], "png_px": [w, h],
               "layout_ms": (layout_ms * 100.0).round() / 100.0, "render_ms": (render_ms * 100.0).round() / 100.0,
               "alpha_outside_shape": alpha_outside, "outside_slots": outside_slots, "texts": texts.texts,
               "ellipsized": texts.ellipsized, "text_overflow": texts.overflow, "min_contrast": contrast,
               "missing_glyphs": missing, "layout_overflow": frame.overflow, "next_change_ms": frame.next_change,
               "accent": hex(c.theme.accent), "pass": ok}),
    ))
}

fn run_inner(out: &Path) -> Result<bool> {
    let _ = std::fs::create_dir_all(out);
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
    let off = Offscreen {
        wic: unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)? },
        d2d: unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? },
    };
    let mut all_ok = true;

    let fonts = Fonts::new()?;
    let mut f0 = Vec::new();
    for c in f0_cases() {
        let (ok, row) = f0_case(&off, &fonts, &c, out)?;
        all_ok &= ok;
        f0.push(row);
    }

    let painter = Painter::new(off.wic.clone())?;
    let mut glyphs = GlyphCheck::new(&painter);
    let accent = system_accent();
    let fixtures = all().map_err(|e| windows::core::Error::new(E_FAIL, e))?;
    let mut cases = Vec::new();
    for (name, fx) in &fixtures {
        for dpi in [96u32, 144] {
            cases.push(MatrixCase { name: format!("{name}@{dpi}"), fixture: fx, dpi, theme: Theme::dark() });
        }
    }
    if let (Some(a), Some((_, fx))) = (accent, fixtures.iter().find(|(n, _)| n == "component-button")) {
        cases.push(MatrixCase { name: "component-button-system-accent@96".into(), fixture: fx, dpi: 96, theme: Theme::dark().with_accent(a) });
    }
    let mut matrix = Vec::new();
    for c in &cases {
        let (ok, row) = matrix_case(&off, &painter, &mut glyphs, c, out)?;
        all_ok &= ok;
        matrix.push(row);
    }
    let failed: Vec<&str> = matrix.iter().filter(|r| r["pass"] == false).filter_map(|r| r["name"].as_str()).collect();
    let report = json!({
        "result": if all_ok { "PASS" } else { "FAIL" },
        "text_font": TEXT_FAMILY,
        "icon_font": ICON_FAMILY,
        "icon_font_installed": glyphs.icon.is_some(),
        "system_accent": accent.map(hex),
        "matrix_failed": failed,
        "cases": f0,
        "matrix": matrix,
    });
    let _ = std::fs::write(out.join("selftest.json"), serde_json::to_string_pretty(&report).unwrap_or_default() + "\n");
    Ok(all_ok)
}

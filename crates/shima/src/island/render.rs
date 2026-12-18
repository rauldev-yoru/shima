//! Direct2D/DirectWrite drawing of the island, shared by the live window (D3D11 + DXGI
//! swap chain shown through DirectComposition) and `--selftest` (WIC bitmap, no window).
//!
//! The GPU set-up follows the approach of oyenza-studio's `poni` crate (MIT, see
//! THIRD-PARTY-NOTICES.md): Direct3D 11 BGRA device (WARP by default, hardware on request), a
//! premultiplied flip-model swap chain created for composition, one DirectComposition visual on
//! the window. Frames are only drawn on state change or while an animation runs.

use super::paint::color;
use crate::model::{shape_rect_dips, D3dDriver, Mode, Shape};
use shima_core::theme::{Rgba, Theme};
use windows::core::{w, Interface, Result, PCWSTR};
use windows::Win32::Foundation::{D2DERR_RECREATE_TARGET, E_FAIL, HMODULE, HWND};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

/// What one frame shows.
#[derive(Clone, Debug)]
pub struct Scene {
    pub shape: Shape,
    pub mode: Mode,
    /// 0..1 opacity of the mode's content (fades in as the shape reaches its target).
    pub content_alpha: f32,
    pub clock: String,
}

/// Device-independent drawing resources (DirectWrite text formats).
pub struct Fonts {
    pub clock_small: IDWriteTextFormat,
    pub clock_big: IDWriteTextFormat,
    pub body: IDWriteTextFormat,
    pub body_right: IDWriteTextFormat,
    pub title: IDWriteTextFormat,
}

fn format(dw: &IDWriteFactory, size: f32, weight: DWRITE_FONT_WEIGHT, align: DWRITE_TEXT_ALIGNMENT) -> Result<IDWriteTextFormat> {
    unsafe {
        let f = dw.CreateTextFormat(
            w!("Segoe UI"),
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!("es-pe"),
        )?;
        f.SetTextAlignment(align)?;
        f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        Ok(f)
    }
}

impl Fonts {
    pub fn new() -> Result<Self> {
        let dw: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        Ok(Self {
            clock_small: format(&dw, 13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING)?,
            clock_big: format(&dw, 26.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING)?,
            body: format(&dw, 13.0, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING)?,
            body_right: format(&dw, 13.0, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_TRAILING)?,
            title: format(&dw, 14.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING)?,
        })
    }
}

fn rect(l: f32, t: f32, r: f32, b: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: l, top: t, right: r, bottom: b }
}

fn text(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &IDWriteTextFormat, s: &str, r: D2D_RECT_F, c: Rgba, a: f32) {
    let wide: Vec<u16> = s.encode_utf16().collect();
    unsafe {
        brush.SetColor(&color(c.alpha(a)));
        rt.DrawText(&wide, f, &r, brush, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
    }
}

fn dot(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, x: f32, y: f32, radius: f32, c: Rgba, a: f32) {
    unsafe {
        brush.SetColor(&color(c.alpha(a)));
        rt.FillEllipse(&D2D1_ELLIPSE { point: windows_numerics::Vector2 { X: x, Y: y }, radiusX: radius, radiusY: radius }, brush);
    }
}

/// Draw `scene` onto `rt` (coordinates in DIPs; the target's DPI does the scaling).
/// The target must be cleared by the caller's BeginDraw/EndDraw pair; this clears to transparent.
pub fn draw(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, fonts: &Fonts, scene: &Scene) {
    let th = Theme::dark();
    let s = scene.shape;
    let (l, t, r, b) = shape_rect_dips(s);
    let rad = s.r.min(s.w / 2.0).min(s.h / 2.0);
    let a = scene.content_alpha;
    unsafe {
        rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        rt.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
        let rr = D2D1_ROUNDED_RECT { rect: rect(l, t, r, b), radiusX: rad, radiusY: rad };
        brush.SetColor(&color(th.bg));
        rt.FillRoundedRectangle(&rr, brush);
        let inner = D2D1_ROUNDED_RECT { rect: rect(l + 0.5, t + 0.5, r - 0.5, b - 0.5), radiusX: rad - 0.5, radiusY: rad - 0.5 };
        brush.SetColor(&color(th.rim));
        rt.DrawRoundedRectangle(&inner, brush, 1.0, None);
        rt.PushAxisAlignedClip(&rect(l + 2.0, t + 2.0, r - 2.0, b - 2.0), D2D1_ANTIALIAS_MODE_ALIASED);
    }
    let pad = (rad * 0.75).clamp(12.0, 20.0);
    match scene.mode {
        Mode::Collapsed => {
            text(rt, brush, &fonts.clock_small, &scene.clock, rect(l + pad, t, r - pad - 14.0, b), th.text, a);
            dot(rt, brush, r - pad - 4.0, (t + b) / 2.0, 4.0, th.ok, a);
        }
        Mode::Alert => {
            dot(rt, brush, l + pad + 5.0, (t + b) / 2.0, 5.0, th.crit, a);
            text(rt, brush, &fonts.body, "Alerta de prueba · servicio caído", rect(l + pad + 18.0, t, r - pad - 48.0, b), th.text, a);
            text(rt, brush, &fonts.body_right, &scene.clock, rect(r - pad - 48.0, t, r - pad, b), th.secondary, a);
        }
        Mode::Expanded => {
            let row = |i: f32| t + 16.0 + i * 24.0;
            text(rt, brush, &fonts.clock_big, &scene.clock, rect(l + pad, t + 10.0, l + pad + 120.0, t + 48.0), th.text, a);
            dot(rt, brush, r - pad - 92.0, t + 29.0, 4.0, th.ok, a);
            text(rt, brush, &fonts.body, "Todo en orden", rect(r - pad - 84.0, t + 18.0, r - pad, t + 40.0), th.secondary, a);
            text(rt, brush, &fonts.title, "Shima · F0", rect(l + pad, row(2.0), r - pad, row(2.0) + 20.0), th.text, a);
            text(rt, brush, &fonts.body, "Agentes: sin datos  ·  Homelab: sin datos", rect(l + pad, row(3.0), r - pad, row(3.0) + 20.0), th.secondary, a);
        }
    }
    unsafe { rt.PopAxisAlignedClip() };
}

// ---------------------------------------------------------------- GPU target (live window)

/// The device is gone (driver update, TDR, GPU switch): every D3D/D2D/DComp object has to be
/// recreated.
pub fn device_lost(e: &windows::core::Error) -> bool {
    [D2DERR_RECREATE_TARGET, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET].contains(&e.code())
}

/// D2D device context drawing into a composition swap chain shown on `hwnd` via DComp.
pub struct GpuTarget {
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
    dcomp: IDCompositionDevice,
    swap: IDXGISwapChain1,
    dc: ID2D1DeviceContext,
    brush: ID2D1SolidColorBrush,
    _d3d: ID3D11Device,
}

impl GpuTarget {
    pub fn new(hwnd: HWND, w: i32, h: i32, driver: D3dDriver) -> Result<Self> {
        unsafe {
            let ty = match driver {
                D3dDriver::Warp => D3D_DRIVER_TYPE_WARP,
                D3dDriver::Hardware => D3D_DRIVER_TYPE_HARDWARE,
            };
            let mut d3d = None;
            D3D11CreateDevice(None, ty, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut d3d), None, None)?;
            let d3d = d3d.ok_or_else(|| windows::core::Error::from_hresult(E_FAIL))?;
            let dxgi: IDXGIDevice = d3d.cast()?;
            let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dc = factory.CreateDevice(&dxgi)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let dxgi_factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w.max(1) as u32,
                Height: h.max(1) as u32,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                ..Default::default()
            };
            let swap = dxgi_factory.CreateSwapChainForComposition(&d3d, &desc, None)?;
            let dcomp: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
            let target = dcomp.CreateTargetForHwnd(hwnd, true)?;
            let visual = dcomp.CreateVisual()?;
            visual.SetContent(&swap)?;
            target.SetRoot(&visual)?;
            dcomp.Commit()?;
            let brush = dc.CreateSolidColorBrush(&color(Theme::dark().text), None)?;
            Ok(Self { _target: target, _visual: visual, dcomp, swap, dc, brush, _d3d: d3d })
        }
    }

    pub fn resize(&mut self, w: i32, h: i32) -> Result<()> {
        unsafe {
            self.dc.SetTarget(None::<&ID2D1Image>);
            self.swap.ResizeBuffers(0, w.max(1) as u32, h.max(1) as u32, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
            self.dcomp.Commit()?;
        }
        Ok(())
    }

    /// Draw and present one frame.
    pub fn render(&mut self, dpi: f32, fonts: &Fonts, scene: &Scene) -> Result<()> {
        unsafe {
            let surface: IDXGISurface = self.swap.GetBuffer(0)?;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: dpi,
                dpiY: dpi,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let bmp = self.dc.CreateBitmapFromDxgiSurface(&surface, Some(&props))?;
            self.dc.SetTarget(&bmp);
            self.dc.SetDpi(dpi, dpi);
            self.dc.BeginDraw();
            let rt: ID2D1RenderTarget = self.dc.cast()?;
            draw(&rt, &self.brush, fonts, scene);
            let r = self.dc.EndDraw(None, None);
            self.dc.SetTarget(None::<&ID2D1Image>);
            r?;
            self.swap.Present(1, DXGI_PRESENT(0)).ok()?;
        }
        Ok(())
    }
}

/// Wide, NUL-terminated.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub fn pcwstr(v: &[u16]) -> PCWSTR {
    PCWSTR(v.as_ptr())
}

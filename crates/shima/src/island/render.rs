//! The live window's GPU target: a D3D11 device, a DXGI swap chain shown through
//! DirectComposition, and a Direct2D device context the painter draws into.
//!
//! The GPU set-up follows the approach of oyenza-studio's `poni` crate (MIT, see
//! THIRD-PARTY-NOTICES.md): Direct3D 11 BGRA device (WARP by default, hardware on request), a
//! premultiplied flip-model swap chain created for composition, one DirectComposition visual on
//! the window. Frames are only drawn on state change or while an animation runs.

use super::paint::color;
use crate::model::D3dDriver;
use shima_core::theme::Theme;
use windows::Win32::Foundation::{D2DERR_RECREATE_TARGET, E_FAIL, HMODULE, HWND};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{Interface, PCWSTR, Result};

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

    /// Draw and present one frame: `paint` draws on the cleared target (DIPs at `dpi`).
    pub fn render(&mut self, dpi: f32, paint: impl FnOnce(&ID2D1RenderTarget, &ID2D1SolidColorBrush) -> Result<()>) -> Result<()> {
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
            rt.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
            let painted = paint(&rt, &self.brush);
            let r = self.dc.EndDraw(None, None);
            self.dc.SetTarget(None::<&ID2D1Image>);
            r?;
            painted?;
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

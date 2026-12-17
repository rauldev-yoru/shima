//! `shima.exe --selftest <out-dir>`: render every island state offscreen to PNG (Direct2D on a
//! WIC bitmap, no window, no GPU) and check a few pixels. Writes `selftest.json` with the
//! results and exits 0 only when every check passes. Modeled after oyenza-studio's
//! `--selftest` PNG matrix (MIT, see THIRD-PARTY-NOTICES.md).

use super::render::{draw, pcwstr, wide, Fonts, Scene};
use crate::model::{canvas_px, clock_text, shape_rect_dips, Island, Mode};
use std::path::Path;
use std::time::Instant;
use windows::core::Result;
use windows::Win32::Foundation::GENERIC_WRITE;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;

struct Case {
    name: String,
    dpi: u32,
    scene: Scene,
}

fn cases() -> Vec<Case> {
    let clock = clock_text(12, 34);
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
        let frame = frame.ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL))?;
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

/// Alpha of pixel (x, y) of a PBGRA bitmap.
fn alpha_at(bmp: &IWICBitmap, x: i32, y: i32) -> Result<u8> {
    unsafe {
        let rc = WICRect { X: x, Y: y, Width: 1, Height: 1 };
        let lock = bmp.Lock(&rc, WICBitmapLockRead.0 as u32)?;
        let mut size = 0u32;
        let mut ptr = std::ptr::null_mut();
        lock.GetDataPointer(&mut size, &mut ptr)?;
        Ok(if ptr.is_null() || size < 4 { 0 } else { *ptr.add(3) })
    }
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

fn run_inner(out: &Path) -> Result<bool> {
    let _ = std::fs::create_dir_all(out);
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
    let wic: IWICImagingFactory = unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)? };
    let d2d: ID2D1Factory = unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
    let fonts = Fonts::new()?;
    let mut all_ok = true;
    let mut rows = Vec::new();
    for c in cases() {
        let (w, h) = canvas_px(c.dpi);
        let s = c.dpi as f32 / 96.0;
        let t0 = Instant::now();
        let bmp = unsafe { wic.CreateBitmap(w as u32, h as u32, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)? };
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: c.dpi as f32,
            dpiY: c.dpi as f32,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let rt = unsafe { d2d.CreateWicBitmapRenderTarget(&bmp, &props)? };
        let brush = unsafe { rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 }, None)? };
        unsafe { rt.BeginDraw() };
        draw(&rt, &brush, &fonts, &c.scene);
        unsafe { rt.EndDraw(None, None)? };
        let render_ms = t0.elapsed().as_secs_f64() * 1000.0;
        drop(rt);
        let (l, t, r, b) = shape_rect_dips(c.scene.shape);
        let px = |v: f32| (v * s).round() as i32;
        let (pl, pt, pr, pb) = (px(l), px(t), px(r), px(b));
        let centre = alpha_at(&bmp, (pl + pr) / 2, (pt + pb) / 2)?;
        let outside = alpha_at(&bmp, 1, h - 2)?;
        let corner = alpha_at(&bmp, pl + 1, pt + 1)?;
        let ok = centre == 255 && outside == 0 && corner < 64;
        all_ok &= ok;
        let file = format!("{}.png", c.name.replace('@', "-"));
        save_png(&wic, &bmp, &out.join(&file))?;
        rows.push(format!(
            "{{\"name\":\"{}\",\"file\":\"{}\",\"dpi\":{},\"canvas_px\":[{},{}],\"shape_rect_px\":[{},{},{},{}],\"render_ms\":{:.2},\"centre_alpha\":{},\"outside_alpha\":{},\"corner_alpha\":{},\"pass\":{}}}",
            c.name, file, c.dpi, w, h, pl, pt, pr, pb, render_ms, centre, outside, corner, ok
        ));
    }
    let json = format!("{{\"result\":\"{}\",\"cases\":[\n  {}\n]}}\n", if all_ok { "PASS" } else { "FAIL" }, rows.join(",\n  "));
    let _ = std::fs::write(out.join("selftest.json"), json);
    Ok(all_ok)
}

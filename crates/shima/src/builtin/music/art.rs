//! Album art for the music built-in: the thumbnail an app hands to Windows (bytes from another
//! process) becomes a small JPEG `data:` URI the host can show twice (pill and page) inside one
//! view. Decoded by Windows' own codec for the container its magic bytes name
//! ([`crate::imaging`]), scaled so its short side is 96 px (48 DIP at 2x) and centre-cropped to a
//! square (video thumbnails are 16:9), then encoded at quality
//! 0.8 (lower while over [`MAX_ART_BYTES`]). Nothing is written to disk; results are cached by a
//! hash of the source bytes, so a re-read of the same thumbnail costs no decode.

use super::model::{MAX_ART_BYTES, MAX_WHOLE_PX, decodes_streaming};
use base64::Engine;
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
use std::sync::Arc;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::StructuredStorage::{IPropertyBag2, PROPBAG2};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, STATFLAG_NONAME, STREAM_SEEK_SET};
use windows::Win32::System::Variant::{VARIANT, VT_R4};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::{Result, w};

/// Side of the encoded picture, px.
pub const ART_PX: u32 = 96;
/// Thumbnails larger than this are not read at all.
pub const MAX_SOURCE_BYTES: u64 = 2 * 1024 * 1024;
/// A source picture past this side is refused before any scaling.
const MAX_SOURCE_PX: u32 = 4096;
/// Nor longer than this many times its short side (a strip is no cover, and its square would be
/// a sliver of it).
const MAX_ASPECT: u32 = 4;
const QUALITIES: [f32; 3] = [0.8, 0.6, 0.4];
const CACHED: usize = 8;

/// The WIC factory and the recent results, owned by the music thread.
pub struct Art {
    wic: IWICImagingFactory,
    cache: Vec<(u64, Option<Arc<str>>)>,
}

impl Art {
    /// On a thread with COM initialised.
    pub fn new() -> Result<Art> {
        let wic = unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)? };
        Ok(Art { wic, cache: Vec::new() })
    }

    /// The `data:` URI of a thumbnail's bytes; `None` when they are not a picture we decode.
    pub fn uri(&mut self, bytes: &[u8]) -> Option<Arc<str>> {
        let key = BuildHasherDefault::<DefaultHasher>::default().hash_one(bytes);
        if let Some(i) = self.cache.iter().position(|(k, _)| *k == key) {
            let hit = self.cache.remove(i);
            self.cache.push(hit.clone());
            return hit.1;
        }
        crate::diag::bump(&crate::diag::ART_DECODES);
        let uri = self.jpeg_with_size(bytes).ok().map(|(j, _)| Arc::from(format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(j))));
        if self.cache.len() == CACHED {
            self.cache.remove(0);
        }
        self.cache.push((key, uri.clone()));
        uri
    }

    /// Decoded, scaled, cropped square and encoded; the decoded size too, for `--media-check`.
    pub fn jpeg_with_size(&self, bytes: &[u8]) -> Result<(Vec<u8>, (u32, u32))> {
        let unsupported = || windows::core::Error::from_hresult(windows::Win32::Foundation::WINCODEC_ERR_COMPONENTNOTFOUND);
        let (frame, (w, h)) = crate::imaging::first_frame(&self.wic, bytes, MAX_SOURCE_PX)?;
        let side = w.min(h);
        if w.max(h) > side * MAX_ASPECT || (u64::from(w) * u64::from(h) > MAX_WHOLE_PX && !decodes_streaming(bytes)) {
            return Err(unsupported());
        }
        // Short side to ART_PX, then the centre square.
        let (sw, sh) = ((w * ART_PX).div_ceil(side), (h * ART_PX).div_ceil(side));
        unsafe {
            // The scaler right after the frame: WIC's JPEG decoder then decodes at a reduced size
            // (IWICBitmapSourceTransform) instead of the whole picture.
            let scaler = self.wic.CreateBitmapScaler()?;
            scaler.Initialize(&frame, sw, sh, WICBitmapInterpolationModeFant)?;
            let clip = self.wic.CreateBitmapClipper()?;
            clip.Initialize(&scaler, &WICRect { X: ((sw - ART_PX) / 2) as i32, Y: ((sh - ART_PX) / 2) as i32, Width: ART_PX as i32, Height: ART_PX as i32 })?;
            // Decoded once for every quality tried below.
            let small = self.wic.CreateBitmapFromSource(&clip, WICBitmapCacheOnLoad)?;
            // JPEG has no alpha: 24 bpp BGR is what its encoder takes without a further conversion.
            let bgr = self.wic.CreateFormatConverter()?;
            bgr.Initialize(&small, &GUID_WICPixelFormat24bppBGR, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
            let mut last = Err(unsupported());
            for q in QUALITIES {
                last = self.encode(&bgr, q);
                if last.as_ref().is_ok_and(|j| j.len() <= MAX_ART_BYTES) {
                    return last.map(|j| (j, (w, h)));
                }
            }
            last.and_then(|_| Err(unsupported()))
        }
    }

    unsafe fn encode(&self, src: &IWICFormatConverter, quality: f32) -> Result<Vec<u8>> {
        unsafe {
            let out = SHCreateMemStream(None).ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_OUTOFMEMORY))?;
            let enc = self.wic.CreateEncoder(&GUID_ContainerFormatJpeg, &GUID_VendorMicrosoftBuiltIn)?;
            enc.Initialize(&out, WICBitmapEncoderNoCache)?;
            let (mut frame, mut props) = (None::<IWICBitmapFrameEncode>, None::<IPropertyBag2>);
            enc.CreateNewFrame(&mut frame, &mut props)?;
            let frame = frame.ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_POINTER))?;
            if let Some(p) = &props {
                let name = w!("ImageQuality");
                let bag = PROPBAG2 { pstrName: windows::core::PWSTR(name.as_ptr() as *mut u16), ..Default::default() };
                let mut v = VARIANT::default();
                (*v.Anonymous.Anonymous).vt = VT_R4;
                (*v.Anonymous.Anonymous).Anonymous.fltVal = quality;
                p.Write(1, &bag, &v)?;
            }
            frame.Initialize(props.as_ref())?;
            frame.SetSize(ART_PX, ART_PX)?;
            let mut fmt = GUID_WICPixelFormat24bppBGR;
            frame.SetPixelFormat(&mut fmt)?;
            frame.WriteSource(src, std::ptr::null())?;
            frame.Commit()?;
            enc.Commit()?;
            let mut stat = Default::default();
            out.Stat(&mut stat, STATFLAG_NONAME)?;
            let mut buf = vec![0u8; stat.cbSize as usize];
            out.Seek(0, STREAM_SEEK_SET, None)?;
            let mut read = 0u32;
            out.Read(buf.as_mut_ptr().cast(), buf.len() as u32, Some(&mut read)).ok()?;
            buf.truncate(read as usize);
            Ok(buf)
        }
    }
}

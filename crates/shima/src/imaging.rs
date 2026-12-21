//! Picture decoding shared by the island's painter (plugin images) and the music built-in (album
//! art from another process): Windows' own codec for the container the first bytes name, never
//! by sniffing (`CreateDecoderFromStream` would let any installed third-party codec parse them).

use windows::Win32::Foundation::{E_OUTOFMEMORY, WINCODEC_ERR_COMPONENTNOTFOUND};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::{Error, GUID, Result};

/// The container the first bytes name (PNG, JPEG, BMP, GIF), if any.
pub fn container(b: &[u8]) -> Option<&'static GUID> {
    match b {
        [0x89, b'P', b'N', b'G', ..] => Some(&GUID_ContainerFormatPng),
        [0xFF, 0xD8, 0xFF, ..] => Some(&GUID_ContainerFormatJpeg),
        [b'B', b'M', ..] => Some(&GUID_ContainerFormatBmp),
        [b'G', b'I', b'F', b'8', ..] => Some(&GUID_ContainerFormatGif),
        _ => None,
    }
}

/// The first frame of `bytes` and its size; refused when a side is 0 or over `max_px`. The stream
/// decodes from its own copy of `bytes` (`SHCreateMemStream` copies), so the frame may outlive them.
pub fn first_frame(wic: &IWICImagingFactory, bytes: &[u8], max_px: u32) -> Result<(IWICBitmapFrameDecode, (u32, u32))> {
    let unsupported = || Error::from_hresult(WINCODEC_ERR_COMPONENTNOTFOUND);
    let container = container(bytes).ok_or_else(unsupported)?;
    unsafe {
        let copy = SHCreateMemStream(Some(bytes)).ok_or_else(|| Error::from_hresult(E_OUTOFMEMORY))?;
        let stream = wic.CreateStream()?;
        stream.InitializeFromIStream(&copy)?;
        let decoder = wic.CreateDecoder(container, &GUID_VendorMicrosoftBuiltIn)?;
        decoder.Initialize(&stream, WICDecodeMetadataCacheOnDemand)?;
        let frame = decoder.GetFrame(0)?;
        let (mut w, mut h) = (0u32, 0u32);
        frame.GetSize(&mut w, &mut h)?;
        if w == 0 || h == 0 || w > max_px || h > max_px {
            return Err(unsupported());
        }
        Ok((frame, (w, h)))
    }
}

//! Windows Imaging Component: reads whatever photo formats this Windows has
//! codecs for (HEIC, AVIF and camera RAW come as free Microsoft Store
//! extensions, preinstalled on many PCs) and writes HEIC. Keeps the photo's
//! colour profile.

use std::path::Path;

use anyhow::{Result, anyhow, bail};
use image::{DynamicImage, RgbImage, RgbaImage, metadata::Orientation};
use windows::{
    Win32::{
        Foundation::{GENERIC_READ, GENERIC_WRITE},
        Graphics::Imaging::*,
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                StructuredStorage::{IPropertyBag2, PROPBAG2},
            },
            Variant::VARIANT,
        },
    },
    core::{HSTRING, Interface, PWSTR, w},
};

use crate::convert::image::Photo;

type Win<T> = windows::core::Result<T>;

fn factory() -> Win<IWICImagingFactory> {
    unsafe {
        // Already initialised on this thread is fine too.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
    }
}

/// What to install when Windows lacks a codec.
fn codec_hint(ext: &str) -> &'static str {
    match ext {
        "heic" | "heif" => {
            "HEIC photos need \"HEIF Image Extensions\" and \"HEVC Video Extensions\" \
             from the Microsoft Store"
        }
        "avif" => "AVIF photos need \"AV1 Video Extension\" from the Microsoft Store",
        "psd" | "jp2" => "Windows can't read this picture",
        _ => "camera RAW photos need \"Raw Image Extension\" from the Microsoft Store",
    }
}

pub fn decode(path: &Path) -> Result<Photo> {
    let ext = crate::convert::kind::ext(path);
    let (img, icc, orientation) =
        read(path).map_err(|e| anyhow!("{} ({})", codec_hint(&ext), e.code()))?;
    let heif = matches!(ext.as_str(), "heic" | "heif" | "avif");
    let mut photo = Photo { img, icc };
    if let Some(turn) = pending_turn(orientation, photo.img.width(), photo.img.height(), heif) {
        photo.img.apply_orientation(turn);
    }
    Ok(photo)
}

/// Codecs disagree on who turns a photo upright, and the tag stays either
/// way. Sensors are wider than tall, so a quarter turn is still to do only
/// while the picture lies on its side; HEIF decoders do half turns and
/// mirrors themselves.
fn pending_turn(tag: u16, w: u32, h: u32, heif: bool) -> Option<Orientation> {
    let turn = Orientation::from_exif(u8::try_from(tag).ok()?)?;
    match tag {
        5..=8 if w > h => Some(turn),
        2..=4 if !heif => Some(turn),
        _ => None,
    }
}

fn read(path: &Path) -> Win<(DynamicImage, Option<Vec<u8>>, u16)> {
    unsafe {
        let f = factory()?;
        let decoder = f.CreateDecoderFromFilename(
            &HSTRING::from(path),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )?;
        let frame = decoder.GetFrame(0)?;
        let (mut w, mut h) = (0u32, 0u32);
        frame.GetSize(&mut w, &mut h)?;

        let alpha = f
            .CreateComponentInfo(&frame.GetPixelFormat()?)
            .and_then(|c| c.cast::<IWICPixelFormatInfo2>())
            .and_then(|i| i.SupportsTransparency())
            .is_ok_and(|b| b.as_bool());
        let (format, channels) = if alpha {
            (GUID_WICPixelFormat32bppRGBA, 4usize)
        } else {
            (GUID_WICPixelFormat24bppRGB, 3)
        };
        let converter = f.CreateFormatConverter()?;
        converter.Initialize(
            &frame,
            &format,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        let stride = w as usize * channels;
        let mut pixels = vec![0u8; stride * h as usize];
        converter.CopyPixels(std::ptr::null(), stride as u32, &mut pixels)?;
        let img = if alpha {
            RgbaImage::from_raw(w, h, pixels).map(DynamicImage::ImageRgba8)
        } else {
            RgbImage::from_raw(w, h, pixels).map(DynamicImage::ImageRgb8)
        }
        .unwrap_or_default();
        Ok((img, profile(&f, &frame), orientation(&frame)))
    }
}

/// The embedded RGB colour profile (an iPhone's Display P3).
fn profile(f: &IWICImagingFactory, frame: &IWICBitmapFrameDecode) -> Option<Vec<u8>> {
    unsafe {
        let mut count = 0u32;
        frame.GetColorContexts(&mut [], &mut count).ok()?;
        let mut contexts: Vec<Option<IWICColorContext>> =
            (0..count).map(|_| f.CreateColorContext().ok()).collect();
        frame.GetColorContexts(&mut contexts, &mut count).ok()?;
        contexts.into_iter().flatten().find_map(|c| {
            if c.GetType().ok()? != WICColorContextProfile {
                return None;
            }
            let mut len = 0u32;
            let _ = c.GetProfileBytes(&mut [], &mut len);
            let mut icc = vec![0u8; len as usize];
            c.GetProfileBytes(&mut icc, &mut len).ok()?;
            moxcms::ColorProfile::new_from_slice(&icc)
                .is_ok_and(|p| p.color_space == moxcms::DataColorSpace::Rgb)
                .then_some(icc)
        })
    }
}

/// EXIF orientation tag, 1 (upright) when absent.
fn orientation(frame: &IWICBitmapFrameDecode) -> u16 {
    unsafe {
        let read = || -> Win<u16> {
            let mut value = Default::default();
            frame
                .GetMetadataQueryReader()?
                .GetMetadataByName(w!("System.Photo.Orientation"), &mut value)?;
            u16::try_from(&value)
        };
        read().unwrap_or(1)
    }
}

pub fn encode_heic(img: &DynamicImage, icc: Option<&[u8]>, out: &Path, quality: u8) -> Result<()> {
    if write(img, icc, out, quality).is_err() {
        bail!(
            "writing HEIC needs \"HEIF Image Extensions\" and \"HEVC Video Extensions\" \
             from the Microsoft Store"
        );
    }
    Ok(())
}

fn write(img: &DynamicImage, icc: Option<&[u8]>, out: &Path, quality: u8) -> Win<()> {
    let mut bgr = crate::convert::image::flatten(img);
    for p in bgr.pixels_mut() {
        p.0.swap(0, 2);
    }
    let (w, h) = (bgr.width(), bgr.height());
    unsafe {
        let f = factory()?;
        let encoder = f.CreateEncoder(&GUID_ContainerFormatHeif, std::ptr::null())?;
        let stream = f.CreateStream()?;
        stream.InitializeFromFilename(&HSTRING::from(out), GENERIC_WRITE.0)?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame: Option<IWICBitmapFrameEncode> = None;
        let mut options: Option<IPropertyBag2> = None;
        encoder.CreateNewFrame(&mut frame, &mut options)?;
        let frame = frame.ok_or_else(windows::core::Error::empty)?;
        if let Some(options) = &options {
            let mut name: Vec<u16> = "ImageQuality\0".encode_utf16().collect();
            let option = PROPBAG2 {
                pstrName: PWSTR(name.as_mut_ptr()),
                ..Default::default()
            };
            let value = VARIANT::from(f32::from(quality.clamp(1, 100)) / 100.0);
            // An encoder without this option uses its own default.
            let _ = options.Write(1, &option, &value);
        }
        frame.Initialize(options.as_ref())?;
        frame.SetSize(w, h)?;
        let mut format = GUID_WICPixelFormat24bppBGR;
        frame.SetPixelFormat(&mut format)?;
        if let Some(icc) = icc {
            let context = f.CreateColorContext()?;
            context.InitializeFromMemory(icc)?;
            let _ = frame.SetColorContexts(&[Some(context)]);
        }
        let bitmap =
            f.CreateBitmapFromMemory(w, h, &GUID_WICPixelFormat24bppBGR, w * 3, bgr.as_raw())?;
        // The encoder may want another layout (BGRA): let WIC convert.
        let source = WICConvertBitmapSource(&format, &bitmap)?;
        frame.WriteSource(&source, std::ptr::null())?;
        frame.Commit()?;
        encoder.Commit()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_pixels_and_alpha_exactly() {
        let dir = crate::convert::temp::TempDir::new("wic").unwrap();
        let rgb = RgbImage::from_fn(37, 21, |x, y| image::Rgb([x as u8 * 6, y as u8 * 11, 90]));
        let png = dir.join("é photo.png");
        rgb.save(&png).unwrap();
        let back = decode(&png).unwrap();
        assert_eq!(back.img.to_rgb8(), rgb);

        let rgba = RgbaImage::from_fn(9, 5, |x, _| image::Rgba([200, 100, 50, x as u8 * 25]));
        let png = dir.join("clear.png");
        rgba.save(&png).unwrap();
        let back = decode(&png).unwrap();
        assert!(back.img.color().has_alpha());
        assert_eq!(back.img.to_rgba8(), rgba);
    }

    #[test]
    fn turns_a_photo_once() {
        // iPhone portrait: tag 6. Already upright (tall) -> leave it.
        assert!(pending_turn(6, 3024, 4032, true).is_none());
        assert!(pending_turn(6, 4032, 3024, true).is_some());
        assert!(pending_turn(3, 4032, 3024, true).is_none());
        assert!(pending_turn(3, 4032, 3024, false).is_some());
        assert!(pending_turn(1, 4032, 3024, false).is_none());
    }

    /// Only where the Store extensions are installed; otherwise the message
    /// must say what to install.
    #[test]
    fn heic_round_trip_or_a_helpful_message() {
        let dir = crate::convert::temp::TempDir::new("wic-heic").unwrap();
        let img = DynamicImage::ImageRgb8(RgbImage::from_pixel(64, 48, image::Rgb([180, 60, 40])));
        let out = dir.join("t.heic");
        match encode_heic(&img, None, &out, 90) {
            Ok(()) => {
                let back = decode(&out).unwrap().img.to_rgb8();
                assert_eq!(back.dimensions(), (64, 48));
                assert!(back.get_pixel(30, 20)[0].abs_diff(180) < 12);
            }
            Err(e) => {
                eprintln!("no HEIC encoder here: {e}");
                assert!(e.to_string().contains("Microsoft Store"));
            }
        }
    }
}

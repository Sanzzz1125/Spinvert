//! Text recognition built into the system: Apple Vision on macOS (in
//! vision.rs), Windows.Media.Ocr on Windows. Offline, no download.

use anyhow::Result;
use image::DynamicImage;

/// One recognised word (or line, if word boxes are unavailable); box in
/// 0..1 page coordinates, top-left origin.
#[derive(Debug, Clone)]
pub struct TextLine {
    pub text: String,
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

#[cfg(target_os = "macos")]
pub fn recognize_text(image: &DynamicImage) -> Result<Vec<TextLine>> {
    super::vision::recognize_text(image)
}

/// Windows reads the languages set up in Windows Settings; any installed
/// OCR language is better than none.
#[cfg(windows)]
pub fn recognize_text(image: &DynamicImage) -> Result<Vec<TextLine>> {
    use anyhow::{Context, anyhow};
    use windows::{
        Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
        Media::Ocr::OcrEngine,
        Storage::Streams::DataWriter,
        Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx},
    };

    // Already initialised on this thread is fine too.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .or_else(|_| {
            let first = OcrEngine::AvailableRecognizerLanguages()?.GetAt(0)?;
            OcrEngine::TryCreateFromLanguage(&first)
        })
        .map_err(|_| {
            anyhow!(
                "Windows has no text recognition installed; add a language with \
                 \"Optical character recognition\" in Settings > Time & language"
            )
        })?;

    let max = OcrEngine::MaxImageDimension()?.max(1);
    let small;
    let image = if image.width().max(image.height()) > max {
        small = crate::convert::image::fit_within(image, max);
        &small
    } else {
        image
    };
    let mut pixels = image.to_rgba8();
    for p in pixels.pixels_mut() {
        p.0.swap(0, 2); // RGBA -> BGRA
    }
    let (w, h) = (pixels.width(), pixels.height());
    let writer = DataWriter::new()?;
    writer.WriteBytes(pixels.as_raw())?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &writer.DetachBuffer()?,
        BitmapPixelFormat::Bgra8,
        w as i32,
        h as i32,
    )?;
    let result = engine
        .RecognizeAsync(&bitmap)?
        .join()
        .context("text recognition failed")?;

    let mut out = Vec::new();
    for line in result.Lines()? {
        for word in line.Words()? {
            let r = word.BoundingRect()?;
            let (x, y) = (f64::from(r.X), f64::from(r.Y));
            out.push(TextLine {
                text: word.Text()?.to_string(),
                x0: x / f64::from(w),
                y0: y / f64::from(h),
                x1: (x + f64::from(r.Width)) / f64::from(w),
                y1: (y + f64::from(r.Height)) / f64::from(h),
            });
        }
    }
    Ok(out)
}

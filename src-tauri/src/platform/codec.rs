//! System image codecs: HEIC, AVIF, camera RAW, PSD and JPEG 2000 in, HEIC
//! out. macOS: Apple's ImageIO through the built-in `sips` tool. Windows:
//! WIC with the Microsoft Store codecs (wic.rs). AVIF, PSD and JPEG 2000
//! fall back to the bundled ffmpeg on Windows and Linux.

use std::path::Path;

use anyhow::Result;
use image::DynamicImage;

/// Extensions only the system codec can decode.
const SYSTEM_DECODE: &[&str] = &[
    "heic", "heif", "avif", "dng", "cr2", "cr3", "nef", "arw", "raf", "orf", "rw2", "psd", "jp2",
];

pub fn decodes(path: &Path) -> bool {
    let ext = crate::convert::kind::ext(path);
    SYSTEM_DECODE.contains(&ext.as_str())
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use anyhow::{Context, bail};
    use std::{
        path::PathBuf,
        process::Command,
        sync::atomic::{AtomicU64, Ordering},
    };

    const SIPS: &str = "/usr/bin/sips";

    /// A temp file removed on drop.
    struct Temp(PathBuf);
    impl Temp {
        fn new(ext: &str) -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            Self(std::env::temp_dir().join(format!("spinvert-{}-{n}.{ext}", std::process::id())))
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn sips(args: &[&std::ffi::OsStr]) -> Result<()> {
        let out = Command::new(SIPS)
            .args(args)
            .output()
            .context("could not run the macOS image codec")?;
        if !out.status.success() {
            let msg = String::from_utf8_lossy(&out.stderr);
            bail!("macOS could not read this image ({})", msg.trim());
        }
        Ok(())
    }

    pub fn decode(path: &Path) -> Result<DynamicImage> {
        // TIFF keeps the orientation tag and full precision; the image crate
        // then applies orientation and colour profile like any other file.
        let tmp = Temp::new("tiff");
        sips(&[
            "-s".as_ref(),
            "format".as_ref(),
            "tiff".as_ref(),
            path.as_os_str(),
            "--out".as_ref(),
            tmp.0.as_os_str(),
        ])?;
        crate::convert::image::open_with_image_crate(&tmp.0)
    }

    /// Like `decode`, keeping the colour profile (Display P3 from an iPhone).
    pub fn decode_photo(path: &Path) -> Result<crate::convert::image::Photo> {
        let tmp = Temp::new("tiff");
        sips(&[
            "-s".as_ref(),
            "format".as_ref(),
            "tiff".as_ref(),
            path.as_os_str(),
            "--out".as_ref(),
            tmp.0.as_os_str(),
        ])?;
        crate::convert::image::open_raw(&tmp.0)
    }

    pub fn encode_heic(img: &DynamicImage, out: &Path) -> Result<()> {
        encode_heic_q(img, out, 80)
    }

    pub fn encode_heic_q(img: &DynamicImage, out: &Path, quality: u8) -> Result<()> {
        encode_heic_icc(img, None, out, quality)
    }

    /// HEIC through a PNG that carries the colour profile, which ImageIO keeps.
    pub fn encode_heic_icc(
        img: &DynamicImage,
        icc: Option<&[u8]>,
        out: &Path,
        quality: u8,
    ) -> Result<()> {
        use image::{ImageEncoder, codecs::png::PngEncoder};
        let quality = quality.clamp(1, 100).to_string();
        let tmp = Temp::new("png");
        let mut enc = PngEncoder::new(std::io::BufWriter::new(std::fs::File::create(&tmp.0)?));
        if let Some(icc) = icc {
            let _ = enc.set_icc_profile(icc.to_vec());
        }
        if img.color().has_alpha() {
            img.to_rgba16().write_with_encoder(enc)?;
        } else {
            img.to_rgb16().write_with_encoder(enc)?;
        }
        sips(&[
            "-s".as_ref(),
            "format".as_ref(),
            "heic".as_ref(),
            "-s".as_ref(),
            "formatOptions".as_ref(),
            quality.as_ref(),
            tmp.0.as_os_str(),
            "--out".as_ref(),
            out.as_os_str(),
        ])
    }
}

/// Windows: WIC and its Store codecs first, then the bundled ffmpeg.
#[cfg(windows)]
mod imp {
    use super::*;
    use crate::convert::image::Photo;
    use crate::platform::wic;

    pub fn decode_photo(path: &Path) -> Result<Photo> {
        wic::decode(path).or_else(|e| super::with_ffmpeg(path).ok_or(e))
    }

    pub fn encode_heic_icc(
        img: &DynamicImage,
        icc: Option<&[u8]>,
        out: &Path,
        quality: u8,
    ) -> Result<()> {
        wic::encode_heic(img, icc, out, quality)
    }
}

/// Linux: what the bundled ffmpeg reads.
#[cfg(not(any(target_os = "macos", windows)))]
mod imp {
    use super::*;
    use crate::convert::image::Photo;
    use anyhow::{anyhow, bail};

    pub fn decode_photo(path: &Path) -> Result<Photo> {
        super::with_ffmpeg(path).ok_or_else(|| {
            let ext = crate::convert::kind::ext(path).to_uppercase();
            anyhow!("{ext} photos can't be read on Linux yet")
        })
    }

    pub fn encode_heic_icc(
        _img: &DynamicImage,
        _icc: Option<&[u8]>,
        _out: &Path,
        _quality: u8,
    ) -> Result<()> {
        bail!("HEIC can't be written on Linux yet")
    }
}

#[cfg(not(target_os = "macos"))]
mod shared {
    use super::*;

    pub fn decode(path: &Path) -> Result<DynamicImage> {
        super::imp::decode_photo(path).map(crate::convert::image::Photo::into_srgb)
    }

    pub fn encode_heic(img: &DynamicImage, out: &Path) -> Result<()> {
        encode_heic_q(img, out, 80)
    }

    pub fn encode_heic_q(img: &DynamicImage, out: &Path, quality: u8) -> Result<()> {
        super::imp::encode_heic_icc(img, None, out, quality)
    }
}
#[cfg(not(target_os = "macos"))]
pub use shared::{decode, encode_heic, encode_heic_q};

/// AVIF, Photoshop and JPEG 2000 through the bundled ffmpeg, for systems
/// whose own codecs can't read them.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn with_ffmpeg(path: &Path) -> Option<crate::convert::image::Photo> {
    use crate::convert::{image, kind, media, process, temp::TempDir};
    if !matches!(kind::ext(path).as_str(), "avif" | "psd" | "jp2") {
        return None;
    }
    let dir = TempDir::new("codec").ok()?;
    let png = dir.join("photo.png");
    let mut cmd = std::process::Command::new(media::ffmpeg().ok()?);
    cmd.args(["-hide_banner", "-nostdin", "-y", "-i"])
        .arg(path)
        .args(["-frames:v", "1"])
        .arg(&png);
    process::run(&mut cmd, std::time::Duration::from_secs(120), "ffmpeg").ok()?;
    image::open_raw(&png).ok()
}

#[cfg(target_os = "macos")]
pub use imp::{decode, encode_heic, encode_heic_q};
pub use imp::{decode_photo, encode_heic_icc};

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    /// The Windows/Linux fallback, checked here with files macOS makes.
    #[test]
    #[ignore = "runs the bundled ffmpeg"]
    fn ffmpeg_reads_what_other_systems_cannot() {
        let dir = crate::convert::temp::TempDir::new("codec-test").unwrap();
        let png = dir.join("a.png");
        image::RgbImage::from_pixel(64, 48, image::Rgb([200, 100, 50]))
            .save(&png)
            .unwrap();
        for (format, ext) in [("avif", "avif"), ("psd", "psd"), ("jp2", "jp2")] {
            let file = dir.join(format!("a.{ext}"));
            let made = std::process::Command::new("/usr/bin/sips")
                .args(["-s", "format", format])
                .arg(&png)
                .arg("--out")
                .arg(&file)
                .output()
                .unwrap();
            assert!(made.status.success(), "sips {format}");
            let back = with_ffmpeg(&file)
                .unwrap_or_else(|| panic!("{ext} not read"))
                .into_srgb()
                .to_rgb8();
            let p = back.get_pixel(30, 20).0;
            let near = p
                .iter()
                .zip([200u8, 100, 50])
                .all(|(a, b)| a.abs_diff(b) < 8);
            assert!(near && back.dimensions() == (64, 48), "{ext}: {p:?}");
        }
    }

    #[test]
    fn heic_round_trip_through_macos() {
        let dir = std::env::temp_dir().join(format!("spinvert-heic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let img = DynamicImage::ImageRgb8(image::RgbImage::from_fn(64, 48, |x, y| {
            image::Rgb([x as u8 * 3, y as u8 * 5, 90])
        }));
        let heic = dir.join("t.heic");
        encode_heic(&img, &heic).unwrap();
        let back = decode(&heic).unwrap();
        assert_eq!((back.width(), back.height()), (64, 48));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

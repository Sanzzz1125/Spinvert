//! `spinvert --self-test <report file>`: does the INSTALLED app find and
//! load the engines it ships with? Unit tests run from the source tree and
//! can't tell. Used by CI on the real installer; works in a temp folder.

use std::path::Path;

use anyhow::{Context, Result, ensure};

use super::{convert_one, media, process, temp::TempDir};

fn noop(_: u32, _: u32, _: &'static str) {}

fn pdf(dir: &TempDir) -> Result<()> {
    let png = dir.join("page.png");
    image::RgbImage::from_pixel(60, 80, image::Rgb([200, 40, 40])).save(&png)?;
    let pdf = convert_one(&png, "pdf", &noop)?.outputs.remove(0);
    let back = convert_one(&pdf, "png", &noop)?.outputs.remove(0);
    let p = image::open(back)?.to_rgb8();
    let c = p.get_pixel(p.width() / 2, p.height() / 2).0;
    ensure!(c[0] > 150 && c[1] < 90, "wrong colours after PDF: {c:?}");
    Ok(())
}

fn sound(dir: &TempDir) -> Result<()> {
    let wav = dir.join("tone.wav");
    let mut cmd = std::process::Command::new(media::ffmpeg()?);
    cmd.args(["-hide_banner", "-y", "-f", "lavfi", "-i"])
        .arg("sine=frequency=440:duration=1")
        .arg(&wav);
    process::run(&mut cmd, std::time::Duration::from_secs(60), "ffmpeg")?;
    let mp3 = convert_one(&wav, "mp3", &noop)?.outputs.remove(0);
    ensure!(std::fs::metadata(mp3)?.len() > 1000, "empty MP3");
    Ok(())
}

/// Runs every check, writes the report, and returns the exit code.
pub fn run(report: &Path) -> i32 {
    let check = |name: &str, f: fn(&TempDir) -> Result<()>| {
        let r = TempDir::new("self-test")
            .context("no temp folder")
            .and_then(|d| f(&d));
        match r {
            Ok(()) => (true, format!("ok    {name}")),
            Err(e) => (false, format!("FAIL  {name}: {e:#}")),
        }
    };
    let results = [
        check("PDF engine (PDFium)", pdf),
        check("Video and audio engine (ffmpeg)", sound),
    ];
    let text: Vec<&str> = results.iter().map(|r| r.1.as_str()).collect();
    let written = std::fs::write(report, text.join("\n") + "\n").is_ok();
    i32::from(!(written && results.iter().all(|r| r.0)))
}

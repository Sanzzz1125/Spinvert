//! Merge: several dropped files of any kind become ONE file. Files are taken
//! in name order ("part 2" before "part 10"), like the photo -> PDF merge.
//! - PDF: every file becomes PDF pages (photos, Word, Excel, PowerPoint,
//!   Markdown, HTML, data tables...), joined with all pages kept.
//! - Word: the merged PDF rebuilt as one editable document.
//! - Markdown/TXT/HTML: each file converted, then joined with a separator.
//! - Excel: every table, sheet or PDF table becomes its own sheet.
//! - CSV: tables stacked into one; columns matched by header name.
//! - MP3/MP4: recordings or videos played one after another.
//!
//! Pieces are converted in a scratch folder: nothing is written next to the
//! originals except the merged file, `<first>_merged.<ext>`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};

use super::{
    Kind, Produced, ProgressFn, convert_one, data, kind, media, natural_cmp, output, pdf,
    pdf_sheet, pdf_word, temp::TempDir,
};

pub const TARGETS: &[&str] = &[
    "merge:pdf",
    "merge:docx",
    "merge:xlsx",
    "merge:csv",
    "merge:md",
    "merge:txt",
    "merge:html",
    "merge:mp3",
    "merge:mp4",
];

pub fn is_target(t: &str) -> bool {
    TARGETS.contains(&t)
}

fn name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn silent(_: u32, _: u32, _: &'static str) {}

/// Can this file be part of a merge into `target`? Decides which files of
/// a dropped folder take part; files dropped by hand get an error instead.
pub fn accepts(path: &Path, target: &str) -> bool {
    let k = kind::of(path);
    match target {
        "merge:mp4" => k == Kind::Video,
        "merge:mp3" => matches!(k, Kind::Video | Kind::Audio),
        "merge:xlsx" | "merge:csv" => k == Kind::Pdf || data::reads(path),
        _ => !matches!(k, Kind::Video | Kind::Audio | Kind::Unknown),
    }
}

/// `folder`: the dropped folder all files came from; it names the result.
pub fn run(
    paths: &[PathBuf],
    target: &str,
    folder: Option<&Path>,
    progress: ProgressFn,
) -> Result<Produced> {
    let fmt = target.strip_prefix("merge:").unwrap_or(target);
    if paths.len() < 2 {
        bail!("drop two or more files to merge them");
    }
    let mut files = paths.to_vec();
    files.sort_by(|a, b| natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
    let scratch = TempDir::new("merge")?;
    let out = match folder {
        Some(f) => merged_name(f, fmt)?,
        None => output::reserve(&files[0], None, "_merged", fmt)?,
    };
    match fmt {
        "pdf" => {
            let parts = as_pdfs(&files, &scratch, progress)?;
            pdf::join(&parts, out.path())?;
        }
        "docx" => {
            let parts = as_pdfs(&files, &scratch, progress)?;
            let joined = scratch.join("merged.pdf");
            pdf::join(&parts, &joined)?;
            pdf_word::convert(&joined, &out)?;
        }
        "md" | "txt" | "html" => text(&files, fmt, &scratch, &out, progress)?,
        "xlsx" => workbook(&files, folder.is_some(), &out, progress)?,
        "csv" => csv(&files, folder.is_some(), &scratch, &out, progress)?,
        "mp3" | "mp4" => recording(&files, fmt, &out, progress)?,
        other => bail!("can't merge into {}", other.to_uppercase()),
    }
    Ok(Produced::one(out.keep()))
}

/// `<Folder>_merged.<ext>`, beside the folder.
pub fn merged_name(folder: &Path, ext: &str) -> std::io::Result<output::Output> {
    output::reserve_named(
        &output::beside(folder),
        &format!("{}_merged", super::folder::folder_name(folder)),
        ext,
    )
}

/// Converts `input` to `target` inside the scratch folder.
fn piece(input: &Path, target: &str, scratch: &TempDir) -> Result<Vec<PathBuf>> {
    output::into_dir(scratch.path(), || convert_one(input, target, &silent)).map(|p| p.outputs)
}

/// Every file as a PDF, in order.
fn as_pdfs(files: &[PathBuf], scratch: &TempDir, progress: ProgressFn) -> Result<Vec<PathBuf>> {
    let total = files.len() as u32;
    let mut out = Vec::new();
    for (i, f) in files.iter().enumerate() {
        progress(i as u32, total, "file");
        match kind::of(f) {
            Kind::Pdf => out.push(f.clone()),
            Kind::Video | Kind::Audio => {
                bail!("{}: video and audio can't go into a PDF", name(f))
            }
            _ => {
                let made = piece(f, "pdf", scratch).with_context(|| name(f))?;
                out.extend(made.into_iter().take(1));
            }
        }
    }
    progress(total, total, "file");
    Ok(out)
}

fn text(
    files: &[PathBuf],
    fmt: &str,
    scratch: &TempDir,
    out: &output::Output,
    progress: ProgressFn,
) -> Result<()> {
    let total = files.len() as u32;
    let mut parts: Vec<(String, String)> = Vec::new();
    for (i, f) in files.iter().enumerate() {
        progress(i as u32, total, "file");
        let body = if kind::ext(f) == fmt {
            data::read_text(f)?
        } else {
            // Straight to the format; if that kind can't (a photo), go
            // through PDF, whose reader keeps pictures and layout.
            let made = piece(f, fmt, scratch).or_else(|e| {
                if kind::of(f) == Kind::Pdf {
                    return Err(e);
                }
                let pdf = piece(f, "pdf", scratch)?;
                piece(&pdf[0], fmt, scratch)
            });
            match made {
                Ok(made) => std::fs::read_to_string(&made[0])?,
                // A photo with no words in it: say it was there.
                Err(_) if fmt == "txt" && kind::of(f) == Kind::Image => {
                    format!("[Picture: {}]", name(f))
                }
                Err(e) => return Err(e.context(name(f))),
            }
        };
        parts.push((name(f), body));
    }
    progress(total, total, "file");
    let joined = match fmt {
        "md" => parts
            .iter()
            .map(|(_, b)| b.trim().to_string())
            .collect::<Vec<_>>()
            .join("\n\n---\n\n"),
        "txt" => parts
            .iter()
            .map(|(_, b)| b.trim().to_string())
            .collect::<Vec<_>>()
            .join("\n\n\u{c}\n"),
        _ => {
            // One page: every document's body, each in its own section.
            let bodies: Vec<String> = parts
                .iter()
                .map(|(n, b)| {
                    let lower = b.to_ascii_lowercase();
                    let start = lower
                        .find("<body")
                        .and_then(|i| lower[i..].find('>').map(|j| i + j + 1))
                        .unwrap_or(0);
                    let end = lower.rfind("</body>").unwrap_or(b.len());
                    format!(
                        "<section title=\"{}\">\n{}\n</section>",
                        data::html_escape(n),
                        &b[start..end.max(start)]
                    )
                })
                .collect();
            let head = parts
                .first()
                .and_then(|(_, b)| {
                    let l = b.to_ascii_lowercase();
                    let s = l.find("<head")?;
                    let e = l.find("</head>")?;
                    Some(b[s..e + 7].to_string())
                })
                .unwrap_or_else(|| "<head><meta charset=\"utf-8\"></head>".into());
            format!(
                "<!doctype html>\n<html>{head}<body>\n{}\n</body></html>\n",
                bodies.join("\n<hr>\n")
            )
        }
    };
    std::fs::write(out.path(), joined + "\n")?;
    Ok(())
}

/// In a dropped folder, a file without a table (notes.md) is passed over.
fn has_no_table<T>(r: &Result<T>) -> bool {
    r.as_ref()
        .is_err_and(|e| e.downcast_ref::<super::Unsupported>().is_some())
}

/// Every table as its own sheet: data files and spreadsheets by value,
/// PDF tables with their formatting.
fn workbook(
    files: &[PathBuf],
    lenient: bool,
    out: &output::Output,
    progress: ProgressFn,
) -> Result<()> {
    use rust_xlsxwriter::{Format, Workbook};
    let mut wb = Workbook::new();
    let mut names: Vec<String> = Vec::new();
    let bold = Format::new().set_bold();
    let total = files.len() as u32;
    for (i, f) in files.iter().enumerate() {
        progress(i as u32, total, "file");
        let stem = f
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if kind::of(f) == Kind::Pdf {
            pdf_sheet::add_sheets(&mut wb, f, &stem, &mut names).with_context(|| name(f))?;
            continue;
        }
        if !data::reads(f) {
            bail!("{}: has no table to put in a sheet", name(f));
        }
        let sheets = match kind::ext(f).as_str() {
            "xlsx" | "xlsm" | "xlsb" | "xls" | "ods" => data::read_sheets(f),
            _ => data::read(f).map(|t| vec![(String::new(), t)]),
        };
        if lenient && has_no_table(&sheets) {
            continue;
        }
        let sheets = sheets.with_context(|| name(f))?;
        let many = sheets.len() > 1;
        for (sheet_title, table) in sheets {
            let title = if many {
                format!("{stem} - {sheet_title}")
            } else {
                stem.clone()
            };
            let sheet_title = pdf_sheet::sheet_name(&title);
            let n = names.len() + 1;
            let ws = wb.add_worksheet();
            let _ = ws.set_name(pdf_sheet::unique_name(&mut names, &sheet_title, n));
            for (c, h) in table.columns.iter().enumerate() {
                ws.write_string_with_format(0, c as u16, h, &bold)?;
            }
            for (r, row) in table.rows.iter().enumerate() {
                let r = r as u32 + 1;
                for (c, cell) in row.iter().enumerate() {
                    let c = c as u16;
                    match cell {
                        data::Cell::Empty => {}
                        data::Cell::Bool(b) => {
                            ws.write_boolean(r, c, *b)?;
                        }
                        data::Cell::Int(n) => {
                            ws.write_number(r, c, *n as f64)?;
                        }
                        data::Cell::Float(x) => {
                            ws.write_number(r, c, *x)?;
                        }
                        data::Cell::Text(t) => {
                            ws.write_string(r, c, t)?;
                        }
                    }
                }
            }
        }
    }
    progress(total, total, "file");
    if names.is_empty() {
        bail!("no tables found in these files");
    }
    wb.save(out.path())
        .map_err(|e| anyhow!("could not write the Excel file ({e})"))?;
    Ok(())
}

/// Tables stacked into one; a column missing in one file stays empty there.
fn csv(
    files: &[PathBuf],
    lenient: bool,
    scratch: &TempDir,
    out: &output::Output,
    progress: ProgressFn,
) -> Result<()> {
    let total = files.len() as u32;
    let mut tables: Vec<data::Table> = Vec::new();
    for (i, f) in files.iter().enumerate() {
        progress(i as u32, total, "file");
        if data::reads(f) && kind::of(f) != Kind::Pdf {
            let table = data::read(f);
            if lenient && has_no_table(&table) {
                continue;
            }
            tables.push(table.with_context(|| name(f))?);
        } else {
            let made = piece(f, "csv", scratch);
            if lenient && has_no_table(&made) {
                continue;
            }
            for csv in made.with_context(|| name(f))? {
                tables.push(data::read(&csv)?);
            }
        }
    }
    progress(total, total, "file");
    if tables.is_empty() {
        bail!("no tables found in these files");
    }
    let mut columns: Vec<String> = Vec::new();
    for t in &tables {
        for c in &t.columns {
            if !columns.contains(c) {
                columns.push(c.clone());
            }
        }
    }
    let mut rows = Vec::new();
    for t in tables {
        let map: Vec<usize> = t
            .columns
            .iter()
            .map(|c| columns.iter().position(|x| x == c).unwrap_or(0))
            .collect();
        for row in t.rows {
            let mut full = vec![data::Cell::Empty; columns.len()];
            for (cell, &at) in row.into_iter().zip(&map) {
                full[at] = cell;
            }
            rows.push(full);
        }
    }
    data::write(&data::Table { columns, rows }, "csv", "merged", out)
}

/// Recordings or videos one after another. Videos take the first one's
/// size (others are fitted inside it, with bars), silent ones get silence.
fn recording(
    files: &[PathBuf],
    fmt: &str,
    out: &output::Output,
    progress: ProgressFn,
) -> Result<()> {
    let video = fmt == "mp4";
    let probes: Vec<media::Probe> = files
        .iter()
        .map(|f| media::probe(f).with_context(|| name(f)))
        .collect::<Result<_>>()?;
    for (f, p) in files.iter().zip(&probes) {
        if video && !p.has_video {
            bail!(
                "{}: has no picture; merge sound files to MP3 instead",
                name(f)
            );
        }
        if !video && !p.has_audio {
            bail!("{}: has no sound to merge", name(f));
        }
    }
    let (w, h) = probes
        .iter()
        .find(|p| p.width > 0)
        .map_or((1280, 720), |p| (p.width / 2 * 2, p.height / 2 * 2));
    let mut args: Vec<String> = Vec::new();
    for f in &files[1..] {
        args.push("-i".into());
        args.push(f.to_string_lossy().into_owned());
    }
    // Silence for videos without sound, as extra inputs after the files.
    let mut silence = files.len();
    let mut filter = String::new();
    let mut chain = String::new();
    for (i, p) in probes.iter().enumerate() {
        if video {
            filter.push_str(&format!(
                "[{i}:v]scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar=1,fps=30,format=yuv420p[v{i}];"
            ));
            chain.push_str(&format!("[v{i}]"));
        }
        let audio_in = if p.has_audio {
            format!("{i}:a")
        } else {
            args.extend([
                "-f".into(),
                "lavfi".into(),
                "-t".into(),
                format!("{:.3}", p.duration.max(0.1)),
                "-i".into(),
                "anullsrc=r=48000:cl=stereo".into(),
            ]);
            silence += 1;
            format!("{}:a", silence - 1)
        };
        filter.push_str(&format!(
            "[{audio_in}]aresample=48000,aformat=channel_layouts=stereo[a{i}];"
        ));
        chain.push_str(&format!("[a{i}]"));
    }
    let n = files.len();
    if video {
        filter.push_str(&format!("{chain}concat=n={n}:v=1:a=1[v][a]"));
        args.extend(["-filter_complex".into(), filter]);
        args.extend(["-map".into(), "[v]".into(), "-map".into(), "[a]".into()]);
        args.extend(media::h264_args(23));
        args.extend(["-c:a".into(), "aac".into(), "-b:a".into(), "192k".into()]);
        args.extend(["-movflags".into(), "+faststart".into()]);
    } else {
        filter.push_str(&format!("{chain}concat=n={n}:v=0:a=1[a]"));
        args.extend([
            "-filter_complex".into(),
            filter,
            "-map".into(),
            "[a]".into(),
        ]);
        args.extend([
            "-c:a".into(),
            media::first_available(&["libmp3lame"]).into(),
            "-q:a".into(),
            "2".into(),
        ]);
    }
    let duration: f64 = probes.iter().map(|p| p.duration).sum();
    media::run_ffmpeg(&files[0], &args, out.path(), duration, progress)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noop(_: u32, _: u32, _: &'static str) {}

    #[test]
    fn merges_pdfs_photos_and_tables() {
        let dir = TempDir::new("merge-test").unwrap();
        let a = dir.join("part 2.png");
        let b = dir.join("part 10.png");
        image::RgbImage::from_pixel(100, 200, image::Rgb([200, 0, 0]))
            .save(&a)
            .unwrap();
        image::RgbImage::from_pixel(200, 100, image::Rgb([0, 0, 200]))
            .save(&b)
            .unwrap();
        // Two PDFs (made from the photos) + a photo -> one 3-page PDF.
        let pa = piece(&a, "pdf", &dir).unwrap().remove(0);
        let pb = piece(&b, "pdf", &dir).unwrap().remove(0);
        let made = run(
            &[pb.clone(), pa.clone(), a.clone()],
            "merge:pdf",
            None,
            &noop,
        )
        .unwrap();
        let merged = &made.outputs[0];
        assert!(merged.to_string_lossy().contains("_merged.pdf"));
        let pages = convert_one(merged, "png", &noop).unwrap().outputs;
        assert_eq!(pages.len(), 3);
        // Nothing but the merged file was written next to the originals.
        let names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            !names
                .iter()
                .any(|n| n.ends_with(".pdf") && n.contains("merged 2"))
        );

        // Two CSVs with different columns -> one table with both.
        let c1 = dir.join("north.csv");
        let c2 = dir.join("south.csv");
        std::fs::write(&c1, "city,sales\nPune,3\n").unwrap();
        std::fs::write(&c2, "city,returns\nGoa,1\n").unwrap();
        let csv = run(&[c1.clone(), c2.clone()], "merge:csv", None, &noop).unwrap();
        let text = std::fs::read_to_string(&csv.outputs[0]).unwrap();
        assert!(text.starts_with("city,sales,returns\n"), "{text}");
        assert!(text.contains("Goa,,1"), "{text}");
        let xlsx = run(&[c1, c2], "merge:xlsx", None, &noop).unwrap();
        let sheets = data::read_sheets(&xlsx.outputs[0]).unwrap();
        assert_eq!(sheets.len(), 2);

        // A picture without words doesn't stop a merge into plain text.
        let note = dir.join("note.txt");
        std::fs::write(&note, "hello there").unwrap();
        let txt = run(&[a.clone(), note], "merge:txt", None, &noop).unwrap();
        let text = std::fs::read_to_string(&txt.outputs[0]).unwrap();
        assert!(text.contains("hello there"), "{text}");
        assert!(text.contains("[Picture: part 2.png]"), "{text}");

        assert!(
            run(&[a], "merge:pdf", None, &noop).is_err(),
            "needs two files"
        );
    }
}

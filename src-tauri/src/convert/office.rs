//! Word, Excel, PowerPoint, ODF and RTF through LibreOffice in headless mode
//! (free, installed separately). Runs one conversion at a time with a private
//! profile so it never touches the user's own LibreOffice settings.

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};

use super::{output::Output, process, temp::TempDir};

/// What to tell the user when LibreOffice is missing: which conversion
/// needs it, where to get it, and that no restart is needed.
pub fn install_hint(input: &Path, target: &str) -> String {
    let what =
        match super::kind::ext(input).as_str() {
            "doc" | "docx" | "docm" | "dot" | "dotx" | "dotm" | "odt" | "fodt" | "rtf"
            | "pages" => "Word documents",
            "xls" | "xlsx" | "xlsm" | "xlsb" | "xlt" | "xltx" | "xltm" | "ods" | "fods"
            | "numbers" => "spreadsheets",
            "ppt" | "pptx" | "pptm" | "pps" | "ppsx" | "ppsm" | "pot" | "potx" | "potm" | "odp"
            | "fodp" | "key" => "presentations",
            _ => "this conversion",
        };
    let to = target.to_ascii_uppercase();
    format!(
        "turning {what} into {to} needs LibreOffice (free, works offline). \
         Install it from libreoffice.org, then drop the file again; no restart needed"
    )
}
const TIMEOUT: Duration = Duration::from_secs(240);

/// LibreOffice allows one headless instance per profile.
static LOCK: Mutex<()> = Mutex::new(());

/// The soffice binary, if LibreOffice is installed.
pub fn find() -> Option<&'static Path> {
    // Not remembered when missing: installing LibreOffice works at once.
    static FOUND: super::lazy::Lazy<PathBuf> = super::lazy::Lazy::new();
    FOUND
        .get_or_try(|| locate().ok_or(()))
        .ok()
        .map(PathBuf::as_path)
}

fn locate() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    #[cfg(target_os = "macos")]
    {
        candidates.push("/Applications/LibreOffice.app/Contents/MacOS/soffice".into());
        if let Some(home) = std::env::var_os("HOME") {
            candidates
                .push(Path::new(&home).join("Applications/LibreOffice.app/Contents/MacOS/soffice"));
        }
    }
    #[cfg(windows)]
    for var in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"] {
        if let Some(dir) = std::env::var_os(var) {
            candidates.push(Path::new(&dir).join(r"LibreOffice\program\soffice.exe"));
        }
    }
    #[cfg(target_os = "linux")]
    {
        candidates.extend(
            [
                "/usr/bin/soffice",
                "/usr/bin/libreoffice",
                "/usr/local/bin/soffice",
                "/snap/bin/libreoffice",
                "/opt/libreoffice/program/soffice",
            ]
            .map(PathBuf::from),
        );
    }
    if let Some(found) = candidates.into_iter().find(|p| p.is_file()) {
        return Some(found);
    }
    // Finally anything named soffice/libreoffice on PATH.
    let exe = if cfg!(windows) {
        "soffice.exe"
    } else {
        "soffice"
    };
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .flat_map(|d| [d.join(exe), d.join("libreoffice")])
            .find(|p| p.is_file())
    })
}

/// LibreOffice's `--convert-to` argument for a Spinvert target.
fn filter_for(target: &str) -> Option<&'static str> {
    Some(match target {
        "pdf" => "pdf",
        "docx" => "docx:MS Word 2007 XML",
        "xlsx" => "xlsx:Calc MS Excel 2007 XML",
        "pptx" => "pptx:Impress MS PowerPoint 2007 XML",
        "odt" => "odt",
        "rtf" => "rtf",
        "epub" => "epub",
        "html" => "html:XHTML Writer File:UTF8",
        "txt" => "txt:Text (encoded):UTF8",
        _ => return None,
    })
}

pub fn supports(target: &str) -> bool {
    filter_for(target).is_some()
}

/// Convert `input` with LibreOffice and write the result to `out`.
pub fn convert(input: &Path, target: &str, out: &Output) -> Result<()> {
    let produced = convert_to_temp(input, target)?;
    super::temp::move_file(&produced.1, out.path()).context("could not save the result")?;
    Ok(())
}

/// Convert into a scratch directory; returns it (keep it alive) and the file.
pub fn convert_to_temp(input: &Path, target: &str) -> Result<(TempDir, PathBuf)> {
    let soffice = find().ok_or_else(|| anyhow!(install_hint(input, target)))?;
    let filter = filter_for(target).ok_or_else(|| anyhow!("LibreOffice can't make {target}"))?;
    match run_once(soffice, filter, input, target) {
        Err(e) if !e.to_string().contains("took too long") && profile_dir().exists() => {
            // A damaged profile (crash mid-write, LibreOffice upgrade) breaks
            // every later run: start a fresh one and try once more.
            {
                let _one_at_a_time = LOCK.lock().unwrap_or_else(|e| e.into_inner());
                let _ = std::fs::remove_dir_all(profile_dir());
            }
            run_once(soffice, filter, input, target)
        }
        other => other,
    }
}

fn run_once(
    soffice: &Path,
    filter: &str,
    input: &Path,
    target: &str,
) -> Result<(TempDir, PathBuf)> {
    let work = TempDir::new("lo")?;
    // Fonts the document asks for that nobody has get a close stand-in,
    // instead of LibreOffice's default serif (PDF only: other formats keep
    // the document's own font names).
    let stand_ins = if target == "pdf" {
        missing_fonts(input)
    } else {
        Vec::new()
    };
    let mut cmd = Command::new(soffice);
    cmd.arg(format!(
        "-env:UserInstallation={}",
        file_url(&profile_dir())
    ))
    .args([
        "--headless",
        "--invisible",
        "--norestore",
        "--nolockcheck",
        "--nodefault",
        "--nofirststartwizard",
    ]);
    // PDF -> Word: import into Writer (editable text) instead of Draw.
    if super::kind::ext(input) == "pdf" && target != "pdf" {
        cmd.arg("--infilter=writer_pdf_import");
    }
    cmd.arg("--convert-to")
        .arg(filter)
        .arg("--outdir")
        .arg(work.path())
        .arg(input);

    {
        let _one_at_a_time = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        link_office_fonts();
        set_font_stand_ins(&stand_ins);
        process::run(&mut cmd, TIMEOUT, "LibreOffice")?;
    }

    let produced = std::fs::read_dir(work.path())?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| p.is_file())
        .ok_or_else(|| anyhow!("LibreOffice could not convert this file"))?;
    if std::fs::metadata(&produced).map_or(0, |m| m.len()) == 0 {
        bail!("LibreOffice produced an empty file");
    }
    Ok((work, produced))
}

/// Microsoft Office keeps its fonts (Aptos, Calibri, Cambria...) inside the
/// apps, where LibreOffice can't see them, so it would swap in other fonts
/// and move every line and page break. Linking them into our LibreOffice
/// profile's font folder makes Office -> PDF use the document's real fonts.
fn link_office_fonts() {
    #[cfg(target_os = "macos")]
    {
        let dest = profile_dir().join("user/fonts");
        for app in ["Microsoft Word", "Microsoft Excel", "Microsoft PowerPoint"] {
            let src = Path::new("/Applications")
                .join(format!("{app}.app"))
                .join("Contents/Resources/DFonts");
            let Ok(entries) = std::fs::read_dir(&src) else {
                continue;
            };
            let _ = std::fs::create_dir_all(&dest);
            for e in entries.flatten() {
                let path = e.path();
                let font = matches!(super::kind::ext(&path).as_str(), "ttf" | "otf" | "ttc");
                let link = dest.join(e.file_name());
                if font && std::fs::symlink_metadata(&link).is_err() {
                    let _ = std::os::unix::fs::symlink(&path, &link);
                }
            }
        }
    }
}

/// Font families named inside an Office/ODF file (zip of XML parts).
fn document_fonts(input: &Path) -> Vec<String> {
    use std::io::Read;
    let Ok(file) = std::fs::File::open(input) else {
        return Vec::new();
    };
    let Ok(mut zip) = zip::ZipArchive::new(file) else {
        return Vec::new(); // legacy binary formats: nothing to read
    };
    let mut fonts: Vec<String> = Vec::new();
    for i in 0..zip.len() {
        let Ok(mut entry) = zip.by_index(i) else {
            continue;
        };
        if !entry.name().is_ok_and(|n| n.ends_with(".xml")) || entry.size() > 32 << 20 {
            continue;
        }
        let mut xml = String::new();
        if entry.read_to_string(&mut xml).is_err() {
            continue;
        }
        for key in [
            "<a:latin typeface=\"",
            "w:ascii=\"",
            "w:hAnsi=\"",
            "<name val=\"",
            "svg:font-family=\"",
        ] {
            for part in xml.split(key).skip(1) {
                let Some(name) = part.split('"').next() else {
                    continue;
                };
                let name = name.replace("&apos;", "").replace('\'', "");
                let name = name.trim();
                // Latin text fonts only: script fonts (CJK, Thai, Indic) are
                // better left to LibreOffice's per-character fallback.
                if !name.is_empty()
                    && name.is_ascii()
                    && !name.starts_with('+')
                    && name.len() < 64
                    && !fonts.iter().any(|f| f == name)
                {
                    fonts.push(name.to_string());
                }
            }
        }
    }
    fonts
}

/// (missing font, stand-in) for every font LibreOffice can't draw.
/// Symbol fonts are left alone: a letter font would show wrong glyphs.
fn missing_fonts(input: &Path) -> Vec<(String, String)> {
    document_fonts(input)
        .into_iter()
        .filter(|f| {
            let l = f.to_ascii_lowercase();
            ![
                "symbol",
                "wingdings",
                "webdings",
                "dingbat",
                "marlett",
                "emoji",
            ]
            .iter()
            .any(|k| l.contains(k))
        })
        .filter(|f| !super::fonts::libreoffice_has(f))
        .map(|f| {
            let to = super::fonts::similar(&f, false, false);
            (f, to)
        })
        .collect()
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Writes LibreOffice's font replacement table into our profile (one
/// setting line per item, as LibreOffice itself writes them).
fn set_font_stand_ins(pairs: &[(String, String)]) {
    const KEY: &str = "/org.openoffice.Office.Common/Font/Substitution";
    let path = profile_dir().join("user/registrymodifications.xcu");
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    if pairs.is_empty() && !old.contains(KEY) {
        return;
    }
    let mut lines: Vec<String> = old
        .lines()
        .filter(|l| !l.contains(KEY) && !l.contains("</oor:items>"))
        .map(str::to_string)
        .collect();
    if !lines.iter().any(|l| l.contains("<oor:items")) {
        lines = vec![
            r#"<?xml version="1.0" encoding="UTF-8"?>"#.into(),
            r#"<oor:items xmlns:oor="http://openoffice.org/2001/registry" xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#.into(),
        ];
    }
    if !pairs.is_empty() {
        lines.push(format!(
            r#"<item oor:path="{KEY}"><prop oor:name="Replacement" oor:op="fuse"><value>true</value></prop></item>"#
        ));
        for (i, (from, to)) in pairs.iter().enumerate() {
            lines.push(format!(
                r#"<item oor:path="{KEY}/FontPairs"><node oor:name="_{i}" oor:op="replace"><prop oor:name="Always" oor:op="fuse"><value>true</value></prop><prop oor:name="OnScreenOnly" oor:op="fuse"><value>false</value></prop><prop oor:name="ReplaceFont" oor:op="fuse"><value>{}</value></prop><prop oor:name="SubstituteFont" oor:op="fuse"><value>{}</value></prop></node></item>"#,
                xml_escape(from),
                xml_escape(to)
            ));
        }
    }
    lines.push("</oor:items>".into());
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&path, lines.join("\n") + "\n");
}

/// Spinvert's own LibreOffice profile: first run creates it (slow), later
/// runs reuse it. Kept in the user's cache folder, never in a shared /tmp
/// where another account could plant settings or macros.
fn profile_dir() -> PathBuf {
    let base = if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Caches"))
    } else if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
    };
    base.unwrap_or_else(std::env::temp_dir)
        .join("app.spinvert.desktop")
        .join("libreoffice-profile")
}

fn file_url(path: &Path) -> String {
    // Percent-encoded: a user name with accents or a space must not break it.
    let s: String = path
        .to_string_lossy()
        .replace('\\', "/")
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b':' | b'-' | b'_' | b'.' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect();
    if s.starts_with('/') {
        format!("file://{s}")
    } else {
        format!("file:///{s}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_file_urls() {
        assert_eq!(file_url(Path::new("/tmp/a b")), "file:///tmp/a%20b");
        assert_eq!(file_url(Path::new(r"C:\Temp\x")), "file:///C:/Temp/x");
        assert_eq!(
            file_url(Path::new(r"C:\Users\José 50%")),
            "file:///C:/Users/Jos%C3%A9%2050%25"
        );
    }

    /// Runs only where LibreOffice is installed.
    #[test]
    fn converts_html_to_pdf_and_docx_when_available() {
        if find().is_none() {
            eprintln!("LibreOffice not installed; skipping");
            return;
        }
        let dir = TempDir::new("lo-test").unwrap();
        let html = dir.join("doc.html");
        std::fs::write(&html, "<h1>Hello</h1><p>Spinvert test</p>").unwrap();
        for target in ["pdf", "docx", "odt"] {
            let (_work, out) = convert_to_temp(&html, target).unwrap();
            assert_eq!(super::super::kind::ext(&out), target);
        }
    }
}

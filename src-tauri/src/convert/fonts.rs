//! Which fonts this computer has, and the closest one when a document asks
//! for a font it doesn't have. Used by PDF -> Word (so Word shows the PDF's
//! look) and by Office -> PDF (so LibreOffice doesn't fall back to a serif).

use std::path::PathBuf;
use std::sync::OnceLock;

/// Open fonts that share every character width with an Office font.
pub fn same_metrics(font: &str) -> Option<&'static str> {
    match font {
        "Liberation Sans" | "Arimo" => Some("Arial"),
        "Liberation Serif" | "Tinos" => Some("Times New Roman"),
        "Liberation Mono" | "Cousine" => Some("Courier New"),
        "Carlito" => Some("Calibri"),
        "Caladea" => Some("Cambria"),
        _ => None,
    }
}

fn squash(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase()
}

/// Squashed font file names under `dirs` (recursively, bounded).
fn scan(dirs: Vec<PathBuf>) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = dirs;
    let mut budget = 20_000;
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            budget -= 1;
            if budget == 0 {
                return out;
            }
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Some(stem) = p.file_stem() {
                out.push(squash(&stem.to_string_lossy()));
            }
        }
    }
    out
}

/// Fonts on this computer: the system's, the user's and Microsoft Office's.
fn system_fonts() -> &'static [String] {
    static FONTS: OnceLock<Vec<String>> = OnceLock::new();
    FONTS.get_or_init(|| {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_default();
        let mut dirs: Vec<PathBuf> = vec![
            "/System/Library/Fonts".into(),
            "/Library/Fonts".into(),
            home.join("Library/Fonts"),
            "/usr/share/fonts".into(),
            "/usr/local/share/fonts".into(),
            home.join(".local/share/fonts"),
            home.join(".fonts"),
        ];
        for app in ["Word", "Excel", "PowerPoint"] {
            dirs.push(
                format!("/Applications/Microsoft {app}.app/Contents/Resources/DFonts").into(),
            );
        }
        if let Some(win) = std::env::var_os("WINDIR") {
            dirs.push(PathBuf::from(win).join("Fonts"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            dirs.push(PathBuf::from(local).join("Microsoft/Windows/Fonts"));
        }
        let mut fonts = scan(dirs);
        fonts.extend(registered_fonts());
        fonts
    })
}

/// Windows names its font files in short codes (trebuc.ttf is Trebuchet MS):
/// the registry has the real names.
#[cfg(windows)]
fn registered_fonts() -> Vec<String> {
    const KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts";
    ["HKLM", "HKCU"]
        .iter()
        .filter_map(|hive| {
            let mut cmd = std::process::Command::new("reg");
            cmd.args(["query", &format!(r"{hive}\{KEY}")]);
            super::process::quiet(&mut cmd).output().ok()
        })
        .flat_map(|out| registry_names(&String::from_utf8_lossy(&out.stdout)))
        .collect()
}

#[cfg(not(windows))]
fn registered_fonts() -> Vec<String> {
    Vec::new()
}

/// `reg query` lines, "    Cambria & Cambria Math (TrueType)    REG_SZ    cambria.ttc",
/// to squashed names.
#[cfg_attr(not(windows), allow(dead_code))]
fn registry_names(listing: &str) -> Vec<String> {
    listing
        .lines()
        .filter_map(|l| l.split("    REG_SZ").next().filter(|n| *n != l))
        .map(|n| n.split(" (").next().unwrap_or(n))
        .flat_map(|n| n.split(" & "))
        .map(squash)
        .filter(|n| !n.is_empty())
        .collect()
}

/// Fonts LibreOffice brings with it (Liberation, Carlito, DejaVu...).
fn libreoffice_fonts() -> &'static [String] {
    static FONTS: OnceLock<Vec<String>> = OnceLock::new();
    FONTS.get_or_init(|| {
        let mut dirs = Vec::new();
        if let Some(soffice) = super::office::find()
            && let Some(root) = soffice.parent().and_then(|p| p.parent())
        {
            dirs.push(root.join("Resources/fonts")); // macOS bundle
            dirs.push(root.join("share/fonts")); // Windows/Linux
        }
        scan(dirs)
    })
}

fn has(list: &[String], family: &str) -> bool {
    let want = squash(family);
    !want.is_empty() && list.iter().any(|f| f.starts_with(&want))
}

/// This computer (or Microsoft Office) has the font.
pub fn installed(family: &str) -> bool {
    has(system_fonts(), family)
}

/// A font file of exactly this family (plain or a style of it), not just a
/// name that starts the same ("Segoe" is not "Segoe UI Symbol").
fn installed_family(family: &str) -> bool {
    const STYLES: &[&str] = &[
        "",
        "regular",
        "bold",
        "italic",
        "bolditalic",
        "light",
        "medium",
        "semibold",
        "black",
        "thin",
        "oblique",
        "boldoblique",
        "mt",
        "boldmt",
    ];
    let want = squash(family);
    system_fonts().iter().any(|f| {
        f.strip_prefix(want.as_str())
            .is_some_and(|rest| STYLES.contains(&rest))
    })
}

/// LibreOffice can draw the font (installed, or one it brings).
pub fn libreoffice_has(family: &str) -> bool {
    installed(family) || has(libreoffice_fonts(), family)
}

/// The closest installed font: the same family without its variant words
/// ("Helvetica Now Text" -> "Helvetica"), else a common serif, mono or sans.
pub fn similar(font: &str, serif: bool, mono: bool) -> String {
    if let Some(f) = same_metrics(font) {
        return f.into();
    }
    let words: Vec<&str> = font.split_whitespace().collect();
    for n in (1..words.len()).rev() {
        let base = words[..n].join(" ");
        if base.len() >= 4 && installed_family(&base) {
            return base;
        }
    }
    let lower = font.to_ascii_lowercase();
    let has_any = |keys: &[&str]| keys.iter().any(|k| lower.contains(k));
    if mono || has_any(&["mono", "code", "courier", "consol"]) {
        "Courier New".into()
    } else if (serif || has_any(&["serif", "times", "roman", "garamond", "georgia", "book"]))
        && !lower.contains("sans")
    {
        "Times New Roman".into()
    } else {
        "Arial".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_windows_font_names() {
        let listing = "\r\nHKEY_LOCAL_MACHINE\\SOFTWARE\\Fonts\r\n    \
            Trebuchet MS Bold (TrueType)    REG_SZ    trebucbd.ttf\r\n    \
            Cambria & Cambria Math (TrueType)    REG_SZ    cambria.ttc\r\n";
        assert_eq!(
            registry_names(listing),
            ["trebuchetmsbold", "cambria", "cambriamath"]
        );
    }

    #[test]
    fn picks_a_close_font() {
        assert_eq!(similar("Liberation Sans", false, false), "Arial");
        assert_eq!(similar("Some Brand Serif", false, false), "Times New Roman");
        assert_eq!(similar("Brand Mono", false, false), "Courier New");
        assert_eq!(similar("Ubuntu", false, false), "Arial");
    }
}

//! Low-level PDF reading for the layout engine (pdf_word.rs): words with
//! their font, size, weight, colour and link; ruled lines and filled boxes;
//! OCR for scanned pages; and ruled-table grids built from border lines.

use anyhow::{Result, anyhow};
use pdfium_render::prelude::*;

use super::pdf_word::{CellOut, Grid, Seg, Word};

/// Snap distance for lines and positions, in points.
pub(super) const SNAP: f32 = 3.0;

/// A scanned page: OCR (platform/ocr.rs) for the words, and table border
/// lines found in the pixels, so scanned tables come back as tables.
#[cfg(any(target_os = "macos", windows))]
pub(super) fn ocr_page(page: &PdfPage) -> Result<(Vec<Word>, Vec<Seg>, Vec<Seg>)> {
    let (pw, ph) = (page.width().value, page.height().value);
    // ~300 DPI is where OCR accuracy stops improving.
    let cfg = PdfRenderConfig::new()
        .scale_page_by_factor(300.0 / 72.0)
        .set_maximum_width(5000)
        .set_maximum_height(5000);
    let image = page
        .render_with_config(&cfg)
        .and_then(|b| b.as_image())
        .map_err(|e| anyhow!("could not render the page ({e})"))?;
    let lines = crate::platform::ocr::recognize_text(&image)?;

    // One body size for the page; only clearly taller lines count as headings.
    let mut heights: Vec<f32> = lines.iter().map(|l| (l.y1 - l.y0) as f32 * ph).collect();
    heights.sort_by(f32::total_cmp);
    let median = heights.get(heights.len() / 2).copied().unwrap_or(12.0);
    let words = lines
        .into_iter()
        .filter(|l| !l.text.trim().is_empty())
        .map(|l| {
            let (y0, y1) = (l.y0 as f32 * ph, l.y1 as f32 * ph);
            let h = y1 - y0;
            let size = if h > median * 1.5 {
                h * 0.8
            } else {
                median * 0.8
            };
            Word {
                x0: l.x0 as f32 * pw,
                x1: l.x1 as f32 * pw,
                y0,
                y1,
                text: l.text.trim().to_string(),
                size: size.clamp(6.0, 72.0),
                bold: false,
                italic: false,
                color: "000000".into(),
                font: "Calibri".into(),
                link: None,
                bg: None,
            }
        })
        .collect();
    let (h, v) = image_rules(
        &image.to_luma8(),
        pw / image.width() as f32,
        ph / image.height() as f32,
    );
    Ok((words, h, v))
}

#[cfg(not(any(target_os = "macos", windows)))]
pub(super) fn ocr_page(_page: &PdfPage) -> Result<(Vec<Word>, Vec<Seg>, Vec<Seg>)> {
    Err(anyhow!(
        "this PDF is a scan; reading scans needs macOS or Windows for now"
    ))
}

/// Long dark straight runs in a scan are table borders. `sx`/`sy` convert
/// pixels to points. (Used by OCR: macOS and Windows for now.)
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub(super) fn image_rules(gray: &image::GrayImage, sx: f32, sy: f32) -> (Vec<Seg>, Vec<Seg>) {
    let (w, h) = (gray.width() as usize, gray.height() as usize);
    let dark = |x: usize, y: usize| gray.get_pixel(x as u32, y as u32)[0] < 140;
    // A border is at least 6% of the page long; text strokes never are.
    let (min_h, min_v) = (w * 6 / 100, h * 4 / 100);
    let mut hs: Vec<Seg> = Vec::new();
    for y in 0..h {
        let mut run = 0usize;
        for x in 0..=w {
            if x < w && dark(x, y) {
                run += 1;
            } else {
                if run >= min_h {
                    hs.push(Seg {
                        a: y as f32 * sy,
                        b0: (x - run) as f32 * sx,
                        b1: x as f32 * sx,
                    });
                }
                run = 0;
            }
        }
    }
    let mut vs: Vec<Seg> = Vec::new();
    for x in 0..w {
        let mut run = 0usize;
        for y in 0..=h {
            if y < h && dark(x, y) {
                run += 1;
            } else {
                if run >= min_v {
                    vs.push(Seg {
                        a: x as f32 * sx,
                        b0: (y - run) as f32 * sy,
                        b1: y as f32 * sy,
                    });
                }
                run = 0;
            }
        }
    }
    (merge_thick(hs), merge_thick(vs))
}

/// A 3-pixel-thick line shows up as 3 neighbouring runs; keep one.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub(super) fn merge_thick(mut segs: Vec<Seg>) -> Vec<Seg> {
    segs.sort_by(|a, b| a.a.total_cmp(&b.a).then(a.b0.total_cmp(&b.b0)));
    let mut out: Vec<Seg> = Vec::new();
    for s in segs {
        if let Some(last) = out
            .iter_mut()
            .rev()
            .take(8)
            .find(|l| (s.a - l.a).abs() < 2.0 && s.b0 < l.b1 && s.b1 > l.b0)
        {
            last.b0 = last.b0.min(s.b0);
            last.b1 = last.b1.max(s.b1);
        } else {
            out.push(s);
        }
    }
    out
}

pub(super) fn page_words(page: &PdfPage) -> Result<Vec<Word>> {
    let height = page.height().value;
    let text = page
        .text()
        .map_err(|e| anyhow!("could not read the text ({e})"))?;
    let mut words: Vec<Word> = Vec::new();
    let mut cur: Option<Word> = None;
    for ch in text.chars().iter() {
        let Some(c) = ch.unicode_char() else { continue };
        // PDFium marks a soft hyphen at a line break with U+0002; other
        // control characters are invalid in Word's XML.
        let c = if c == '\u{2}' { '-' } else { c };
        if c.is_control() && !c.is_whitespace() {
            continue;
        }
        let Ok(r) = ch.loose_bounds() else { continue };
        let size = ch.scaled_font_size().value.max(1.0);
        let (x0, x1) = (r.left().value, r.right().value);
        let (y0, y1) = (height - r.top().value, height - r.bottom().value);
        if c.is_whitespace() || c == '\u{0}' {
            if let Some(w) = cur.take() {
                words.push(w);
            }
            continue;
        }
        let color = ch
            .fill_color()
            .map(|c| format!("{:02X}{:02X}{:02X}", c.red(), c.green(), c.blue()))
            .unwrap_or_else(|_| "000000".into());
        let font = installed_or_similar(
            family(&ch.font_name()),
            ch.font_is_serif(),
            ch.font_is_fixed_pitch(),
        );
        let bold = ch.font_weight().is_some_and(|w| {
            matches!(
                w,
                PdfFontWeight::Weight600
                    | PdfFontWeight::Weight700Bold
                    | PdfFontWeight::Weight800
                    | PdfFontWeight::Weight900
            )
        }) || ch.font_name().to_ascii_lowercase().contains("bold");
        let italic = ch.font_is_italic() || {
            let n = ch.font_name().to_ascii_lowercase();
            n.contains("italic") || n.contains("oblique")
        };
        match &mut cur {
            Some(w)
                if (-size..size * 0.3).contains(&(x0 - w.x1))
                    && (y0 - w.y0).abs() < size * 0.5
                    && w.bold == bold
                    && w.italic == italic
                    && w.color == color =>
            {
                w.text.push(c);
                w.x1 = w.x1.max(x1);
                w.y0 = w.y0.min(y0);
                w.y1 = w.y1.max(y1);
            }
            _ => {
                if let Some(w) = cur.take() {
                    words.push(w);
                }
                cur = Some(Word {
                    x0,
                    x1,
                    y0,
                    y1,
                    text: c.to_string(),
                    size,
                    bold,
                    italic,
                    color,
                    font,
                    link: None,
                    bg: None,
                });
            }
        }
    }
    if let Some(w) = cur {
        words.push(w);
    }
    apply_links(page, &mut words);
    Ok(words)
}

/// Link areas on the page give their words a target; bare web addresses
/// and e-mail addresses in the text become links too.
fn apply_links(page: &PdfPage, words: &mut [Word]) {
    let h = page.height().value;
    for link in page.links().iter() {
        let Some(action) = link.action() else {
            continue;
        };
        let Some(uri) = action.as_uri_action().and_then(|u| u.uri().ok()) else {
            continue;
        };
        let Ok(r) = link.rect() else { continue };
        let q = r.to_quad_points();
        let (x0, x1) = (q.left().value, q.right().value);
        let (y0, y1) = (h - q.top().value, h - q.bottom().value);
        for w in words.iter_mut() {
            let (cx, cy) = (w.cx(), w.cy());
            if x0 - 1.0 <= cx && cx <= x1 + 1.0 && y0 - 1.0 <= cy && cy <= y1 + 1.0 {
                w.link = Some(uri.clone());
            }
        }
    }
    for w in words.iter_mut().filter(|w| w.link.is_none()) {
        w.link = url_in(&w.text);
    }
}

/// "www.example.org," -> "https://www.example.org"; "a@b.com" -> mailto.
pub(super) fn url_in(text: &str) -> Option<String> {
    let t = text.trim_matches(|c: char| "()[]<>\"'“”‘’".contains(c));
    let t = t.trim_end_matches(['.', ',', ';', ':', '!', '?']);
    if t.starts_with("https://") || t.starts_with("http://") {
        Some(t.to_string())
    } else if t.starts_with("www.") && t.len() > 7 && t[4..].contains('.') {
        Some(format!("https://{t}"))
    } else if let Some((user, domain)) = t.split_once('@')
        && !user.is_empty()
        && domain.contains('.')
        && !domain.ends_with('.')
        && t.chars()
            .all(|c| c.is_alphanumeric() || "@._-+".contains(c))
    {
        Some(format!("mailto:{t}"))
    } else {
        None
    }
}

/// "ABCDEF+Calibri-Bold" -> "Calibri"; PostScript names -> Word names.
pub(super) fn family(name: &str) -> String {
    let n = name.split_once('+').map_or(name, |(_, b)| b);
    let n = n.split(['-', ',']).next().unwrap_or(n);
    let n = n.trim_end_matches("MT").trim_end_matches("PS");
    match n {
        "TimesNewRoman" | "TimesNewRomanPS" | "Times" => "Times New Roman".into(),
        "CourierNew" => "Courier New".into(),
        "ArialNarrow" => "Arial Narrow".into(),
        "SegoeUI" => "Segoe UI".into(),
        "" => "Calibri".into(),
        other => spaced(other),
    }
}

/// The PDF's font when this computer (or Word) has it; otherwise a
/// metric-compatible or similar font that is always there, so Word
/// doesn't pick a random substitute.
pub(super) fn installed_or_similar(font: String, serif: bool, mono: bool) -> String {
    if super::fonts::installed(&font) && super::fonts::same_metrics(&font).is_none() {
        return font;
    }
    super::fonts::similar(&font, serif, mono)
}

/// PostScript names drop the spaces: "LiberationSans" -> "Liberation Sans",
/// "HelveticaNeue" -> "Helvetica Neue". Word needs the spaced family name.
fn spaced(name: &str) -> String {
    let mut out = String::new();
    let mut prev_lower = false;
    for c in name.chars() {
        if c.is_ascii_uppercase() && prev_lower && !out.ends_with("Deja") {
            out.push(' ');
        }
        prev_lower = c.is_ascii_lowercase();
        out.push(c);
    }
    out
}

/// A filled shape (cell background): position, colour as RRGGBB, and
/// whether it is a plain rectangle.
#[derive(Debug, Clone)]
pub(super) struct Fill {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub color: String,
    pub rect: bool,
}

/// Border lines: thin paths become lines; stroked rectangles give four edges.
/// The colour and thickness of a border line, at its centre.
#[derive(Debug, Clone)]
pub(super) struct Ink {
    pub x: f32,
    pub y: f32,
    pub color: String,
    pub width: f32,
}

pub(super) fn page_rules(page: &PdfPage) -> (Vec<Seg>, Vec<Seg>, Vec<Fill>, Vec<Ink>) {
    let height = page.height().value;
    let (mut h, mut v, mut fills, mut inks) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for obj in page.objects().iter() {
        let Some(path) = obj.as_path_object() else {
            continue;
        };
        let Ok(q) = obj.bounds() else { continue };
        let (l, r) = (q.left().value, q.right().value);
        let (t, b) = (height - q.top().value, height - q.bottom().value);
        let (w, ht) = (r - l, b - t);
        let filled = path.fill_mode().is_ok_and(|m| m != PdfPathFillMode::None);
        if filled
            && w > 4.0
            && ht > 4.0
            && let Ok(c) = obj.fill_color()
            && !(c.red() > 251 && c.green() > 251 && c.blue() > 251)
        {
            fills.push(Fill {
                x0: l,
                y0: t,
                x1: r,
                y1: b,
                color: format!("{:02X}{:02X}{:02X}", c.red(), c.green(), c.blue()),
                rect: path.segments().len() <= 6,
            });
        }
        // White lines (gaps between coloured cells) and unpainted clip paths
        // are not borders.
        let stroked = path.is_stroked().unwrap_or(false);
        let ink = if stroked {
            obj.stroke_color()
        } else {
            obj.fill_color()
        };
        let invisible = (!stroked && !filled)
            || ink.as_ref().is_ok_and(|c| {
                c.alpha() == 0 || (c.red() > 240 && c.green() > 240 && c.blue() > 240)
            });
        if invisible {
            continue;
        }
        if let Ok(c) = &ink {
            let width = if w <= 2.5 || ht <= 2.5 {
                w.min(ht)
            } else {
                obj.stroke_width().map_or(0.75, |x| x.value)
            };
            inks.push(Ink {
                x: (l + r) / 2.0,
                y: (t + b) / 2.0,
                color: format!("{:02X}{:02X}{:02X}", c.red(), c.green(), c.blue()),
                width: width.max(0.25),
            });
        }
        if ht <= 2.5 && w > 4.0 {
            h.push(Seg {
                a: (t + b) / 2.0,
                b0: l,
                b1: r,
            });
        } else if w <= 2.5 && ht > 4.0 {
            v.push(Seg {
                a: (l + r) / 2.0,
                b0: t,
                b1: b,
            });
        } else if w > 4.0 && ht > 4.0 && stroked {
            h.push(Seg { a: t, b0: l, b1: r });
            h.push(Seg { a: b, b0: l, b1: r });
            v.push(Seg { a: l, b0: t, b1: b });
            v.push(Seg { a: r, b0: t, b1: b });
        }
    }
    (h, v, fills, inks)
}

/// Clusters of touching border lines that form a grid of at least 2x2 cells.
#[allow(clippy::type_complexity)]
pub(super) fn tables(h: &[Seg], v: &[Seg]) -> Vec<(f32, (Vec<Seg>, Vec<Seg>))> {
    tables_tol(h, v, SNAP)
}

/// Grids from coloured cell backgrounds: each box gives four edges, and
/// boxes a few points apart (white gaps between cells) still join up.
pub(super) const FILL_SNAP: f32 = 5.0;

pub(super) fn fill_edges(fills: &[Fill]) -> (Vec<Seg>, Vec<Seg>) {
    let (mut h, mut v) = (Vec::new(), Vec::new());
    for f in fills.iter().filter(|f| f.rect) {
        h.push(Seg {
            a: f.y0,
            b0: f.x0,
            b1: f.x1,
        });
        h.push(Seg {
            a: f.y1,
            b0: f.x0,
            b1: f.x1,
        });
        v.push(Seg {
            a: f.x0,
            b0: f.y0,
            b1: f.y1,
        });
        v.push(Seg {
            a: f.x1,
            b0: f.y0,
            b1: f.y1,
        });
    }
    (h, v)
}

#[allow(clippy::type_complexity)]
pub(super) fn tables_tol(h: &[Seg], v: &[Seg], tol: f32) -> Vec<(f32, (Vec<Seg>, Vec<Seg>))> {
    // Union-find over all segments; h and v touch when they cross or meet.
    let n = h.len() + v.len();
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(p: &mut [usize], i: usize) -> usize {
        let mut i = i;
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    for (i, hs) in h.iter().enumerate() {
        for (j, vs) in v.iter().enumerate() {
            let touch = vs.a >= hs.b0 - tol
                && vs.a <= hs.b1 + tol
                && hs.a >= vs.b0 - tol
                && hs.a <= vs.b1 + tol;
            if touch {
                let (a, b) = (find(&mut parent, i), find(&mut parent, h.len() + j));
                parent[a] = b;
            }
        }
    }
    let mut groups: std::collections::BTreeMap<usize, (Vec<Seg>, Vec<Seg>)> = Default::default();
    for (i, s) in h.iter().enumerate() {
        let r = find(&mut parent, i);
        groups.entry(r).or_default().0.push(*s);
    }
    for (j, s) in v.iter().enumerate() {
        let r = find(&mut parent, h.len() + j);
        groups.entry(r).or_default().1.push(*s);
    }
    groups
        .into_values()
        .filter(|(gh, gv)| {
            snap_tol(gh.iter().map(|s| s.a), tol).len() >= 2
                && snap_tol(gv.iter().map(|s| s.a), tol).len() >= 2
        })
        .map(|(gh, gv)| (gh.iter().map(|s| s.a).fold(f32::MAX, f32::min), (gh, gv)))
        .collect()
}

/// Positions within `tol` of each other become one (their average).
fn snap_tol(values: impl Iterator<Item = f32>, tol: f32) -> Vec<f32> {
    let mut v: Vec<f32> = values.collect();
    v.sort_by(f32::total_cmp);
    let mut groups: Vec<Vec<f32>> = Vec::new();
    for x in v {
        match groups.last_mut() {
            Some(g) if x - g[g.len() - 1] <= tol => g.push(x),
            _ => groups.push(vec![x]),
        }
    }
    groups
        .into_iter()
        .map(|g| g.iter().sum::<f32>() / g.len() as f32)
        .collect()
}

fn covered(segs: &[Seg], a: f32, b: f32, tol: f32) -> bool {
    segs.iter()
        .any(|s| (s.a - a).abs() <= tol && s.b0 - tol <= b && b <= s.b1 + tol)
}

/// Grid lines -> cells, merging where a border is missing.
pub(super) fn build_grid(h: &[Seg], v: &[Seg]) -> Grid {
    build_grid_tol(h, v, SNAP)
}

pub(super) fn build_grid_tol(h: &[Seg], v: &[Seg], tol: f32) -> Grid {
    let xs = snap_tol(v.iter().map(|s| s.a), tol);
    let ys = snap_tol(h.iter().map(|s| s.a), tol);
    let (rows, cols) = (ys.len() - 1, xs.len() - 1);
    let mid_x = |c: usize| (xs[c] + xs[c + 1]) / 2.0;
    let mid_y = |r: usize| (ys[r] + ys[r + 1]) / 2.0;
    let mut taken = vec![vec![false; cols]; rows];
    let mut cells = Vec::new();
    for r in 0..rows {
        for c in 0..cols {
            if taken[r][c] {
                continue;
            }
            let mut cs = 1;
            while c + cs < cols && !covered(v, xs[c + cs], mid_y(r), tol) {
                cs += 1;
            }
            let mut rs = 1;
            while r + rs < rows && (c..c + cs).all(|k| !covered(h, ys[r + rs], mid_x(k), tol)) {
                rs += 1;
            }
            for row in taken.iter_mut().skip(r).take(rs) {
                for t in row.iter_mut().skip(c).take(cs) {
                    *t = true;
                }
            }
            cells.push(CellOut {
                row: r,
                col: c,
                rows: rs,
                cols: cs,
                lines: Vec::new(),
                shading: None,
                centred: false,
                right: false,
            });
        }
    }
    Grid {
        xs,
        ys,
        cells,
        ruled: true,
        border: None,
    }
}

pub(super) fn same_columns(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() <= SNAP * 2.0)
}

pub(super) fn append_rows(prev: &mut Grid, next: Grid) {
    let offset = prev.ys.len() - 1;
    let base = *prev.ys.last().unwrap();
    let shift = base - next.ys[0];
    prev.ys.extend(next.ys.iter().skip(1).map(|y| y + shift));
    for mut c in next.cells {
        c.row += offset;
        prev.cells.push(c);
    }
}

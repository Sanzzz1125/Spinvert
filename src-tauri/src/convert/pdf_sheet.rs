//! PDF tables -> Excel and CSV. One sheet (or CSV file) per table, with
//! merged cells, colours, bold/italic, the PDF's column widths and row
//! heights, and real Excel values: numbers, amounts, percentages, dates and
//! times are stored as values with a number format that shows them exactly
//! as printed, so they sort and sum. Text-only PDFs become a one-column
//! sheet of paragraphs.

use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use rust_xlsxwriter::{Format, FormatAlign, FormatBorder, Workbook};

use super::data::{Cell, Table};
use super::output::Output;
use super::pdf_word::{Block, Grid, Word, cell_text, matrix, para_text, read_doc, title_rows};

pub fn to_xlsx(input: &Path, out: &Output) -> Result<()> {
    let mut wb = Workbook::new();
    add_sheets(&mut wb, input, "Table", &mut Vec::new())?;
    wb.save(out.path())
        .map_err(|e| anyhow!("could not write the Excel file ({e})"))?;
    Ok(())
}

/// Adds the PDF's tables to `wb`, one sheet each, named after the table's
/// title or `fallback N`; `names` holds the sheet names already used.
pub(super) fn add_sheets(
    wb: &mut Workbook,
    input: &Path,
    fallback: &str,
    names: &mut Vec<String>,
) -> Result<()> {
    let doc = read_doc(input)?;
    let tables = tables_with_titles(&doc.blocks);

    if tables.is_empty() {
        let sheet = wb.add_worksheet();
        let _ = sheet.set_name(unique_name(names, &sheet_name(fallback), 1));
        sheet.set_column_width(0, 100)?;
        let wrap = Format::new().set_text_wrap();
        let mut row = 0;
        for b in &doc.blocks {
            if let Block::Para(p) = b {
                sheet.write_string_with_format(row, 0, para_text(&p.lines), &wrap)?;
                row += 1;
            }
        }
    }

    for (i, (g, title)) in tables.iter().enumerate() {
        let sheet = wb.add_worksheet();
        let name = title
            .as_deref()
            .map(sheet_name)
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| sheet_name(&format!("{fallback} {}", i + 1)));
        let _ = sheet.set_name(unique_name(names, &name, i + 1));

        for (c, w) in g.xs.windows(2).enumerate() {
            // Excel width units are roughly one character of 5.3 pt.
            sheet.set_column_width(c as u16, f64::from((w[1] - w[0]) / 5.3).max(2.0))?;
        }
        for (r, h) in g.ys.windows(2).enumerate() {
            sheet.set_row_height(r as u32, f64::from((h[1] - h[0]).max(12.0)))?;
        }
        let order = date_order(g);
        for c in &g.cells {
            let words: Vec<&Word> = c.lines.iter().flatten().collect();
            let text = cell_text(c);
            let mut fmt = Format::new()
                .set_text_wrap()
                .set_align(FormatAlign::Top)
                .set_font_name(words.first().map_or("Calibri", |w| w.font.as_str()))
                .set_font_size(
                    words
                        .first()
                        .map_or(10.0, |w| f64::from(w.size.clamp(6.0, 36.0))),
                );
            if g.ruled {
                fmt = fmt.set_border(FormatBorder::Thin);
            }
            if !words.is_empty() && words.iter().all(|w| w.bold) {
                fmt = fmt.set_bold();
            }
            if !words.is_empty() && words.iter().all(|w| w.italic) {
                fmt = fmt.set_italic();
            }
            if let Some(w) = words.first().filter(|w| w.color != "000000")
                && let Ok(rgb) = u32::from_str_radix(&w.color, 16)
            {
                fmt = fmt.set_font_color(rgb);
            }
            if let Some(rgb) = c
                .shading
                .as_deref()
                .and_then(|f| u32::from_str_radix(f, 16).ok())
            {
                fmt = fmt.set_background_color(rgb);
            }
            if c.centred {
                fmt = fmt.set_align(FormatAlign::Center);
            } else if c.right {
                fmt = fmt.set_align(FormatAlign::Right);
            }
            let (r0, c0) = (c.row as u32, c.col as u16);
            let (r1, c1) = (r0 + c.rows as u32 - 1, c0 + c.cols as u16 - 1);
            let value = value(&text, order);
            if r0 != r1 || c0 != c1 {
                let shown = if value.is_some() { "" } else { text.as_str() };
                sheet.merge_range(r0, c0, r1, c1, shown, &fmt)?;
            }
            match value {
                Some((v, num)) => {
                    let f = if num.is_empty() {
                        fmt
                    } else {
                        fmt.set_num_format(num)
                    };
                    sheet.write_number_with_format(r0, c0, v, &f)?;
                }
                None if r0 == r1 && c0 == c1 => {
                    sheet.write_string_with_format(r0, c0, &text, &fmt)?;
                }
                None => {}
            }
        }
    }
    Ok(())
}

/// `name`, or `name N` when a sheet already has it (Excel ignores case).
pub(super) fn unique_name(names: &mut Vec<String>, name: &str, n: usize) -> String {
    let mut name = name.to_string();
    let mut k = n;
    while names.iter().any(|x| x.eq_ignore_ascii_case(&name)) {
        name = format!("{} {k}", name.chars().take(26).collect::<String>());
        k += 1;
    }
    names.push(name.clone());
    name
}

/// Each table with the short paragraph just above it, if any (its title).
fn tables_with_titles(blocks: &[Block]) -> Vec<(&Grid, Option<String>)> {
    let mut out = Vec::new();
    let mut last: Option<String> = None;
    for b in blocks {
        match b {
            Block::Para(p) => {
                let t = para_text(&p.lines);
                last = (t.len() <= 40).then_some(t);
            }
            Block::Table(g) => out.push((g, last.take())),
            Block::Figure { .. } | Block::PageBreak => last = None,
            Block::Band { .. } | Block::ColumnBreak => {}
        }
    }
    out
}

pub(super) fn sheet_name(t: &str) -> String {
    t.chars()
        .filter(|c| !"[]:*?/\\'".contains(*c))
        .take(31)
        .collect::<String>()
        .trim()
        .to_string()
}

/// PDF tables -> CSV, one file per table (title rows dropped, header kept).
pub fn to_csv(input: &Path) -> Result<Vec<PathBuf>> {
    let doc = read_doc(input)?;
    let tables: Vec<&Grid> = doc
        .blocks
        .iter()
        .filter_map(|b| {
            if let Block::Table(g) = b {
                Some(g)
            } else {
                None
            }
        })
        .collect();
    if tables.is_empty() {
        return Err(super::Unsupported("no tables found in this PDF".into()).into());
    }
    let mut outputs = Vec::new();
    for (i, g) in tables.iter().enumerate() {
        let m = matrix(g);
        let body = &m[title_rows(g)..];
        let Some((head, rows)) = body.split_first() else {
            continue;
        };
        let table = Table {
            columns: head.clone(),
            rows: rows
                .iter()
                .map(|r| r.iter().map(|c| Cell::infer(c)).collect())
                .collect(),
        };
        let suffix = if tables.len() == 1 {
            "_converted".to_string()
        } else {
            format!("_table{}", i + 1)
        };
        let out = super::output::reserve(input, None, &suffix, "csv")?;
        super::data::write(&table, "csv", "table", &out)?;
        outputs.push(out.keep());
    }
    Ok(outputs)
}

// ---------------------------------------------------------------- values

#[derive(Debug, Clone, Copy, PartialEq)]
enum DateOrder {
    DayFirst,
    MonthFirst,
}

/// 03/04/2026: day or month first? Decided by the table's other dates;
/// day first when nothing tells.
fn date_order(g: &Grid) -> DateOrder {
    for c in &g.cells {
        let t = cell_text(c);
        let parts: Vec<&str> = t.trim().split(['/', '-', '.']).collect();
        if parts.len() == 3
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
            && parts[2].len() >= 2
            && parts[0].len() <= 2
        {
            let (a, b): (u32, u32) = (parts[0].parse().unwrap_or(0), parts[1].parse().unwrap_or(0));
            if b > 12 && a <= 12 {
                return DateOrder::MonthFirst;
            }
            if a > 12 {
                return DateOrder::DayFirst;
            }
        }
    }
    DateOrder::DayFirst
}

/// Text -> (Excel value, number format). None = keep as text.
fn value(text: &str, order: DateOrder) -> Option<(f64, String)> {
    let t = text.trim();
    if t.is_empty() || t.len() > 40 {
        return None;
    }
    number(t)
        .or_else(|| time(t).map(|(v, f)| (v, f.to_string())))
        .or_else(|| date(t, order))
        .or_else(|| {
            // "2026-03-14 09:30"
            let (d, tm) = t.rsplit_once(' ')?;
            let (dv, df) = date(d, order)?;
            let (tv, tf) = time(tm)?;
            Some((dv + tv, format!("{df} {tf}")))
        })
}

fn number(t: &str) -> Option<(f64, String)> {
    let digits = t.chars().filter(|c| c.is_ascii_digit()).count();
    // Ids and phone numbers: leading zeros or more digits than Excel keeps.
    if digits == 0 || digits > 15 {
        return None;
    }
    if let Cell::Int(i) = Cell::infer(t) {
        return Some((i as f64, String::new()));
    }
    if let Cell::Float(f) = Cell::infer(t) {
        return Some((f, String::new()));
    }
    let mut s = t;
    let mut neg = false;
    let mut paren = false;
    if let Some(inner) = s.strip_prefix('(').and_then(|x| x.strip_suffix(')')) {
        s = inner;
        neg = true;
        paren = true;
    }
    if let Some(r) = s.strip_prefix(['-', '−']) {
        s = r;
        neg = !neg;
    }
    let mut currency = String::new();
    for sym in ["$", "€", "£", "₹", "¥", "Rs.", "Rs"] {
        if let Some(r) = s.strip_prefix(sym) {
            currency = sym.to_string();
            s = r.trim_start();
            break;
        }
    }
    if currency.is_empty() {
        for sym in [" €", "€"] {
            if let Some(r) = s.strip_suffix(sym) {
                currency = "€ suffix".into();
                s = r;
                break;
            }
        }
    }
    if let Some(r) = s.strip_prefix(['-', '−']) {
        s = r;
        neg = !neg;
    }
    let percent = s.ends_with('%');
    let s = s.trim_end_matches('%').trim_end();
    let (int, frac) = match s.split_once('.') {
        Some((a, b)) => (a, Some(b)),
        None => (s, None),
    };
    if int.is_empty()
        || frac.is_some_and(|f| f.is_empty() || !f.chars().all(|c| c.is_ascii_digit()))
    {
        return None;
    }
    // Groups of three with commas (or Indian 2-2-3 lakhs), or plain digits.
    let grouped = int.contains(',');
    let groups: Vec<&str> = int.split(',').collect();
    let ok = groups
        .iter()
        .all(|g| !g.is_empty() && g.chars().all(|c| c.is_ascii_digit()))
        && (!grouped
            || (groups[0].len() <= 3
                && groups.last().unwrap().len() == 3
                && groups[1..groups.len() - 1]
                    .iter()
                    .all(|g| g.len() == 2 || g.len() == 3)));
    if !ok || (int.len() > 1 && int.starts_with('0') && !grouped) {
        return None;
    }
    let plain: String = int.chars().filter(|c| *c != ',').collect();
    let mut v: f64 = format!("{plain}.{}", frac.unwrap_or("0")).parse().ok()?;
    let decimals = frac.map_or(0, |f| f.len());
    let mut fmt = if grouped {
        "#,##0".to_string()
    } else {
        "0".to_string()
    };
    if decimals > 0 {
        fmt.push('.');
        fmt.push_str(&"0".repeat(decimals));
    }
    if percent {
        v /= 100.0;
        fmt.push('%');
    }
    match currency.as_str() {
        "" => {}
        "€ suffix" => fmt = format!("{fmt} \"€\""),
        sym if sym.starts_with("Rs") => fmt = format!("\"{sym} \"{fmt}"),
        sym => fmt = format!("\"{sym}\"{fmt}"),
    }
    if neg {
        v = -v;
        if paren {
            fmt = format!("{fmt};({fmt})");
        }
    }
    if fmt == "0" {
        fmt.clear();
    }
    Some((v, fmt))
}

/// "09:30", "9:30 am", "14:05:30", "9 PM" -> fraction of a day.
fn time(t: &str) -> Option<(f64, &'static str)> {
    let lower = t.to_ascii_lowercase().replace('.', "");
    let (body, ampm) = if let Some(b) = lower.strip_suffix("am") {
        (b.trim_end(), Some(false))
    } else if let Some(b) = lower.strip_suffix("pm") {
        (b.trim_end(), Some(true))
    } else {
        (lower.as_str(), None)
    };
    let parts: Vec<&str> = body.split(':').collect();
    if parts.is_empty()
        || parts.len() > 3
        || (parts.len() == 1 && ampm.is_none())
        || !parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 2 && p.chars().all(|c| c.is_ascii_digit()))
        || parts[1..].iter().any(|p| p.len() != 2)
    {
        return None;
    }
    let mut h: u32 = parts[0].parse().ok()?;
    let m: u32 = parts.get(1).map_or(Some(0), |p| p.parse().ok())?;
    let s: u32 = parts.get(2).map_or(Some(0), |p| p.parse().ok())?;
    if m > 59 || s > 59 {
        return None;
    }
    if let Some(pm) = ampm {
        if h == 0 || h > 12 {
            return None;
        }
        h = h % 12 + if pm { 12 } else { 0 };
    } else if h > 23 {
        return None;
    }
    let pad = parts[0].len() == 2;
    let fmt = match (parts.len(), ampm.is_some(), pad) {
        (1, _, _) => "h AM/PM",
        (2, true, _) => "h:mm AM/PM",
        (3, true, _) => "h:mm:ss AM/PM",
        (2, false, true) => "hh:mm",
        (2, false, false) => "h:mm",
        (_, false, true) => "hh:mm:ss",
        _ => "h:mm:ss",
    };
    Some((f64::from(h * 3600 + m * 60 + s) / 86400.0, fmt))
}

const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

fn month(s: &str) -> Option<u32> {
    let l = s.trim_end_matches('.').to_ascii_lowercase();
    if l.len() < 3 {
        return None;
    }
    let i = MONTHS
        .iter()
        .position(|m| *m == l || (l.len() <= 4 && m.starts_with(&l)))?;
    Some(i as u32 + 1)
}

fn serial(y: i32, m: u32, d: u32) -> Option<f64> {
    let date = chrono::NaiveDate::from_ymd_opt(y, m, d)?;
    let base = chrono::NaiveDate::from_ymd_opt(1899, 12, 30)?;
    Some((date - base).num_days() as f64)
}

fn year(s: &str) -> Option<(i32, &'static str)> {
    if !s.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    match s.len() {
        4 => Some((s.parse().ok()?, "yyyy")),
        2 => {
            let y: i32 = s.parse().ok()?;
            Some((if y < 70 { 2000 + y } else { 1900 + y }, "yy"))
        }
        _ => None,
    }
}

/// Dates in the common printed forms -> Excel serial and matching format.
fn date(t: &str, order: DateOrder) -> Option<(f64, String)> {
    // Numeric: 2026-03-14, 14/03/2026, 3/14/26, 14.03.2026
    for sep in ['-', '/', '.'] {
        let p: Vec<&str> = t.split(sep).collect();
        if p.len() != 3
            || !p
                .iter()
                .all(|x| !x.is_empty() && x.chars().all(|c| c.is_ascii_digit()))
        {
            continue;
        }
        let pad = |s: &str, unit: &str| {
            if s.len() == 2 {
                unit.repeat(2)
            } else {
                unit.to_string()
            }
        };
        if p[0].len() == 4 {
            let (y, _) = year(p[0])?;
            let (m, d) = (p[1].parse().ok()?, p[2].parse().ok()?);
            let f = format!("yyyy{sep}{}{sep}{}", pad(p[1], "m"), pad(p[2], "d"));
            return serial(y, m, d).map(|v| (v, f));
        }
        let (y, yf) = year(p[2])?;
        let (a, b): (u32, u32) = (p[0].parse().ok()?, p[1].parse().ok()?);
        let day_first = match order {
            DateOrder::DayFirst => a <= 31 && b <= 12,
            DateOrder::MonthFirst => !(a <= 12 && b <= 31),
        };
        let (d, m, f) = if day_first {
            (
                a,
                b,
                format!("{}{sep}{}{sep}{yf}", pad(p[0], "d"), pad(p[1], "m")),
            )
        } else {
            (
                b,
                a,
                format!("{}{sep}{}{sep}{yf}", pad(p[0], "m"), pad(p[1], "d")),
            )
        };
        return serial(y, m, d).map(|v| (v, f));
    }
    // Words: 14 Mar 2026, 14-Mar-26, Mar 14, 2026, March 14 2026
    let cleaned = t.replace(',', " ");
    let p: Vec<&str> = cleaned
        .split([' ', '-'])
        .filter(|s| !s.is_empty())
        .collect();
    if p.len() != 3 {
        return None;
    }
    let dash = t.contains('-');
    let mname = |s: &str| {
        let full = s.trim_end_matches('.').len() > 4
            || MONTHS
                .iter()
                .any(|m| m.eq_ignore_ascii_case(s) && s.len() > 3);
        if full { "mmmm" } else { "mmm" }
    };
    if let (Some(m), Ok(d)) = (month(p[1]), p[0].parse::<u32>()) {
        let (y, yf) = year(p[2])?;
        let sep = if dash { "-" } else { " " };
        let dd = if p[0].len() == 2 { "dd" } else { "d" };
        return serial(y, m, d).map(|v| (v, format!("{dd}{sep}{}{sep}{yf}", mname(p[1]))));
    }
    if let (Some(m), Ok(d)) = (month(p[0]), p[1].parse::<u32>()) {
        let (y, yf) = year(p[2])?;
        let comma = if t.contains(',') { "," } else { "" };
        return serial(y, m, d).map(|v| (v, format!("{} d{comma} {yf}", mname(p[0]))));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(t: &str) -> Option<(f64, String)> {
        value(t, DateOrder::DayFirst)
    }

    #[test]
    fn numbers_amounts_and_percentages() {
        assert_eq!(v("42"), Some((42.0, String::new())));
        assert_eq!(v("1,234.50"), Some((1234.5, "#,##0.00".into())));
        assert_eq!(v("$1,200"), Some((1200.0, "\"$\"#,##0".into())));
        assert_eq!(v("12.5%"), Some((0.125, "0.0%".into())));
        assert_eq!(v("(1,000)"), Some((-1000.0, "#,##0;(#,##0)".into())));
        assert_eq!(v("1.50"), Some((1.5, "0.00".into())));
        assert_eq!(v("₹ 1,00,000"), Some((100000.0, "\"₹\"#,##0".into())));
        assert_eq!(v("007"), None, "ids keep their zeros");
        assert_eq!(v("1234567890123456789"), None, "too long for Excel");
        assert_eq!(v("Room 12"), None);
    }

    #[test]
    fn dates_and_times_become_real_values() {
        let (d, f) = v("2026-03-14").unwrap();
        assert_eq!((d, f.as_str()), (46095.0, "yyyy-mm-dd"));
        assert_eq!(v("14/03/2026").unwrap(), (46095.0, "dd/mm/yyyy".into()));
        assert_eq!(
            value("03/14/2026", DateOrder::MonthFirst).unwrap(),
            (46095.0, "mm/dd/yyyy".into())
        );
        assert_eq!(v("14 Mar 2026").unwrap(), (46095.0, "dd mmm yyyy".into()));
        assert_eq!(
            v("March 14, 2026").unwrap(),
            (46095.0, "mmmm d, yyyy".into())
        );
        assert_eq!(
            v("09:30").unwrap(),
            (0.395_833_333_333_333_3, "hh:mm".into())
        );
        assert_eq!(v("2:15 PM").unwrap().1, "h:mm AM/PM");
        assert!((v("2:15 PM").unwrap().0 - 14.25 / 24.0).abs() < 1e-9);
        assert_eq!(v("09:00 - 10:30"), None, "a range stays text");
        assert_eq!(v("Monday"), None);
        assert!(v("2026-03-14 09:30").is_some());
    }
}

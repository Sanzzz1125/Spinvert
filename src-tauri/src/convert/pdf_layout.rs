//! Page geometry for the PDF readers, pure maths over word boxes:
//! - which parts of a page are set in several text columns (newsletters,
//!   papers), so text is read column by column;
//! - which whitespace-aligned text is really a table (schedules, invoices
//!   without border lines);
//! - which lines repeat at the top or bottom of every page (headers/footers).

use std::collections::HashMap;

use super::pdf_word::{CellOut, Grid, Word, is_bullet, lines};

/// Narrowest gap between two text columns, in points.
const MIN_GUTTER: f32 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl Rect {
    pub fn w(&self) -> f32 {
        self.x1 - self.x0
    }
    pub fn h(&self) -> f32 {
        self.y1 - self.y0
    }
    pub fn area(&self) -> f32 {
        self.w().max(0.0) * self.h().max(0.0)
    }
    pub fn cx(&self) -> f32 {
        (self.x0 + self.x1) / 2.0
    }
    pub fn cy(&self) -> f32 {
        (self.y0 + self.y1) / 2.0
    }
    pub fn of(w: &Word) -> Rect {
        Rect {
            x0: w.x0,
            y0: w.y0,
            x1: w.x1,
            y1: w.y1,
        }
    }
    pub fn union(self, o: Rect) -> Rect {
        Rect {
            x0: self.x0.min(o.x0),
            y0: self.y0.min(o.y0),
            x1: self.x1.max(o.x1),
            y1: self.y1.max(o.y1),
        }
    }
    pub fn grow(self, d: f32) -> Rect {
        Rect {
            x0: self.x0 - d,
            y0: self.y0 - d,
            x1: self.x1 + d,
            y1: self.y1 + d,
        }
    }
    pub fn overlaps(&self, o: &Rect) -> bool {
        self.x0 < o.x1 && o.x0 < self.x1 && self.y0 < o.y1 && o.y0 < self.y1
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        self.x0 <= x && x <= self.x1 && self.y0 <= y && y <= self.y1
    }
}

// ---------------------------------------------------------------- columns

/// A horizontal slice of a page: one column, or several side by side.
#[derive(Debug, Clone)]
pub struct Band {
    pub y0: f32,
    pub y1: f32,
    /// Column edges, left to right. One entry = full width.
    pub cols: Vec<(f32, f32)>,
}

impl Band {
    /// Which column an x position falls in.
    pub fn col_of(&self, x: f32) -> usize {
        self.cols
            .iter()
            .rposition(|c| x >= c.0 - MIN_GUTTER / 2.0)
            .unwrap_or(0)
    }
}

struct Row {
    y0: f32,
    y1: f32,
    /// Word (or obstacle) extents, x0..x1.
    boxes: Vec<(f32, f32)>,
    words: bool,
}

/// Splits a page into bands of one or more text columns. `obstacles`
/// (tables, pictures) count as text that may not cross a gutter.
pub fn bands(words: &[Word], obstacles: &[Rect]) -> Vec<Band> {
    let mut rows: Vec<Row> = Vec::new();
    for l in lines(words.to_vec()) {
        rows.push(Row {
            y0: l.iter().map(|w| w.y0).fold(f32::MAX, f32::min),
            y1: l.iter().map(|w| w.y1).fold(f32::MIN, f32::max),
            boxes: l.iter().map(|w| (w.x0, w.x1)).collect(),
            words: true,
        });
    }
    for o in obstacles {
        rows.push(Row {
            y0: o.y0,
            y1: o.y1,
            boxes: vec![(o.x0, o.x1)],
            words: false,
        });
    }
    if rows.is_empty() {
        return Vec::new();
    }
    rows.sort_by(|a, b| a.y0.total_cmp(&b.y0));
    let left = rows
        .iter()
        .flat_map(|r| r.boxes.iter().map(|b| b.0))
        .fold(f32::MAX, f32::min);
    let right = rows
        .iter()
        .flat_map(|r| r.boxes.iter().map(|b| b.1))
        .fold(f32::MIN, f32::max);

    let mut out: Vec<Band> = Vec::new();
    let mut single: Option<(f32, f32)> = None;
    let flush = |single: &mut Option<(f32, f32)>, out: &mut Vec<Band>| {
        if let Some((y0, y1)) = single.take() {
            out.push(Band {
                y0,
                y1,
                cols: vec![(left, right)],
            });
        }
    };
    let mut i = 0;
    while i < rows.len() {
        let mut free = complement(&rows[i].boxes, left, right);
        let mut j = i + 1;
        while j < rows.len() {
            let next = intersect(&free, &complement(&rows[j].boxes, left, right));
            if gutters(&next, left, right).is_empty() {
                break;
            }
            free = next;
            j += 1;
        }
        let gs = gutters(&free, left, right);
        if !gs.is_empty() && prose_columns(&rows[i..j], &gs, left, right) {
            flush(&mut single, &mut out);
            let mut cols = Vec::new();
            let mut x = left;
            for g in &gs {
                cols.push((x, g.0));
                x = g.1;
            }
            cols.push((x, right));
            out.push(Band {
                y0: rows[i].y0,
                y1: rows[i..j].iter().map(|r| r.y1).fold(f32::MIN, f32::max),
                cols,
            });
            i = j;
        } else {
            let r = &rows[i];
            single = Some(match single {
                Some((a, b)) => (a, b.max(r.y1)),
                None => (r.y0, r.y1),
            });
            i += 1;
        }
    }
    flush(&mut single, &mut out);
    out
}

/// Real text columns are prose: every column has several lines of several
/// words, and at least one column is full of long, edge-to-edge lines.
/// Short aligned cells are a table instead.
fn prose_columns(rows: &[Row], gs: &[(f32, f32)], left: f32, right: f32) -> bool {
    let mut edges = vec![left];
    for g in gs {
        edges.push(g.0);
        edges.push(g.1);
    }
    edges.push(right);
    let mut strong = false;
    for c in edges.chunks(2) {
        let (c0, c1) = (c[0], c[1]);
        let mut counts = Vec::new();
        let mut widths = Vec::new();
        for r in rows.iter().filter(|r| r.words) {
            let inside: Vec<&(f32, f32)> = r
                .boxes
                .iter()
                .filter(|b| (b.0 + b.1) / 2.0 >= c0 && (b.0 + b.1) / 2.0 <= c1)
                .collect();
            if !inside.is_empty() {
                counts.push(inside.len());
                let w = inside.iter().map(|b| b.1).fold(f32::MIN, f32::max)
                    - inside.iter().map(|b| b.0).fold(f32::MAX, f32::min);
                widths.push(w / (c1 - c0).max(1.0));
            }
        }
        if counts.len() < 3 {
            return false;
        }
        counts.sort_unstable();
        widths.sort_by(f32::total_cmp);
        let words = counts[counts.len() / 2];
        let fill = widths[widths.len() / 2];
        if words < 3 {
            return false;
        }
        strong |= words >= 5 && fill >= 0.7;
    }
    strong
}

fn complement(boxes: &[(f32, f32)], left: f32, right: f32) -> Vec<(f32, f32)> {
    let mut b: Vec<(f32, f32)> = boxes.to_vec();
    b.sort_by(|p, q| p.0.total_cmp(&q.0));
    let mut out = Vec::new();
    let mut x = left;
    for (a, e) in b {
        if a > x {
            out.push((x, a));
        }
        x = x.max(e);
    }
    if right > x {
        out.push((x, right));
    }
    out
}

fn intersect(a: &[(f32, f32)], b: &[(f32, f32)]) -> Vec<(f32, f32)> {
    let mut out = Vec::new();
    for p in a {
        for q in b {
            let (s, e) = (p.0.max(q.0), p.1.min(q.1));
            if e > s {
                out.push((s, e));
            }
        }
    }
    out
}

/// Free intervals wide enough to be a gutter, with text on both sides.
fn gutters(free: &[(f32, f32)], left: f32, right: f32) -> Vec<(f32, f32)> {
    free.iter()
        .copied()
        .filter(|g| g.1 - g.0 >= MIN_GUTTER && g.0 > left + 36.0 && g.1 < right - 36.0)
        .collect()
}

// ---------------------------------------------------------------- text tables

/// How many runs of words a line has, split at wide gaps.
fn parts(line: &[Word]) -> usize {
    // "•   Live music": the gap after a bullet is an indent, not a column.
    let line = match line.split_first() {
        Some((first, rest)) if !rest.is_empty() && is_bullet(&first.text) => rest,
        _ => line,
    };
    let mut n = 0;
    let mut x1 = f32::MIN;
    for w in line {
        if w.x0 - x1 > (w.size * 1.1).max(7.0) {
            n += 1;
        }
        x1 = x1.max(w.x1);
    }
    n
}

/// Finds tables drawn without border lines: runs of lines whose gaps line
/// up into columns. Returns the tables and the words that are not in one.
pub fn text_tables(words: Vec<Word>) -> (Vec<Grid>, Vec<Word>) {
    let rows = lines(words);
    let segs: Vec<usize> = rows.iter().map(|l| parts(l)).collect();
    let mut grids = Vec::new();
    let mut used = vec![false; rows.len()];

    let mut i = 0;
    while i < rows.len() {
        if segs[i] < 2 {
            i += 1;
            continue;
        }
        // Grow a run: multi-part lines, with at most two plain lines in between.
        let mut j = i + 1;
        let mut last_multi = i;
        while j < rows.len() {
            let gap = top(&rows[j]) - bottom(&rows[j - 1]);
            if gap > line_h(&rows[j - 1]).max(line_h(&rows[j])) * 2.0 {
                break;
            }
            if segs[j] >= 2 {
                last_multi = j;
            } else if j - last_multi > 2 {
                break;
            }
            j += 1;
        }
        // Wrapped cell text right under the last row still belongs to it.
        let mut end = last_multi + 1;
        let left = rows[i..end]
            .iter()
            .flatten()
            .map(|w| w.x0)
            .fold(f32::MAX, f32::min);
        while end < rows.len()
            && segs[end] == 1
            && top(&rows[end]) - bottom(&rows[end - 1]) < line_h(&rows[end - 1]) * 0.5
            && rows[end][0].x0 > left + 10.0
        {
            end += 1;
        }
        let run = i..end;
        if let Some(g) = grid_from_run(&rows[run.clone()], &segs[run.clone()]) {
            for k in run.clone() {
                used[k] = true;
            }
            grids.push(g);
            i = run.end;
        } else {
            i += 1;
        }
    }
    let rest = rows
        .into_iter()
        .zip(used)
        .filter(|(_, u)| !u)
        .flat_map(|(r, _)| r)
        .collect();
    (grids, rest)
}

fn top(l: &[Word]) -> f32 {
    l.iter().map(|w| w.y0).fold(f32::MAX, f32::min)
}
fn bottom(l: &[Word]) -> f32 {
    l.iter().map(|w| w.y1).fold(f32::MIN, f32::max)
}
fn line_h(l: &[Word]) -> f32 {
    bottom(l) - top(l)
}

fn grid_from_run(rows: &[Vec<Word>], segs: &[usize]) -> Option<Grid> {
    let multi: Vec<usize> = (0..rows.len()).filter(|&k| segs[k] >= 2).collect();
    let wide = multi.iter().filter(|&&k| segs[k] >= 3).count();
    if multi.len() < 3 && !(multi.len() >= 2 && wide >= 2) {
        return None;
    }
    let left = rows.iter().flatten().map(|w| w.x0).fold(f32::MAX, f32::min);
    let right = rows.iter().flatten().map(|w| w.x1).fold(f32::MIN, f32::max);

    // Coverage per 1-pt bin by the words of every line; a gutter is where
    // (almost) no line has text, however narrow. A few spanning headers
    // may cross one.
    const BIN: f32 = 0.5;
    let bins = ((right - left) / BIN).ceil().max(1.0) as usize;
    let mut cover = vec![0usize; bins];
    for row in rows {
        let mut hit = vec![false; bins];
        for w in row {
            // Glyph boxes overlap a little; trim them so touching columns part.
            let a = (((w.x0 + 0.3 - left) / BIN).floor().max(0.0) as usize).min(bins - 1);
            let b = (((w.x1 - 0.3 - left) / BIN).ceil().max(0.0) as usize).clamp(a + 1, bins);
            for h in &mut hit[a..b] {
                *h = true;
            }
        }
        for (c, h) in cover.iter_mut().zip(hit) {
            *c += usize::from(h);
        }
    }
    let tolerance = rows.len() / 7;
    let mut gutters: Vec<(f32, f32)> = Vec::new();
    let mut start: Option<usize> = None;
    for (b, &c) in cover
        .iter()
        .enumerate()
        .chain(std::iter::once((bins, &usize::MAX)))
    {
        if c <= tolerance {
            start.get_or_insert(b);
        } else if let Some(s) = start.take()
            && s > 0
            && b < bins
            && b - s >= 2
        {
            gutters.push((left + s as f32 * BIN, left + b as f32 * BIN));
        }
    }
    if gutters.is_empty() {
        return None;
    }
    let mut xs = vec![left - 2.0];
    xs.extend(gutters.iter().map(|g| (g.0 + g.1) / 2.0));
    xs.push(right + 2.0);
    let ncols = xs.len() - 1;
    let col_of = |x: f32| xs.windows(2).position(|w| x < w[1]).unwrap_or(ncols - 1);

    // Lines that only continue a wrapped cell join the row above: they sit
    // closer to it than rows sit to each other.
    let has_first = |k: usize| rows[k].iter().any(|w| col_of(w.cx()) == 0);
    let mut gaps: Vec<f32> = (1..rows.len())
        .filter(|&k| has_first(k))
        .map(|k| top(&rows[k]) - bottom(&rows[k - 1]))
        .collect();
    gaps.sort_by(f32::total_cmp);
    let row_gap = gaps.get(gaps.len() / 2).copied().unwrap_or(0.0);
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for k in 0..rows.len() {
        let gap = if k > 0 {
            top(&rows[k]) - bottom(&rows[k - 1])
        } else {
            0.0
        };
        // A line filling one cell whose column the row above also uses
        // is that cell's text wrapping (tables without cell padding).
        let one_cell = k > 0 && {
            let mut cols: Vec<usize> = rows[k].iter().map(|w| col_of(w.cx())).collect();
            cols.dedup();
            cols.len() == 1 && rows[k - 1].iter().any(|w| col_of(w.cx()) == cols[0])
        };
        let continues = k > 0
            && !has_first(k)
            && ((row_gap > 2.0 && gap < row_gap * 0.6) || (one_cell && gap <= row_gap * 1.2 + 0.5));
        match groups.last_mut() {
            Some(g) if continues => g.push(k),
            _ => groups.push(vec![k]),
        }
    }

    // Every text line must sit in the columns; real tables have most lines
    // split in two or more of them.
    let split = groups
        .iter()
        .filter(|g| {
            let mut cols: Vec<usize> = g
                .iter()
                .flat_map(|&k| rows[k].iter().map(|w| col_of(w.cx())))
                .collect();
            cols.sort_unstable();
            cols.dedup();
            cols.len() >= 2
        })
        .count();
    if split * 10 < groups.len() * 6 {
        return None;
    }

    let mut ys = vec![top(&rows[groups[0][0]]) - 2.0];
    for w in groups.windows(2) {
        let a = bottom(&rows[*w[0].last().unwrap()]);
        let b = top(&rows[w[1][0]]);
        ys.push((a + b) / 2.0);
    }
    ys.push(bottom(&rows[*groups.last().unwrap().last().unwrap()]) + 2.0);

    let mut cells: Vec<CellOut> = Vec::new();
    for (r, g) in groups.iter().enumerate() {
        let mut row_cells: Vec<CellOut> = Vec::new();
        // Words go to the column they sit in; a word lying across a
        // gutter makes its cell span both columns.
        for &k in g {
            for w in &rows[k] {
                let c0 = col_of(w.x0 + 0.5);
                let c1 = col_of(w.x1 - 0.5).max(c0);
                if let Some(cell) = row_cells
                    .iter_mut()
                    .find(|c| c.col <= c0 && c0 < c.col + c.cols)
                {
                    let end = (cell.col + cell.cols).max(c1 + 1);
                    cell.cols = end - cell.col;
                    cell.lines.push(vec![w.clone()]);
                } else {
                    row_cells.push(CellOut {
                        row: r,
                        col: c0,
                        rows: 1,
                        cols: c1 - c0 + 1,
                        lines: vec![vec![w.clone()]],
                        shading: None,
                        centred: false,
                        right: false,
                    });
                }
            }
        }
        // Overlapping spans after a merge: fold into the left cell.
        row_cells.sort_by_key(|c| c.col);
        let mut merged: Vec<CellOut> = Vec::new();
        for c in row_cells {
            match merged.last_mut() {
                Some(m) if c.col < m.col + m.cols => {
                    m.cols = m.cols.max(c.col + c.cols - m.col);
                    m.lines.extend(c.lines);
                }
                _ => merged.push(c),
            }
        }
        // Empty cells fill the gaps so every row is complete.
        let mut col = 0;
        let mut full = Vec::new();
        for c in merged {
            while col < c.col {
                full.push(empty(r, col));
                col += 1;
            }
            col = c.col + c.cols;
            full.push(c);
        }
        while col < ncols {
            full.push(empty(r, col));
            col += 1;
        }
        cells.extend(full);
    }
    for c in &mut cells {
        let ws: Vec<Word> = c.lines.drain(..).flatten().collect();
        c.lines = lines(ws);
    }
    Some(Grid {
        xs,
        ys,
        cells,
        ruled: false,
        border: None,
    })
}

fn empty(row: usize, col: usize) -> CellOut {
    CellOut {
        row,
        col,
        rows: 1,
        cols: 1,
        lines: Vec::new(),
        shading: None,
        centred: false,
        right: false,
    }
}

// ---------------------------------------------------------------- headers, footers

/// Running header and footer lines, with the page-number word marked.
#[derive(Debug, Default)]
pub struct Furniture {
    pub header: Vec<Vec<Word>>,
    pub footer: Vec<Vec<Word>>,
}

/// Marks a word that is the page number.
pub const PAGE_FIELD: &str = "\u{1}PAGE";

/// Lines in the top or bottom tenth of the page that repeat on most pages
/// (digits may differ: page numbers) are page furniture. Removes them from
/// `pages` and returns them, once.
/// A repeating line: (top of page?, text with digits as #, rounded y).
type LineKey = (bool, String, i32);

pub fn furniture(pages: &mut [(Vec<Word>, f32)]) -> Furniture {
    let n = pages.len();
    if n < 2 {
        return Furniture::default();
    }
    let key = |l: &[Word], top: bool| {
        let text: String = l
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .map(|c| if c.is_ascii_digit() { '#' } else { c })
            .collect();
        let y = if top { l[0].y0 } else { l[0].y1 };
        (top, text, (y / 6.0).round() as i32)
    };
    let mut seen: HashMap<LineKey, usize> = HashMap::new();
    let mut per_page: Vec<Vec<(Vec<Word>, LineKey)>> = Vec::new();
    for (words, h) in pages.iter() {
        let zone = *h * 0.1;
        let mut found = Vec::new();
        for l in lines(words.clone()) {
            let (t, b) = (top(&l), bottom(&l));
            let is_top = b < zone;
            if is_top || t > *h - zone {
                let k = key(&l, is_top);
                found.push((l, k));
            }
        }
        let mut uniq: Vec<&LineKey> = found.iter().map(|f| &f.1).collect();
        uniq.dedup();
        for k in uniq {
            *seen.entry(k.clone()).or_default() += 1;
        }
        per_page.push(found);
    }
    let repeats = |k: &LineKey| seen.get(k).is_some_and(|&c| c >= 2 && c * 2 >= n);

    let mut out = Furniture::default();
    let mut done: Vec<LineKey> = Vec::new();
    for (p, found) in per_page.into_iter().enumerate() {
        for (line, k) in found {
            if !repeats(&k) {
                continue;
            }
            let words = &mut pages[p].0;
            words.retain(|w| {
                !line
                    .iter()
                    .any(|l| l.x0 == w.x0 && l.y0 == w.y0 && l.text == w.text)
            });
            if done.contains(&k) {
                continue;
            }
            let mut line = line;
            for w in &mut line {
                if w.text.parse::<usize>().is_ok_and(|v| v == p + 1) {
                    w.text = PAGE_FIELD.into();
                }
            }
            if k.0 {
                out.header.push(line);
            } else {
                out.footer.push(line);
            }
            done.push(k);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(x: f32, y: f32, text: &str) -> Word {
        Word {
            x0: x,
            x1: x + 6.0 * text.len() as f32,
            y0: y,
            y1: y + 10.0,
            text: text.into(),
            size: 10.0,
            bold: false,
            italic: false,
            color: "000000".into(),
            font: "Arial".into(),
            link: None,
            bg: None,
        }
    }

    /// A line of prose: `n` words from x, normal word spacing.
    fn prose(x: f32, y: f32, n: usize) -> Vec<Word> {
        (0..n).map(|i| w(x + i as f32 * 27.0, y, "text")).collect()
    }

    #[test]
    fn two_columns_under_a_full_width_title() {
        let mut words = vec![w(
            50.0,
            40.0,
            "A-very-long-title-that-spans-the-page-width-and-more-text-here-yes-it-does",
        )];
        for r in 0..8 {
            let y = 70.0 + r as f32 * 14.0;
            words.extend(prose(50.0, y, 8)); // 50..263
            words.extend(prose(300.0, y, 8)); // 300..513
        }
        let b = bands(&words, &[]);
        assert_eq!(b.len(), 2, "{b:?}");
        assert_eq!(b[0].cols.len(), 1);
        assert_eq!(b[1].cols.len(), 2);
        assert!(b[1].cols[0].1 < 300.0 && b[1].cols[1].0 > 263.0);
    }

    #[test]
    fn single_column_prose_stays_single() {
        let mut words = Vec::new();
        for r in 0..10 {
            words.extend(prose(50.0, 50.0 + r as f32 * 14.0, 16));
        }
        let b = bands(&words, &[]);
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].cols.len(), 1);
    }

    #[test]
    fn schedule_without_lines_is_a_table() {
        let mut words = Vec::new();
        let rows = [
            ["Day", "Time", "Subject"],
            ["Monday", "09:00", "Mathematics"],
            ["Tuesday", "10:30", "Physics"],
            ["Wednesday", "14:00", "Chemistry"],
        ];
        for (r, row) in rows.iter().enumerate() {
            let y = 100.0 + r as f32 * 16.0;
            words.push(w(50.0, y, row[0]));
            words.push(w(150.0, y, row[1]));
            words.push(w(250.0, y, row[2]));
        }
        words.push(w(
            50.0,
            200.0,
            "A closing sentence that is not part of the table.",
        ));
        let (grids, rest) = text_tables(words);
        assert_eq!(grids.len(), 1);
        let g = &grids[0];
        assert_eq!((g.xs.len() - 1, g.ys.len() - 1), (3, 4));
        assert_eq!(rest.len(), 1);
        let monday = g.cells.iter().find(|c| c.row == 1 && c.col == 0).unwrap();
        assert_eq!(monday.lines[0][0].text, "Monday");
    }

    #[test]
    fn a_bullet_list_is_not_a_table() {
        let mut words = Vec::new();
        for r in 0..4 {
            let y = 50.0 + r as f32 * 16.0;
            words.push(w(50.0, y, "•"));
            words.extend(prose(76.0, y, 4 + r));
        }
        assert!(text_tables(words).0.is_empty());
    }

    #[test]
    fn prose_is_not_a_table() {
        let mut words = Vec::new();
        for r in 0..6 {
            words.extend(prose(50.0, 50.0 + r as f32 * 14.0, 10));
        }
        let (grids, rest) = text_tables(words);
        assert!(grids.is_empty());
        assert_eq!(rest.len(), 60);
    }

    #[test]
    fn repeated_header_and_page_number_footer() {
        let mut pages = Vec::new();
        for p in 1..=3 {
            let words = vec![
                w(50.0, 20.0, "Acme"),
                w(80.0, 20.0, "Report"),
                w(50.0, 300.0, &format!("Body{p}")),
                w(50.0, 770.0, "Page"),
                w(90.0, 770.0, &p.to_string()),
            ];
            pages.push((words, 792.0));
        }
        let f = furniture(&mut pages);
        assert_eq!(f.header.len(), 1);
        assert_eq!(f.footer.len(), 1);
        assert_eq!(f.footer[0][1].text, PAGE_FIELD);
        assert!(pages.iter().all(|(w, _)| w.len() == 1));
    }
}

//! PDF -> Word that you can actually edit. LibreOffice's PDF import turns
//! every line into a floating text box; this rebuilds the document instead:
//! - text comes from PDFium with exact positions, sizes, weights, colours
//!   and links (pdf_read.rs);
//! - pictures, logos and charts are rendered from the page and placed where
//!   they were, inline or with text wrapping round them (pdf_figures.rs);
//! - multi-column pages become real Word columns, read in the right order;
//!   tables come from border lines, coloured cell boxes or plain aligned
//!   text, merged cells included (pdf_layout.rs);
//! - words -> lines -> paragraphs keep their alignment and indents;
//!   headings keep their size; running headers/footers become Word
//!   headers/footers with a live page number;
//! - a table that continues on the next page stays one table, and every
//!   other page break is kept.
//!
//! The same layout feeds PDF -> Markdown/HTML/TXT (pdf_text.rs) and
//! PDF -> Excel/CSV (pdf_sheet.rs).

use std::path::Path;

use anyhow::{Result, anyhow, bail};
use docx_rs::{
    AlignmentType, BreakType, Docx, DrawingPosition, FieldCharType, Footer, Header,
    HeaderReference, HeightRule, Hyperlink, HyperlinkType, InstrPAGE, InstrText, LineSpacing,
    LineSpacingType, PageMargin, PageOrientationType, PageSize, Paragraph, Pic, RelativeFromHType,
    RelativeFromVType, Run, RunFonts, SectionProperty, SectionType, Shading, SpecialIndentType,
    Tab, TabValueType, Table, TableBorder, TableBorderPosition, TableBorders, TableCell,
    TableCellMargins, TableRow, VMergeType, WidthType,
};

use super::output::Output;
use super::pdf;
use super::pdf_figures::{self, Figure};
use super::pdf_layout::{self, Furniture, PAGE_FIELD, Rect};
use super::pdf_read::{self, Fill};

/// Twips per point.
const TW: f32 = 20.0;
/// EMU per point.
const EMU: f32 = 12700.0;

#[derive(Debug, Clone)]
pub(super) struct Word {
    pub x0: f32,
    pub x1: f32,
    pub y0: f32, // top, measured down from the page top
    pub y1: f32,
    pub text: String,
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    /// Text colour as RRGGBB.
    pub color: String,
    pub font: String,
    /// Link target (web address or mailto:).
    pub link: Option<String>,
    /// Highlight box behind the word (inline code), RRGGBB.
    pub bg: Option<String>,
}

impl Word {
    pub fn cx(&self) -> f32 {
        (self.x0 + self.x1) / 2.0
    }
    pub fn cy(&self) -> f32 {
        (self.y0 + self.y1) / 2.0
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Seg {
    /// Horizontal: y = a, from b0 to b1 (x). Vertical: x = a, from b0 to b1 (y).
    pub a: f32,
    pub b0: f32,
    pub b1: f32,
}

#[derive(Debug)]
pub(super) struct Grid {
    pub xs: Vec<f32>,
    pub ys: Vec<f32>,
    pub cells: Vec<CellOut>,
    /// Drawn with border lines; false = coloured boxes or aligned text only.
    pub ruled: bool,
    /// Border colour (RRGGBB) and thickness in points.
    pub border: Option<(String, f32)>,
}

#[derive(Debug)]
pub(super) struct CellOut {
    pub row: usize,
    pub col: usize,
    pub rows: usize,
    pub cols: usize,
    pub lines: Vec<Vec<Word>>,
    pub shading: Option<String>,
    pub centred: bool,
    pub right: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Align {
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Debug)]
pub(super) struct Para {
    pub lines: Vec<Vec<Word>>,
    pub align: Align,
    pub top: f32,
    /// Left edge of the body lines and of the first line (page x).
    pub left: f32,
    pub first: f32,
    /// Left edge of the column, in a multi-column band.
    pub col_left: Option<f32>,
    /// Pictures with text wrapping round them, anchored to this paragraph.
    pub floats: Vec<Float>,
    /// Extra space above and below, beyond normal line spacing, in points.
    pub space_before: f32,
    pub space_after: f32,
    /// Distance between lines (multi-line paragraphs), in points.
    pub pitch: Option<f32>,
    /// Background of a box the paragraph sits in (code block, callout).
    pub shading: Option<String>,
}

#[derive(Debug)]
pub(super) struct Float {
    pub fig: Figure,
    /// Offset below the paragraph's top, in points.
    pub dy: f32,
}

pub(super) enum Block {
    Para(Para),
    Table(Grid),
    Figure {
        fig: Figure,
        align: Align,
        col_left: Option<f32>,
    },
    PageBreak,
    /// Start of a slice of a page with one or more columns.
    Band {
        cols: Vec<(f32, f32)>,
        new_page: bool,
        page: (f32, f32),
    },
    ColumnBreak,
}

const NO_TEXT: &str = "no readable text found in this PDF";

pub(super) struct Doc {
    /// Why there is no text at all, when there are only pictures.
    pub no_text: Option<String>,
    pub blocks: Vec<Block>,
    pub page_w: f32,
    pub page_h: f32,
    pub furniture: Furniture,
}

pub fn convert(input: &Path, out: &Output) -> Result<()> {
    write_docx(&read_doc(input)?, out)
}

// ---------------------------------------------------------------- reading

struct PageData {
    words: Vec<Word>,
    grids: Vec<Grid>,
    figures: Vec<Figure>,
    fills: Vec<Fill>,
    inks: Vec<pdf_read::Ink>,
    w: f32,
    h: f32,
}

/// Every page laid out into blocks.
pub(super) fn read_doc(input: &Path) -> Result<Doc> {
    let doc = pdf::open(input)?;
    let pages = doc.pages();
    if pages.is_empty() {
        bail!("this PDF has no pages");
    }

    // Pass 1: words, tables and pictures of every page.
    let mut data: Vec<PageData> = Vec::new();
    let mut any_text = false;
    let mut ocr_problem: Option<String> = None;
    for page in pages.iter() {
        let mut words = pdf_read::page_words(&page)?;
        let (mut h, mut v, fills, inks) = pdf_read::page_rules(&page);
        if words.is_empty() {
            // A scanned page: OCR the text and find the table lines in the pixels.
            match pdf_read::ocr_page(&page) {
                Ok((w, sh, sv)) => {
                    words = w;
                    h.extend(sh);
                    v.extend(sv);
                }
                Err(e) => ocr_problem = Some(e.to_string()),
            }
        }
        any_text |= !words.is_empty();
        let grids = ruled_grids(&h, &v, &fills, &words);
        let avoid: Vec<Rect> = grids.iter().map(grid_rect).collect();
        let figures = pdf_figures::extract(&page, &mut words, &avoid);
        data.push(PageData {
            words,
            grids,
            figures,
            fills,
            inks,
            w: page.width().value,
            h: page.height().value,
        });
    }
    // A PDF of pictures only (a photo saved as PDF) still converts: as pictures.
    if !any_text && data.iter().all(|d| d.figures.is_empty()) {
        bail!(ocr_problem.unwrap_or_else(|| NO_TEXT.into()));
    }
    let no_text = (!any_text).then(|| ocr_problem.unwrap_or_else(|| NO_TEXT.into()));

    // Pass 2: running headers and footers (and a logo repeated in them).
    let mut wp: Vec<(Vec<Word>, f32)> = data
        .iter_mut()
        .map(|d| (std::mem::take(&mut d.words), d.h))
        .collect();
    let furniture = pdf_layout::furniture(&mut wp);
    for (d, (w, _)) in data.iter_mut().zip(wp) {
        d.words = w;
    }
    drop_repeated_figures(&mut data);

    // Pass 3: layout.
    let (page_w, page_h) = (data[0].w, data[0].h);
    let mut blocks: Vec<Block> = Vec::new();
    for (i, d) in data.into_iter().enumerate() {
        let mut page_blocks = layout(d);
        if i > 0 {
            // A table that simply continues from the previous page stays one table.
            let prev = blocks.iter().rposition(|b| !is_marker(b));
            let next = page_blocks.iter().position(|b| !is_marker(b));
            let continues = match (prev, next) {
                (Some(p), Some(n)) => matches!(
                    (&blocks[p], &page_blocks[n]),
                    (Block::Table(a), Block::Table(b)) if pdf_read::same_columns(&a.xs, &b.xs)
                ),
                _ => false,
            };
            if continues {
                let (p, n) = (prev.unwrap(), next.unwrap());
                if let (Block::Table(prev), Block::Table(mut next)) =
                    (&mut blocks[p], page_blocks.remove(n))
                {
                    // A header row repeated on the new page appears once.
                    let (a, b) = (matrix(prev), matrix(&next));
                    if next.ys.len() > 2 && a.first() == b.first() {
                        drop_first_row(&mut next);
                    }
                    pdf_read::append_rows(prev, next);
                }
                if let Some(Block::Band { new_page, .. }) = page_blocks.first_mut() {
                    *new_page = false;
                }
            } else {
                blocks.push(Block::PageBreak);
            }
        }
        blocks.extend(page_blocks);
    }
    Ok(Doc {
        no_text,
        blocks,
        page_w,
        page_h,
        furniture,
    })
}

fn drop_first_row(g: &mut Grid) {
    g.cells.retain(|c| c.row > 0);
    for c in &mut g.cells {
        c.row -= 1;
    }
    g.ys.remove(0);
}

fn is_marker(b: &Block) -> bool {
    matches!(
        b,
        Block::Band { .. } | Block::ColumnBreak | Block::PageBreak
    )
}

/// A logo in the header or footer zone, at the same place on several
/// pages, is page furniture: keep it once (on the first page).
fn drop_repeated_figures(data: &mut [PageData]) {
    if data.len() < 2 {
        return;
    }
    let same = |a: &Rect, b: &Rect| {
        (a.x0 - b.x0).abs() < 3.0
            && (a.y0 - b.y0).abs() < 3.0
            && (a.w() - b.w()).abs() < 3.0
            && (a.h() - b.h()).abs() < 3.0
    };
    let mut seen: Vec<Rect> = Vec::new();
    for d in data.iter_mut() {
        let h = d.h;
        d.figures.retain(|f| {
            let edge = f.rect.y1 < h * 0.15 || f.rect.y0 > h * 0.85;
            if !edge {
                return true;
            }
            if seen.iter().any(|r| same(r, &f.rect)) {
                false
            } else {
                seen.push(f.rect);
                true
            }
        });
    }
}

fn grid_rect(g: &Grid) -> Rect {
    Rect {
        x0: g.xs[0],
        x1: *g.xs.last().unwrap(),
        y0: g.ys[0],
        y1: *g.ys.last().unwrap(),
    }
}

/// Tables from border lines, plus grids of coloured cell boxes that hold
/// text (a coloured timetable); a chart's bars hold none.
fn ruled_grids(h: &[Seg], v: &[Seg], fills: &[Fill], words: &[Word]) -> Vec<Grid> {
    let mut grids: Vec<Grid> = pdf_read::tables(h, v)
        .into_iter()
        .map(|(_, (gh, gv))| pdf_read::build_grid(&gh, &gv))
        .filter(|g| !g.cells.is_empty())
        .collect();
    let taken: Vec<Rect> = grids.iter().map(grid_rect).collect();
    let free: Vec<Fill> = fills
        .iter()
        .filter(|f| {
            let (cx, cy) = ((f.x0 + f.x1) / 2.0, (f.y0 + f.y1) / 2.0);
            !taken.iter().any(|r| r.contains(cx, cy))
        })
        .cloned()
        .collect();
    let (fh, fv) = pdf_read::fill_edges(&free);
    for (_, (gh, gv)) in pdf_read::tables_tol(&fh, &fv, pdf_read::FILL_SNAP) {
        let mut g = pdf_read::build_grid_tol(&gh, &gv, pdf_read::FILL_SNAP);
        // Coloured boxes are the cells; there are no border lines to draw.
        g.ruled = false;
        if g.xs.len() < 3 || g.ys.len() < 3 {
            continue;
        }
        let with_text = g
            .cells
            .iter()
            .filter(|c| {
                let r = Rect {
                    x0: g.xs[c.col],
                    x1: g.xs[c.col + c.cols],
                    y0: g.ys[c.row],
                    y1: g.ys[c.row + c.rows],
                };
                words.iter().any(|w| r.contains(w.cx(), w.cy()))
            })
            .count();
        if with_text * 2 >= g.cells.len() {
            grids.push(g);
        }
    }
    grids
}

// ---------------------------------------------------------------- layout

enum Item {
    Table(Grid),
    Figure(Figure),
}

fn layout(d: PageData) -> Vec<Block> {
    let PageData {
        mut words,
        grids,
        figures,
        fills,
        inks,
        w: page_w,
        h: page_h,
    } = d;
    let mut items: Vec<(Rect, Item)> = Vec::new();

    for mut grid in grids {
        let r = grid_rect(&grid);
        if grid.ruled {
            // The most common line colour and thickness on the table.
            let on: Vec<&pdf_read::Ink> = inks
                .iter()
                .filter(|i| r.grow(2.0).contains(i.x, i.y))
                .collect();
            let mut counts: std::collections::HashMap<&str, usize> = Default::default();
            for i in &on {
                *counts.entry(i.color.as_str()).or_default() += 1;
            }
            if let Some((color, _)) = counts.into_iter().max_by_key(|e| e.1) {
                let mut widths: Vec<f32> = on.iter().map(|i| i.width).collect();
                widths.sort_by(f32::total_cmp);
                grid.border = Some((color.to_string(), widths[widths.len() / 2]));
            }
        }
        let (inside, rest): (Vec<Word>, Vec<Word>) = words
            .into_iter()
            .partition(|w| r.contains(w.cx(), w.cy()) && w.cx() > r.x0 && w.cx() < r.x1);
        words = rest;
        // A box with only row lines whose text sits in aligned columns is
        // better read as a text table.
        if grid.xs.len() == 2 && !inside.is_empty() {
            let (t, rest) = pdf_layout::text_tables(inside.clone());
            if t.len() == 1 && rest.len() * 5 <= inside.len() {
                words.extend(inside);
                continue;
            }
        }
        for w in inside {
            let (cx, cy) = (w.cx(), w.cy());
            if let Some(cell) = grid.cells.iter_mut().find(|c| {
                cx >= grid.xs[c.col]
                    && cx <= grid.xs[c.col + c.cols]
                    && cy >= grid.ys[c.row]
                    && cy <= grid.ys[c.row + c.rows]
            }) {
                cell.lines.push(vec![w]);
            }
        }
        for cell in &mut grid.cells {
            let ws: Vec<Word> = cell.lines.drain(..).flatten().collect();
            cell.lines = lines(ws);
            let (cx0, cx1) = (grid.xs[cell.col], grid.xs[cell.col + cell.cols]);
            let (cy0, cy1) = (grid.ys[cell.row], grid.ys[cell.row + cell.rows]);
            let (mx, my) = ((cx0 + cx1) / 2.0, (cy0 + cy1) / 2.0);
            cell.shading = shading_at(&fills, mx, my);
        }
        align_cells(&mut grid);
        items.push((r, Item::Table(grid)));
    }
    for f in figures {
        items.push((f.rect, Item::Figure(f)));
    }

    // Coloured boxes outside tables: a tight one behind a word is a
    // highlight (inline code); a larger one is a paragraph's background.
    let tables: Vec<Rect> = items
        .iter()
        .filter(|i| matches!(i.1, Item::Table(_)))
        .map(|i| i.0)
        .collect();
    let boxes: Vec<&Fill> = fills
        .iter()
        .filter(|f| {
            !tables
                .iter()
                .any(|t| t.contains((f.x0 + f.x1) / 2.0, (f.y0 + f.y1) / 2.0))
        })
        .collect();
    for w in &mut words {
        let h = w.y1 - w.y0;
        w.bg = boxes
            .iter()
            .filter(|f| {
                f.x0 <= w.cx()
                    && w.cx() <= f.x1
                    && f.y0 <= w.cy()
                    && w.cy() <= f.y1
                    && f.y1 - f.y0 < h * 2.2
            })
            .min_by(|a, b| (a.x1 - a.x0).total_cmp(&(b.x1 - b.x0)))
            .map(|f| f.color.clone());
    }

    let obstacles: Vec<Rect> = items.iter().map(|i| i.0).collect();
    let mut bands = pdf_layout::bands(&words, &obstacles);
    if bands.is_empty() {
        bands.push(pdf_layout::Band {
            y0: 0.0,
            y1: page_h,
            cols: vec![(0.0, page_w)],
        });
    }
    let band_of = |y: f32| {
        bands
            .iter()
            .position(|b| b.y0 - 1.0 <= y && y <= b.y1 + 1.0)
            .unwrap_or_else(|| {
                (0..bands.len())
                    .min_by(|&a, &b| {
                        let d = |i: usize| (bands[i].y0 - y).abs().min((bands[i].y1 - y).abs());
                        d(a).total_cmp(&d(b))
                    })
                    .unwrap_or(0)
            })
    };

    // Bucket words and items by band and column.
    let mut word_buckets: Vec<Vec<Vec<Word>>> = bands
        .iter()
        .map(|b| vec![Vec::new(); b.cols.len()])
        .collect();
    for w in words {
        let b = band_of(w.cy());
        let c = bands[b].col_of(w.cx());
        word_buckets[b][c].push(w);
    }
    let mut item_buckets: Vec<Vec<Vec<(Rect, Item)>>> = bands
        .iter()
        .map(|b| (0..b.cols.len()).map(|_| Vec::new()).collect())
        .collect();
    for (r, it) in items {
        let b = band_of(r.cy());
        let c = bands[b].col_of(r.cx());
        item_buckets[b][c].push((r, it));
    }

    let mut out = Vec::new();
    let mut carry: Option<f32> = None;
    for (bi, band) in bands.iter().enumerate() {
        out.push(Block::Band {
            cols: band.cols.clone(),
            new_page: bi == 0,
            page: (page_w, page_h),
        });
        let multi = band.cols.len() > 1;
        for (ci, &(c0, c1)) in band.cols.iter().enumerate() {
            if ci > 0 {
                out.push(Block::ColumnBreak);
            }
            let ws = std::mem::take(&mut word_buckets[bi][ci]);
            let mut its = std::mem::take(&mut item_buckets[bi][ci]);
            let (tables, rest) = pdf_layout::text_tables(ws);
            for mut g in tables {
                align_cells(&mut g);
                for c in &mut g.cells {
                    let mx = (g.xs[c.col] + g.xs[c.col + c.cols]) / 2.0;
                    let my = (g.ys[c.row] + g.ys[c.row + c.rows]) / 2.0;
                    c.shading = shading_at(&fills, mx, my);
                }
                its.push((grid_rect(&g), Item::Table(g)));
            }
            let (c0, c1) = if multi {
                (c0, c1)
            } else {
                // Full-width text is measured against the page, not the band.
                (c0.min(page_w * 0.1), c1.max(page_w * 0.9))
            };
            let mut paras = paragraphs(&rest, c0, c1, multi.then_some(c0));
            for p in &mut paras {
                let (x0, x1) = (
                    p.left.min(p.first),
                    p.lines
                        .iter()
                        .map(|l| l.last().unwrap().x1)
                        .fold(f32::MIN, f32::max),
                );
                let y1 = p
                    .lines
                    .last()
                    .unwrap()
                    .iter()
                    .map(|w| w.y1)
                    .fold(f32::MIN, f32::max);
                let line_h = p.lines[0].iter().map(|w| w.y1 - w.y0).fold(0.0, f32::max);
                p.shading = boxes
                    .iter()
                    .filter(|f| {
                        f.x0 <= x0 + 1.0
                            && x1 - 1.0 <= f.x1
                            && f.y0 <= p.top + 1.0
                            && y1 - 1.0 <= f.y1
                            && f.y1 - f.y0 >= line_h * 2.2
                    })
                    .min_by(|a, b| {
                        ((a.x1 - a.x0) * (a.y1 - a.y0)).total_cmp(&((b.x1 - b.x0) * (b.y1 - b.y0)))
                    })
                    .map(|f| f.color.clone());
            }

            // Pictures with text beside them float; others sit on their own line.
            let mut seq: Vec<(f32, Block)> = Vec::new();
            for (r, it) in its {
                match it {
                    Item::Table(g) => seq.push((r.y0, Block::Table(g))),
                    Item::Figure(fig) => {
                        let beside = rest
                            .iter()
                            .filter(|w| {
                                w.y1 > r.y0 + 2.0
                                    && w.y0 < r.y1 - 2.0
                                    && (w.x1 < r.x0 - 2.0 || w.x0 > r.x1 + 2.0)
                            })
                            .count();
                        let anchor = paras
                            .iter_mut()
                            .filter(|p| p.top <= r.y0 + 2.0)
                            .max_by(|a, b| a.top.total_cmp(&b.top));
                        match anchor {
                            Some(p) if beside >= 2 => {
                                let dy = (r.y0 - p.top).max(0.0);
                                p.floats.push(Float { fig, dy });
                            }
                            _ => {
                                let mid = (c0 + c1) / 2.0;
                                let align = if (r.cx() - mid).abs() < (c1 - c0) * 0.05 {
                                    Align::Center
                                } else if c1 - r.x1 < 8.0 && r.x0 - c0 > 40.0 {
                                    Align::Right
                                } else {
                                    Align::Left
                                };
                                seq.push((
                                    r.y0,
                                    Block::Figure {
                                        fig,
                                        align,
                                        col_left: multi.then_some(c0),
                                    },
                                ));
                            }
                        }
                    }
                }
            }
            for p in paras.drain(..) {
                seq.push((p.top, Block::Para(p)));
            }
            seq.sort_by(|a, b| a.0.total_cmp(&b.0));
            space_out(&mut seq, if ci == 0 { carry } else { None });
            if ci == 0 {
                carry = seq
                    .iter()
                    .rev()
                    .find_map(|(_, b)| extent(b))
                    .map(|e| e.1)
                    .or(carry);
            }
            out.extend(seq.into_iter().map(|(_, b)| b));
        }
    }
    out
}

/// Cell alignment, decided per column: cells whose left edges line up
/// are left-aligned; right edges lining up (with ragged lefts) means
/// right-aligned numbers; centres lining up means centred. A cell spanning
/// columns is centred when its text sits in the middle with room around.
pub(super) fn align_cells(g: &mut Grid) {
    let ncols = g.xs.len() - 1;
    let edges = |c: &CellOut| {
        let a = c.lines.iter().map(|l| l[0].x0).reduce(f32::min)?;
        let b = c
            .lines
            .iter()
            .map(|l| l.last().unwrap().x1)
            .reduce(f32::max)?;
        Some((a, b))
    };
    let spread = |v: &[f32]| {
        v.iter().copied().fold(f32::MIN, f32::max) - v.iter().copied().fold(f32::MAX, f32::min)
    };
    let mut col_align = vec![Align::Left; ncols];
    for (col, slot) in col_align.iter_mut().enumerate() {
        let e: Vec<(f32, f32)> = g
            .cells
            .iter()
            .filter(|c| c.col == col && c.cols == 1)
            .filter_map(edges)
            .collect();
        if e.len() < 2 {
            continue;
        }
        let lefts: Vec<f32> = e.iter().map(|x| x.0).collect();
        let rights: Vec<f32> = e.iter().map(|x| x.1).collect();
        let mids: Vec<f32> = e.iter().map(|x| (x.0 + x.1) / 2.0).collect();
        *slot = if spread(&lefts) < 2.0 {
            Align::Left
        } else if spread(&rights) < 2.0 {
            Align::Right
        } else if spread(&mids) < 2.0 {
            Align::Center
        } else {
            Align::Left
        };
    }
    for c in &mut g.cells {
        let Some((a, b)) = edges(c) else { continue };
        let (cx0, cx1) = (g.xs[c.col], g.xs[c.col + c.cols]);
        if c.cols == 1 {
            c.centred = col_align[c.col] == Align::Center;
            c.right = col_align[c.col] == Align::Right;
        } else {
            let mid = (cx0 + cx1) / 2.0;
            c.centred = ((a + b) / 2.0 - mid).abs() < 4.0 && b - a < (cx1 - cx0) * 0.8;
            c.right = false;
        }
    }
}

/// Smallest fill under a point: a cell's background colour.
fn shading_at(fills: &[Fill], x: f32, y: f32) -> Option<String> {
    fills
        .iter()
        .filter(|f| f.x0 <= x && x <= f.x1 && f.y0 <= y && y <= f.y1)
        .min_by(|a, b| ((a.x1 - a.x0) * (a.y1 - a.y0)).total_cmp(&((b.x1 - b.x0) * (b.y1 - b.y0))))
        .map(|f| f.color.clone())
}

/// Lines -> paragraphs, with alignment and indents measured against the
/// region (column) edges c0..c1.
fn paragraphs(words: &[Word], c0: f32, c1: f32, col_left: Option<f32>) -> Vec<Para> {
    let width = (c1 - c0).max(1.0);
    let mut out: Vec<Para> = Vec::new();
    let mut para: Vec<Vec<Word>> = Vec::new();
    let flush = |para: &mut Vec<Vec<Word>>, out: &mut Vec<Para>| {
        if para.is_empty() {
            return;
        }
        let lines = std::mem::take(para);
        let x0 = |l: &Vec<Word>| l[0].x0;
        let x1 = |l: &Vec<Word>| l.last().unwrap().x1;
        let mid = (c0 + c1) / 2.0;
        let centred = lines.iter().all(|l| {
            ((x0(l) + x1(l)) / 2.0 - mid).abs() < width * 0.05
                && x1(l) - x0(l) < width * 0.9
                && x0(l) - c0 > 12.0
        });
        let right = !centred
            && lines
                .iter()
                .all(|l| c1 - x1(l) < 4.0 && x0(l) - c0 > width * 0.3);
        let max_x1 = lines.iter().map(x1).fold(f32::MIN, f32::max);
        let justify = !centred
            && !right
            && lines.len() >= 3
            && c1 - max_x1 < 12.0
            && lines[..lines.len() - 1]
                .iter()
                .all(|l| max_x1 - x1(l) < 2.5);
        let align = if centred {
            Align::Center
        } else if right {
            Align::Right
        } else if justify {
            Align::Justify
        } else {
            Align::Left
        };
        let first = x0(&lines[0]);
        let left = if lines.len() > 1 {
            lines[1..].iter().map(x0).fold(f32::MAX, f32::min)
        } else {
            first
        };
        out.push(Para {
            top: lines[0].iter().map(|w| w.y0).fold(f32::MAX, f32::min),
            lines,
            align,
            left,
            first,
            col_left,
            floats: Vec::new(),
            space_before: 0.0,
            space_after: 0.0,
            pitch: None,
            shading: None,
        });
    };
    for line in lines(words.to_vec()) {
        if let Some(prev) = para.last() {
            let (ps, ls) = (avg_size(prev), avg_size(&line));
            let gap = line[0].y0 - prev[0].y1;
            let same_style = (ps - ls).abs() < 1.0 && prev[0].bold == line[0].bold;
            let prev_text = prev.last().map_or("", |w| w.text.as_str());
            // A short line ending a sentence closes the paragraph.
            let short_end = prev.last().unwrap().x1 < c1 - width * 0.25
                && prev_text.ends_with(['.', '!', '?', ':'])
                && (line[0].x0 - prev[0].x0).abs() < 4.0;
            let bullet = is_bullet(&line[0].text);
            let indented = line[0].x0 > prev[0].x0 + 8.0 && para.len() > 1;
            // Text left of a list's bullets is a new paragraph after the list.
            let after_list = is_bullet(&para[0][0].text) && line[0].x0 < para[0][0].x0 - 4.0;
            if gap > ls * 0.8 || !same_style || short_end || bullet || indented || after_list {
                flush(&mut para, &mut out);
            }
        }
        para.push(line);
    }
    flush(&mut para, &mut out);

    // Line pitch and the space between paragraphs, as on the page.
    let top = |l: &Vec<Word>| l.iter().map(|w| w.y0).fold(f32::MAX, f32::min);
    for p in &mut out {
        let mut d: Vec<f32> = p
            .lines
            .windows(2)
            .map(|w| top(&w[1]) - top(&w[0]))
            .collect();
        d.sort_by(f32::total_cmp);
        p.pitch = d.get(d.len() / 2).copied();
    }
    out
}

/// Top and bottom of a block on the page.
fn extent(b: &Block) -> Option<(f32, f32)> {
    match b {
        Block::Para(p) => Some((
            p.top,
            p.lines
                .last()?
                .iter()
                .map(|w| w.y1)
                .fold(f32::MIN, f32::max),
        )),
        Block::Table(g) => Some((g.ys[0], *g.ys.last()?)),
        Block::Figure { fig, .. } => Some((fig.rect.y0, fig.rect.y1)),
        _ => None,
    }
}

/// Vertical gaps between blocks become paragraph spacing, so the page
/// keeps its rhythm. `carry` is the bottom of whatever came above.
fn space_out(seq: &mut [(f32, Block)], mut carry: Option<f32>) {
    let mut prev: Option<usize> = None;
    for i in 0..seq.len() {
        let Some((top, _)) = extent(&seq[i].1) else {
            continue;
        };
        let prev_bottom = prev.and_then(|p| extent(&seq[p].1)).map(|e| e.1).or(carry);
        if let Some(pb) = prev_bottom {
            let gap = top - pb;
            // Normal spacing: the leading of a line in the paragraph above.
            let normal = match prev.map(|p| &seq[p].1) {
                Some(Block::Para(pp)) => {
                    let last = pp.lines.last().unwrap();
                    let glyph = last.iter().map(|w| w.y1 - w.y0).fold(0.0, f32::max);
                    (pp.pitch.unwrap_or(avg_size(last) * 1.17) - glyph).max(0.0)
                }
                _ => 2.0,
            };
            let extra = (gap - normal).max(0.0);
            if let Block::Para(p) = &mut seq[i].1 {
                p.space_before = extra;
            } else if let Some(p) = prev
                && let Block::Para(pp) = &mut seq[p].1
            {
                pp.space_after = extra;
            }
        }
        prev = Some(i);
        carry = None;
    }
}

pub(super) fn is_bullet(t: &str) -> bool {
    matches!(t, "•" | "◦" | "▪" | "■" | "–" | "-" | "*" | "●" | "○")
        || (t.len() <= 4
            && t.ends_with(['.', ')'])
            && t[..t.len() - 1].chars().all(|c| c.is_ascii_digit()))
}

pub(super) fn avg_size(line: &[Word]) -> f32 {
    line.iter().map(|w| w.size).sum::<f32>() / line.len().max(1) as f32
}

/// Group words into reading-order lines.
pub(super) fn lines(mut words: Vec<Word>) -> Vec<Vec<Word>> {
    words.sort_by(|a, b| a.y0.total_cmp(&b.y0).then(a.x0.total_cmp(&b.x0)));
    let mut out: Vec<Vec<Word>> = Vec::new();
    for w in words {
        let mid = (w.y0 + w.y1) / 2.0;
        match out.last_mut() {
            Some(line)
                if {
                    let l = &line[0];
                    (mid - (l.y0 + l.y1) / 2.0).abs() < (l.y1 - l.y0).max(1.0) * 0.5
                } =>
            {
                line.push(w)
            }
            _ => out.push(vec![w]),
        }
    }
    for line in &mut out {
        line.sort_by(|a, b| a.x0.total_cmp(&b.x0));
    }
    out
}

/// What stands between two words: a space, or nothing when only the style
/// changes in the middle of a word ("**4 April**." keeps its full stop close).
pub(super) fn gap_between(a: &Word, b: &Word) -> &'static str {
    let restyled =
        a.bold != b.bold || a.italic != b.italic || a.color != b.color || a.link != b.link;
    let touching =
        (a.cy() - b.cy()).abs() < a.size * 0.4 && (-a.size..a.size * 0.1).contains(&(b.x0 - a.x1));
    if restyled && touching { "" } else { " " }
}

/// Joins words' texts with the gaps they have on the page.
pub(super) fn join_words(words: &[&Word], text: impl Fn(&Word) -> String) -> String {
    let mut out = String::new();
    for (i, w) in words.iter().enumerate() {
        if i > 0 {
            out.push_str(gap_between(words[i - 1], w));
        }
        out.push_str(&text(w));
    }
    out
}

pub(super) fn line_text(line: &[Word]) -> String {
    join_words(&line.iter().collect::<Vec<_>>(), |w| w.text.clone())
}

pub(super) fn para_text(lines: &[Vec<Word>]) -> String {
    // Re-join words hyphenated across lines ("Re-" + "registration").
    let mut out = String::new();
    for l in lines {
        let t = line_text(l);
        if out.ends_with('-') {
            out.push_str(&t);
        } else {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(&t);
        }
    }
    out
}

pub(super) fn body_size(blocks: &[Block]) -> f32 {
    let mut sizes: Vec<f32> = Vec::new();
    for b in blocks {
        match b {
            Block::Para(p) => sizes.extend(p.lines.iter().map(|l| avg_size(l))),
            Block::Table(g) => sizes.extend(
                g.cells
                    .iter()
                    .flat_map(|c| c.lines.iter().map(|l| avg_size(l))),
            ),
            _ => {}
        }
    }
    sizes.sort_by(f32::total_cmp);
    sizes
        .get(sizes.len() / 2)
        .copied()
        .unwrap_or(11.0)
        .clamp(7.0, 14.0)
}

/// A table as a row x column matrix; merged cells keep their text in the first slot.
pub(super) fn matrix(g: &Grid) -> Vec<Vec<String>> {
    let (rows, cols) = (g.ys.len() - 1, g.xs.len() - 1);
    let mut m = vec![vec![String::new(); cols]; rows];
    for c in &g.cells {
        m[c.row][c.col] = cell_text(c);
    }
    m
}

pub(super) fn cell_text(c: &CellOut) -> String {
    c.lines
        .iter()
        .map(|l| line_text(l))
        .collect::<Vec<_>>()
        .join(" ")
}

/// How many leading rows are a single cell spanning every column.
pub(super) fn title_rows(g: &Grid) -> usize {
    let cols = g.xs.len() - 1;
    let rows = g.ys.len() - 1;
    (0..rows)
        .take_while(|&r| {
            g.cells
                .iter()
                .any(|c| c.row == r && c.col == 0 && c.cols == cols && c.rows == 1)
        })
        .count()
        .min(rows.saturating_sub(1))
}

// ---------------------------------------------------------------- writing

/// Adds one run per stretch of words with the same look; linked words go
/// inside a hyperlink, and a page-number word becomes a live PAGE field.
fn add_runs(mut p: Paragraph, words: &[&Word], body: f32) -> Paragraph {
    let mut i = 0;
    while i < words.len() {
        let w = words[i];
        // Real sizes; text within a point of the body size is body text.
        let half_points = if (w.size - body).abs() < 1.0 {
            (body * 2.0).round()
        } else {
            (w.size * 2.0).round()
        };
        let style = |run: Run| {
            let mut run = run
                .size(half_points.clamp(12.0, 144.0) as usize)
                .fonts(RunFonts::new().ascii(&w.font).hi_ansi(&w.font).cs(&w.font));
            if w.bold {
                run = run.bold();
            }
            if w.italic {
                run = run.italic();
            }
            if w.color != "000000" {
                run = run.color(&w.color);
            }
            if let Some(bg) = &w.bg {
                run = run.shading(Shading::new().fill(bg));
            }
            run
        };
        if w.text == PAGE_FIELD {
            p = p.add_run(
                style(Run::new())
                    .add_field_char(FieldCharType::Begin, false)
                    .add_instr_text(InstrText::PAGE(InstrPAGE::new()))
                    .add_field_char(FieldCharType::Separate, false)
                    .add_text("1")
                    .add_field_char(FieldCharType::End, false),
            );
            if i + 1 < words.len() {
                p = p.add_run(style(Run::new().add_text(" ")));
            }
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < words.len()
            && words[j].text != PAGE_FIELD
            && words[j].bold == w.bold
            && words[j].italic == w.italic
            && words[j].color == w.color
            && words[j].font == w.font
            && words[j].link == w.link
            && words[j].bg == w.bg
            && (words[j].size - w.size).abs() < 0.6
        {
            j += 1;
        }
        let mut text = words[i..j]
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        if let Some(url) = &w.link {
            p = p.add_hyperlink(
                Hyperlink::new(url, HyperlinkType::External)
                    .add_run(style(Run::new().add_text(text)).underline("single")),
            );
            if j < words.len() && gap_between(words[j - 1], words[j]) == " " {
                p = p.add_run(style(Run::new().add_text(" ")));
            }
        } else {
            if j < words.len() {
                text.push_str(gap_between(words[j - 1], words[j]));
            }
            p = p.add_run(style(Run::new().add_text(text)));
        }
        i = j;
    }
    p
}

fn pic(fig: &Figure, max_w: f32) -> Pic {
    let scale = (max_w / fig.rect.w()).min(1.0);
    Pic::new_with_dimensions(fig.png.clone(), fig.px.0, fig.px.1).size(
        (fig.rect.w() * scale * EMU) as u32,
        (fig.rect.h() * scale * EMU) as u32,
    )
}

fn align_type(a: Align) -> AlignmentType {
    match a {
        Align::Left => AlignmentType::Left,
        Align::Center => AlignmentType::Center,
        Align::Right => AlignmentType::Right,
        Align::Justify => AlignmentType::Both,
    }
}

/// Section break: an almost invisible paragraph that ends the section.
fn section_end(sp: SectionProperty) -> Paragraph {
    let mut p = Paragraph::new().size(2).line_spacing(
        LineSpacing::new()
            .line(20)
            .line_rule(LineSpacingType::Exact),
    );
    p.property = p.property.section_property(sp);
    p
}

struct Layout {
    margin: f32,
    body: f32,
}

fn write_para(p: &Para, lay: &Layout, col_break: bool) -> Paragraph {
    let mut out = Paragraph::new();
    if col_break {
        out = out.add_run(Run::new().add_break(BreakType::Column));
    }
    for f in &p.floats {
        let pic = pic(&f.fig, f32::MAX)
            .floating()
            .relative_from_h(RelativeFromHType::Page)
            .position_h(DrawingPosition::Offset((f.fig.rect.x0 * EMU) as i32))
            .relative_from_v(RelativeFromVType::Paragraph)
            .position_v(DrawingPosition::Offset((f.dy * EMU) as i32))
            .dist_l((6.0 * EMU) as i32)
            .dist_r((6.0 * EMU) as i32);
        out = out.add_run(Run::new().add_image(pic));
    }
    let words: Vec<&Word> = p.lines.iter().flatten().collect();
    out = add_runs(out, &words, lay.body).align(align_type(p.align));
    let mut spacing = LineSpacing::new();
    let size = p.lines.iter().map(|l| avg_size(l)).fold(0.0, f32::max);
    if p.space_before > 1.0 {
        spacing = spacing.before((p.space_before * TW) as u32);
    }
    if p.space_after > 1.0 {
        spacing = spacing.after((p.space_after * TW) as u32);
    }
    // The PDF's own line pitch, unless it is tighter than the text.
    if let Some(pitch) = p.pitch.filter(|&x| x >= size && x < size * 3.0) {
        spacing = spacing
            .line((pitch * TW) as i32)
            .line_rule(LineSpacingType::Exact);
    }
    out = out.line_spacing(spacing);
    if let Some(fill) = &p.shading {
        out.property = out.property.shading(Shading::new().fill(fill));
    }
    if matches!(p.align, Align::Left | Align::Justify) {
        let base = p.col_left.unwrap_or(lay.margin);
        let left = (p.left - base).max(0.0);
        let first = p.first - p.left;
        let special = if first > 4.0 {
            Some(SpecialIndentType::FirstLine((first * TW) as i32))
        } else if first < -4.0 {
            Some(SpecialIndentType::Hanging((-first * TW) as i32))
        } else {
            None
        };
        if left > 4.0 || special.is_some() {
            out = out.indent(
                (left > 4.0).then_some((left * TW) as i32),
                special,
                None,
                None,
            );
        }
    }
    out
}

/// A header or footer line: one paragraph, its parts placed with left,
/// centre and right tab stops as on the page.
fn furniture_para(line: &[Word], margin: f32, page_w: f32, body: f32) -> Paragraph {
    let usable = page_w - 2.0 * margin;
    let mut parts: Vec<Vec<&Word>> = Vec::new();
    for w in line {
        match parts.last_mut() {
            Some(p) if w.x0 - p.last().unwrap().x1 < 18.0 => p.push(w),
            _ => parts.push(vec![w]),
        }
    }
    let slot = |p: &[&Word]| {
        let c = (p[0].x0 + p.last().unwrap().x1) / 2.0 - margin;
        if c < usable / 3.0 {
            0
        } else if c < usable * 2.0 / 3.0 {
            1
        } else {
            2
        }
    };
    let mut out = Paragraph::new()
        .add_tab(
            Tab::new()
                .val(TabValueType::Center)
                .pos((usable / 2.0 * TW) as usize),
        )
        .add_tab(
            Tab::new()
                .val(TabValueType::Right)
                .pos((usable * TW) as usize),
        );
    let mut cur = 0;
    for p in &parts {
        let s = slot(p).max(cur);
        while cur < s {
            out = out.add_run(Run::new().add_tab());
            cur += 1;
        }
        out = add_runs(out, p, body);
    }
    out
}

fn write_docx(doc: &Doc, out: &Output) -> Result<()> {
    let Doc {
        blocks,
        page_w,
        page_h,
        furniture,
        ..
    } = doc;
    let (page_w, page_h) = (*page_w, *page_h);
    // Margins follow the PDF's content edges, so tables keep their real width.
    let (mut left, mut right) = (f32::MAX, f32::MIN);
    for b in blocks {
        match b {
            Block::Table(g) => {
                left = left.min(g.xs[0]);
                right = right.max(*g.xs.last().unwrap());
            }
            Block::Para(p) => {
                left = left.min(p.left.min(p.first));
                for l in &p.lines {
                    right = right.max(l.last().unwrap().x1);
                }
            }
            Block::Figure { fig, .. } => {
                left = left.min(fig.rect.x0);
                right = right.max(fig.rect.x1);
            }
            _ => {}
        }
    }
    let margin = if left < right {
        left.min(page_w - right).clamp(14.0, 72.0) - 2.0
    } else {
        36.0
    };
    let page_margin = PageMargin::new()
        .top((margin * TW) as i32)
        .bottom((margin * TW) as i32)
        .left((margin * TW) as i32)
        .right((margin * TW) as i32)
        .header((margin * TW * 0.5) as i32)
        .footer((margin * TW * 0.5) as i32);
    let mut docx = Docx::new()
        .page_size((page_w * TW) as u32, (page_h * TW) as u32)
        .page_margin(page_margin.clone());
    if page_w > page_h {
        docx = docx.page_orient(PageOrientationType::Landscape);
    }
    let body = body_size(blocks);
    let lay = Layout { margin, body };
    let usable = page_w - 2.0 * margin;

    if !furniture.header.is_empty() {
        let mut h = Header::new();
        for l in &furniture.header {
            h = h.add_paragraph(furniture_para(l, margin, page_w, body));
        }
        docx = docx.header(h);
    }
    if !furniture.footer.is_empty() {
        let mut f = Footer::new();
        for l in &furniture.footer {
            f = f.add_paragraph(furniture_para(l, margin, page_w, body));
        }
        docx = docx.footer(f);
    }
    let header_ref =
        (!furniture.header.is_empty()).then(|| HeaderReference::new("default", "rIdHeader1"));
    let footer_ref = (!furniture.footer.is_empty())
        .then(|| docx_rs::FooterReference::new("default", "rIdFooter1"));

    // Real Word sections only when some part of the document has columns.
    let sections = blocks
        .iter()
        .any(|b| matches!(b, Block::Band { cols, .. } if cols.len() > 1));
    let section = |cols: &[(f32, f32)], new_page: bool, page: (f32, f32)| {
        let mut sp = SectionProperty::new()
            .page_size({
                let s = PageSize::new().size((page.0 * TW) as u32, (page.1 * TW) as u32);
                if page.0 > page.1 {
                    s.orient(PageOrientationType::Landscape)
                } else {
                    s
                }
            })
            .page_margin(page_margin.clone());
        sp.columns = cols.len();
        sp.space = if cols.len() > 1 {
            ((cols[1].0 - cols[0].1) * TW) as usize
        } else {
            720
        };
        sp.section_type = Some(if new_page {
            SectionType::NextPage
        } else {
            SectionType::Continuous
        });
        sp.header_reference = header_ref.clone();
        sp.footer_reference = footer_ref.clone();
        sp
    };

    // The open section: its columns, whether it starts a page, page size.
    type Open = (Vec<(f32, f32)>, bool, (f32, f32));
    let mut band: Option<Open> = None;
    let mut col_break = false;
    let mut col_width = usable;
    for block in blocks {
        match block {
            Block::Band {
                cols,
                new_page,
                page,
            } => {
                if !sections {
                    continue;
                }
                if let Some((c, np, pg)) = band.take() {
                    // Merge consecutive single-column slices of one page.
                    if c.len() == 1 && cols.len() == 1 && !new_page {
                        band = Some((c, np, pg));
                        continue;
                    }
                    docx = docx.add_paragraph(section_end(section(&c, np, pg)));
                }
                col_width = if cols.len() > 1 {
                    cols[0].1 - cols[0].0
                } else {
                    usable
                };
                band = Some((cols.clone(), *new_page, *page));
            }
            Block::ColumnBreak => col_break = sections,
            Block::PageBreak => {
                if !sections {
                    docx = docx.add_paragraph(
                        Paragraph::new().add_run(Run::new().add_break(BreakType::Page)),
                    );
                }
            }
            Block::Para(p) => {
                docx = docx.add_paragraph(write_para(p, &lay, col_break));
                col_break = false;
            }
            Block::Figure {
                fig,
                align,
                col_left,
            } => {
                let mut p = Paragraph::new();
                if col_break {
                    p = p.add_run(Run::new().add_break(BreakType::Column));
                    col_break = false;
                }
                p = p.add_run(Run::new().add_image(pic(fig, col_width)));
                p = p.align(align_type(*align));
                if *align == Align::Left {
                    let off = fig.rect.x0 - col_left.unwrap_or(margin);
                    if off > 4.0 {
                        p = p.indent(Some((off * TW) as i32), None, None, None);
                    }
                }
                docx = docx.add_paragraph(p);
            }
            Block::Table(g) => {
                if col_break {
                    docx = docx.add_paragraph(
                        Paragraph::new().add_run(Run::new().add_break(BreakType::Column)),
                    );
                    col_break = false;
                }
                let mut t = table(g, body, col_width * TW);
                // Where it stood on the page, in line with the text around it.
                let left = g.xs[0] - margin;
                if col_width == usable && left > 4.0 {
                    t = t.indent((left * TW) as i32);
                }
                docx = docx.add_table(t);
            }
        }
    }
    if let Some((c, np, pg)) = band
        && sections
    {
        let last = section(&c, np, pg);
        let sp = &mut docx.document.section_property;
        sp.columns = last.columns;
        sp.space = last.space;
        sp.section_type = last.section_type;
        sp.page_size = last.page_size;
    }
    let file = out.create()?;
    docx.build()
        .pack(file)
        .map_err(|e| anyhow!("could not write the Word file ({e})"))?;
    Ok(())
}

fn table(g: &Grid, body: f32, usable: f32) -> Table {
    let total: f32 = g.xs.last().unwrap() - g.xs[0];
    // Scale columns to the printable width.
    let scale = (usable / (total * TW)).min(1.0) * TW;
    let widths: Vec<usize> =
        g.xs.windows(2)
            .map(|w| ((w[1] - w[0]) * scale) as usize)
            .collect();
    let rows_n = g.ys.len() - 1;
    let mut rows = Vec::with_capacity(rows_n);
    for r in 0..rows_n {
        let mut cells = Vec::new();
        let mut c = 0;
        while c < widths.len() {
            // The cell that starts here, or one spanning down from above.
            let own = g.cells.iter().find(|x| x.row == r && x.col == c);
            let above = g
                .cells
                .iter()
                .find(|x| x.col == c && x.row < r && x.row + x.rows > r);
            let (span, mut cell) = match (own, above) {
                (Some(x), _) => {
                    let words: Vec<&Word> = x.lines.iter().flatten().collect();
                    let mut p = add_runs(Paragraph::new(), &words, body);
                    if x.centred {
                        p = p.align(AlignmentType::Center);
                    } else if x.right {
                        p = p.align(AlignmentType::Right);
                    }
                    let mut cell = TableCell::new().add_paragraph(p);
                    if x.rows > 1 {
                        cell = cell.vertical_merge(VMergeType::Restart);
                    }
                    if let Some(fill) = &x.shading {
                        cell = cell.shading(Shading::new().fill(fill));
                    }
                    (x.cols, cell)
                }
                (None, Some(x)) => (
                    x.cols,
                    TableCell::new()
                        .add_paragraph(Paragraph::new())
                        .vertical_merge(VMergeType::Continue),
                ),
                (None, None) => (1, TableCell::new().add_paragraph(Paragraph::new())),
            };
            let w: usize = widths[c..(c + span).min(widths.len())].iter().sum();
            if span > 1 {
                cell = cell.grid_span(span);
            }
            cells.push(cell.width(w, WidthType::Dxa));
            c += span;
        }
        // Rows at least as tall as in the PDF (padding and fixed heights).
        let h = (g.ys[r + 1] - g.ys[r]).max(0.0);
        rows.push(
            TableRow::new(cells)
                .row_height((h * TW).round())
                .height_rule(HeightRule::AtLeast),
        );
    }
    // Tight cell padding (2 pt) like the PDF, so narrow columns don't wrap.
    let t = match (&g.border, g.ruled) {
        (Some((color, width)), true) => {
            let size = ((width * 8.0).round() as usize).clamp(2, 96);
            let mut b = TableBorders::new();
            for pos in [
                TableBorderPosition::Top,
                TableBorderPosition::Left,
                TableBorderPosition::Bottom,
                TableBorderPosition::Right,
                TableBorderPosition::InsideH,
                TableBorderPosition::InsideV,
            ] {
                b = b.set(TableBorder::new(pos).color(color.as_str()).size(size));
            }
            Table::new(rows).set_borders(b)
        }
        (None, true) => Table::new(rows),
        _ => Table::without_borders(rows),
    };
    t.set_grid(widths).margins(
        TableCellMargins::new()
            .margin_left(40, WidthType::Dxa)
            .margin_right(40, WidthType::Dxa),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::pdf_read::{build_grid, family, image_rules, tables};

    fn seg(a: f32, b0: f32, b1: f32) -> Seg {
        Seg { a, b0, b1 }
    }

    #[test]
    fn finds_grid_and_merged_cells() {
        // 2x2 grid where the top row has no middle border -> one wide cell.
        let h = vec![
            seg(0.0, 0.0, 100.0),
            seg(20.0, 0.0, 100.0),
            seg(40.0, 0.0, 100.0),
        ];
        let v = vec![
            seg(0.0, 0.0, 40.0),
            seg(50.0, 20.0, 40.0),
            seg(100.0, 0.0, 40.0),
        ];
        let t = tables(&h, &v);
        assert_eq!(t.len(), 1);
        let g = build_grid(&t[0].1.0, &t[0].1.1);
        assert_eq!(family("ABCDEF+Calibri-Bold"), "Calibri");
        assert_eq!(family("TimesNewRomanPSMT"), "Times New Roman");
        assert_eq!((g.xs.len(), g.ys.len()), (3, 3));
        let top = g.cells.iter().find(|c| c.row == 0).unwrap();
        assert_eq!(top.cols, 2, "top row merged");
        assert_eq!(g.cells.len(), 3);
    }

    #[test]
    fn coloured_cell_boxes_make_a_grid() {
        // 2x2 coloured cells with 2-pt white gaps, the top row one wide box.
        let f = |x0: f32, y0: f32, x1: f32, y1: f32| Fill {
            x0,
            y0,
            x1,
            y1,
            color: "DDEEFF".into(),
            rect: true,
        };
        let fills = vec![
            f(0.0, 0.0, 200.0, 20.0),
            f(0.0, 22.0, 99.0, 42.0),
            f(101.0, 22.0, 200.0, 42.0),
            f(0.0, 44.0, 99.0, 64.0),
            f(101.0, 44.0, 200.0, 64.0),
        ];
        let (h, v) = pdf_read::fill_edges(&fills);
        let t = pdf_read::tables_tol(&h, &v, pdf_read::FILL_SNAP);
        assert_eq!(t.len(), 1);
        let g = pdf_read::build_grid_tol(&t[0].1.0, &t[0].1.1, pdf_read::FILL_SNAP);
        assert_eq!((g.xs.len() - 1, g.ys.len() - 1), (2, 3), "{g:?}");
        assert_eq!(g.cells.iter().find(|c| c.row == 0).unwrap().cols, 2);
    }

    #[test]
    fn finds_border_lines_in_pixels() {
        // A 2x2 table drawn as 2-pixel lines on a white page.
        let mut g = image::GrayImage::from_pixel(400, 300, image::Luma([255]));
        for t in 0..2 {
            for x in 50..350 {
                for y in [50, 150, 250] {
                    g.put_pixel(x, y + t, image::Luma([0]));
                }
            }
            for y in 50..252 {
                for x in [50, 200, 349] {
                    g.put_pixel(x + t - 1, y, image::Luma([0]));
                }
            }
        }
        let (h, v) = image_rules(&g, 1.0, 1.0);
        assert_eq!(h.len(), 3, "{h:?}");
        assert_eq!(v.len(), 3, "{v:?}");
        let t = tables(&h, &v);
        let grid = build_grid(&t[0].1.0, &t[0].1.1);
        assert_eq!(grid.cells.len(), 4);
    }

    fn word(x: f32, y: f32, t: &str) -> Word {
        Word {
            x0: x,
            x1: x + 20.0,
            y0: y,
            y1: y + 10.0,
            text: t.into(),
            size: 10.0,
            bold: false,
            italic: false,
            color: "000000".into(),
            font: "Calibri".into(),
            link: None,
            bg: None,
        }
    }

    #[test]
    fn words_group_into_lines() {
        let l = lines(vec![
            word(50.0, 100.0, "b"),
            word(10.0, 101.0, "a"),
            word(10.0, 130.0, "c"),
        ]);
        assert_eq!(l.len(), 2);
        assert_eq!(l[0][0].text, "a");
    }

    #[test]
    fn paragraphs_keep_alignment_and_indent() {
        // A centred title, then an indented paragraph of two lines.
        let mut ws = vec![word(290.0, 50.0, "Title")];
        ws.extend((0..10).map(|i| word(110.0 + i as f32 * 22.0, 80.0, "aa")));
        ws.extend((0..11).map(|i| word(90.0 + i as f32 * 22.0, 92.0, "bb")));
        let ps = paragraphs(&ws, 90.0, 530.0, None);
        assert_eq!(ps.len(), 2);
        assert_eq!(ps[0].align, Align::Center);
        assert!(
            (ps[1].first - ps[1].left - 20.0).abs() < 0.1,
            "first-line indent"
        );
    }

    #[test]
    fn text_after_a_list_is_its_own_paragraph() {
        let row = |x: f32, y: f32, t: &[&str]| -> Vec<Word> {
            t.iter()
                .enumerate()
                .map(|(i, t)| word(x + i as f32 * 23.0, y, t))
                .collect()
        };
        let mut ws = row(110.0, 50.0, &["•", "first"]);
        ws.extend(row(110.0, 62.0, &["•", "second", "item"]));
        ws.extend(row(133.0, 74.0, &["wraps"]));
        ws.extend(row(90.0, 86.0, &["Then", "plain", "text"]));
        let ps = paragraphs(&ws, 90.0, 530.0, None);
        let texts: Vec<String> = ps.iter().map(|p| para_text(&p.lines)).collect();
        assert_eq!(texts, ["• first", "• second item wraps", "Then plain text"]);
    }

    #[test]
    fn punctuation_after_bold_stays_close() {
        let mut bold = word(10.0, 10.0, "April");
        bold.bold = true;
        let mut dot = word(30.0, 10.0, ".");
        let next = word(55.0, 10.0, "The");
        assert_eq!(line_text(&[bold.clone(), dot.clone(), next]), "April. The");
        // Two separately recognised words that touch are still two words.
        dot.bold = true;
        assert_eq!(line_text(&[bold, dot]), "April .");
    }

    #[test]
    fn web_and_mail_addresses_become_links() {
        use crate::convert::pdf_read::url_in;
        assert_eq!(
            url_in("www.example.org,").as_deref(),
            Some("https://www.example.org")
        );
        assert_eq!(
            url_in("(https://a.io/x)").as_deref(),
            Some("https://a.io/x")
        );
        assert_eq!(
            url_in("me@site.com.").as_deref(),
            Some("mailto:me@site.com")
        );
        assert_eq!(url_in("e.g."), None);
    }

    /// Point SPINVERT_PDF at a real PDF to check the result by hand.
    #[test]
    #[ignore = "needs a sample PDF"]
    fn converts_sample() {
        let Ok(src) = std::env::var("SPINVERT_PDF") else {
            return;
        };
        let src = std::path::PathBuf::from(src);
        let out = super::super::output::reserve(&src, Some(&std::env::temp_dir()), "_word", "docx")
            .unwrap();
        convert(&src, &out).unwrap();
        println!("wrote {}", out.keep().display());
    }
}

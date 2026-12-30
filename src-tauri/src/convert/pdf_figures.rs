//! Pictures on a PDF page, for PDF -> Word/HTML/Markdown: photos, logos and
//! vector drawings (charts, icons, diagrams) are grouped into figures and
//! rendered from the page itself, so each looks exactly as in the PDF
//! (clipping, masks, transparency and chart labels included). Tiny shapes at
//! the start of a line are list bullets and come back as "•".

use anyhow::{Result, anyhow};
use pdfium_render::prelude::*;

use super::pdf_layout::Rect;
use super::pdf_word::Word;

/// Render resolution for vector figures; photos keep up to their own DPI.
const VECTOR_DPI: f32 = 200.0;
const MAX_DPI: f32 = 220.0;
const MAX_SIDE_PX: f32 = 6000.0;

#[derive(Debug, Clone)]
pub struct Figure {
    pub rect: Rect,
    pub png: Vec<u8>,
    pub px: (u32, u32),
}

struct Candidate {
    rect: Rect,
    image: bool,
    dpi: f32,
}

/// A group of touching pieces: its box, whether it holds a photo, the
/// resolution to render at and how many pieces it has.
#[derive(Debug, Clone, Copy)]
struct Group {
    rect: Rect,
    image: bool,
    dpi: f32,
    n: usize,
}

impl Group {
    fn absorb(&mut self, o: Group) {
        self.rect = self.rect.union(o.rect);
        self.image |= o.image;
        self.dpi = self.dpi.max(o.dpi);
        self.n += o.n;
    }
}

/// Runs of words on one line with normal spacing: (box, word indexes).
fn text_runs(words: &[Word]) -> Vec<(Rect, Vec<usize>)> {
    let mut idx: Vec<usize> = (0..words.len()).collect();
    idx.sort_by(|&a, &b| {
        words[a]
            .cy()
            .total_cmp(&words[b].cy())
            .then(words[a].x0.total_cmp(&words[b].x0))
    });
    let mut out: Vec<(Rect, Vec<usize>)> = Vec::new();
    for i in idx {
        let w = &words[i];
        let joined = out.iter_mut().rev().take(4).find(|(r, _)| {
            (r.cy() - w.cy()).abs() < w.size * 0.4 && w.x0 - r.x1 < w.size * 1.2 && w.x0 >= r.x0
        });
        match joined {
            Some((r, v)) => {
                *r = r.union(Rect::of(w));
                v.push(i);
            }
            None => out.push((Rect::of(w), vec![i])),
        }
    }
    out
}

/// Finds and renders the page's figures. Words drawn inside a figure (chart
/// labels) are removed from `words`, since the picture already shows them;
/// bullets drawn as shapes are added to it. `avoid` are table areas.
pub fn extract(page: &PdfPage, words: &mut Vec<Word>, avoid: &[Rect]) -> Vec<Figure> {
    let (pw, ph) = (page.width().value, page.height().value);
    let page_area = pw * ph;
    let mut cands: Vec<Candidate> = Vec::new();
    let mut rules: Vec<Rect> = Vec::new();
    let mut bullets: Vec<Word> = Vec::new();
    for obj in page.objects().iter() {
        let mut f = Found {
            cands: &mut cands,
            rules: &mut rules,
            bullets: &mut bullets,
        };
        collect(&obj, pw, ph, page_area, words, avoid, &mut f, 0);
    }
    words.extend(bullets);
    if cands.is_empty() {
        return Vec::new();
    }

    // Group pieces that touch (a chart is many paths) into one figure.
    let mut groups = group(&cands);
    let runs = text_runs(words);
    // Pieces of one drawing with only empty space between them (a chart's
    // bars) belong together; a sentence between them keeps them apart.
    let mut merged = true;
    while merged {
        merged = false;
        'outer: for i in 0..groups.len() {
            for j in i + 1..groups.len() {
                let (a, b) = (groups[i], groups[j]);
                if a.image || b.image || !a.rect.grow(40.0).overlaps(&b.rect) {
                    continue;
                }
                let span = a.rect.union(b.rect);
                let text_between = runs.iter().any(|(r, v)| v.len() >= 4 && span.overlaps(r));
                if !text_between {
                    let g = groups.remove(j);
                    groups[i].absorb(g);
                    merged = true;
                    break 'outer;
                }
            }
        }
    }
    for g in groups.iter_mut().filter(|g| !g.image && g.n >= 2) {
        // Axis and grid lines touching a drawing are part of it.
        for r in &rules {
            if g.rect.grow(3.0).overlaps(r) {
                g.rect = g.rect.union(*r);
            }
        }
        // Chart labels: short runs of text just around the drawing.
        if g.n >= 3 {
            let zone = g.rect.grow(16.0);
            for (r, _) in &runs {
                if zone.contains(r.x0, r.y0) && zone.contains(r.x1, r.y1) {
                    g.rect = g.rect.union(*r);
                }
            }
        }
    }

    let mut keep: Vec<(Rect, f32)> = Vec::new();
    for Group {
        rect, image, dpi, ..
    } in groups
    {
        if rect.w() < 4.0 || rect.h() < 4.0 {
            continue;
        }
        // Borders and shading round a table belong to the table.
        if avoid.iter().any(|a| {
            let i = Rect {
                x0: a.x0.max(rect.x0),
                y0: a.y0.max(rect.y0),
                x1: a.x1.min(rect.x1),
                y1: a.y1.min(rect.y1),
            };
            i.w() > 0.0 && i.h() > 0.0 && i.area() > a.area().min(rect.area()) * 0.3
        }) {
            continue;
        }
        let inside: Vec<usize> = (0..words.len())
            .filter(|&i| rect.contains(words[i].cx(), words[i].cy()))
            .collect();
        let text_area: f32 = inside.iter().map(|&i| Rect::of(&words[i]).area()).sum();
        // Decoration behind a block of text, or a page-sized background:
        // the text matters more, so it stays text and the shape is dropped.
        if !image && text_area > rect.area() * 0.3 {
            continue;
        }
        if rect.area() > page_area * 0.6 && inside.len() > 30 {
            continue;
        }
        let mut i = 0;
        words.retain(|_| {
            i += 1;
            !inside.contains(&(i - 1))
        });
        keep.push((rect, dpi));
    }
    if keep.is_empty() {
        return Vec::new();
    }
    render(page, &keep).unwrap_or_default()
}

struct Found<'a> {
    cands: &'a mut Vec<Candidate>,
    rules: &'a mut Vec<Rect>,
    bullets: &'a mut Vec<Word>,
}

#[allow(clippy::too_many_arguments)]
fn collect(
    obj: &PdfPageObject,
    pw: f32,
    ph: f32,
    page_area: f32,
    words: &[Word],
    avoid: &[Rect],
    found: &mut Found,
    depth: usize,
) {
    let Found {
        cands,
        rules,
        bullets,
    } = found;
    let Ok(q) = obj.bounds() else { return };
    let rect = Rect {
        x0: q.left().value.max(0.0),
        x1: q.right().value.min(pw),
        y0: (ph - q.top().value).max(0.0),
        y1: (ph - q.bottom().value).min(ph),
    };
    if rect.w() <= 0.0 || rect.h() <= 0.0 {
        return;
    }
    if avoid.iter().any(|a| a.contains(rect.cx(), rect.cy())) {
        return;
    }
    let words_inside = || {
        words
            .iter()
            .filter(|w| rect.contains(w.cx(), w.cy()))
            .count()
    };
    match obj.object_type() {
        PdfPageObjectType::Image => {
            if rect.w() < 3.0 || rect.h() < 3.0 {
                return;
            }
            // A page-sized picture under text is a scan or a background.
            if rect.area() > page_area * 0.5 && words_inside() >= 3 {
                return;
            }
            let px = obj
                .as_image_object()
                .and_then(|i| i.width().ok())
                .unwrap_or(0) as f32;
            let dpi = (px / (rect.w() / 72.0)).clamp(VECTOR_DPI * 0.75, MAX_DPI);
            cands.push(Candidate {
                rect,
                image: true,
                dpi,
            });
        }
        PdfPageObjectType::Path => {
            let Some(path) = obj.as_path_object() else {
                return;
            };
            // Lines are rules, underlines or table borders, not pictures on
            // their own (but may be a chart's axes).
            if rect.w() <= 2.5 || rect.h() <= 2.5 {
                rules.push(rect);
                return;
            }
            if rect.area() > page_area * 0.85 {
                return;
            }
            let filled = path.fill_mode().is_ok_and(|m| m != PdfPathFillMode::None);
            let stroked = path.is_stroked().unwrap_or(false);
            let white = |c: Result<PdfColor, PdfiumError>| {
                c.is_ok_and(|c| {
                    c.alpha() == 0 || (c.red() > 245 && c.green() > 245 && c.blue() > 245)
                })
            };
            // Paint that does not show on a white page.
            let fill_shows = filled && !white(obj.fill_color());
            let stroke_shows = stroked && !white(obj.stroke_color());
            if !fill_shows && !stroke_shows {
                return;
            }
            let simple = path.segments().len() <= 6;
            // A plain box behind text is a frame or cell background.
            if simple && words_inside() > 0 {
                return;
            }
            if rect.w() <= 9.0 && rect.h() <= 9.0 {
                // A dot just left of a line's first word is a bullet.
                let line = words
                    .iter()
                    .filter(|w| w.y0 <= rect.cy() && rect.cy() <= w.y1 && w.x0 > rect.x1)
                    .min_by(|a, b| a.x0.total_cmp(&b.x0));
                if let Some(w) = line
                    && w.x0 - rect.x1 < 24.0
                {
                    if !bullets
                        .iter()
                        .any(|b| (b.y0 - w.y0).abs() < 1.0 && b.x0 < w.x0)
                    {
                        bullets.push(Word {
                            x0: rect.x0,
                            x1: rect.x1,
                            text: "•".into(),
                            link: None,
                            ..w.clone()
                        });
                    }
                    return;
                }
            }
            cands.push(Candidate {
                rect,
                image: false,
                dpi: VECTOR_DPI,
            });
        }
        PdfPageObjectType::Shading => cands.push(Candidate {
            rect,
            image: false,
            dpi: VECTOR_DPI,
        }),
        PdfPageObjectType::XObjectForm => {
            // Small forms are drawings; a page-sized one is just a wrapper
            // around the page content, so look inside it.
            if rect.area() < page_area * 0.5 && words_inside() == 0 {
                cands.push(Candidate {
                    rect,
                    image: false,
                    dpi: VECTOR_DPI,
                });
            } else if depth < 3
                && let Some(form) = obj.as_x_object_form_object()
            {
                for child in form.iter() {
                    collect(&child, pw, ph, page_area, words, avoid, found, depth + 1);
                }
            }
        }
        _ => {}
    }
}

/// Union of candidates that touch or nearly touch.
fn group(cands: &[Candidate]) -> Vec<Group> {
    let mut groups: Vec<Group> = cands
        .iter()
        .map(|c| Group {
            rect: c.rect,
            image: c.image,
            dpi: c.dpi,
            n: 1,
        })
        .collect();
    // Thousands of shapes (a map, a technical drawing): one picture of
    // the drawings, keeping photos apart, instead of a slow pairwise merge.
    if groups.len() > 1500 {
        let (photos, shapes): (Vec<Group>, Vec<Group>) = groups.into_iter().partition(|g| g.image);
        let mut out = photos;
        if let Some(mut all) = shapes.first().copied() {
            all.n = 0;
            for g in shapes {
                all.absorb(g);
            }
            out.push(all);
        }
        return out;
    }
    let mut merged = true;
    while merged {
        merged = false;
        let mut i = 0;
        while i < groups.len() {
            let mut j = i + 1;
            while j < groups.len() {
                if groups[i].rect.grow(4.0).overlaps(&groups[j].rect) {
                    let g = groups.swap_remove(j);
                    groups[i].absorb(g);
                    merged = true;
                } else {
                    j += 1;
                }
            }
            i += 1;
        }
    }
    groups
}

fn render(page: &PdfPage, figs: &[(Rect, f32)]) -> Result<Vec<Figure>> {
    let (pw, ph) = (page.width().value, page.height().value);
    let dpi = figs.iter().map(|f| f.1).fold(VECTOR_DPI, f32::max);
    let scale = (dpi / 72.0).min(MAX_SIDE_PX / pw.max(ph));
    let cfg = PdfRenderConfig::new()
        .scale_page_by_factor(scale)
        .render_annotations(false)
        .render_form_data(false);
    let image = page
        .render_with_config(&cfg)
        .and_then(|b| b.as_image())
        .map_err(|e| anyhow!("could not render the page ({e})"))?
        .to_rgb8();
    let mut out = Vec::new();
    for &(r, _) in figs {
        let x = ((r.x0 * scale).floor().max(0.0) as u32).min(image.width() - 1);
        let y = ((r.y0 * scale).floor().max(0.0) as u32).min(image.height() - 1);
        let w = ((r.w() * scale).ceil() as u32).clamp(1, image.width() - x);
        let h = ((r.h() * scale).ceil() as u32).clamp(1, image.height() - y);
        let crop = image::imageops::crop_imm(&image, x, y, w, h).to_image();
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(crop)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)?;
        out.push(Figure {
            rect: r,
            png,
            px: (w, h),
        });
    }
    Ok(out)
}

//! PDF -> Markdown, HTML or plain text with real paragraphs, headings,
//! tables, links and pictures (the same layout engine as PDF -> Word).
//! Pictures are embedded in the file itself (data: URLs), so the result is
//! one self-contained file.

use std::path::Path;

use anyhow::Result;

use super::output::Output;
use super::pdf_figures::Figure;
use super::pdf_word::{
    Align, Block, Word, avg_size, body_size, matrix, para_text, read_doc, title_rows,
};

pub fn to_text(input: &Path, format: &str, out: &Output) -> Result<()> {
    let doc = read_doc(input)?;
    // Plain text can't hold the pictures: say why instead of an empty file.
    if format == "txt"
        && let Some(why) = &doc.no_text
    {
        anyhow::bail!(why.clone());
    }
    let title = input
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let text = match format {
        "md" => markdown(&doc.blocks),
        "html" => html(&doc.blocks, &title),
        _ => plain(&doc.blocks),
    };
    std::fs::write(out.path(), text)?;
    Ok(())
}

/// Heading level from size relative to body text: 1, 2, 3 or 0 for body.
fn heading_level(lines: &[Vec<Word>], body: f32) -> usize {
    let size = lines.iter().map(|l| avg_size(l)).fold(0.0, f32::max);
    let bold = lines.iter().flatten().all(|w| w.bold);
    let short = para_text(lines).len() < 120;
    if !short {
        0
    } else if size > body * 1.8 {
        1
    } else if size > body * 1.35 {
        2
    } else if size > body * 1.1 && bold {
        3
    } else {
        0
    }
}

pub(super) fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn data_url(f: &Figure) -> String {
    format!("data:image/png;base64,{}", base64(&f.png))
}

/// Words -> Markdown inline text: bold, italic and links kept.
fn md_inline(words: &[&Word]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < words.len() {
        let w = words[i];
        let mut j = i + 1;
        while j < words.len()
            && words[j].link == w.link
            && words[j].bold == w.bold
            && words[j].italic == w.italic
        {
            j += 1;
        }
        let mut text = words[i..j]
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        if w.bold {
            text = format!("**{text}**");
        }
        if w.italic {
            text = format!("*{text}*");
        }
        if let Some(url) = &w.link {
            text = format!("[{text}]({url})");
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&text);
        i = j;
    }
    out
}

fn markdown(blocks: &[Block]) -> String {
    let body = body_size(blocks);
    let mut out = String::new();
    let mut n = 0;
    let mut figure = |f: &Figure, out: &mut String| {
        n += 1;
        out.push_str(&format!("![Figure {n}]({})\n\n", data_url(f)));
    };
    for b in blocks {
        match b {
            Block::Para(p) => {
                for f in &p.floats {
                    figure(&f.fig, &mut out);
                }
                let level = heading_level(&p.lines, body);
                if level > 0 {
                    out.push_str(&format!(
                        "{} {}\n\n",
                        "#".repeat(level),
                        para_text(&p.lines)
                    ));
                } else {
                    let words: Vec<&Word> = p.lines.iter().flatten().collect();
                    out.push_str(&format!("{}\n\n", md_inline(&words)));
                }
            }
            Block::Figure { fig, .. } => figure(fig, &mut out),
            Block::Table(g) => {
                // Title rows spanning the full width read better as headings.
                let titles = title_rows(g);
                let m = matrix(g);
                for row in &m[..titles] {
                    out.push_str(&format!("### {}\n\n", row[0]));
                }
                let cell = |s: &str| s.replace('|', "\\|");
                for (i, row) in m[titles..].iter().enumerate() {
                    out.push_str(&format!(
                        "| {} |\n",
                        row.iter().map(|c| cell(c)).collect::<Vec<_>>().join(" | ")
                    ));
                    if i == 0 {
                        out.push_str(&format!("|{}|\n", vec![" --- "; row.len()].join("|")));
                    }
                }
                out.push('\n');
            }
            Block::PageBreak => out.push_str("---\n\n"),
            Block::Band { .. } | Block::ColumnBreak => {}
        }
    }
    out
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn html_words(words: &[&Word], strong: bool) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < words.len() {
        let link = &words[i].link;
        let mut j = i + 1;
        while j < words.len() && &words[j].link == link {
            j += 1;
        }
        let inner = words[i..j]
            .iter()
            .map(|w| {
                let mut t = esc(&w.text);
                if w.color != "000000" && link.is_none() {
                    t = format!("<span style=\"color:#{}\">{t}</span>", w.color);
                }
                if w.italic {
                    t = format!("<em>{t}</em>");
                }
                if w.bold && strong {
                    t = format!("<strong>{t}</strong>");
                }
                t
            })
            .collect::<Vec<_>>()
            .join(" ");
        if !out.is_empty() {
            out.push(' ');
        }
        match link {
            Some(url) => out.push_str(&format!("<a href=\"{}\">{inner}</a>", esc(url))),
            None => out.push_str(&inner),
        }
        i = j;
    }
    out
}

fn img(f: &Figure, style: &str) -> String {
    format!(
        "<img src=\"{}\" width=\"{:.0}\" height=\"{:.0}\" alt=\"\"{style}>",
        data_url(f),
        f.rect.w() * 4.0 / 3.0,
        f.rect.h() * 4.0 / 3.0
    )
}

fn html(blocks: &[Block], title: &str) -> String {
    let body = body_size(blocks);
    let mut out = format!(
        "<!doctype html>\n<html><head><meta charset=\"utf-8\"><title>{}</title><style>\
body{{font:15px/1.5 -apple-system,Segoe UI,Calibri,sans-serif;max-width:1100px;margin:32px auto;padding:0 20px}}\
table{{border-collapse:collapse;margin:12px 0}}td{{padding:4px 6px;vertical-align:top}}\
table.ruled td{{border:1px solid #ccc}}img{{max-width:100%;height:auto}}\
hr{{border:0;border-top:1px dashed #ccc;margin:28px 0}}</style></head><body>\n",
        esc(title)
    );
    for b in blocks {
        match b {
            Block::Para(p) => {
                for f in &p.floats {
                    let side = if f.fig.rect.x0 > 300.0 {
                        "right"
                    } else {
                        "left"
                    };
                    out.push_str(&img(
                        &f.fig,
                        &format!(" style=\"float:{side};margin:0 12px\""),
                    ));
                }
                let level = heading_level(&p.lines, body);
                let style = match p.align {
                    Align::Center => " style=\"text-align:center\"",
                    Align::Right => " style=\"text-align:right\"",
                    Align::Justify => " style=\"text-align:justify\"",
                    Align::Left => "",
                };
                let words: Vec<&Word> = p.lines.iter().flatten().collect();
                let inner = html_words(&words, level == 0);
                let tag = if level > 0 {
                    format!("h{level}")
                } else {
                    "p".into()
                };
                out.push_str(&format!("<{tag}{style}>{inner}</{tag}>\n"));
            }
            Block::Figure { fig, align, .. } => {
                let a = match align {
                    Align::Center => "center",
                    Align::Right => "right",
                    _ => "left",
                };
                out.push_str(&format!(
                    "<p style=\"text-align:{a}\">{}</p>\n",
                    img(fig, "")
                ));
            }
            Block::Table(g) => {
                out.push_str(if g.ruled {
                    "<table class=\"ruled\">\n"
                } else {
                    "<table>\n"
                });
                for r in 0..g.ys.len() - 1 {
                    out.push_str("<tr>");
                    for c in g.cells.iter().filter(|c| c.row == r) {
                        let mut attrs = String::new();
                        if c.cols > 1 {
                            attrs.push_str(&format!(" colspan=\"{}\"", c.cols));
                        }
                        if c.rows > 1 {
                            attrs.push_str(&format!(" rowspan=\"{}\"", c.rows));
                        }
                        let mut style = String::new();
                        if let Some(f) = &c.shading {
                            style.push_str(&format!("background:#{f};"));
                        }
                        if c.centred {
                            style.push_str("text-align:center;");
                        } else if c.right {
                            style.push_str("text-align:right;");
                        }
                        if !style.is_empty() {
                            attrs.push_str(&format!(" style=\"{style}\""));
                        }
                        let words: Vec<&Word> = c.lines.iter().flatten().collect();
                        out.push_str(&format!("<td{attrs}>{}</td>", html_words(&words, true)));
                    }
                    out.push_str("</tr>\n");
                }
                out.push_str("</table>\n");
            }
            Block::PageBreak => out.push_str("<hr>\n"),
            Block::Band { .. } | Block::ColumnBreak => {}
        }
    }
    out.push_str("</body></html>\n");
    out
}

fn plain(blocks: &[Block]) -> String {
    let mut out = String::new();
    for b in blocks {
        match b {
            Block::Para(p) => out.push_str(&format!("{}\n\n", para_text(&p.lines))),
            Block::Table(g) => {
                let titles = title_rows(g);
                for (i, row) in matrix(g).into_iter().enumerate() {
                    if i < titles {
                        out.push_str(&format!("{}\n", row[0]));
                        continue;
                    }
                    out.push_str(&row.join("\t"));
                    out.push('\n');
                }
                out.push('\n');
            }
            Block::PageBreak => out.push_str("\u{c}\n"),
            Block::Figure { .. } | Block::Band { .. } | Block::ColumnBreak => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(super::base64(b"Man"), "TWFu");
        assert_eq!(super::base64(b"Ma"), "TWE=");
        assert_eq!(super::base64(b"M"), "TQ==");
    }
}

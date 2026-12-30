//! End-to-end checks for the PDF layout engine: realistic documents are
//! written as LibreOffice flat ODT, exported to PDF, and converted back.
//! Each test pins a fidelity fix: pictures, columns, links, running
//! headers/footers, borderless and coloured tables, charts, real Excel
//! values. Skipped when LibreOffice isn't installed.

use std::path::{Path, PathBuf};

use super::{convert_one, office, pdf_text::base64, temp::TempDir};

fn noop(_: u32, _: u32, _: &'static str) {}

fn convert(input: &Path, target: &str) -> Vec<PathBuf> {
    convert_one(input, target, &noop)
        .unwrap_or_else(|e| panic!("{} -> {target}: {e:#}", input.display()))
        .outputs
}

fn zip_entry(path: &Path, name: &str) -> String {
    use std::io::Read;
    let mut z = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    let mut s = String::new();
    z.by_name(name)
        .unwrap_or_else(|_| panic!("{name} missing"))
        .read_to_string(&mut s)
        .unwrap();
    s
}

fn png(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 3]) -> String {
    let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb(f(x, y)));
    let mut out = Vec::new();
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .unwrap();
    base64(&out)
}

/// A scan (a picture of a page, no text layer) is read with the system's
/// OCR. Needs no LibreOffice, so it also runs on Windows CI.
#[cfg(any(target_os = "macos", windows))]
#[test]
fn a_scan_is_read_with_the_systems_ocr() {
    use lopdf::{Document, Object, Stream, dictionary};
    let dir = TempDir::new("corpus-ocr").unwrap();
    let mut doc = Document::with_version("1.5");
    let pages = doc.new_object_id();
    let font = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    let text = "BT /F1 26 Tf 72 700 Td (Quarterly Results) Tj 0 -60 Td (Bengaluru office opened in March) Tj ET";
    let content = doc.add_object(Stream::new(dictionary! {}, text.as_bytes().to_vec()));
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => content,
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
    });
    doc.objects.insert(
        pages,
        Object::Dictionary(
            dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 },
        ),
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", catalog);
    let typed = dir.join("letter.pdf");
    doc.save(&typed).unwrap();

    let picture = convert(&typed, "png").remove(0);
    let scan = convert(&picture, "pdf").remove(0);
    match convert_one(&scan, "txt", &noop) {
        Ok(made) => {
            let txt = std::fs::read_to_string(&made.outputs[0]).unwrap();
            assert!(
                txt.contains("Quarterly") && txt.contains("Bengaluru"),
                "{txt}"
            );
        }
        // A Windows without any OCR language must say what to install.
        Err(e) => {
            eprintln!("no OCR here: {e:#}");
            assert!(cfg!(windows) && e.to_string().contains("Settings"), "{e:#}");
        }
    }
}

const NS: &str = r#"xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" xmlns:xlink="http://www.w3.org/1999/xlink" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" office:version="1.3" office:mimetype="application/vnd.oasis.opendocument.text""#;

const STYLES: &str = r#"<office:styles>
<style:style style:name="Standard" style:family="paragraph"><style:paragraph-properties fo:margin-bottom="0.1in" fo:text-align="justify"/><style:text-properties style:font-name="Liberation Sans" fo:font-family="'Liberation Sans'" fo:font-size="11pt"/></style:style>
<style:style style:name="Plain" style:family="paragraph" style:parent-style-name="Standard"><style:paragraph-properties fo:margin-bottom="0in" fo:text-align="start"/></style:style>
<style:style style:name="Bold" style:family="paragraph" style:parent-style-name="Plain"><style:text-properties fo:font-weight="bold"/></style:style>
<style:style style:name="Title" style:family="paragraph" style:parent-style-name="Standard"><style:paragraph-properties fo:text-align="center"/><style:text-properties fo:font-size="22pt" fo:font-weight="bold"/></style:style>
</office:styles>"#;

/// Exports a flat ODT body to PDF with LibreOffice.
fn pdf_from(dir: &TempDir, name: &str, auto_styles: &str, master: &str, body: &str) -> PathBuf {
    let fodt = dir.join(format!("{name}.fodt"));
    std::fs::write(
        &fodt,
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><office:document {NS}>{STYLES}
<office:automatic-styles>{auto_styles}
<style:style style:name="fr" style:family="graphic"><style:graphic-properties style:wrap="none" style:horizontal-pos="center" style:horizontal-rel="paragraph"/></style:style>
<style:style style:name="PB" style:family="paragraph" style:parent-style-name="Standard"><style:paragraph-properties fo:break-before="page"/></style:style>
<style:page-layout style:name="pm1"><style:page-layout-properties fo:page-width="8.5in" fo:page-height="11in" fo:margin-top="0.6in" fo:margin-bottom="0.6in" fo:margin-left="0.8in" fo:margin-right="0.8in"/>
<style:header-style><style:header-footer-properties fo:min-height="0.3in"/></style:header-style><style:footer-style><style:header-footer-properties fo:min-height="0.3in"/></style:footer-style></style:page-layout>
</office:automatic-styles>
<office:master-styles><style:master-page style:name="Standard" style:page-layout-name="pm1">{master}</style:master-page></office:master-styles>
<office:body><office:text>{body}</office:text></office:body></office:document>"#
        ),
    )
    .unwrap();
    let (_work, pdf) = office::convert_to_temp(&fodt, "pdf").unwrap();
    let out = dir.join(format!("{name}.pdf"));
    std::fs::copy(&pdf, &out).unwrap();
    out
}

fn image_frame(b64: &str, w_in: f32, h_in: f32) -> String {
    format!(
        r#"<draw:frame draw:style-name="fr" text:anchor-type="as-char" svg:width="{w_in}in" svg:height="{h_in}in"><draw:image><office:binary-data>{b64}</office:binary-data></draw:image></draw:frame>"#
    )
}

const LOREM: &str = "Spinvert turns any file into the format you need without sending a byte to the internet. Drop a file on the circle, aim at a format and let go. The result appears next to the original.";

/// A two-page newsletter: logo, title, two text columns with a link,
/// a photo on page two, a running header and a page-number footer.
fn newsletter(dir: &TempDir) -> PathBuf {
    let logo = png(120, 120, |x, y| {
        let d = ((x as i32 - 60).pow(2) + (y as i32 - 60).pow(2)) as f32;
        if d.sqrt() < 40.0 {
            [240, 120, 20]
        } else {
            [20, 40, 90]
        }
    });
    let photo = png(300, 200, |x, y| {
        [
            (x * 3 % 256) as u8,
            (y * 2 % 256) as u8,
            ((x + y) % 256) as u8,
        ]
    });
    let para = |tag: &str, extra: &str| {
        format!(r#"<text:p text:style-name="Standard">{tag} {LOREM} {LOREM}{extra}</text:p>"#)
    };
    let body = format!(
        r#"<text:p text:style-name="Plain">{}</text:p>
<text:p text:style-name="Title">Field Report</text:p>
<text:section text:name="cols" text:style-name="Sect2">
{}{}{}{}{}{}
</text:section>
<text:p text:style-name="PB">GAMMA on page two. {LOREM}</text:p>
<text:p text:style-name="Plain">{}</text:p>
<text:p text:style-name="Standard">DELTA after the photo. {LOREM}</text:p>"#,
        image_frame(&logo, 0.9, 0.9),
        para("ALPHA-ONE", ""),
        para(
            "ALPHA-TWO",
            r#" Visit <text:a xlink:type="simple" xlink:href="https://example.org/spinvert">our project page</text:a> for more."#
        ),
        para("ALPHA-THREE", ""),
        para("BETA-ONE", ""),
        para("BETA-TWO", ""),
        para("BETA-THREE", ""),
        image_frame(&photo, 4.0, 2.67),
    );
    pdf_from(
        dir,
        "newsletter",
        r#"<style:style style:name="Sect2" style:family="section"><style:section-properties><style:columns fo:column-count="2" fo:column-gap="0.35in"/></style:section-properties></style:style>"#,
        r#"<style:header><text:p text:style-name="Plain">Acme Quarterly Newsletter</text:p></style:header>
<style:footer><text:p text:style-name="Plain">Page <text:page-number text:select-page="current">1</text:page-number></text:p></style:footer>"#,
        &body,
    )
}

#[test]
fn pdf_to_word_keeps_pictures_columns_links_and_page_furniture() {
    if office::find().is_none() {
        return;
    }
    let dir = TempDir::new("corpus-newsletter").unwrap();
    let pdf = newsletter(&dir);
    let docx = convert(&pdf, "docx").remove(0);
    let xml = zip_entry(&docx, "word/document.xml");

    assert_eq!(xml.matches("<w:drawing>").count(), 2, "logo and photo kept");
    assert!(xml.contains(r#"w:num="2""#), "two real Word columns");
    // Reading order: the whole left column before the right one.
    let pos = |s: &str| xml.find(s).unwrap_or_else(|| panic!("{s} missing"));
    assert!(pos("ALPHA-ONE") < pos("ALPHA-THREE") && pos("ALPHA-THREE") < pos("BETA-ONE"));
    assert!(pos("BETA-THREE") < pos("GAMMA"));
    // The link survives with its target.
    assert!(xml.contains("<w:hyperlink"), "link kept");
    let rels = zip_entry(&docx, "word/_rels/document.xml.rels");
    assert!(rels.contains("https://example.org/spinvert"), "{rels}");
    // Running header once, footer page number as a live field.
    assert!(
        !xml.contains("Acme Quarterly Newsletter"),
        "header not repeated in body"
    );
    assert!(zip_entry(&docx, "word/header1.xml").contains("Acme Quarterly Newsletter"));
    assert!(zip_entry(&docx, "word/footer1.xml").contains("<w:instrText>PAGE</w:instrText>"));
    // Page two starts a new page.
    assert!(xml.contains(r#"<w:type w:val="nextPage" />"#));

    let md = std::fs::read_to_string(convert(&pdf, "md").remove(0)).unwrap();
    assert!(
        md.contains("[our project page](https://example.org/spinvert)"),
        "{md}"
    );
    assert_eq!(md.matches("data:image/png;base64,").count(), 2);
    assert!(md.find("ALPHA-THREE").unwrap() < md.find("BETA-ONE").unwrap());
}

/// A letterhead with a floating logo, a borderless timetable, a coloured
/// weekly plan with a merged lunch row, and a vector bar chart.
fn timetable(dir: &TempDir) -> PathBuf {
    let logo = png(80, 80, |_, _| [20, 40, 90]);
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="360" height="200"><line x1="40" y1="170" x2="340" y2="170" stroke="#333"/><rect x="60" y="80" width="40" height="90" fill="#1f77b4"/><rect x="130" y="40" width="40" height="130" fill="#ff7f0e"/><rect x="200" y="110" width="40" height="60" fill="#2ca02c"/><rect x="270" y="60" width="40" height="110" fill="#d62728"/><text x="62" y="188" font-size="11" font-family="Arial">Q1</text><text x="132" y="188" font-size="11" font-family="Arial">Q2</text><text x="202" y="188" font-size="11" font-family="Arial">Q3</text><text x="272" y="188" font-size="11" font-family="Arial">Q4</text></svg>"##;
    let cell = |t: &str, style: &str| {
        format!(
            r#"<table:table-cell office:value-type="string"><text:p text:style-name="{style}">{t}</text:p></table:table-cell>"#
        )
    };
    let row = |cells: &[&str], style: &str| {
        format!(
            "<table:table-row>{}</table:table-row>",
            cells.iter().map(|c| cell(c, style)).collect::<String>()
        )
    };
    let mut sched = row(&["Day", "Date", "Time", "Subject", "Fee"], "Bold");
    for r in [
        ["Monday", "14/03/2026", "09:00", "Mathematics", "$1,250.00"],
        ["Tuesday", "15/03/2026", "10:30", "Physics", "$980.50"],
        ["Wednesday", "16/03/2026", "14:00", "Chemistry", "$1,100.00"],
        ["Thursday", "17/03/2026", "2:15 PM", "Literature", "$640.00"],
    ] {
        sched.push_str(&row(&r, "Plain"));
    }
    let c = |t: &str, st: &str, span: usize| {
        let sp = if span > 1 {
            format!(r#" table:number-columns-spanned="{span}""#)
        } else {
            String::new()
        };
        format!(
            r#"<table:table-cell table:style-name="{st}"{sp}><text:p text:style-name="Plain">{t}</text:p></table:table-cell>{}"#,
            "<table:covered-table-cell/>".repeat(span - 1)
        )
    };
    let weekly = format!(
        "<table:table-row>{}{}{}{}</table:table-row><table:table-row>{}{}{}{}</table:table-row><table:table-row>{}{}</table:table-row><table:table-row>{}{}{}{}</table:table-row>",
        c("Time", "cH", 1),
        c("Mon", "cH", 1),
        c("Tue", "cH", 1),
        c("Wed", "cH", 1),
        c("08:00", "cT", 1),
        c("Algebra", "cA", 1),
        c("Biology", "cB", 1),
        c("Art", "cA", 1),
        c("12:00", "cT", 1),
        c("Lunch break", "cL", 3),
        c("13:00", "cT", 1),
        c("Sport", "cB", 1),
        c("Drama", "cA", 1),
        c("Music", "cB", 1),
    );
    let cell_style = |name: &str, colour: &str| {
        format!(
            r#"<style:style style:name="{name}" style:family="table-cell"><style:table-cell-properties fo:background-color="{colour}" fo:border="0.03in solid #ffffff" fo:padding="0.05in"/></style:style>"#
        )
    };
    let auto = format!(
        r#"<style:style style:name="fl" style:family="graphic"><style:graphic-properties style:wrap="right" style:horizontal-pos="left" style:horizontal-rel="paragraph" style:vertical-pos="top" style:vertical-rel="paragraph"/></style:style>
<style:style style:name="T1" style:family="table"><style:table-properties style:width="6.5in" table:align="left"/></style:style>
<style:style style:name="C1" style:family="table-column"><style:table-column-properties style:column-width="1.3in"/></style:style>{}{}{}{}{}"#,
        cell_style("cH", "#1f3a68"),
        cell_style("cT", "#e8e8e8"),
        cell_style("cA", "#cfe2ff"),
        cell_style("cB", "#ffe0b3"),
        cell_style("cL", "#fff3a0"),
    );
    let body = format!(
        r#"<text:p text:style-name="Standard"><draw:frame draw:style-name="fl" text:anchor-type="paragraph" svg:width="0.8in" svg:height="0.8in"><draw:image><office:binary-data>{logo}</office:binary-data></draw:image></draw:frame>Northbridge Academy, 42 Lake Road, Bengaluru 560001. Write to admissions@northbridge.example for course enquiries and fee details. Office hours are Monday to Friday.</text:p>
<text:p text:style-name="Standard">A second paragraph beside the logo, long enough to wrap next to the picture for two lines at least.</text:p>
<text:p text:style-name="Title">Class Timetable</text:p>
<table:table table:name="s" table:style-name="T1"><table:table-column table:style-name="C1" table:number-columns-repeated="5"/>{sched}</table:table>
<text:p text:style-name="Standard">Fees are payable by the first class of each month.</text:p>
<text:p text:style-name="PB">Weekly Plan</text:p>
<table:table table:name="w" table:style-name="T1"><table:table-column table:style-name="C1" table:number-columns-repeated="4"/>{weekly}</table:table>
<text:p text:style-name="Standard">Revenue chart:</text:p>
<text:p text:style-name="Plain">{}</text:p>
<text:p text:style-name="Standard">End of the plan.</text:p>"#,
        image_frame(&base64(svg.as_bytes()), 3.75, 2.08),
    );
    pdf_from(dir, "timetable", &auto, "", &body)
}

#[test]
fn pdf_tables_without_lines_coloured_cells_and_charts() {
    if office::find().is_none() {
        return;
    }
    let dir = TempDir::new("corpus-timetable").unwrap();
    let pdf = timetable(&dir);

    // Excel: one sheet per table, named after its title, real values.
    let xlsx = convert(&pdf, "xlsx").remove(0);
    let book = zip_entry(&xlsx, "xl/workbook.xml");
    assert!(
        book.contains(r#"name="Class Timetable""#) && book.contains(r#"name="Weekly Plan""#),
        "{book}"
    );
    let styles = zip_entry(&xlsx, "xl/styles.xml");
    for fmt in ["dd/mm/yyyy", "hh:mm", "h:mm AM/PM", "&quot;$&quot;#,##0.00"] {
        assert!(styles.contains(fmt), "number format {fmt}: {styles}");
    }
    let sheet1 = zip_entry(&xlsx, "xl/worksheets/sheet1.xml");
    assert!(
        sheet1.contains("<v>46095</v>"),
        "14/03/2026 is a real date: {sheet1}"
    );
    let sheet2 = zip_entry(&xlsx, "xl/worksheets/sheet2.xml");
    assert!(
        sheet2.contains(r#"<mergeCell ref="B3:D3""#),
        "lunch row merged: {sheet2}"
    );
    assert!(styles.contains("FFF3A0"), "cell colours kept");

    // CSV: the timetable's columns, even with no lines between them.
    let csvs = convert(&pdf, "csv");
    let first = std::fs::read_to_string(&csvs[0]).unwrap();
    assert!(first.starts_with("Day,Date,Time,Subject,Fee\n"), "{first}");
    assert!(
        first.contains("Thursday,17/03/2026,2:15 PM,Literature,"),
        "{first}"
    );

    // Word: logo floats beside the address, the chart is one picture,
    // both tables are real tables.
    let docx = convert(&pdf, "docx").remove(0);
    let xml = zip_entry(&docx, "word/document.xml");
    assert_eq!(xml.matches("<wp:anchor").count(), 1, "floating logo");
    assert_eq!(
        xml.matches("<w:drawing>").count(),
        2,
        "logo + one chart picture"
    );
    assert!(
        !xml.contains(">Q1<"),
        "chart labels stay in the chart picture"
    );
    assert_eq!(xml.matches("<w:tbl>").count(), 2);
    assert!(xml.contains(r#"w:fill="FFF3A0""#), "coloured cell kept");
}

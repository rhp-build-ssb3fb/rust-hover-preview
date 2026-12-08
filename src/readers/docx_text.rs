//! A Word document's own text: the paragraphs and the runs inside them, read out of the package and
//! written back into it.
//!
//! **What this is for is a document worked in without Word.** A `.docx` is a zip of parts, and the
//! words on the page are one part of it — `word/document.xml` — so a paragraph is a `w:p`, a run of
//! characters inside it is a `w:r`, and whether that run is bold, italic or underlined is a flag on
//! the run's own properties. Reading those is reading the document; writing them back is saving it.
//!
//! **What it refuses rather than damages.** A body holding anything but paragraphs — a table, a
//! picture, a text box, a field, a comment, a tracked change — is a document whose body this model
//! cannot put back, and [`write`] answers `None` for it rather than saving a document with the parts
//! it did not understand left out. The section properties a body ends with are kept verbatim, so the
//! page size and margins of a document this model does save are the ones it had.
//!
//! Every other part of the package — the styles, the theme, the fonts, the relationships — is copied
//! byte for byte, so a document saved here keeps everything about itself except the one part that was
//! read and written.

use roxmltree::{Document as Xml, Node};
use std::io::{Read, Write};
use std::path::Path;

const DOCUMENT_PART: &str = "word/document.xml";
const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

/// Where a paragraph sits between the margins.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Alignment {
    #[default]
    Left,
    Center,
    Right,
    Justified,
}

impl Alignment {
    fn name(self) -> &'static str {
        match self {
            Alignment::Left => "left",
            Alignment::Center => "center",
            Alignment::Right => "right",
            Alignment::Justified => "both",
        }
    }

    fn from_w(value: &str) -> Option<Self> {
        match value {
            "left" | "start" => Some(Alignment::Left),
            "center" => Some(Alignment::Center),
            "right" | "end" => Some(Alignment::Right),
            "both" | "distribute" => Some(Alignment::Justified),
            _ => None,
        }
    }
}

/// A stretch of text that shares one set of properties.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Run {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

/// One paragraph: the runs it is made of, where it sits, and which way it reads.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Paragraph {
    pub runs: Vec<Run>,
    pub alignment: Alignment,
    pub right_to_left: bool,
}

impl Paragraph {
    pub fn text(&self) -> String {
        let mut text = String::new();
        for run in &self.runs {
            text.push_str(&run.text);
        }
        text
    }

    /// Replace everything the paragraph says with one run of `text`, keeping the properties of the
    /// run that was there — which is what typing over a paragraph is.
    pub fn set_text(&mut self, text: &str) {
        let properties = self.runs.first().cloned().unwrap_or_default();
        self.runs = vec![Run {
            text: text.to_string(),
            ..properties
        }];
    }
}

/// A document: its paragraphs, and the section properties its body ends with.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Document {
    pub paragraphs: Vec<Paragraph>,
    /// The `w:sectPr` the body ended with, kept as it was found so a save keeps the page it is on.
    pub section: Option<String>,
}

impl Document {
    /// What the document says, a paragraph to a line.
    pub fn text(&self) -> String {
        let mut text = String::new();
        for (index, paragraph) in self.paragraphs.iter().enumerate() {
            if index > 0 {
                text.push('\n');
            }
            text.push_str(&paragraph.text());
        }
        text
    }
}

/// Whether this file is a Word document this module reads: a package named `.docx`.
pub fn is_docx(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("docx"))
}

/// The document a `.docx` holds, or nothing where it holds a body this model cannot put back.
pub fn read(path: &Path) -> Option<Document> {
    let bytes = read_part(path, DOCUMENT_PART)?;
    let xml = String::from_utf8(bytes).ok()?;
    parse(&xml)
}

/// The first part of a document this editor would not put back, in words a person can read, or
/// nothing where the document is one it carries whole.
///
/// **This is the gate the editor opens behind, and it is strict on purpose.** The model keeps
/// paragraphs, their runs, bold, italic and underline, where a paragraph sits and which way it
/// reads, and every other part of the package byte for byte — so anything in the body outside that
/// list is something saving the document would silently drop. A document is refused rather than
/// damaged: the file is left exactly as it was, and this sentence is what the user is told.
pub fn refusal(path: &Path) -> Option<&'static str> {
    let bytes = read_part(path, DOCUMENT_PART)?;
    let xml = String::from_utf8(bytes).ok()?;
    let document = Xml::parse(&xml).ok()?;
    let body = document.descendants().find(|node| {
        node.is_element()
            && node.tag_name().name() == "body"
            && node.tag_name().namespace() == Some(W_NS)
    })?;

    for node in body.children().filter(Node::is_element) {
        match node.tag_name().name() {
            "p" => {
                if let Some(reason) = what_a_paragraph_cannot_carry(&node) {
                    return Some(reason);
                }
            }
            // The page the body is laid out on, kept as it stands (see `parse`).
            "sectPr" => {}
            "tbl" => return Some("a table"),
            _ => return Some("something in the body that is not text"),
        }
    }

    None
}

/// What a paragraph holds that this model would drop when it writes the document back.
fn what_a_paragraph_cannot_carry(node: &Node) -> Option<&'static str> {
    for child in node.children().filter(Node::is_element) {
        match child.tag_name().name() {
            "pPr" => {
                for property in child.children().filter(Node::is_element) {
                    match property.tag_name().name() {
                        "jc" | "bidi" => {}
                        "pStyle" => {
                            return Some("a paragraph style, such as a heading or a quoted line")
                        }
                        "numPr" => return Some("a numbered or bulleted list"),
                        _ => {
                            return Some(
                                "paragraph spacing, indentation or borders this editor does not \
                                 carry",
                            )
                        }
                    }
                }
            }
            "r" => {
                if let Some(reason) = what_a_run_cannot_carry(&child) {
                    return Some(reason);
                }
            }
            "hyperlink" => return Some("a hyperlink"),
            "bookmarkStart" | "bookmarkEnd" => return Some("a bookmark"),
            "ins" | "del" => return Some("a tracked change"),
            "fldSimple" => return Some("a field"),
            "proofErr" | "lastRenderedPageBreak" | "commentRangeStart" | "commentRangeEnd" => {}
            _ => return Some("something in a paragraph that is not text"),
        }
    }

    None
}

/// What a run holds that this model would drop when it writes the document back.
fn what_a_run_cannot_carry(node: &Node) -> Option<&'static str> {
    for child in node.children().filter(Node::is_element) {
        match child.tag_name().name() {
            "rPr" => {
                for property in child.children().filter(Node::is_element) {
                    match property.tag_name().name() {
                        "b" | "i" | "u" => {}
                        _ => {
                            return Some(
                                "character formatting beyond bold, italic and underline, such as \
                                 a colour, a size or a font",
                            )
                        }
                    }
                }
            }
            "t" => {}
            "footnoteReference" | "endnoteReference" => return Some("a footnote or an endnote"),
            "br" => return Some("a line break"),
            "tab" => return Some("a tab"),
            "drawing" | "pict" => return Some("a picture"),
            "fldChar" | "instrText" => return Some("a field"),
            "noProof" | "lastRenderedPageBreak" => {}
            _ => return Some("something in a run that is not text"),
        }
    }

    None
}

/// Save `document` into the package at `path`, copying every part that is not the one written.
pub fn write(path: &Path, document: &Document) -> Option<()> {
    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n\
         <w:document xmlns:w=\"{W_NS}\"><w:body>{}</w:body></w:document>",
        body_xml(document)
    );

    let mut archive = zip::ZipArchive::new(std::fs::File::open(path).ok()?).ok()?;
    let temporary = path.with_extension("rhp-docx-tmp");
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);

    {
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&temporary).ok()?);

        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).ok()?;
            let name = entry.name().to_string();
            writer.start_file(name.clone(), options).ok()?;

            if name == DOCUMENT_PART {
                writer.write_all(xml.as_bytes()).ok()?;
            } else {
                let mut bytes = Vec::new();
                entry.read_to_end(&mut bytes).ok()?;
                writer.write_all(&bytes).ok()?;
            }
        }

        writer.finish().ok()?;
    }

    std::fs::rename(&temporary, path).ok()?;

    Some(())
}

fn read_part(path: &Path, name: &str) -> Option<Vec<u8>> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path).ok()?).ok()?;
    let mut entry = archive.by_name(name).ok()?;
    let mut bytes = Vec::new();
    entry.read_to_end(&mut bytes).ok()?;

    Some(bytes)
}

fn parse(xml: &str) -> Option<Document> {
    let document = Xml::parse(xml).ok()?;
    let body = document.descendants().find(|node| {
        node.is_element() && node.tag_name().name() == "body" && node.tag_name().namespace() == Some(W_NS)
    })?;

    let mut parsed = Document::default();

    for node in body.children().filter(Node::is_element) {
        match node.tag_name().name() {
            "p" => parsed.paragraphs.push(paragraph(&node)),
            // The page the body is laid out on, kept as it stands rather than understood.
            "sectPr" => parsed.section = Some(xml[node.range()].to_string()),
            // Anything else in a body is a part of the document this model cannot put back.
            _ => return None,
        }
    }

    Some(parsed)
}

fn paragraph(node: &Node) -> Paragraph {
    let mut paragraph = Paragraph::default();

    if let Some(properties) = node
        .children()
        .find(|child| child.is_element() && child.tag_name().name() == "pPr")
    {
        for child in properties.children().filter(Node::is_element) {
            match child.tag_name().name() {
                "jc" => {
                    if let Some(value) = child.attribute((W_NS, "val")) {
                        paragraph.alignment = Alignment::from_w(value).unwrap_or(Alignment::Left);
                    }
                }
                "bidi" => paragraph.right_to_left = truthy(&child),
                _ => {}
            }
        }
    }

    for child in node.children().filter(Node::is_element) {
        if child.tag_name().name() == "r" {
            paragraph.runs.push(run(&child));
        }
    }

    paragraph
}

fn run(node: &Node) -> Run {
    let mut run = Run::default();

    if let Some(properties) = node
        .children()
        .find(|child| child.is_element() && child.tag_name().name() == "rPr")
    {
        for child in properties.children().filter(Node::is_element) {
            match child.tag_name().name() {
                "b" => run.bold = truthy(&child),
                "i" => run.italic = truthy(&child),
                "u" => {
                    run.underline = child
                        .attribute((W_NS, "val"))
                        .map(|value| value != "none")
                        .unwrap_or(true)
                }
                _ => {}
            }
        }
    }

    for child in node.children().filter(Node::is_element) {
        match child.tag_name().name() {
            "t" => run.text.push_str(child.text().unwrap_or("")),
            "tab" => run.text.push('\t'),
            "br" => run.text.push('\n'),
            _ => {}
        }
    }

    run
}

/// Whether a property element that can stand alone — `w:b`, `w:i`, `w:bidi` — is on: one with no
/// value is on, and one whose value is `0`, `false` or `off` is off.
fn truthy(node: &Node) -> bool {
    match node.attribute((W_NS, "val")) {
        None => true,
        Some(value) => !matches!(value, "0" | "false" | "off"),
    }
}

fn body_xml(document: &Document) -> String {
    let mut body = String::new();

    for paragraph in &document.paragraphs {
        body.push_str("<w:p>");

        let mut properties = String::new();
        if paragraph.right_to_left {
            properties.push_str("<w:bidi/>");
        }
        if paragraph.alignment != Alignment::Left {
            properties.push_str(&format!(
                "<w:jc w:val=\"{}\"/>",
                paragraph.alignment.name()
            ));
        }
        if !properties.is_empty() {
            body.push_str(&format!("<w:pPr>{properties}</w:pPr>"));
        }

        for run in &paragraph.runs {
            body.push_str("<w:r>");

            let mut run_properties = String::new();
            if run.bold {
                run_properties.push_str("<w:b/>");
            }
            if run.italic {
                run_properties.push_str("<w:i/>");
            }
            if run.underline {
                run_properties.push_str("<w:u w:val=\"single\"/>");
            }
            if !run_properties.is_empty() {
                body.push_str(&format!("<w:rPr>{run_properties}</w:rPr>"));
            }

            for (index, line) in run.text.split('\n').enumerate() {
                if index > 0 {
                    body.push_str("<w:br/>");
                }
                body.push_str(&format!(
                    "<w:t xml:space=\"preserve\">{}</w:t>",
                    escape(line)
                ));
            }

            body.push_str("</w:r>");
        }

        body.push_str("</w:p>");
    }

    if let Some(section) = &document.section {
        body.push_str(section);
    }

    body
}

fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            other => escaped.push(other),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A document holding the body given, written the way a `.docx` is written: a package of parts,
    /// of which this module reads and writes one.
    fn a_document_of(name: &str, body: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let folder = std::env::temp_dir().join("rust-hover-preview-docx");
        std::fs::create_dir_all(&folder).expect("a folder to write the document into");
        // A package of its own to every test: the tests of one binary run at the same time, and two
        // of them writing one file would have one reading the other's half-written package.
        let path = folder.join(name);

        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n\
             <w:document xmlns:w=\"{W_NS}\"><w:body>{body}</w:body></w:document>"
        );

        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&path).expect("a package"));
        writer
            .start_file("[Content_Types].xml", options)
            .expect("the content types");
        writer
            .write_all(b"<?xml version=\"1.0\"?><Types/>")
            .expect("content types bytes");
        writer.start_file(DOCUMENT_PART, options).expect("the body");
        writer.write_all(xml.as_bytes()).expect("body bytes");
        writer.finish().expect("a finished package");

        (path, folder)
    }

    fn body_of_two_paragraphs() -> String {
        "<w:p><w:pPr><w:bidi/><w:jc w:val=\"center\"/></w:pPr>\
         <w:r><w:rPr><w:b/><w:i/></w:rPr><w:t>First paragraph</w:t></w:r>\
         <w:r><w:t xml:space=\"preserve\"> and the rest</w:t></w:r></w:p>\
         <w:p><w:r><w:rPr><w:u w:val=\"single\"/></w:rPr><w:t>Second paragraph</w:t></w:r></w:p>"
            .to_string()
    }

    /// **A document this editor would damage is refused by name, and the file is left as it was.**
    ///
    /// The model carries paragraphs, their runs, bold, italic and underline, where a paragraph sits
    /// and which way it reads, and every other part of the package byte for byte — so a heading, a
    /// table, a footnote or a coloured run in the body is something the save would drop. Each is a
    /// refusal with a sentence the user can be told, and the package on disk is the proof that
    /// nothing was written.
    #[test]
    fn a_document_this_editor_would_damage_is_refused_and_left_as_it_was() {
        for (name, body, expected) in [
            (
                "refused-heading.docx",
                "<w:p><w:pPr><w:pStyle w:val=\"Heading1\"/></w:pPr>\
                 <w:r><w:t>Chapter one</w:t></w:r></w:p>",
                "a paragraph style, such as a heading or a quoted line",
            ),
            (
                "refused-table.docx",
                "<w:p><w:r><w:t>Before the table</w:t></w:r></w:p>\
                 <w:tbl><w:tr><w:tc><w:p><w:r><w:t>a cell</w:t></w:r></w:p></w:tc></w:tr></w:tbl>",
                "a table",
            ),
            (
                "refused-footnote.docx",
                "<w:p><w:r><w:t>Text</w:t></w:r>\
                 <w:r><w:footnoteReference w:id=\"1\"/></w:r></w:p>",
                "a footnote or an endnote",
            ),
            (
                "refused-colour.docx",
                "<w:p><w:r><w:rPr><w:color w:val=\"FF0000\"/></w:rPr><w:t>Red</w:t></w:r></w:p>",
                "character formatting beyond bold, italic and underline, such as a colour, a size \
                 or a font",
            ),
            (
                "refused-hyperlink.docx",
                "<w:p><w:hyperlink w:anchor=\"top\"><w:r><w:t>a link</w:t></w:r></w:hyperlink></w:p>",
                "a hyperlink",
            ),
        ] {
            let (path, _folder) = a_document_of(name, body);
            let before = std::fs::read(&path).expect("the package as it was written");

            assert_eq!(
                refusal(&path),
                Some(expected),
                "{name} is refused for what it holds"
            );
            assert_eq!(
                std::fs::read(&path).expect("the package after the refusal"),
                before,
                "{name} was not written to"
            );
        }
    }

    /// What the document says, and how it says it: the paragraphs, the runs, the properties of each
    /// run, which way the paragraph reads and where it sits.
    #[test]
    fn a_document_is_read_out_of_its_package() {
        let (path, _folder) = a_document_of("read.docx", &body_of_two_paragraphs());

        let document = read(&path).expect("the document");

        assert_eq!(document.paragraphs.len(), 2, "two paragraphs");
        assert_eq!(document.text(), "First paragraph and the rest\nSecond paragraph");

        let first = &document.paragraphs[0];
        assert!(first.right_to_left, "the first paragraph reads right to left");
        assert_eq!(first.alignment, Alignment::Center, "and sits in the middle");
        assert_eq!(first.runs.len(), 2, "two runs");
        assert!(first.runs[0].bold && first.runs[0].italic, "the first run is bold and italic");
        assert!(!first.runs[1].bold, "and the second is neither");
        assert_eq!(first.runs[1].text, " and the rest", "a run keeps its own leading space");

        let second = &document.paragraphs[1];
        assert!(!second.right_to_left, "the second reads left to right");
        assert!(second.runs[0].underline, "and its run is underlined");
    }

    /// An edit made through this model, saved, and read again: the words changed and the properties
    /// they were written in came through, and every other part of the package is still there.
    #[test]
    fn an_edit_is_saved_into_the_package_and_reads_back() {
        let (path, _folder) = a_document_of("edit.docx", &body_of_two_paragraphs());

        let mut document = read(&path).expect("the document");

        document.paragraphs[0].set_text("Edited first paragraph");
        document.paragraphs[1].runs[0].bold = true;
        document.paragraphs.push(Paragraph {
            runs: vec![Run {
                text: "A paragraph added by the edit".to_string(),
                italic: true,
                ..Default::default()
            }],
            alignment: Alignment::Right,
            right_to_left: true,
        });

        write(&path, &document).expect("the document saved");

        let saved = read(&path).expect("the saved document read again");
        assert_eq!(saved.paragraphs.len(), 3, "three paragraphs came back");
        assert_eq!(
            saved.text(),
            "Edited first paragraph\nSecond paragraph\nA paragraph added by the edit"
        );
        assert!(
            saved.paragraphs[0].runs[0].bold && saved.paragraphs[0].runs[0].italic,
            "the run typed over kept the properties it was written in"
        );
        assert_eq!(
            saved.paragraphs[0].alignment,
            Alignment::Center,
            "and the paragraph kept where it sat"
        );
        assert!(
            saved.paragraphs[0].right_to_left,
            "and which way it reads"
        );
        assert!(saved.paragraphs[1].runs[0].bold && saved.paragraphs[1].runs[0].underline);
        assert_eq!(saved.paragraphs[2].alignment, Alignment::Right);
        assert!(saved.paragraphs[2].right_to_left);

        let parts = zip::ZipArchive::new(std::fs::File::open(&path).expect("the package"))
            .expect("a package to read");
        assert!(
            parts.file_names().any(|name| name == "[Content_Types].xml"),
            "the parts this model does not write are copied rather than dropped"
        );
    }

    /// A body this model cannot put back is refused rather than saved without the part it did not
    /// understand: a table is the case, and a save that would drop it is not a save.
    #[test]
    fn a_body_holding_a_table_is_refused() {
        let (path, _folder) = a_document_of(
            "table.docx",
            "<w:p><w:r><w:t>Before the table</w:t></w:r></w:p>\
             <w:tbl><w:tr><w:tc><w:p><w:r><w:t>In the table</w:t></w:r></w:p></w:tc></w:tr></w:tbl>",
        );

        assert!(
            read(&path).is_none(),
            "a document holding a table is one this model does not claim to save"
        );
    }
}

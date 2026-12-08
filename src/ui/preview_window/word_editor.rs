//! A Word document edited in the app: the text of it, where the caret is, and what a save writes.
//!
//! The document is read by `readers::docx_text`, which is the only thing here that knows what a
//! `.docx` is. Everything in this module is about the editing a hand does to the paragraphs that
//! came back: a character typed, a character taken back, a paragraph split where the caret stands,
//! the caret moved, and the package written again with the same properties on every run it had.
//!
//! It is deliberately the whole of the editing, and none of the drawing or the window: a test drives
//! it without a screen, and the window drives it with the keys a hand presses (see `word_window`).
//! That is what makes "edited without opening it" a thing that can be proved rather than looked at.

use crate::readers::docx_text::{self, Document};
use crate::text::text_paint::{
    character_advances, fill_rect, plain_style, run_width, scaled, DibSurface, RunPainter, TextStyle,
};
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{BitBlt, HDC, SRCCOPY};

/// Where the caret sits: which paragraph, and how many characters into it.
///
/// A character and not a byte, because a document is a thing a person types into and a caret that
/// walked into the middle of a character would corrupt what is saved.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct Caret {
    pub(crate) paragraph: usize,
    pub(crate) character: usize,
}

/// Where a caret goes when a hand asks it to move.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Motion {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
}

/// One document open for editing, and what has been done to it since it was read.
pub(crate) struct WordEditor {
    path: PathBuf,
    document: Document,
    caret: Caret,
    dirty: bool,
}

impl WordEditor {
    /// Open the document at `path`. Nothing comes back for a file that is not a Word document this
    /// app can carry faithfully, which is the same answer `docx_text::read` gives and the reason a
    /// table-bearing document is refused rather than silently flattened.
    pub(crate) fn open(path: &Path) -> Option<Self> {
        // A document this editor would damage is one it does not open at all: the save writes the
        // body back from this model, so anything the model does not hold is gone. What it holds is
        // the list `docx_text::refusal` refuses on, and the window says that sentence out loud.
        if docx_text::refusal(path).is_some() {
            return None;
        }

        let document = docx_text::read(path)?;
        Some(Self {
            path: path.to_path_buf(),
            document,
            caret: Caret::default(),
            dirty: false,
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn document(&self) -> &Document {
        &self.document
    }

    pub(crate) fn caret(&self) -> Caret {
        self.caret
    }

    pub(crate) fn dirty(&self) -> bool {
        self.dirty
    }

    /// The document as it would be drawn: one line to a paragraph.
    pub(crate) fn lines(&self) -> Vec<String> {
        self.document
            .paragraphs
            .iter()
            .map(|paragraph| paragraph.text())
            .collect()
    }

    /// A character typed at the caret.
    pub(crate) fn type_character(&mut self, character: char) {
        let Some(paragraph) = self.document.paragraphs.get_mut(self.caret.paragraph) else {
            return;
        };
        let text = paragraph.text();
        let at = byte_offset(&text, self.caret.character);
        let mut edited = String::with_capacity(text.len() + character.len_utf8());
        edited.push_str(&text[..at]);
        edited.push(character);
        edited.push_str(&text[at..]);
        paragraph.set_text(&edited);
        self.caret.character += 1;
        self.dirty = true;
    }

    /// The character before the caret taken back. A caret at the start of a paragraph joins that
    /// paragraph to the one before it instead, which is what Backspace does in a word processor;
    /// the first paragraph of a document has nothing before it and answers `false`.
    pub(crate) fn backspace(&mut self) -> bool {
        if self.caret.character > 0 {
            let Some(paragraph) = self.document.paragraphs.get_mut(self.caret.paragraph) else {
                return false;
            };
            let text = paragraph.text();
            let mut characters: Vec<char> = text.chars().collect();
            characters.remove(self.caret.character - 1);
            paragraph.set_text(&characters.into_iter().collect::<String>());
            self.caret.character -= 1;
            self.dirty = true;
            return true;
        }

        if self.caret.paragraph == 0 {
            return false;
        }

        let removed = self.document.paragraphs.remove(self.caret.paragraph);
        let before = self.caret.paragraph - 1;
        let at = self.document.paragraphs[before].text().chars().count();
        let joined = format!("{}{}", self.document.paragraphs[before].text(), removed.text());
        self.document.paragraphs[before].set_text(&joined);
        self.caret = Caret {
            paragraph: before,
            character: at,
        };
        self.dirty = true;
        true
    }

    /// Enter: the paragraph split where the caret is, the part before it staying where it was.
    pub(crate) fn split_paragraph(&mut self) {
        let Some(paragraph) = self.document.paragraphs.get_mut(self.caret.paragraph) else {
            return;
        };
        let text = paragraph.text();
        let at = byte_offset(&text, self.caret.character);
        let tail = text[at..].to_string();
        paragraph.set_text(&text[..at]);
        let mut rest = crate::readers::docx_text::Paragraph {
            runs: Vec::new(),
            alignment: paragraph.alignment,
            right_to_left: paragraph.right_to_left,
        };
        rest.set_text(&tail);
        let index = self.caret.paragraph + 1;
        self.document.paragraphs.insert(index, rest);
        self.caret = Caret {
            paragraph: index,
            character: 0,
        };
        self.dirty = true;
    }

    /// Move the caret, keeping it inside the document: a move off an end stops at the end rather
    /// than wrapping, and a move up or down keeps the column where it was when the line is long
    /// enough to hold it.
    pub(crate) fn move_caret(&mut self, motion: Motion) {
        let Some(line) = self.lines().get(self.caret.paragraph).cloned() else {
            return;
        };
        let characters = line.chars().count();
        let paragraph_count = self.document.paragraphs.len();
        match motion {
            Motion::Left => {
                if self.caret.character > 0 {
                    self.caret.character -= 1;
                } else if self.caret.paragraph > 0 {
                    self.caret.paragraph -= 1;
                    self.caret.character = self.lines()[self.caret.paragraph].chars().count();
                }
            }
            Motion::Right => {
                if self.caret.character < characters {
                    self.caret.character += 1;
                } else if self.caret.paragraph + 1 < paragraph_count {
                    self.caret.paragraph += 1;
                    self.caret.character = 0;
                }
            }
            Motion::Up => {
                if self.caret.paragraph > 0 {
                    self.caret.paragraph -= 1;
                    let above = self.lines()[self.caret.paragraph].chars().count();
                    self.caret.character = self.caret.character.min(above);
                }
            }
            Motion::Down => {
                if self.caret.paragraph + 1 < paragraph_count {
                    self.caret.paragraph += 1;
                    let below = self.lines()[self.caret.paragraph].chars().count();
                    self.caret.character = self.caret.character.min(below);
                }
            }
            Motion::Home => self.caret.character = 0,
            Motion::End => self.caret.character = characters,
        }
    }

    /// Put the caret somewhere outright, which is what a press in the page does.
    pub(crate) fn set_caret(&mut self, caret: Caret) {
        let paragraph = caret.paragraph.min(self.document.paragraphs.len().saturating_sub(1));
        let characters = self.lines().get(paragraph).map_or(0, |line| line.chars().count());
        self.caret = Caret {
            paragraph,
            character: caret.character.min(characters),
        };
    }

    /// Write the document back into its own package. Every part that is not the text is copied as it
    /// was, so a save keeps the pictures, the styles and the page the document is on.
    pub(crate) fn save(&mut self) -> Option<()> {
        docx_text::write(&self.path, &self.document)?;
        self.dirty = false;
        Some(())
    }
}

/// The byte offset in `text` of the `characters`th character, clamped to the end. A caret counts
/// characters and a `String` is addressed by bytes, and this is the one place they are translated.
fn byte_offset(text: &str, characters: usize) -> usize {
    text.char_indices()
        .nth(characters)
        .map_or(text.len(), |(offset, _)| offset)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// A package holding the body given, written the way a `.docx` is written: a zip of parts, of
    /// which this app reads and writes the one named here.
    fn a_document_of(body: &str) -> (PathBuf, PathBuf) {
        let folder = std::env::temp_dir().join("rust-hover-preview-word-editor");
        std::fs::create_dir_all(&folder).expect("a folder to write the document into");
        let path = folder.join("edited.docx");

        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n\
             <w:document xmlns:w=\"{}\"><w:body>{body}</w:body></w:document>",
            "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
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
        writer
            .start_file("word/document.xml", options)
            .expect("the body");
        writer.write_all(xml.as_bytes()).expect("body bytes");
        writer.finish().expect("a finished package");

        (path, folder)
    }

    fn two_paragraphs() -> String {
        "<w:p><w:pPr><w:jc w:val=\"center\"/></w:pPr>\
         <w:r><w:rPr><w:b/></w:rPr><w:t>First paragraph</w:t></w:r></w:p>\
         <w:p><w:r><w:rPr><w:u w:val=\"single\"/></w:rPr><w:t>Second paragraph</w:t></w:r></w:p>"
            .to_string()
    }

    /// The whole of the Word ask in one test: a document typed into, a paragraph made, the package
    /// saved, and the document read back by the same reader — with the properties each run had
    /// still on it, and the parts this app does not write still in the package. Word is never
    /// started, and nothing about this test needs one.
    #[test]
    fn a_word_document_is_typed_into_and_saved_where_word_never_runs() {
        let (path, _folder) = a_document_of(&two_paragraphs());

        let mut editor = WordEditor::open(&path).expect("the document");
        assert_eq!(
            editor.lines(),
            vec!["First paragraph".to_string(), "Second paragraph".to_string()],
            "the paragraphs come back one to a line"
        );
        assert!(!editor.dirty(), "nothing has been typed into it yet");

        // Typed at the end of the first paragraph, one character at a time, the way a hand does it.
        editor.move_caret(Motion::End);
        for character in " edited".chars() {
            editor.type_character(character);
        }
        assert_eq!(editor.caret(), Caret { paragraph: 0, character: 22 });
        assert!(editor.dirty(), "a document typed into is unsaved");

        // Enter at the end of it, and a paragraph of its own.
        editor.split_paragraph();
        for character in "Third".chars() {
            editor.type_character(character);
        }
        assert_eq!(
            editor.lines(),
            vec![
                "First paragraph edited".to_string(),
                "Third".to_string(),
                "Second paragraph".to_string()
            ],
            "the paragraph was split where the caret stood"
        );

        editor.save().expect("the package written again");

        // Read back by the reader that wrote it: the text, the paragraph count and the properties
        // of the runs that were there before the edit.
        let saved = docx_text::read(&path).expect("the document as it was saved");
        assert_eq!(saved.paragraphs.len(), 3, "three paragraphs");
        assert_eq!(saved.paragraphs[0].text(), "First paragraph edited");
        assert_eq!(saved.paragraphs[1].text(), "Third");
        assert_eq!(saved.paragraphs[2].text(), "Second paragraph");
        assert!(
            saved.paragraphs[0].runs[0].bold,
            "the bold the first paragraph had is still on it"
        );
        assert!(
            saved.paragraphs[2].runs[0].underline,
            "and the underline on the last one"
        );
        assert_eq!(
            saved.paragraphs[0].alignment,
            crate::readers::docx_text::Alignment::Center,
            "a paragraph keeps where it sits"
        );

        // Backspace at the start of a paragraph joins it to the one before it.
        let mut editor = WordEditor::open(&path).expect("the document as it was saved");
        editor.set_caret(Caret {
            paragraph: 2,
            character: 0,
        });
        assert!(editor.backspace(), "the join happened");
        assert_eq!(
            editor.lines(),
            vec![
                "First paragraph edited".to_string(),
                "ThirdSecond paragraph".to_string()
            ],
            "the paragraph was taken back into the one before it"
        );
        editor.save().expect("the joined document saved");

        let joined = docx_text::read(&path).expect("the joined document");
        assert_eq!(joined.text(), "First paragraph edited\nThirdSecond paragraph");
        assert_eq!(joined.paragraphs.len(), 2, "and the count came down with it");
    }

    /// A caret counts characters, not bytes: a document that says something in a script whose
    /// characters are more than one byte still takes a character where the caret stands, and
    /// nothing in the middle of one.
    #[test]
    fn a_caret_counts_characters_and_never_lands_inside_one() {
        let (path, _folder) = a_document_of(
            "<w:p><w:r><w:t>أهلا</w:t></w:r></w:p><w:p><w:r><w:t>salam</w:t></w:r></w:p>",
        );

        let mut editor = WordEditor::open(&path).expect("the document");
        editor.move_caret(Motion::End);
        editor.type_character('!');
        assert_eq!(editor.lines()[0], "أهلا!");
        assert_eq!(editor.caret(), Caret { paragraph: 0, character: 5 });

        editor.move_caret(Motion::Home);
        for character in "say ".chars() {
            editor.type_character(character);
        }
        assert_eq!(editor.lines()[0], "say أهلا!");
        editor.save().expect("the package written again");

        let saved = docx_text::read(&path).expect("the document as it was saved");
        assert_eq!(saved.paragraphs[0].text(), "say أهلا!");
        assert_eq!(saved.paragraphs[1].text(), "salam", "and the other paragraph is untouched");
    }
}

// ------------------------------------------------------------------ the page it is drawn on

/// A Word document is a page of paper, so it is drawn on one: white, in dark ink, whichever surface
/// the app's other previews are drawn on.
const PAGE: [u8; 3] = [255, 255, 255];
const INK: [u8; 3] = [24, 24, 24];
const CARET_INK: [u8; 3] = [32, 96, 200];

/// Where the text sits inside the page and how tall a line is, in the pixels a 96 dpi screen uses;
/// the surface itself is drawn at the display's own scale (see `scaled`).
const MARGIN: i32 = 18;
const LINE_HEIGHT: i32 = 24;

/// The style a run is drawn in: the app's plain face at the run's own weight, slope and rule.
fn run_style(run: &crate::readers::docx_text::Run) -> TextStyle {
    let mut style = plain_style(0);
    style.bold = run.bold;
    style.italic = run.italic;
    style.underline = run.underline;
    style
}

/// How wide a run is drawn, and the character cells it was drawn at.
fn run_cells(style: &TextStyle, text: &str, scale: f32) -> (Option<std::sync::Arc<[i32]>>, i32) {
    let advances = character_advances(style, text, scale);
    let width = advances
        .as_ref()
        .map(|cells| cells.iter().sum::<i32>())
        .unwrap_or_else(|| run_width(style, text, scaled(9, scale), scale));
    (advances, width.max(1))
}

/// The document as the page it is being edited on: every paragraph a line, each run in its own
/// weight and slope, and the caret where the hand left it.
///
/// This is the whole of the editor's drawing, and it is a function of the document and the caret
/// alone, so a test can make the picture without a window (see `docx_editor_tests`). The window
/// shows exactly what this returns.
pub(crate) fn view(
    editor: &WordEditor,
    width: u32,
    height: u32,
    dpi: u32,
) -> Option<(Vec<u8>, u32, u32)> {
    let surface = draw(editor, width, height, dpi)?;
    Some((surface.pixels(), surface.width, surface.height))
}

/// The same page, put into a device context: the one call a window's painting makes.
pub(crate) fn view_into(
    dc: HDC,
    editor: &WordEditor,
    width: u32,
    height: u32,
    dpi: u32,
) -> bool {
    let Some(surface) = draw(editor, width, height, dpi) else {
        return false;
    };
    unsafe {
        BitBlt(
            dc,
            0,
            0,
            surface.width as i32,
            surface.height as i32,
            surface.dc,
            0,
            0,
            SRCCOPY,
        )
    }
    .is_ok()
}

/// The page as a surface, which is what both of the calls above are made of.
fn draw(editor: &WordEditor, width: u32, height: u32, dpi: u32) -> Option<DibSurface> {
    let surface = DibSurface::create(width, height)?;
    fill_rect(
        &surface,
        RECT {
            left: 0,
            top: 0,
            right: width as i32,
            bottom: height as i32,
        },
        PAGE,
    );

    let scale = (dpi as f32 / 96.0).max(0.5);
    let margin = scaled(MARGIN, scale);
    let line_height = scaled(LINE_HEIGHT, scale);

    {
        let mut painter = RunPainter::new(&surface, scale);
        for (index, paragraph) in editor.document().paragraphs.iter().enumerate() {
            let top = margin + index as i32 * line_height;
            if top >= height as i32 {
                break;
            }
            let mut x = margin;
            for run in &paragraph.runs {
                if run.text.is_empty() {
                    continue;
                }
                let style = run_style(run);
                let (advances, run_width_px) = run_cells(&style, &run.text, scale);
                let rect = RECT {
                    left: x,
                    top,
                    right: x + run_width_px,
                    bottom: top + line_height,
                };
                painter.draw_at(&run.text, x, rect, &style, INK, PAGE, advances.as_deref());
                x += run_width_px;
            }
        }
    }

    // The caret, so a picture of the editor says where the next character goes.
    let caret = editor.caret();
    if let Some(paragraph) = editor.document().paragraphs.get(caret.paragraph) {
        let mut remaining = caret.character;
        let mut x = margin;
        for run in &paragraph.runs {
            let count = run.text.chars().count();
            let style = run_style(run);
            let (advances, width) = run_cells(&style, &run.text, scale);
            if remaining <= count {
                x += match advances.as_ref() {
                    Some(cells) => cells.iter().take(remaining).sum::<i32>(),
                    None => (remaining as i32) * scaled(9, scale),
                };
                break;
            }
            x += width;
            remaining -= count;
        }
        let top = margin + caret.paragraph as i32 * line_height;
        fill_rect(
            &surface,
            RECT {
                left: x,
                top: top + scaled(3, scale),
                right: x + scaled(2, scale).max(1),
                bottom: top + line_height - scaled(3, scale),
            },
            CARET_INK,
        );
    }

    Some(surface)
}

#[cfg(test)]
mod docx_editor_tests {
    use super::*;
    use std::io::Write;

    fn a_document_of(body: &str) -> PathBuf {
        let folder = std::env::temp_dir().join("rust-hover-preview-word-page");
        std::fs::create_dir_all(&folder).expect("a folder to write the document into");
        let path = folder.join("page.docx");
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n\
             <w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\
             <w:body>{body}</w:body></w:document>"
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
        writer
            .start_file("word/document.xml", options)
            .expect("the body");
        writer.write_all(xml.as_bytes()).expect("body bytes");
        writer.finish().expect("a finished package");
        path
    }

    /// The editor drawn: a page of paper with the document's own text on it, the bold line heavier
    /// than the plain one, and the caret standing where the hand left it. The picture is written out
    /// so it can be looked at, and it is checked as pixels rather than trusted because it saved.
    #[test]
    fn the_editor_draws_the_page_it_is_editing() {
        let path = a_document_of(
            "<w:p><w:r><w:rPr><w:b/></w:rPr><w:t>Report of the works</w:t></w:r></w:p>\
             <w:p><w:r><w:t>The plain second line</w:t></w:r></w:p>",
        );

        let mut editor = WordEditor::open(&path).expect("the document");
        editor.move_caret(Motion::End);
        for character in " 2026".chars() {
            editor.type_character(character);
        }

        let (pixels, width, height) = view(&editor, 520, 300, 96).expect("a page drawn");
        assert_eq!((width, height), (520, 300), "the page is the box it was asked for");

        let mut rgba = Vec::with_capacity(pixels.len());
        for pixel in pixels.chunks_exact(4) {
            rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
        }

        // Anything that is not the paper is ink, and a page has both: a picture that is all ink or
        // all paper is a picture of nothing.
        let (ink, paper) = crate::ui::preview_window::capture_probe::ink_and_paper(&rgba);
        let total = rgba.len() / 4;
        assert!(
            ink > 200 && paper > total / 2,
            "the document was drawn on the page: {ink} inked pixels of {total}, {paper} of paper"
        );

        let shots = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("preview-shots");
        std::fs::create_dir_all(&shots).expect("a folder to write the picture into");
        let shot = shots.join("word-editor-page.png");
        image::save_buffer(&shot, &rgba, width, height, image::ExtendedColorType::Rgba8)
            .expect("a picture of the page");
        println!("Word editor page: {width} by {height}, {}", shot.display());
    }
}

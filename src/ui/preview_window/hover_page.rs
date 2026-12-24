//! The page of a document a hover is on, and what a wheel over it turns to.
//!
//! A hover has no keyboard. The window it is drawn in is `WS_EX_NOACTIVATE`, so a key press is the
//! listing's and never reaches the preview, and pinning it was the only way a hand had of turning a
//! page of a document. The wheel needs neither: it is delivered to the window under the pointer, and
//! turning the page of the document on screen is what it is asked for here.
//!
//! What the wheel moves is this state, and what draws the page is the frame built again from the
//! hover it came from — the window keeps its place and its size, and the document stays open, so a
//! turn is a raster of one page rather than a parse of the file (see `load_pdf_first_page` and
//! `pdf_preview::turned_page`).

use super::*;

/// The document on screen, and the page of it the hover is showing.
static ON_A_PAGE: Lazy<Mutex<Option<(PathBuf, u32)>>> = Lazy::new(|| Mutex::new(None));

/// How many pages the document on screen holds, as the load that drew its page counted them.
///
/// It is counted where the document is already open — the thread that rastered the page — rather
/// than where a press is answered: the press arrives on the window's thread, and a count asked there
/// is a parse of the file on the thread that draws, or nothing at all where that thread has no
/// apartment to read it in (see `turn_the_page`).
static PAGES_IN_IT: Lazy<Mutex<Option<(PathBuf, u32)>>> = Lazy::new(|| Mutex::new(None));

/// Record how many pages the document just drawn holds.
pub(super) fn note_count(path: &Path, count: u32) {
    if let Ok(mut held) = PAGES_IN_IT.lock() {
        *held = Some((path.to_path_buf(), count));
    }
}

/// How many pages the document on screen holds, if it is the one that was counted.
pub(super) fn count_for(path: &Path) -> Option<u32> {
    PAGES_IN_IT
        .lock()
        .ok()
        .and_then(|held| {
            held.as_ref()
                .filter(|(counted, _)| counted == path)
                .map(|(_, count)| *count)
        })
}

/// The page state is one for the whole process, so the tests that move it take turns: two at once
/// would be one test's wheel turning another test's document. The tests of the window's own capture
/// take it too, because a page turned through the message procedure is the same kind of reader.
#[cfg(test)]
pub(super) static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// The page a preview of `path` is on: its first, unless the file on screen is this one and has
/// been turned.
pub(super) fn page_for(path: &Path) -> u32 {
    ON_A_PAGE
        .lock()
        .ok()
        .and_then(|held| {
            held.as_ref()
                .filter(|(shown, _)| shown == path)
                .map(|(_, page)| *page)
        })
        .unwrap_or(0)
}

/// A preview of `path` is going up.
///
/// A file that is not the one on screen begins at its first page; the same file shown again — the
/// frame rebuilt after a turn, a theme switch, a re-read — is the page it was left on, which is what
/// keeps a turn from being undone by the paint that answers it.
pub(super) fn note_shown(path: &Path) {
    if let Ok(mut held) = ON_A_PAGE.lock() {
        let already = held.as_ref().is_some_and(|(shown, _)| shown == path);
        if !already {
            *held = Some((path.to_path_buf(), 0));
        }
    }
}

/// Nothing is on screen any more, and the page goes with it: a hover of the same file later begins
/// at its first page, as a hover of it always has.
pub(super) fn forget() {
    if let Ok(mut held) = ON_A_PAGE.lock() {
        *held = None;
    }
    if let Ok(mut held) = PAGES_IN_IT.lock() {
        *held = None;
    }
}

/// A wheel over a hover, in the direction Windows reports it: away from the user is the page
/// before, towards them the page after.
///
/// Answers whether the page moved. A wheel over the first page, over the last one, or over a file
/// that is not a document turns nothing, and the frame is not built again for it: a file that is not
/// a document answers no page count, which is the one question asked here of what is on screen.
pub(super) fn turn(delta: i16) -> bool {
    turn_the_page(if delta > 0 { -1 } else { 1 })
}

/// Whether a document is the thing on screen, which is what makes a mark on the hover a control
/// rather than a shape drawn over a picture (see `hover_band`).
pub(super) fn showing_a_document() -> bool {
    ON_A_PAGE
        .lock()
        .map(|held| held.is_some())
        .unwrap_or(false)
}

/// Turn the page of the document on screen by `step`: the page before at a negative step, the page
/// after at a positive one. Answers whether the page moved.
pub(super) fn turn_the_page(step: i32) -> bool {
    let Some((path, page)) = ON_A_PAGE.lock().ok().and_then(|held| held.clone()) else {
        return false;
    };

    // **The count the load recorded, and the reader itself only as a fallback.** A press is answered
    // on the window's thread, and a document opened there is a parse on the thread that draws; and a
    // thread that never joined an apartment cannot read one at all, which is what a press that did
    // nothing at all looked like. The apartment is made here for the fallback's sake.
    let count = match count_for(&path) {
        Some(count) => count,
        None => {
            pdf_preview::initialize_apartment();
            match pdf_preview::page_count(&path) {
                Some(count) => count,
                None => return false,
            }
        }
    };

    let two_page = crate::engines::pdf_viewer::pdf_two_page();
    let next = pdf_preview::turned_page(page, step, count, two_page);
    if next == page {
        return false;
    }

    if let Ok(mut held) = ON_A_PAGE.lock() {
        *held = Some((path, next));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A document of `pages` pages, each with its number drawn on it, as the reader is given one.
    fn a_document_of(pages: usize) -> Vec<u8> {
        fn page_content(number: usize) -> String {
            format!(
                "0 0 0 RG 3 w 40 40 515 762 re S \
                 BT /F1 56 Tf 0 0 0 rg 60 400 Td (Page {number}) Tj ET"
            )
        }

        let font_number = 3 + 2 * pages;
        let kids: String = (0..pages).map(|index| format!("{} 0 R ", 3 + 2 * index)).collect();

        let mut objects: Vec<String> = Vec::new();
        objects.push("<< /Type /Catalog /Pages 2 0 R >>".to_string());
        objects.push(format!("<< /Type /Pages /Kids [{kids}] /Count {pages} >>"));
        for index in 0..pages {
            objects.push(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 \
                 {font_number} 0 R >> >> /Contents {} 0 R >>",
                4 + 2 * index
            ));
            let content = page_content(index + 1);
            objects.push(format!(
                "<< /Length {} >>\nstream\n{content}\nendstream",
                content.len() + 1
            ));
        }
        objects.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string());

        let mut document: Vec<u8> = Vec::new();
        document.extend_from_slice(b"%PDF-1.4\n");

        let mut offsets: Vec<usize> = Vec::with_capacity(objects.len());
        for (index, body) in objects.iter().enumerate() {
            offsets.push(document.len());
            document.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
        }

        let xref_at = document.len();
        document.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
        document.extend_from_slice(b"0000000000 65535 f \n");
        for offset in &offsets {
            document.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        document.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_at}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );

        document
    }

    fn a_document_written_as(name: &str, pages: usize) -> PathBuf {
        let folder = std::env::temp_dir().join("rust-hover-preview-hover-page");
        std::fs::create_dir_all(&folder).expect("a folder to write the document into");
        let path = folder.join(name);
        std::fs::write(&path, a_document_of(pages)).expect("a document");
        path
    }

    #[test]
    fn pdf_hover_keeps_the_page_the_wheel_turned_it_to() {
        let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|held| held.into_inner());
        pdf_preview::initialize_apartment();

        let path = a_document_written_as("keeps.pdf", 4);
        note_shown(&path);
        assert_eq!(page_for(&path), 0, "a document is opened at its first page");

        assert!(turn(-120), "a wheel towards the reader turns the page");
        assert_eq!(page_for(&path), 1);

        note_shown(&path);
        assert_eq!(
            page_for(&path),
            1,
            "the same file shown again is the page it was left on"
        );

        forget();
        assert_eq!(
            page_for(&path),
            0,
            "nothing on screen, and the next hover starts at the first page"
        );
    }

    #[test]
    fn pdf_hover_another_file_begins_at_its_first_page() {
        let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|held| held.into_inner());
        pdf_preview::initialize_apartment();

        let first = a_document_written_as("first.pdf", 4);
        let second = a_document_written_as("second.pdf", 4);
        note_shown(&first);
        assert!(turn(-120));
        assert_eq!(page_for(&first), 1);

        note_shown(&second);
        assert_eq!(page_for(&second), 0);
        assert_eq!(page_for(&first), 0, "the page went with the file that was on screen");
    }

    #[test]
    fn pdf_hover_a_wheel_over_a_picture_turns_nothing() {
        let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|held| held.into_inner());
        let folder = std::env::temp_dir().join("rust-hover-preview-hover-page");
        std::fs::create_dir_all(&folder).expect("a folder");
        let path = folder.join("not-a-document.png");
        std::fs::write(&path, b"not a document").expect("a file");
        note_shown(&path);
        assert!(!turn(-120), "a picture has no pages to turn");
        forget();
    }
}

use crate::config::config::{image_decode_limits, PreviewType};
use crate::shell::cloud_files;
use crate::CONFIG;
use once_cell::sync::Lazy;
use std::fs::File;
use std::io::Read;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;
use windows::core::PCWSTR;
use windows::Data::Pdf::{PdfDocument, PdfPage, PdfPageRenderOptions};
use windows::Graphics::Imaging::BitmapEncoder;
use windows::Storage::Streams::{DataReader, IRandomAccessStream, InMemoryRandomAccessStream};
use windows::Win32::System::Com::{
    CoInitializeEx, IStream, COINIT_MULTITHREADED, STGM_READ, STGM_SHARE_DENY_NONE,
};
use windows::Win32::System::WinRT::{CreateRandomAccessStreamOverStream, BSOS_DEFAULT};
use windows::Win32::UI::Shell::SHCreateStreamOnFileEx;
use windows::UI::Color;

/// A PDF header may sit behind leading bytes, so the whole first kilobyte is
/// searched for the signature rather than only its start.
const PDF_HEADER_PROBE_BYTES: usize = 1024;
const PDF_HEADER: &[u8] = b"%PDF-";
const PAGE_DIMENSION_CACHE_MAX_ENTRIES: usize = 512;

/// A4 portrait at 96 DPI, used to place a preview whose page size is not known
/// yet. `PdfPage::Size` reports DIPs, which are also 96ths of an inch.
pub const DEFAULT_PAGE_WIDTH: u32 = 794;
pub const DEFAULT_PAGE_HEIGHT: u32 = 1123;

/// What a page's size is only valid for: the file, and the version of it the size was
/// read from. A file saved again is another document — one exported at another page
/// size is the case that matters — and its first page can be another shape.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct PageDimensionKey {
    path: PathBuf,
    modified: Option<SystemTime>,
    len: u64,
}

/// Page size in DIPs, keyed by the file and its version. `None` records a file that
/// could not be opened as a PDF, so a broken file is not re-parsed on every hover.
type PageDimensionCache = crate::cache::BoundedCache<PageDimensionKey, Option<(u32, u32)>>;

static PAGE_DIMENSIONS: Lazy<Mutex<PageDimensionCache>> = Lazy::new(|| {
    Mutex::new(crate::cache::BoundedCache::new(
        PAGE_DIMENSION_CACHE_MAX_ENTRIES,
    ))
});

/// Which page of a converted book a preview is drawn from, keyed by the file and its version the
/// way a size is: a book converted again is a book to look at again.
///
/// `None` records a file that could not be opened at all, so a document that is not a PDF is not
/// parsed on every hover of it. What is *not* remembered is a book whose pages are all one colour:
/// that is an answer about the pages, and it is written down like any other.
type BookPageCache = crate::cache::BoundedCache<PageDimensionKey, Option<BookPage>>;

static BOOK_PAGES: Lazy<Mutex<BookPageCache>> = Lazy::new(|| {
    Mutex::new(crate::cache::BoundedCache::new(
        PAGE_DIMENSION_CACHE_MAX_ENTRIES,
    ))
});

/// Initialize the apartment this module's WinRT calls need. Every thread that
/// probes or renders a page has to call this once before its first call.
pub fn initialize_apartment() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

/// Whether `path` is named with `extension`, whatever case it is written in.
fn named(path: &Path, extension: &str) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.eq_ignore_ascii_case(extension))
        .unwrap_or(false)
}

/// Whether a page may be read from `path`.
///
/// A `.pdf` is one by its name, and with it the two other spellings of the same document the
/// format's own world writes: `pdfa`, the archival profile of a PDF, and `epdf`, the encapsulated
/// one, are both pages the Windows engine opens exactly as it opens a `.pdf`. Those three names are
/// the `[ebook]` list's rather than a rule of this module's — they are the half of the book kind
/// this reader draws, written down beside the comics it does not (see `ebook_formats`) — so a name
/// taken out of that list is a name this app stops drawing.
///
/// A `.ai` is one when Illustrator saved it the way it saves one by default — with `Create PDF
/// Compatible File` on, which has been the default since Illustrator 9 — because the document
/// *is* page 1 of a PDF then, and the private data the application writes beside the artwork is
/// what the OS engine reads past. Saved without that compatibility the file is PostScript,
/// which is not a page any engine here can draw, so the bytes are asked rather than believed and
/// a file that answers no is a file with no preview. That name is a drawing's rather than a book's,
/// so the answer comes from the file rather than from a list.
///
/// Only the name that needs the question pays for it: the three page spellings are answered
/// without opening anything, and a cloud placeholder is not opened to answer either, which is the
/// rule every gate in this app follows.
///
/// The list is read here because this form is asked by callers that have nothing in hand. A caller
/// that already holds the configuration asks [`is_pdf_file_in`] instead, which is the same
/// question with the list handed to it.
pub fn is_pdf_file(path: &Path) -> bool {
    CONFIG
        .lock()
        .map(|config| is_pdf_file_in(path, &config.ebook_extensions))
        .unwrap_or(false)
}

/// The same question asked of a list the caller already holds, which is the form the hook asks it
/// in: it resolves a hover with the configuration in hand, and every list it consults it consults
/// through that copy.
///
/// A question that went and read the configuration again would wait on a lock the same thread is
/// already holding — and a lock taken twice on one thread never comes back, so the thread that
/// took it never returns to anything else it was doing. The hook's thread is the one that watches
/// Explorer, and the whole app's other threads queue up behind it on the same lock, which is what
/// the first PDF a pointer came to rest on used to do to it (see `explorer_hook::is_media_file`).
pub fn is_pdf_file_in(path: &Path, extensions: &[String]) -> bool {
    is_pdf_file_in_of(path, extensions, cloud_files::needs_download(path))
}

/// The same question, of a file whose directory entry has already been read.
///
/// It is the fix above generalised one step further: whether the content of an `.ai` is on this
/// machine is a question about that entry, and asking it was a second `fs::metadata` on the
/// thread that places the hover for the answer to six other questions about the same file. A
/// hover reads the entry once and hands it down (see `crate::formats::head::Facts`), so the
/// question is asked of the entry rather than of the volume.
pub fn is_pdf_file_in_of(path: &Path, extensions: &[String], remote: bool) -> bool {
    // The name half of the question is the book's own list and the three spellings a page is
    // called by, which live where that rule has always been written down
    // (`formats::ebook_formats::page_spelling`) — so that the router's `Page::Pdf` and this
    // reader's answer are one rule read twice rather than two rules.
    if crate::formats::text_formats::matches_configured_extension(path, extensions)
        && crate::formats::ebook_formats::page_spelling(path)
    {
        return true;
    }

    named(path, "ai") && !remote && has_pdf_header(path)
}

/// Whether a PDF preview may be shown for `path`: the file a page would be read
/// from, and the `Ebook` gate in the tray's `Preview Types` submenu.
pub fn is_pdf_preview(path: &Path) -> bool {
    is_pdf_file(path) && PreviewType::Ebook.enabled()
}

/// Page 1's size in DIPs, from the cache when the file has been seen before.
///
/// `None` means the file could not be read as a PDF, which is treated as "not
/// previewable" rather than as "use a guessed size".
pub fn page_dimensions(path: &Path) -> Option<(u32, u32)> {
    let key = page_dimension_key(path);
    if let Ok(mut cache) = PAGE_DIMENSIONS.lock() {
        if let Some(cached) = cache.get(&key) {
            return *cached;
        }
    }

    let dimensions = probe_page_dimensions(path);
    remember_page_dimensions(key, dimensions);

    dimensions
}

/// The file and the version of it a page size is read from, read the way every other
/// held value in this app is: what a file is, is its name as it is now, what it
/// weighed, and when it was last written.
fn page_dimension_key(path: &Path) -> PageDimensionKey {
    let metadata = std::fs::metadata(path).ok();

    PageDimensionKey {
        path: path.to_path_buf(),
        modified: metadata
            .as_ref()
            .and_then(|metadata| metadata.modified().ok()),
        len: metadata.map(|metadata| metadata.len()).unwrap_or(0),
    }
}

/// Record a page size that has been read, so it never has to be read again.
///
/// Both the measure and the render open the document — which, because
/// `Windows.Data.Pdf` is handed a stream, means reading the whole file — so what
/// one of them read is handed to the other's cache rather than left for it to
/// find a second time.
fn remember_page_dimensions(key: PageDimensionKey, dimensions: Option<(u32, u32)>) {
    if let Ok(mut cache) = PAGE_DIMENSIONS.lock() {
        cache.insert(key, dimensions);
    }
}

/// The same, for the page a book is previewed from.
fn remember_book_page(key: PageDimensionKey, page: Option<BookPage>) {
    if let Ok(mut cache) = BOOK_PAGES.lock() {
        cache.insert(key, page);
    }
}

/// The document this thread last opened, held so that the next page of the same file is a render
/// rather than a parse.
///
/// The parse is the whole of what a hover of a PDF costs (see `render_first_page`), and turning to
/// the next page of the file already on screen is not a hover of a different file: what a page turn
/// must not pay is opening the document again. One document is enough, because a reader is looking
/// at one file at a time, and it is the thread's own rather than a shared static because a WinRT
/// document is used on the thread that opened it.
thread_local! {
    static HELD: std::cell::RefCell<Option<HeldDocument>> = const { std::cell::RefCell::new(None) };
}

struct HeldDocument {
    path: PathBuf,
    modified: Option<SystemTime>,
    len: u64,
    document: PdfDocument,
}

/// How many times this process has opened each document, for the test that proves a page turn is
/// not one of them. Per file rather than in total, because the tests of one binary run at the same
/// time and another test's document is not this one's.
#[cfg(test)]
pub static OPENS: Lazy<Mutex<std::collections::HashMap<PathBuf, usize>>> =
    Lazy::new(|| Mutex::new(std::collections::HashMap::new()));

/// How many times this process has opened the document at `path`.
#[cfg(test)]
pub fn opens_of(path: &Path) -> usize {
    OPENS
        .lock()
        .map(|held| *held.get(path).unwrap_or(&0))
        .unwrap_or(0)
}

/// The file as it was when it was opened: a document saved again is a different document and is
/// opened again rather than served from what is held.
fn held_key(path: &Path) -> Option<(PathBuf, Option<SystemTime>, u64)> {
    let metadata = std::fs::metadata(path).ok()?;
    Some((path.to_path_buf(), metadata.modified().ok(), metadata.len()))
}

/// Whether this thread is holding the document at `path` as it is now.
#[cfg(test)]
pub fn is_holding(path: &Path) -> bool {
    let Some((key_path, modified, len)) = held_key(path) else {
        return false;
    };
    HELD.with(|held| {
        held.borrow().as_ref().is_some_and(|open| {
            open.path == key_path && open.modified == modified && open.len == len
        })
    })
}

/// Do `what` to the document at `path`, opening it only where this thread is not already holding
/// that exact file.
fn with_the_document<T>(path: &Path, what: impl FnOnce(&PdfDocument) -> Option<T>) -> Option<T> {
    let (key_path, modified, len) = held_key(path)?;
    HELD.with(|held| {
        let mut held = held.borrow_mut();
        let is_held = held.as_ref().is_some_and(|open| {
            open.path == key_path && open.modified == modified && open.len == len
        });

        if !is_held {
            let document = open_document(path)?;
            *held = Some(HeldDocument {
                path: key_path,
                modified,
                len,
                document,
            });
        }

        what(&held.as_ref()?.document)
    })
}

/// Render page 1 into the largest box that fits `max_width` x `max_height`
/// without changing the page's aspect ratio, and return BGRA pixels with the
/// size they were rendered at.
///
/// Nothing is held on this side: the render opens the document and rasters the page, which is
/// the whole of what a PDF hover costs, and it is paid again on the next hover of the same
/// file. What was drawn is a screenful of pixels rather than the document, and holding those
/// costs more than drawing them again (see `Performance → Disk Cache` in the tray).
pub fn render_first_page(
    path: &Path,
    max_width: u32,
    max_height: u32,
) -> Option<(Vec<u8>, u32, u32)> {
    if !has_pdf_header(path) {
        return None;
    }

    with_the_document(path, |document| {
        remember_opened_dimensions(path, document);
        render_opened_first_page(document, max_width, max_height)
    })
}

/// Page 1 of a document that has already been opened, fitted and drawn.
fn render_opened_first_page(
    document: &PdfDocument,
    max_width: u32,
    max_height: u32,
) -> Option<(Vec<u8>, u32, u32)> {
    let page = document.GetPage(0).ok()?;
    let size = page.Size().ok()?;
    let (render_width, render_height) = fit_page(size.Width, size.Height, max_width, max_height)?;

    let bytes = render_page(&page, render_width, render_height)?;

    decode_rendered_page(&bytes, render_width, render_height)
}

/// How many of a converted book's opening pages are looked at before its own first page is kept
/// whatever it holds.
const BOOK_PAGES_MAX: u32 = 8;

/// How large a page is drawn to answer whether it says anything. Small, because the question is
/// only whether the page holds more than one colour, and what it costs is paid before every
/// preview of the page it is asked about.
const BOOK_PAGE_PROBE: u32 = 48;

/// The page a converted book is previewed from: which page of the document it is, and that page's
/// own size in DIPs.
///
/// The size is that page's rather than the document's first, because the two are not always the
/// same and it is this page that is drawn (see [`book_page`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct BookPage {
    pub index: u32,
    pub size: (u32, u32),
}

/// The page of a converted book a preview is drawn from: the first of its opening pages that is
/// not one flat colour, with that page's own size.
///
/// A book's first page is very often not a page of the book. What an EPub, a Kindle file and a
/// Mobipocket one all put first is the cover, and a cover is as likely to be one colour as it is to
/// be artwork: the quick start guide Calibre ships inside its own installation carries a cover that
/// is a single pixel, stretched over a whole page, so what a hover on one of those books shows is a
/// rectangle — which is honestly the book's first page, and says nothing whatever about the book.
/// What is asked of each page in turn is therefore whether it holds more than one colour, and the
/// first one that does is the page the preview is made from.
///
/// What is *not* skipped is a page that has anything at all on it: a title page, a page of text, a
/// photograph, a page with one line drawn on it are all answers to "what is this book", and only a
/// page that is a single colour is not. The walk stops after [`BOOK_PAGES_MAX`] pages, so a book
/// whose opening pages are all one colour — a scan of blank leaves, a cover that is a colour
/// swatch — is still previewed from its own first page rather than from nothing, and a document
/// that cannot be walked at all is answered with page one exactly as it always was.
///
/// What this costs is a small render per page looked at, which is why the answer is held between
/// asks: a hover asks for this twice — the layout to place the preview, the loader to draw it —
/// and a page that has been looked at once is not looked at again (see `BOOK_PAGES`).
pub fn book_page(path: &Path) -> Option<BookPage> {
    let key = page_dimension_key(path);
    if let Ok(mut cache) = BOOK_PAGES.lock() {
        if let Some(cached) = cache.get(&key) {
            return *cached;
        }
    }

    let chosen = probe_book_page(path);
    remember_book_page(key, chosen);

    chosen
}

fn probe_book_page(path: &Path) -> Option<BookPage> {
    if !has_pdf_header(path) {
        return None;
    }

    let document = open_document(path)?;

    // The first page's size is what a PDF is measured by, and this is the same opening: what is
    // read here is handed to that cache rather than left for it to find a second time.
    remember_opened_dimensions(path, &document);

    let mut first: Option<BookPage> = None;

    for index in 0..BOOK_PAGES_MAX {
        let Ok(page) = document.GetPage(index) else {
            break;
        };
        let Some(size) = page
            .Size()
            .ok()
            .and_then(|size| page_size_in_dips(size.Width, size.Height))
        else {
            break;
        };

        let candidate = BookPage { index, size };

        if first.is_none() {
            first = Some(candidate);
        }

        if !is_flat_page(&page) {
            return Some(candidate);
        }
    }

    first
}

/// Whether a page holds one colour and nothing else: nothing but the colour its own background is,
/// which is a page with nothing on it.
///
/// The page is drawn small rather than read for its content: a PDF's content is a program, and
/// what it draws is the answer — a page whose every pixel comes out the same is a page that says
/// nothing, whatever the program that drew it looks like. A page that cannot be drawn at all is
/// answered with `false`, which keeps it: a page this side cannot look at is not a page it may
/// decide the book is without.
fn is_flat_page(page: &PdfPage) -> bool {
    let Some(bytes) = render_page(page, BOOK_PAGE_PROBE, BOOK_PAGE_PROBE) else {
        return false;
    };
    let Ok(image) = image::load_from_memory(&bytes) else {
        return false;
    };

    is_one_colour(&image.to_rgba8())
}

/// Whether a drawn page holds one colour and nothing else.
fn is_one_colour(image: &image::RgbaImage) -> bool {
    let mut pixels = image.pixels();
    let Some(first) = pixels.next() else {
        return false;
    };

    pixels.all(|pixel| pixel == first)
}

/// The page a converted book is drawn from, fitted into the box the caller asks for.
///
/// What is drawn is the page [`book_page`] chose rather than the document's first, and it is drawn
/// into the box the caller names rather than at the page's own size — so the frame that comes back
/// is the shape the layout measured, made of the page the book is previewed from.
pub fn render_book_page(
    path: &Path,
    max_width: u32,
    max_height: u32,
) -> Option<(Vec<u8>, u32, u32)> {
    let book = book_page(path)?;

    let document = open_document(path)?;
    let page = document.GetPage(book.index).ok()?;

    let (render_width, render_height) = fit_page(
        book.size.0 as f32,
        book.size.1 as f32,
        max_width,
        max_height,
    )?;

    let bytes = render_page(&page, render_width, render_height)?;

    decode_rendered_page(&bytes, render_width, render_height)
}

/// One page of a document, by its index, drawn into the whole of the box.
///
/// The hover of a document shows one page at a time unless `PDF → Two Page` is on, and the page it
/// shows is the one a wheel turned it to rather than the first page of the file: this is that page
/// drawn, from the document this thread already has open (see `render_first_page` and
/// `ui::preview_window::hover_page`).
pub fn render_page_at(
    path: &Path,
    page: u32,
    max_width: u32,
    max_height: u32,
) -> Option<(Vec<u8>, u32, u32)> {
    if !has_pdf_header(path) {
        return None;
    }

    with_the_document(path, |document| {
        remember_opened_dimensions(path, document);

        let count = document.PageCount().ok()?;
        if count == 0 || max_width == 0 || max_height == 0 {
            return None;
        }

        let index = page.min(count - 1);
        let mut canvas = image::RgbaImage::from_pixel(
            max_width,
            max_height,
            image::Rgba([255, 255, 255, 255]),
        );
        draw_page_into(&mut canvas, document, index, max_width, max_height, 0)?;

        let (width, height) = (canvas.width(), canvas.height());
        Some((opaque_bgra(canvas.as_raw()), width, height))
    })
}

/// The page a wheel lands on: one page, or one spread where a document is read two pages at a
/// time, kept inside the document it is a page of.
///
/// `step` is negative for the page before and positive for the page after, which is the direction
/// a wheel's turn is read into (see `hover_page::turn`). A spread begins on a page and holds the
/// one after it, so the last spread of a document begins on the last page an even number of pages
/// can start on: on a document of five pages that is the fifth page, held open alone on the side
/// its own order starts from.
pub fn turned_page(page: u32, step: i32, count: u32, two_page: bool) -> u32 {
    if count == 0 {
        return 0;
    }

    let by = if two_page { 2 } else { 1 };
    let last = if two_page {
        ((count - 1) / 2) * 2
    } else {
        count - 1
    };
    let page = page.min(last);

    if step < 0 {
        page.saturating_sub(by)
    } else {
        (page + by).min(last)
    }
}

#[cfg(test)]
mod page_turn_tests {
    use super::*;

    #[test]
    fn pdf_hover_a_wheel_turns_one_page_at_a_time_and_stops_at_the_ends() {
        assert_eq!(turned_page(0, 1, 3, false), 1);
        assert_eq!(turned_page(1, 1, 3, false), 2);
        assert_eq!(turned_page(2, 1, 3, false), 2, "the last page is the last");
        assert_eq!(turned_page(0, -1, 3, false), 0, "the first page is the first");
        assert_eq!(turned_page(2, -1, 3, false), 1);
    }

    #[test]
    fn pdf_hover_a_spread_turns_two_pages_and_begins_on_a_page_it_can_hold() {
        assert_eq!(turned_page(0, 1, 6, true), 2);
        assert_eq!(turned_page(2, 1, 6, true), 4);
        assert_eq!(
            turned_page(4, 1, 6, true),
            4,
            "the last spread of six pages begins on the fifth"
        );
        // Five pages: the last spread is the fifth page held open alone, so the spread before it
        // is the one that begins on the third.
        assert_eq!(turned_page(2, 1, 5, true), 4);
        assert_eq!(turned_page(4, 1, 5, true), 4);
        assert_eq!(turned_page(0, -1, 5, true), 0);
        assert_eq!(turned_page(4, -1, 5, true), 2);
    }

    #[test]
    fn pdf_hover_a_document_of_no_pages_is_the_first_page() {
        assert_eq!(turned_page(0, 1, 0, false), 0);
    }
}

/// The gap left between the two pages of a spread, in the pixels of the frame the spread is
/// drawn into.
const SPREAD_GUTTER: u32 = 12;

/// How many pages a document holds, asked of the engine that reads it.
///
/// Nothing is drawn to answer it: the page count is a fact about the document, and it is what a
/// spread's page keys are walked against.
pub fn page_count(path: &Path) -> Option<u32> {
    if !has_pdf_header(path) {
        return None;
    }

    with_the_document(path, |document| document.PageCount().ok())
        .filter(|count| *count > 0)
}

/// Two facing pages of a document, drawn into one frame the way a book is held open.
///
/// `first_page` is the page on the *left* of the spread in left-to-right order and on the *right*
/// in right-to-left order — which is to say it is the page the reader comes to first, and where it is
/// put is what `right_to_left` decides. The page that follows it is drawn facing it, and a document
/// whose pages run out on `first_page` — the last page of an odd-count document — is drawn alone on
/// the side its own order starts from, which is the right-hand side of a book in Arabic and the left
/// of one in English.
///
/// What comes back is BGRA at the size of the box it was asked for, with the two pages fitted into
/// their halves of it rather than stretched: each page keeps its own shape, the gutter between them
/// is [`SPREAD_GUTTER`], and the space above and below a page that is shorter than the box is the
/// backdrop the preview composites over.
pub fn render_spread(
    path: &Path,
    first_page: u32,
    max_width: u32,
    max_height: u32,
    right_to_left: bool,
) -> Option<(Vec<u8>, u32, u32)> {
    if !has_pdf_header(path) {
        return None;
    }

    with_the_document(path, |document| {
        render_a_spread(document, first_page, max_width, max_height, right_to_left)
    })
}

/// The spread itself, drawn from a document that is already open.
fn render_a_spread(
    document: &PdfDocument,
    first_page: u32,
    max_width: u32,
    max_height: u32,
    right_to_left: bool,
) -> Option<(Vec<u8>, u32, u32)> {
    let count = document.PageCount().ok()?;
    if count == 0 || max_width == 0 || max_height == 0 {
        return None;
    }

    // A spread is two pages wide, and the box it is drawn into is the room the layout gave one
    // page: each page gets half of that room, less the gutter between them.
    let half = max_width.saturating_sub(SPREAD_GUTTER) / 2;
    if half == 0 {
        return None;
    }
    let right_x = max_width - half;

    let first = first_page.min(count - 1);
    let following = (first + 1 < count).then_some(first + 1);

    let mut canvas = image::RgbaImage::from_pixel(
        max_width,
        max_height,
        image::Rgba([255, 255, 255, 255]),
    );

    match following {
        Some(following) => {
            let (left, right) = if right_to_left {
                (following, first)
            } else {
                (first, following)
            };

            draw_page_into(&mut canvas, document, left, half, max_height, 0)?;
            draw_page_into(&mut canvas, document, right, half, max_height, right_x)?;
        }
        // The page a document ends on is held open on the side its own reading starts from.
        None => {
            let x = if right_to_left { right_x } else { 0 };
            draw_page_into(&mut canvas, document, first, half, max_height, x)?;
        }
    }

    let (width, height) = (canvas.width(), canvas.height());
    Some((opaque_bgra(canvas.as_raw()), width, height))
}

/// One page of a spread drawn into the canvas at `x`, fitted into a `box_width` by `box_height`
/// half of it and centred in that height.
fn draw_page_into(
    canvas: &mut image::RgbaImage,
    document: &PdfDocument,
    index: u32,
    box_width: u32,
    box_height: u32,
    x: u32,
) -> Option<()> {
    let page = document.GetPage(index).ok()?;
    let size = page.Size().ok()?;
    let (width, height) = fit_page(size.Width, size.Height, box_width, box_height)?;

    let bytes = render_page(&page, width, height)?;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    reader.limits(image_decode_limits());
    let drawn = reader.decode().ok()?.to_rgba8();

    let top = box_height.saturating_sub(drawn.height()) / 2;
    image::imageops::overlay(canvas, &drawn, i64::from(x), i64::from(top));

    Some(())
}

/// The page the engine encoded, read into the frame this module hands on.
///
/// The page is read under the same limits as every other decode of this app, so what a hover can
/// ask an allocator for is one question with one answer whatever the file was, and the box it was
/// drawn into is the one this side asked for — a page left at the size the display's own scale
/// would make of it is a page drawn past the edge of the display the layout fitted it into (see
/// `fit_drawn_page`).
fn decode_rendered_page(
    bytes: &[u8],
    render_width: u32,
    render_height: u32,
) -> Option<(Vec<u8>, u32, u32)> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    reader.limits(image_decode_limits());

    let image = fit_drawn_page(reader.decode().ok()?, render_width, render_height).to_rgba8();
    let (width, height) = (image.width(), image.height());
    if width == 0 || height == 0 {
        return None;
    }

    Some((opaque_bgra(image.as_raw()), width, height))
}

/// Hand the size of a document that has just been opened to the cache the measure
/// reads from, so a file opened for its render is not opened again to be measured.
///
/// A document whose first page gives no size is recorded as such, which is what
/// keeps a broken file from being parsed on every hover.
fn remember_opened_dimensions(path: &Path, document: &PdfDocument) {
    let dimensions = document
        .GetPage(0)
        .ok()
        .and_then(|page| page.Size().ok())
        .and_then(|size| page_size_in_dips(size.Width, size.Height));

    remember_page_dimensions(page_dimension_key(path), dimensions);
}

fn probe_page_dimensions(path: &Path) -> Option<(u32, u32)> {
    if !has_pdf_header(path) {
        return None;
    }

    let document = open_document(path)?;
    let size = document.GetPage(0).ok()?.Size().ok()?;
    page_size_in_dips(size.Width, size.Height)
}

fn page_size_in_dips(width: f32, height: f32) -> Option<(u32, u32)> {
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return None;
    }

    Some((
        (width.round() as u32).max(1),
        (height.round() as u32).max(1),
    ))
}

/// The page's own aspect ratio inside the caller's box, so a page that is not
/// the shape the caller assumed is letterboxed instead of stretched.
fn fit_page(width: f32, height: f32, max_width: u32, max_height: u32) -> Option<(u32, u32)> {
    let (page_width, page_height) = page_size_in_dips(width, height)?;
    if max_width == 0 || max_height == 0 {
        return None;
    }

    let scale = (max_width as f32 / page_width as f32).min(max_height as f32 / page_height as f32);
    let target_width = (page_width as f32 * scale)
        .round()
        .clamp(1.0, max_width as f32) as u32;
    let target_height = (page_height as f32 * scale)
        .round()
        .clamp(1.0, max_height as f32) as u32;

    Some((target_width, target_height))
}

/// A page the engine drew, drawn into the box it was asked for.
///
/// The destination a page is rendered to is in device-independent pixels, so the
/// engine converts it with the display's own scale instead of taking it as pixels:
/// where the display a hover is on is the one the system is scaled by — a 4K monitor
/// at 150% with no other attached, say — the page comes back half again as large as
/// the box it was given, and twice it at 200%. What comes back is the frame this
/// module hands on, and the preview window is sized to the frame it is given (see
/// `render_layered_preview_at`), so a page left at that size is drawn past the edge of
/// the display the layout fitted it into.
///
/// Fitting it into the box it was asked for is a no-op where the two sizes are already
/// the same thing — a display at 100%, and a page the engine drew at the size it was
/// given — and it keeps the page inside the display at every scale. The page's own
/// shape is kept rather than being stretched into the box, and a page that is already
/// inside it is handed on untouched rather than resampled.
fn fit_drawn_page(
    image: image::DynamicImage,
    max_width: u32,
    max_height: u32,
) -> image::DynamicImage {
    let (max_width, max_height) = (max_width.max(1), max_height.max(1));

    if image.width() <= max_width && image.height() <= max_height {
        return image;
    }

    image.thumbnail(max_width, max_height)
}

/// Open the document from a stream over the file itself.
///
/// A PDF is read by seeking: the object graph is found from a table at the end of
/// the file, and a page's content and the resources it names can be anywhere in
/// it. A stream over the file lets the engine touch only what page 1 actually
/// needs, instead of the whole file being read into memory and then copied again
/// into a stream — so what a hover onto a large PDF costs is proportional to the
/// page rather than to the file.
///
/// The file is opened with the path forms the rest of the app produces, the
/// verbatim `\\?\` form included, because `SHCreateStreamOnFileEx` is handed the
/// path rather than the WinRT broker being asked to resolve it — that refusal by
/// `StorageFile.GetFileFromPathAsync` is why this used to be read into memory by
/// hand.
fn open_document(path: &Path) -> Option<PdfDocument> {
    #[cfg(test)]
    if let Ok(mut held) = OPENS.lock() {
        *held.entry(path.to_path_buf()).or_insert(0) += 1;
    }

    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);

    let stream: IRandomAccessStream = unsafe {
        let file = SHCreateStreamOnFileEx(
            PCWSTR(wide.as_ptr()),
            STGM_READ.0 | STGM_SHARE_DENY_NONE.0,
            0,
            false,
            None::<&IStream>,
        )
        .ok()?;

        CreateRandomAccessStreamOverStream(&file, BSOS_DEFAULT).ok()?
    };

    PdfDocument::LoadFromStreamAsync(&stream).ok()?.get().ok()
}

fn render_page(page: &PdfPage, width: u32, height: u32) -> Option<Vec<u8>> {
    let options = PdfPageRenderOptions::new().ok()?;
    options.SetDestinationWidth(width).ok()?;
    options.SetDestinationHeight(height).ok()?;
    // A PDF page carries no background of its own and the preview composites the
    // frame over the configured background, so the page is painted white here.
    options
        .SetBackgroundColor(Color {
            A: 255,
            R: 255,
            G: 255,
            B: 255,
        })
        .ok()?;
    // Uncompressed pixels: the renderer's own encode is cheap and the decode on
    // this side becomes a header parse instead of a PNG inflate.
    options
        .SetBitmapEncoderId(BitmapEncoder::BmpEncoderId().ok()?)
        .ok()?;

    let stream = InMemoryRandomAccessStream::new().ok()?;
    page.RenderWithOptionsToStreamAsync(&stream, &options)
        .ok()?
        .get()
        .ok()?;

    read_stream_bytes(&stream)
}

fn read_stream_bytes(stream: &InMemoryRandomAccessStream) -> Option<Vec<u8>> {
    let length = stream.Size().ok()? as usize;
    if length == 0 {
        return None;
    }

    let input = stream.GetInputStreamAt(0).ok()?;
    let reader = DataReader::CreateDataReader(&input).ok()?;
    reader.LoadAsync(length as u32).ok()?.get().ok()?;

    let mut bytes = vec![0u8; length];
    reader.ReadBytes(&mut bytes).ok()?;
    Some(bytes)
}

/// BGRA for GDI, with the alpha channel written as opaque: the page is painted
/// on an opaque background above, so whatever the encoder leaves in the fourth
/// byte cannot make the preview invisible. Shared with the Office renderer, which
/// draws a page of its own into the same kind of frame.
pub(crate) fn opaque_bgra(rgba: &[u8]) -> Vec<u8> {
    let mut bgra = Vec::with_capacity(rgba.len());
    for chunk in rgba.chunks(4) {
        if chunk.len() == 4 {
            bgra.push(chunk[2]); // B
            bgra.push(chunk[1]); // G
            bgra.push(chunk[0]); // R
            bgra.push(255); // A
        }
    }
    bgra
}

/// Confirm the file really is a PDF before it is handed to the renderer, so a
/// mislabeled file does not reach the OS parser at all.
fn has_pdf_header(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };

    let mut probe = [0u8; PDF_HEADER_PROBE_BYTES];
    let read = match file.read(&mut probe) {
        Ok(read) => read,
        Err(_) => return false,
    };

    has_pdf_header_in(&probe[..read])
}

/// The same question, asked of bytes that are already in memory.
fn has_pdf_header_in(bytes: &[u8]) -> bool {
    let probe = &bytes[..bytes.len().min(PDF_HEADER_PROBE_BYTES)];

    probe
        .windows(PDF_HEADER.len())
        .any(|window| window == PDF_HEADER)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The page names are read out of the list a caller hands in — the form the hook asks the
    /// question in, holding the configuration the list lives in — and a name that has left the
    /// list is a name this app stops drawing, the list being the reader's rather than this
    /// module's (see `is_pdf_file_in`).
    #[test]
    fn reads_a_page_name_out_of_the_list_it_is_given() {
        let list = crate::formats::text_formats::sanitize_extension_list(
            crate::formats::lists::DEFAULT_EBOOK_EXTENSIONS,
        );

        for name in ["report.pdf", "archived.pdfa", "encapsulated.epdf"] {
            assert!(
                is_pdf_file_in(Path::new(name), &list),
                "`{name}` is a page the engine opens"
            );
        }

        assert!(
            !is_pdf_file_in(Path::new("notes.txt"), &list),
            "a name the list does not hold is not a page"
        );

        let without_the_page_names =
            crate::formats::text_formats::sanitize_extension_list("cbc,cbr,cbz");
        assert!(
            !is_pdf_file_in(Path::new("report.pdf"), &without_the_page_names),
            "and a name taken out of the list is answered by what it is rather than by a list"
        );
    }

    /// An Illustrator document is a page when it is one and the list has nothing to say about it:
    /// the name is a drawing's, so the file's own header is the whole of the answer.
    #[test]
    fn reads_an_illustrator_document_by_its_own_header() {
        let folder = std::env::temp_dir()
            .join("rust-hover-preview-pdf-tests")
            .join("illustrator");
        std::fs::create_dir_all(&folder).expect("a test folder");

        let list = crate::formats::text_formats::sanitize_extension_list(
            crate::formats::lists::DEFAULT_EBOOK_EXTENSIONS,
        );

        let compatible = folder.join("artwork.ai");
        std::fs::write(&compatible, b"%PDF-1.7\none page").expect("a written file");
        assert!(
            is_pdf_file_in(&compatible, &list),
            "a document saved with PDF compatibility is page one of a PDF"
        );

        let postscript = folder.join("drawn.ai");
        std::fs::write(&postscript, b"%!PS-Adobe-3.0\n").expect("a written file");
        assert!(
            !is_pdf_file_in(&postscript, &list),
            "and one saved without it is PostScript, which is not a page any engine here draws"
        );

        let _ = std::fs::remove_file(&compatible);
        let _ = std::fs::remove_file(&postscript);
    }

    /// The file and its version are what a page's size is read for: a file saved
    /// again — exported at another page size, say — is measured again rather than
    /// placed by the shape of the document it used to be.
    #[test]
    fn measures_a_page_again_when_the_file_is_saved_again() {
        let folder = std::env::temp_dir()
            .join("rust-hover-preview-pdf-tests")
            .join("dimensions");
        std::fs::create_dir_all(&folder).expect("a test folder");
        let path = folder.join("measured.pdf");
        std::fs::write(&path, b"one page").expect("a written file");

        let first = page_dimension_key(&path);
        assert_eq!(first, page_dimension_key(&path));

        std::fs::write(&path, b"another page, and a longer one").expect("a rewritten file");
        assert_ne!(
            first,
            page_dimension_key(&path),
            "a rewritten file is measured again"
        );

        let _ = std::fs::remove_file(&path);
    }

    /// A page that came back from the engine larger than it was asked for — which is
    /// what a display that is the one the system is scaled by produces, the destination
    /// being in DIPs — is drawn into the box it was asked for. The window is sized to
    /// the page, so a page left at the size the engine drew it at is drawn past the edge
    /// of the display it was fitted into.
    #[test]
    fn draws_a_page_the_engine_overscaled_into_the_box_it_was_given() {
        // A page fitted into a box of 1000 by 1400, drawn by an engine that took the
        // destination as DIPs at 150% of it, and at 200%.
        for (drawn_at, given) in [((1500, 2100), (1000, 1400)), ((2000, 2800), (1000, 1400))] {
            let page = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
                drawn_at.0,
                drawn_at.1,
                image::Rgba([10, 20, 30, 255]),
            ));

            let drawn = fit_drawn_page(page, given.0, given.1);
            let (width, height) = (drawn.width(), drawn.height());

            assert!(
                width <= given.0 && height <= given.1,
                "a page drawn at {drawn_at:?} is drawn inside the box it was given, not {width} by {height}"
            );
            assert!(
                width.abs_diff(given.0) <= 1 && height.abs_diff(given.1) <= 1,
                "and it takes the size of that box rather than less of it: {width} by {height} for {given:?}"
            );
        }
    }

    /// The page's own shape is what survives the fit: a page that is over on one axis
    /// is drawn down by that axis rather than stretched into the box's shape.
    #[test]
    fn keeps_the_pages_own_shape_when_fitting_it_into_the_box() {
        let page = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            2000,
            500,
            image::Rgba([10, 20, 30, 255]),
        ));

        let drawn = fit_drawn_page(page, 1000, 1000);

        assert_eq!((drawn.width(), drawn.height()), (1000, 250));
    }

    /// A page the engine drew at the size it was asked for — every render on a display
    /// at 100% — is handed on untouched: what a page costs is the pixels the engine
    /// drew, and nothing is resampled that does not have to be.
    #[test]
    fn hands_a_page_that_is_already_inside_the_box_on_untouched() {
        let page = image::RgbaImage::from_fn(4, 3, |x, y| image::Rgba([x as u8, y as u8, 0, 255]));

        let drawn = fit_drawn_page(image::DynamicImage::ImageRgba8(page.clone()), 800, 600);

        assert_eq!((drawn.width(), drawn.height()), (4, 3));
        assert_eq!(
            drawn.to_rgba8().as_raw(),
            page.as_raw(),
            "the pixels the engine drew are the pixels that are shown"
        );
    }

    /// A page with one colour on it is a page that says nothing, and a page with anything else on
    /// it — one line, one dot, one shade beside another — is a page of the book.
    ///
    /// It is the whole of what a converted book's opening pages are judged by, so what it is worth
    /// saying is where the line is: one colour is not a page, and every other page is.
    #[test]
    fn reads_a_page_of_one_colour_as_a_page_with_nothing_on_it() {
        let flat = image::RgbaImage::from_pixel(64, 64, image::Rgba([130, 41, 45, 255]));
        assert!(
            is_one_colour(&flat),
            "the cover the quick start guide ships is one pixel of one colour, stretched over a page"
        );

        let blank = image::RgbaImage::from_pixel(64, 64, image::Rgba([255, 255, 255, 255]));
        assert!(is_one_colour(&blank), "and a blank page is one colour too");

        let mut lined = flat.clone();
        lined.put_pixel(32, 32, image::Rgba([129, 41, 45, 255]));
        assert!(
            !is_one_colour(&lined),
            "a page with one pixel of another shade is a page with something on it"
        );

        assert!(
            !is_one_colour(&image::RgbaImage::from_fn(64, 64, |x, _| image::Rgba([
                x as u8, 0, 0, 255
            ]))),
            "and so is a page drawn in a gradient"
        );

        assert!(
            !is_one_colour(&image::RgbaImage::new(0, 0)),
            "a page with no pixels at all is not a page to judge"
        );
    }

    /// Page 1 of the PDFs named in `RHP_PDF_PROBE` (separated by `;`), drawn into a 1000
    /// by 1400 box through the real engine, reporting both sizes — and the page a converted book
    /// would be previewed from, which is the first of its opening pages that holds more than one
    /// colour (see `book_page`).
    ///
    /// Ignored because it needs files, and because the size the engine draws a page at
    /// is the one thing about it that depends on the display the machine is on: a display
    /// that is the one the system is scaled by is handed a page larger than the box it
    /// was given, which the fit above is what answers. This is the way to ask a machine
    /// that shows a document too large what its pages really come back at:
    /// `$env:RHP_PDF_PROBE = "C:\docs\report.pdf"`
    /// `cargo test -- --ignored --nocapture pdf_engine_probe`
    #[test]
    #[ignore = "reads the files named in RHP_PDF_PROBE"]
    fn pdf_engine_probe() {
        let Ok(list) = std::env::var("RHP_PDF_PROBE") else {
            println!("set RHP_PDF_PROBE to one or more paths, separated by ';'");
            return;
        };

        initialize_apartment();

        let (max_width, max_height) = (1000, 1400);
        for path in list
            .split(';')
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
        {
            println!(
                "\n--- {} ---\npage: {:?} dips\ndrawn into: {max_width} by {max_height}\nbook page: {:?}",
                path.display(),
                page_dimensions(&path),
                book_page(&path)
            );

            let drawn = render_first_page(&path, max_width, max_height);
            let Some((pixels, width, height)) = drawn else {
                println!("nothing was drawn");
                continue;
            };

            println!("drawn: {width} by {height}");
            assert_eq!(
                pixels.len(),
                width as usize * height as usize * 4,
                "the pixels are the size the page reports"
            );
            assert!(
                width <= max_width && height <= max_height,
                "the page is drawn inside the box it was given, not {width} by {height}"
            );

            let Some((pixels, width, height)) = render_book_page(&path, max_width, max_height)
            else {
                println!("no page of the book was drawn");
                continue;
            };

            println!("book drawn: {width} by {height}");
            assert_eq!(
                pixels.len(),
                width as usize * height as usize * 4,
                "the pixels of the book's page are the size it reports"
            );
        }
    }
    /// The two pages of a document, written the way the format is written: a cross-reference
    /// table of the byte offset each object begins at, and a trailer naming the catalogue.
    fn two_page_pdf() -> Vec<u8> {
        fn page_content(page: &str) -> String {
            format!(
                "1 0 0 RG 3 w 40 40 515 762 re S BT /F1 36 Tf 72 700 Td ({page}) Tj ET \
                 0 0 1 RG 3 w 72 660 m 523 660 l S"
            )
        }

        let first = page_content("Page one");
        let second = page_content("Page two");

        let objects: Vec<String> = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R 6 0 R] /Count 2 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>".to_string(),
            format!("<< /Length {} >>\nstream\n{first}\nendstream", first.len() + 1),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 5 0 R >> >> /Contents 7 0 R >>".to_string(),
            format!("<< /Length {} >>\nstream\n{second}\nendstream", second.len() + 1),
        ];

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

    /// A column of a frame, as the RGBA a PNG holds: the frame's own pixels are BGRA.
    fn column_of(frame: &[u8], width: u32, height: u32, from_x: u32, columns: u32) -> Vec<u8> {
        let mut out = Vec::with_capacity((columns * height * 4) as usize);
        for y in 0..height {
            for x in from_x..(from_x + columns).min(width) {
                let at = ((y * width + x) * 4) as usize;
                out.extend_from_slice(&[frame[at + 2], frame[at + 1], frame[at], 255]);
            }
        }
        out
    }

    /// The whole frame as the RGBA a PNG holds.
    fn rgba_of(frame: &[u8]) -> Vec<u8> {
        let mut rgba = Vec::with_capacity(frame.len());
        for pixel in frame.chunks_exact(4) {
            rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
        }
        rgba
    }

    /// A two-page view, drawn in both reading orders: the pages are the same two pages, and which
    /// side each is on is what the order decides. The pictures are left where the CI job collects
    /// them, so what the test asserts can also be looked at.
    #[test]
    fn pdf_hover_a_spread_is_two_pages_drawn_facing_each_other() {
        initialize_apartment();

        let folder = std::env::temp_dir().join("rust-hover-preview-spread");
        std::fs::create_dir_all(&folder).expect("a folder to write the document into");
        let path = folder.join("spread.pdf");
        std::fs::write(&path, two_page_pdf()).expect("a document to draw");

        assert_eq!(page_count(&path), Some(2), "the document holds two pages");

        let (room_width, room_height) = (1400, 1000);
        let shots = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("preview-shots");
        std::fs::create_dir_all(&shots).expect("a folder to write the pictures into");

        let (left_to_right, width, height) =
            render_spread(&path, 0, room_width, room_height, false).expect("the spread, left to right");
        let (right_to_left, rtl_width, rtl_height) =
            render_spread(&path, 0, room_width, room_height, true).expect("the spread, right to left");

        assert_eq!((width, height), (rtl_width, rtl_height), "both orders are the same box");
        assert_eq!(
            left_to_right.len(),
            (width as usize) * (height as usize) * 4,
            "the frame is the size it reports"
        );
        assert_ne!(left_to_right, right_to_left, "the two orders are not the same picture");

        // The page that is on the left in one order is the one on the right in the other: the
        // first page's column in the left-to-right frame is the right-hand column of the
        // right-to-left one, pixel for pixel.
        let half = room_width.saturating_sub(SPREAD_GUTTER) / 2;
        let right_x = room_width - half;
        assert_eq!(
            column_of(&left_to_right, width, height, 0, half),
            column_of(&right_to_left, width, height, right_x, half),
            "the first page stands on the left in one order and on the right in the other"
        );

        for (name, frame, order) in [
            ("pdf-spread-left-to-right.png", &left_to_right, "left to right"),
            ("pdf-spread-right-to-left.png", &right_to_left, "right to left"),
        ] {
            let shot = shots.join(name);
            image::save_buffer(
                &shot,
                &rgba_of(frame),
                width,
                height,
                image::ExtendedColorType::Rgba8,
            )
            .expect("a picture of the spread");
            println!(
                "PDF hover spread, {order}: {width} by {height} drawn into {}",
                shot.display()
            );
        }
    }

}

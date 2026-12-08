//! The window a Word document is edited in.
//!
//! It is the smallest window that can be a word processor: the page `word_editor::view_into` draws,
//! and the keys a hand presses turned into the editing that module owns. There is no ribbon, no
//! toolbar and no dialog — a document opened here is the document's own text, typed into and saved
//! back into the package it came from, with Word never started.
//!
//! The window is made on a thread of its own and pumps its own messages, which is how the app makes
//! every window it opens beside the tray (see `custom_preview_settings::open`). One document at a
//! time is open: asking for another while one is up is answered by the one that is up.

use super::word_editor::{view_into, Motion, WordEditor};
use std::cell::RefCell;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, InvalidateRect, UpdateWindow, HDC, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_BACK, VK_CONTROL, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_RETURN,
    VK_RIGHT, VK_S, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    LoadCursorW, PostQuitMessage, RegisterClassExW, SetForegroundWindow, ShowWindow,
    TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WNDCLASSEXW, WNDCLASS_STYLES, WS_CAPTION,
    WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU,
    MB_ICONINFORMATION, MB_OK, MessageBoxW, WS_THICKFRAME, WS_VISIBLE, IDC_ARROW, MSG, SW_SHOW,
    WM_CHAR, WM_CLOSE, WM_DESTROY,
    WM_ERASEBKGND, WM_KEYDOWN, WM_PAINT, WM_PRINT, WM_PRINTCLIENT,
};

const CLASS_NAME: windows::core::PCWSTR = w!("RHP_WORD_EDITOR");

/// Whether a document is open, so a second ask is answered rather than starting a second editor.
static OPEN: AtomicBool = AtomicBool::new(false);

/// The window the last `open` made, for a test that has to look at it.
///
/// Nothing in the app reads this: the app's own road to the window it opened is the thread that
/// made it, and a test has no such thread to ask.
#[cfg(test)]
static LAST_WINDOW: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

thread_local! {
    /// The document this thread's window is editing. It lives with the window's own thread, which is
    /// the thread the window procedure is called on.
    static EDITOR: RefCell<Option<WordEditor>> = const { RefCell::new(None) };
}

/// Open `path` for editing in the app's own window. Nothing happens for a file this app cannot carry
/// faithfully, which is the answer `WordEditor::open` gives.
pub(crate) fn open(path: &Path) {
    if OPEN.swap(true, Ordering::SeqCst) {
        return;
    }

    let path = path.to_path_buf();
    std::thread::spawn(move || {
        run(&path);
        OPEN.store(false, Ordering::SeqCst);
    });
}

/// The window a test can look at while a document is open, which is the window the thread above
/// made. Nothing is answered while no document is open.
#[cfg(test)]
pub(super) fn the_window_open_for_a_test() -> Option<HWND> {
    let raw = LAST_WINDOW.load(Ordering::SeqCst);
    (raw != 0).then(|| HWND(raw as *mut core::ffi::c_void))
}

/// Whether a document is open, which is the same answer a second ask is given and the question a
/// test has to wait on before it asks for one of its own.
#[cfg(test)]
pub(super) fn an_editor_is_open() -> bool {
    OPEN.load(Ordering::SeqCst)
}

fn run(path: &Path) {
    let Some(editor) = WordEditor::open(path) else {
        // Nothing is opened, and the reason is said rather than swallowed: a document this editor
        // would damage is refused by name (see `docx_text::refusal`).
        if let Some(reason) = crate::readers::docx_text::refusal(path) {
            say_why_it_will_not_open(path, reason);
        }
        return;
    };
    EDITOR.with(|held| *held.borrow_mut() = Some(editor));

    let Some(hwnd) = create_window(
        160,
        140,
        780,
        600,
        // The frame the settings window is made in, because it is the frame this app's windows wear.
        WS_OVERLAPPED
            | WS_CAPTION
            | WS_SYSMENU
            | WS_THICKFRAME
            | WS_MINIMIZEBOX
            | WS_MAXIMIZEBOX
            | WS_CLIPCHILDREN
            | WS_CLIPSIBLINGS
            | WS_VISIBLE,
    ) else {
        EDITOR.with(|held| *held.borrow_mut() = None);
        return;
    };

    #[cfg(test)]
    LAST_WINDOW.store(hwnd.0 as isize, Ordering::SeqCst);

    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = UpdateWindow(hwnd);

        let mut message = MSG::default();
        while GetMessageW(&mut message, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }

    EDITOR.with(|held| *held.borrow_mut() = None);
    #[cfg(test)]
    LAST_WINDOW.store(0, Ordering::SeqCst);
}

/// Say, in one line a person can read, why a document was not opened.
///
/// A document the editor would damage is left exactly as it was, and the reason is put in front of
/// the user rather than in a log nobody reads (see `crate::readers::docx_text::refusal`).
fn say_why_it_will_not_open(path: &Path, reason: &str) {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string());
    let text = format!(
        "{name}\n\nThis document has {reason}, and saving it here would lose that.\n\
         Open it in Word instead."
    );
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let title: Vec<u16> = "Rust Hover Preview"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let _ = MessageBoxW(
            None,
            windows::core::PCWSTR(wide.as_ptr()),
            windows::core::PCWSTR(title.as_ptr()),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

fn create_window(x: i32, y: i32, width: i32, height: i32, style: WINDOW_STYLE) -> Option<HWND> {
    let hinstance = unsafe { GetModuleHandleW(None) }.ok()?;
    let class = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: WNDCLASS_STYLES(0),
        lpfnWndProc: Some(editor_proc),
        hInstance: hinstance.into(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
        lpszClassName: CLASS_NAME,
        ..Default::default()
    };
    unsafe { RegisterClassExW(&class) };

    unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            CLASS_NAME,
            w!("Word document"),
            style,
            x,
            y,
            width,
            height,
            None,
            None,
            None,
            None,
        )
    }
    .ok()
}

/// Paint the page into `dc` at the window's own size and scale.
fn paint_into(dc: HDC, hwnd: HWND) {
    let mut rect = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut rect) }.is_err() {
        return;
    }
    let width = rect.right.max(1) as u32;
    let height = rect.bottom.max(1) as u32;
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);

    EDITOR.with(|held| {
        if let Some(editor) = held.borrow().as_ref() {
            let _ = view_into(dc, editor, width, height, dpi);
        }
    });
}

/// Do `what` to the open document, and ask the window to draw what it says now.
fn edit(hwnd: HWND, what: impl FnOnce(&mut WordEditor)) {
    EDITOR.with(|held| {
        if let Some(editor) = held.borrow_mut().as_mut() {
            what(editor);
        }
    });
    unsafe {
        let _ = InvalidateRect(hwnd, None, false);
    }
}

unsafe extern "system" fn editor_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // A capture of the window asks for the frame rather than for a paint: the same page, drawn into
    // the context it is given (see `print_window_pixels`).
    if message == WM_PRINT || message == WM_PRINTCLIENT {
        paint_into(HDC(lparam.0 as *mut core::ffi::c_void), hwnd);
        return LRESULT(0);
    }

    match message {
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut paint);
            paint_into(dc, hwnd);
            let _ = EndPaint(hwnd, &paint);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_CHAR => {
            // A typed character. Control characters arrive here too, and the ones that mean
            // something are handled as keys below rather than inserted into the document.
            if let Some(character) = char::from_u32(wparam.0 as u32) {
                if character == '\u{13}' {
                    // `Ctrl`+`S` arrives here as well as at the key-down above: the chord is a
                    // character Windows translates it into, and a document already written is not
                    // written a second time (see the key-down arm's own answer).
                    edit(hwnd, |editor| {
                        if editor.dirty() {
                            let _ = editor.save();
                        }
                    });
                } else if !character.is_control() {
                    edit(hwnd, |editor| editor.type_character(character));
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let key = wparam.0 as u16;
            let control = GetKeyState(VK_CONTROL.0 as i32) < 0;
            if control && key == VK_S.0 {
                edit(hwnd, |editor| {
                    let _ = editor.save();
                });
                return LRESULT(0);
            }
            match key {
                k if k == VK_BACK.0 => edit(hwnd, |editor| {
                    editor.backspace();
                }),
                k if k == VK_RETURN.0 => edit(hwnd, |editor| editor.split_paragraph()),
                k if k == VK_LEFT.0 => edit(hwnd, |editor| editor.move_caret(Motion::Left)),
                k if k == VK_RIGHT.0 => edit(hwnd, |editor| editor.move_caret(Motion::Right)),
                k if k == VK_UP.0 => edit(hwnd, |editor| editor.move_caret(Motion::Up)),
                k if k == VK_DOWN.0 => edit(hwnd, |editor| editor.move_caret(Motion::Down)),
                k if k == VK_HOME.0 => edit(hwnd, |editor| editor.move_caret(Motion::Home)),
                k if k == VK_END.0 => edit(hwnd, |editor| editor.move_caret(Motion::End)),
                k if k == VK_ESCAPE.0 => {
                    let _ = DestroyWindow(hwnd);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

#[cfg(test)]
mod docx_editor_window_tests {
    use super::super::capture_probe::{ink_and_paper, window_pixels};
    use super::*;
    use std::io::Write;
    use windows::Win32::UI::WindowsAndMessaging::{SW_SHOWNOACTIVATE, WS_POPUP};

    fn a_document_of(name: &str, body: &str) -> std::path::PathBuf {
        let folder = std::env::temp_dir().join("rust-hover-preview-word-window");
        std::fs::create_dir_all(&folder).expect("a folder to write the document into");
        let path = folder.join(name);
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

    /// The editor's window, made the way the app makes it and captured the way the app captures a
    /// window: off the screen, painted through its own window procedure, and read back as the
    /// pixels it put there. The document in it has been typed into first, so the picture is of a
    /// document being edited rather than of a file being shown.
    #[test]
    fn the_editor_window_draws_the_document_it_is_editing() {
        let path = a_document_of(
            "window.docx",
            "<w:p><w:r><w:rPr><w:b/></w:rPr><w:t>Notes on the works</w:t></w:r></w:p>\
             <w:p><w:r><w:t>The plain second line</w:t></w:r></w:p>",
        );

        let mut editor = WordEditor::open(&path).expect("the document");
        editor.move_caret(Motion::End);
        for character in " 2026".chars() {
            editor.type_character(character);
        }
        assert!(editor.dirty(), "the document has been typed into");
        EDITOR.with(|held| *held.borrow_mut() = Some(editor));

        let window = create_window(-4000, -4000, 640, 420, WS_POPUP).expect("a window of its own");
        unsafe {
            let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        }

        let (pixels, width, height) = window_pixels(window).expect("the window's own pixels");

        unsafe {
            let _ = DestroyWindow(window);
        }
        EDITOR.with(|held| *held.borrow_mut() = None);

        assert!(width > 0 && height > 0, "the window was captured at a size");
        // A capture that painted nothing is all black or all paper, and neither is a document.
        let (ink, paper) = ink_and_paper(&pixels);
        let total = pixels.len() / 4;
        assert!(
            ink > 200 && paper > total / 2,
            "the document was drawn in the window: {ink} inked pixels of {total}, {paper} of paper"
        );

        let mut rgba = Vec::with_capacity(pixels.len());
        for pixel in pixels.chunks_exact(4) {
            rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
        }
        let shots = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("preview-shots");
        std::fs::create_dir_all(&shots).expect("a folder to write the picture into");
        let shot = shots.join("word-editor-window.png");
        image::save_buffer(&shot, &rgba, width, height, image::ExtendedColorType::Rgba8)
            .expect("a picture of the window");
        println!("Word editor window: {width} by {height}, {}", shot.display());
    }

    /// **A document the editor would damage is one it does not open, and the file is left alone.**
    ///
    /// The save writes the body back from the model, so a table in the body is a table the save
    /// would lose. Refusing it is the whole of the safe answer, and the file on disk is the proof:
    /// not one byte of it changes.
    #[test]
    fn a_document_with_a_table_is_refused_and_left_as_it_was() {
        let path = a_document_of(
            "refused.docx",
            "<w:p><w:r><w:t>Before the table</w:t></w:r></w:p>\
             <w:tbl><w:tr><w:tc><w:p><w:r><w:t>a cell</w:t></w:r></w:p></w:tc></w:tr></w:tbl>",
        );
        let before = std::fs::read(&path).expect("the package as it was written");

        assert!(
            WordEditor::open(&path).is_none(),
            "a table is not something this editor carries"
        );
        assert_eq!(
            crate::readers::docx_text::refusal(&path),
            Some("a table"),
            "and the reason is the one the window says out loud"
        );
        assert_eq!(
            std::fs::read(&path).expect("the package after the refusal"),
            before,
            "the document was not written to"
        );
    }
}

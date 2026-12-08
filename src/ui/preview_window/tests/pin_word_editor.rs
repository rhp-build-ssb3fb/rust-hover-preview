//! The key that opens a Word document, and the window it opens.
//!
//! The two roads a hand takes to the editor are one road with two steps: `F2` on a pinned
//! `.docx` is the pin's own command (see `PinCommand::EditDocument`), and the command is answered
//! on the loop's tick, which is where the editor is asked for (see `pin_command_request`). These
//! tests walk both steps rather than either half: a key is given to the window procedure the app
//! answers keys in, the command it leaves is answered the way the loop answers one, and what is
//! looked at afterwards is the editor's own window — drawn, typed into, and written back into the
//! file the pin was standing on.

use super::*;
use std::io::Write;
use windows::core::w;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, IsWindow, PostMessageW, SendMessageW, WINDOW_EX_STYLE, WM_CHAR,
    WM_CLOSE, WM_KEYDOWN, WS_POPUP,
};

const NOWHERE: i32 = -32000;

/// A folder of this test's own, so that the document written back is one no other test wrote.
fn a_folder(name: &str) -> std::path::PathBuf {
    let folder = std::env::temp_dir().join(format!("rust-hover-preview-pin-word-{name}"));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).expect("a folder to write the document into");
    folder
}

/// A `.docx` of the plainest kind: the body given, and the two parts every package needs.
fn a_word_document(at: &std::path::Path, body: &str) {
    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n\
         <w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\
         <w:body>{body}</w:body></w:document>"
    );
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mut writer = zip::ZipWriter::new(std::fs::File::create(at).expect("a package"));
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
}

/// A window of the test's own, opened where no display is: the pin's window stands for nothing but
/// the handle a key is delivered to (see `window_proc`).
fn a_window_of_the_tests_own() -> HWND {
    unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            w!(""),
            WS_POPUP,
            NOWHERE,
            NOWHERE,
            320,
            240,
            None,
            None,
            None,
            None,
        )
        .expect("a window of the test's own")
    }
}

/// The editor's window, once the thread that opens it has made one.
fn the_editor_window() -> HWND {
    for _ in 0..240 {
        if let Some(hwnd) = word_window::the_window_open_for_a_test() {
            return hwnd;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("the editor was never opened");
}

/// Wait until no document is open, which is what the next test needs before it asks for one: one
/// document at a time is the whole of what the editor allows (see `word_window::open`).
fn wait_until_no_document_is_open() {
    for _ in 0..240 {
        if !word_window::an_editor_is_open() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("the editor never closed");
}

/// `F2` given to a pin standing on `path`, the command it leaves answered on the tick, and the
/// window that answer opened.
fn an_editor_opened_by_f2(path: &std::path::Path) -> HWND {
    assert!(
        !word_window::an_editor_is_open(),
        "no document is open before the key is pressed"
    );
    stand_pin(Some(PinnedPreview {
        path: path.to_path_buf(),
        ..PinnedPreview::for_test()
    }));

    // The key is the pin's command before it is the window's answer: a key the pin does not name
    // is a key nothing opens an editor with.
    assert_eq!(
        pinned_key_message_command(WM_KEYDOWN, VK_F2.0 as i32, 0, false),
        Some(PinCommand::EditDocument),
        "F2 is one of the pin's own commands"
    );

    let pin = a_window_of_the_tests_own();
    let mut request = None;
    let mut wait = None;
    let mut audio_started = None;
    let mut audio_start_offset = 0.0f64;
    let mut audio_paused = None;
    unsafe {
        // The key the app answers keys in is given the message Explorer would give it.
        window_proc(pin, WM_KEYDOWN, WPARAM(VK_F2.0 as usize), LPARAM(0));

        // A key is a command left for the loop rather than an act of the window's, and the loop's
        // tick is where a command is answered (see `pin_command_request`).
        let _ = pin_command_request(
            pin,
            &mut request,
            &mut wait,
            &mut audio_started,
            &mut audio_start_offset,
            &mut audio_paused,
            false,
            None,
        );

        let _ = DestroyWindow(pin);
    }

    the_editor_window()
}

/// Close the editor's window the way its own cross does, and wait for the thread behind it.
fn close_the_editor(hwnd: HWND) {
    unsafe {
        let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
    }
    for _ in 0..240 {
        if unsafe { !IsWindow(hwnd).as_bool() } {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    wait_until_no_document_is_open();
    stand_pin(None);
}

/// **`F2` on a pinned Word document opens the app's own editor on that document**, and the window
/// it opens is drawn rather than empty.
///
/// The document is one the pin is standing on and not one the editor was handed: the path comes
/// out of the pin's own state, which is the file a press in Explorer put there.
#[test]
fn f2_on_a_pinned_word_document_opens_the_editor_on_it() {
    let _room = the_room_to_itself();

    let folder = a_folder("f2");
    let path = folder.join("pinned.docx");
    a_word_document(
        &path,
        "<w:p><w:r><w:rPr><w:b/></w:rPr><w:t>Pinned notes</w:t></w:r></w:p>\
         <w:p><w:r><w:t>and a second line of them</w:t></w:r></w:p>",
    );

    let editor = an_editor_opened_by_f2(&path);

    let (pixels, width, height) = crate::ui::preview_window::capture_probe::window_pixels(editor)
        .expect("the editor's own pixels");
    assert!(width > 0 && height > 0, "the editor was captured at a size");
    let (ink, paper) = crate::ui::preview_window::capture_probe::ink_and_paper(&pixels);
    let total = pixels.len() / 4;
    assert!(
        ink > 200 && paper > total / 2,
        "the document was drawn in the window the key opened: {ink} inked pixels of {total}, \
         {paper} of paper"
    );

    let mut rgba = Vec::with_capacity(pixels.len());
    for pixel in pixels.chunks_exact(4) {
        rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
    }
    let shots = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("preview-shots");
    std::fs::create_dir_all(&shots).expect("a folder to write the picture into");
    let shot = shots.join("word-editor-from-pin.png");
    image::save_buffer(&shot, &rgba, width, height, image::ExtendedColorType::Rgba8)
        .expect("a picture of the window the key opened");
    println!("Word editor opened by F2: {width} by {height}, {}", shot.display());

    close_the_editor(editor);
}

/// **A document typed into in that window is written back into the file the pin was standing on.**
///
/// The characters are the window's own `WM_CHAR`, and the save is the chord Windows translates
/// `Ctrl`+`S` into (see the window's own answer to it). What is read back afterwards is the
/// package on disk, parsed by the same reader that opened it: the text is in the file, and the
/// bold run the document came with is still bold.
#[test]
fn typing_in_the_editor_the_key_opened_writes_the_file_back() {
    let _room = the_room_to_itself();

    let folder = a_folder("typing");
    let path = folder.join("pinned.docx");
    a_word_document(
        &path,
        "<w:p><w:r><w:rPr><w:b/></w:rPr><w:t>Pinned notes</w:t></w:r></w:p>\
         <w:p><w:r><w:t>and a second line of them</w:t></w:r></w:p>",
    );

    let editor = an_editor_opened_by_f2(&path);

    for character in " typed".chars() {
        unsafe {
            let _ = SendMessageW(editor, WM_CHAR, WPARAM(character as usize), LPARAM(0));
        }
    }
    unsafe {
        // `Ctrl`+`S` as a character: the same message Windows sends for the chord.
        let _ = SendMessageW(editor, WM_CHAR, WPARAM(0x13), LPARAM(0));
    }

    let document = crate::readers::docx_text::read(&path).expect("the document as it was written");
    let first = document
        .paragraphs
        .first()
        .map(|paragraph| paragraph.text())
        .unwrap_or_default();
    assert!(
        first.contains("typed"),
        "what was typed is in the file: {first:?}"
    );
    assert!(
        first.contains("Pinned notes"),
        "and what the document said is still there: {first:?}"
    );
    assert!(
        document.paragraphs.first().is_some_and(|paragraph| {
            paragraph.runs.iter().any(|run| run.bold && run.text.contains("Pinned notes"))
        }),
        "the bold run came through the edit: {document:?}"
    );
    assert_eq!(
        document.paragraphs.len(),
        2,
        "and the second paragraph is still the second paragraph"
    );

    close_the_editor(editor);
}

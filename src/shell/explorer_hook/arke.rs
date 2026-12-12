//! Arke's own interface: the folder a window is showing, asked of Arke rather than guessed out of
//! its window.
//!
//! Arke (github.com/Koimsurai/Arke) draws its listing with GPUI and registers the window class
//! `ArkeWindow`. Its rows *are* readable through UI Automation — a row carries its name, type, size
//! and date as one string — but the folder is not: the path bar is a row of links whose names are
//! folder names with no drive among them, and the window's title is not a path. Joining a row's name
//! onto a folder nothing supplied is the one thing `other_manager` refuses to do, so every hover in
//! Arke used to end at "no folder could be read from the window".
//!
//! What Arke does supply is a documented integration API (`docs/integration.md` in its repository):
//! one JSON request, answered by the running Arke, that lists every window with its tabs and panes
//! and the location each pane is showing. This module asks it — `arke.exe --api -`, the request on
//! standard input and one line of JSON on standard output, through the single-instance pipe — and
//! reads the active pane's folder out of the answer.
//!
//! **Nothing here is a hover's cost.** A hover asks once per folder: the answer is kept per window
//! for `THE_ANSWER_IS_KEPT_FOR`, and a query is given `THE_API_ANSWERS_IN` on a thread of its own, so
//! a program that stops answering costs one abandoned thread and a pause, never a stalled loop. A
//! query that does not come back is not asked again for `THE_RESPITE_AFTER_A_Silence` — an Arke that
//! is hung would otherwise be started once per tick.
//!
//! **The API is version 1 and additive**, and its absence is answered with `None` on every road
//! here: an older Arke, one that is not running, or one running elevated while this app is not
//! leaves the hover unanswered exactly as it was before this module existed, and the window's title
//! and fields are still tried after it.

use super::*;
use std::collections::HashMap;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};

/// How long one query is given before the answer is treated as absent.
///
/// The call is a pipe message to a running program plus the start of `arke.exe`, which is what makes
/// it tens of milliseconds rather than none. A folder change pays it once.
const THE_API_ANSWERS_IN: Duration = Duration::from_millis(400);

/// How long an answer stands for the window it was read from. A folder change inside a second is
/// read on the next probe, which is the same delay the rest of this hook keeps for a place.
const THE_ANSWER_IS_KEPT_FOR: Duration = Duration::from_millis(1500);

/// How long a window that did not answer is left alone. Without it a program that stopped answering
/// would be started once per tick, which is the one way this module could cost more than the hover it
/// serves.
const THE_RESPITE_AFTER_A_SILENCE: Duration = Duration::from_secs(5);

/// `CREATE_NO_WINDOW`: the query is a console program started from a windowed one, and a console
/// flashing on a hover is the app doing something the user did not ask for.
const NO_CONSOLE_WINDOW: u32 = 0x0800_0000;

/// The request this module makes: every window, its tabs and panes, and where each pane is. The
/// selection is left out — it can run to megabytes — except where a pane is a search, where it is the
/// one field that names the item under the pointer (see `the_item_arke_has_under_the_pointer`).
const THE_STATE_REQUEST: &str = "{\"v\":1,\"cmd\":\"state\",\"selection\":false}";
const THE_STATE_WITH_SELECTION: &str = "{\"v\":1,\"cmd\":\"state\"}";

/// What the last answer said about one window: the kind of place its active pane shows, and the
/// folder when that kind is a folder.
#[derive(Clone)]
struct ThePlace {
    read_at: Instant,
    kind: Option<String>,
    folder: Option<PathBuf>,
}

/// The folder an Arke window is showing, or nothing where the window is not Arke's, the API did not
/// answer, or the pane is showing something that is not a folder (Home, the Recycle Bin, a search).
pub(super) fn the_folder_arke_shows(frame: HWND) -> Option<PathBuf> {
    the_place(frame).and_then(|place| place.folder)
}

/// The item under the pointer in a **search** pane, which is the one place Arke answers with the
/// file itself: its `selection` is the result under the cursor, as a full path. A folder pane answers
/// its selected items instead, which is not what a hover is about, so this is asked only where the
/// answer above said the pane is a search.
pub(super) fn the_item_arke_has_under_the_pointer(frame: HWND) -> Option<PathBuf> {
    if the_place(frame).and_then(|place| place.kind).as_deref() != Some("search") {
        return None;
    }
    let key = frame.0 as isize;
    if let Some(kept) = kept_under_the_pointer(key) {
        return kept;
    }
    let exe = the_image_path_of(frame)?;
    let answer = ask(&exe, THE_STATE_WITH_SELECTION)
        .as_deref()
        .and_then(|json| the_selection_of(json, key));
    remember_under_the_pointer(key, answer.clone());
    answer
}

/// The place an Arke window is showing, kept for `THE_ANSWER_IS_KEPT_FOR` and read again when it has
/// gone stale. A window that is not Arke's answers nothing at all.
fn the_place(frame: HWND) -> Option<ThePlace> {
    if !is_arke(frame) {
        return None;
    }
    let key = frame.0 as isize;
    if let Some(kept) = kept_place(key) {
        return Some(kept);
    }
    let exe = the_image_path_of(frame)?;
    let answer = ask(&exe, THE_STATE_REQUEST);
    let place = match answer {
        Some(json) => the_place_in(&json, key),
        // No answer: the window is left alone for the respite, and the hover goes on to the title
        // and the fields exactly as it did before this module existed.
        None => None,
    };
    remember_place(key, place.clone());
    place
}

/// The place the answer names for the window with handle `key`, or for the window used last when the
/// handle is not in it: `windows` are in Z-order, so the first active one is the one the user is in.
fn the_place_in(json: &str, key: isize) -> Option<ThePlace> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let windows = value.get("windows")?.as_array()?;
    let window = windows
        .iter()
        .find(|window| handle_of(window) == Some(key))
        .or_else(|| windows.iter().find(|window| is_true(window, "active")))?;
    let tab = the_active(window.get("tabs")?.as_array()?)?;
    let pane = the_active(tab.get("panes")?.as_array()?)?;
    let location = pane.get("location")?;
    let kind = location
        .get("kind")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let folder = location
        .get("path")
        .and_then(serde_json::Value::as_str)
        .map(PathBuf::from)
        .filter(|path| path.is_dir());
    Some(ThePlace {
        read_at: Instant::now(),
        kind,
        folder,
    })
}

/// The first entry of `entries` that is marked active, or the first entry when none is.
fn the_active(entries: &[serde_json::Value]) -> Option<&serde_json::Value> {
    entries
        .iter()
        .find(|entry| is_true(entry, "active"))
        .or_else(|| entries.first())
}

fn is_true(value: &serde_json::Value, field: &str) -> bool {
    value.get(field).and_then(serde_json::Value::as_bool) == Some(true)
}

/// The window handle a `state` reply names, read out of its hex string (`"0x1A2B3C"`).
fn handle_of(window: &serde_json::Value) -> Option<isize> {
    let text = window.get("hwnd").and_then(serde_json::Value::as_str)?;
    let digits = text
        .trim()
        .strip_prefix("0x")
        .or_else(|| text.trim().strip_prefix("0X"))
        .unwrap_or_else(|| text.trim());
    isize::from_str_radix(digits, 16).ok()
}

/// The item a search pane says is under the pointer: its `selection`, as a full path.
fn the_selection_of(json: &str, key: isize) -> Option<PathBuf> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let windows = value.get("windows")?.as_array()?;
    let window = windows
        .iter()
        .find(|window| handle_of(window) == Some(key))
        .or_else(|| windows.iter().find(|window| is_true(window, "active")))?;
    let tab = the_active(window.get("tabs")?.as_array()?)?;
    let pane = the_active(tab.get("panes")?.as_array()?)?;
    pane.get("selection")?
        .as_array()?
        .first()?
        .as_str()
        .map(PathBuf::from)
        .filter(|path| path.exists())
}

/// Whether a window is one of Arke's own frames. The class is matched whole, so a popup
/// (`ArkeWindow.Popup`) is not the frame.
fn is_arke(frame: HWND) -> bool {
    if frame.is_invalid() {
        return false;
    }
    let mut class = [0u16; 64];
    // Safety: the buffer is this call's own and its length is handed over with it.
    let length = unsafe { GetClassNameW(frame, &mut class) };
    if length <= 0 {
        return false;
    }
    let class = &class[..length as usize];
    let wanted = b"arkewindow";
    class.len() == wanted.len()
        && class
            .iter()
            .zip(wanted)
            .all(|(found, wanted)| *found < 0x80 && (*found as u8).eq_ignore_ascii_case(wanted))
}

/// The program behind a window, as the path the desktop knows it by: what has to be started to ask
/// Arke its own question, and the answer to a window that is not Arke's at all.
fn the_image_path_of(frame: HWND) -> Option<PathBuf> {
    let mut pid = 0u32;
    // Safety: asks the desktop for the process of a handle it gave out; dereferences nothing.
    unsafe { GetWindowThreadProcessId(frame, Some(&mut pid)) };
    if pid == 0 {
        return None;
    }
    let mut name = [0u16; 1024];
    let mut length = name.len() as u32;
    // Safety: the buffer is this call's own and its length is handed over with it; a process that
    // cannot be opened answers `None` rather than a path.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let asked = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(name.as_mut_ptr()),
            &mut length,
        );
        let _ = CloseHandle(process);
        asked.ok()?;
    }
    Some(PathBuf::from(String::from_utf16_lossy(
        &name[..length as usize],
    )))
}

/// One query, given `THE_API_ANSWERS_IN` on a thread of its own so a program that stopped answering
/// holds up nothing here. A reply that does not come back in time is `None`, and the window is left
/// alone for `THE_RESPITE_AFTER_A_SILENCE` (see `kept_place`).
fn ask(exe: &Path, request: &str) -> Option<String> {
    if in_respite(exe) {
        return None;
    }
    let key = exe_key(exe);
    let (sender, receiver) = mpsc::channel();
    let exe = exe.to_path_buf();
    let request = request.to_string();
    let started = std::thread::Builder::new()
        .name("arke-api".to_string())
        .spawn(move || {
            let _ = sender.send(run_the_query(&exe, &request));
        });
    if started.is_err() {
        return None;
    }
    match receiver.recv_timeout(THE_API_ANSWERS_IN) {
        Ok(answer) => {
            if answer.is_none() {
                note_a_silence(key);
            }
            answer
        }
        Err(_) => {
            note_a_silence(key);
            None
        }
    }
}

/// `arke.exe --api -`: the request on standard input, one line of JSON on standard output. The
/// program is started with no console of its own, and its stderr is dropped: what a version that
/// does not read the request says is not an answer to anything here.
fn run_the_query(exe: &Path, request: &str) -> Option<String> {
    let mut child = Command::new(exe)
        .arg("--api")
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(NO_CONSOLE_WINDOW)
        .spawn()
        .ok()?;
    {
        let mut stdin = child.stdin.take()?;
        stdin.write_all(request.as_bytes()).ok()?;
        stdin.write_all(b"\n").ok()?;
    }
    let answer = child.wait_with_output().ok()?;
    if !answer.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&answer.stdout).trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn exe_key(exe: &Path) -> String {
    exe.to_string_lossy().to_ascii_lowercase()
}

/// The answers kept for the windows that have been read, and the programs that have not answered.
///
/// One lock for both rather than two: they are written by the same query and read by the same tick,
/// and the maps are small enough that one lock is the cheaper arrangement.
struct TheKept {
    places: HashMap<isize, ThePlace>,
    under_the_pointer: HashMap<isize, (Instant, Option<PathBuf>)>,
    silent: HashMap<String, Instant>,
}

static THE_KEPT: Lazy<Mutex<TheKept>> = Lazy::new(|| {
    Mutex::new(TheKept {
        places: HashMap::new(),
        under_the_pointer: HashMap::new(),
        silent: HashMap::new(),
    })
});

fn kept_place(key: isize) -> Option<ThePlace> {
    let kept = THE_KEPT.lock().ok()?;
    let place = kept.places.get(&key)?;
    (place.read_at.elapsed() < THE_ANSWER_IS_KEPT_FOR).then(|| place.clone())
}

fn remember_place(key: isize, place: Option<ThePlace>) {
    let Ok(mut kept) = THE_KEPT.lock() else {
        return;
    };
    if kept.places.len() >= 64 {
        kept.places.clear();
    }
    match place {
        Some(place) => {
            kept.places.insert(key, place);
        }
        // Nothing is kept for a window that answered nothing: the next probe asks again, and the
        // respite below is what keeps that from being once a tick.
        None => {
            kept.places.remove(&key);
        }
    }
}

fn kept_under_the_pointer(key: isize) -> Option<Option<PathBuf>> {
    let kept = THE_KEPT.lock().ok()?;
    let (read_at, answer) = kept.under_the_pointer.get(&key)?;
    (read_at.elapsed() < THE_ANSWER_IS_KEPT_FOR).then(|| answer.clone())
}

fn remember_under_the_pointer(key: isize, answer: Option<PathBuf>) {
    let Ok(mut kept) = THE_KEPT.lock() else {
        return;
    };
    if kept.under_the_pointer.len() >= 64 {
        kept.under_the_pointer.clear();
    }
    kept.under_the_pointer.insert(key, (Instant::now(), answer));
}

fn in_respite(exe: &Path) -> bool {
    let Ok(kept) = THE_KEPT.lock() else {
        return false;
    };
    kept.silent
        .get(&exe_key(exe))
        .is_some_and(|at| at.elapsed() < THE_RESPITE_AFTER_A_SILENCE)
}

fn note_a_silence(key: String) {
    let Ok(mut kept) = THE_KEPT.lock() else {
        return;
    };
    if kept.silent.len() >= 32 {
        kept.silent.clear();
    }
    kept.silent.insert(key, Instant::now());
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE_WINDOW: &str = r#"{"v":1,"windows":[{"hwnd":"0x1A2B3C","active":true,"tabs":[
        {"active":false,"panes":[{"active":true,"location":{"kind":"folder","path":"E:\\Backup"}}]},
        {"active":true,"panes":[
            {"active":false,"location":{"kind":"folder","path":"E:\\Other"}},
            {"active":true,"location":{"kind":"folder","path":"E:\\Work"}}]}]}]}"#;

    #[test]
    fn a_folder_is_read_from_the_active_pane_of_the_active_tab() {
        let here = std::env::temp_dir();
        let json = format!(
            r#"{{"v":1,"windows":[{{"hwnd":"0x1A2B3C","active":true,"tabs":[
                {{"active":false,"panes":[{{"active":true,"location":{{"kind":"folder","path":"{}"}}}}]}},
                {{"active":true,"panes":[
                    {{"active":false,"location":{{"kind":"folder","path":"{}"}}}},
                    {{"active":true,"location":{{"kind":"folder","path":"{}"}}}}]}}]}}]}}"#,
            here.display(),
            here.join("other").display(),
            here.display()
        );
        let place = the_place_in(&json, 0x1A2B3C).expect("a place");
        assert_eq!(place.kind.as_deref(), Some("folder"));
        assert_eq!(place.folder.as_deref(), Some(here.as_path()));
    }

    #[test]
    fn a_handle_names_its_own_window_rather_than_the_one_used_last() {
        let json = r#"{"v":1,"windows":[
            {"hwnd":"0xAA","active":true,"tabs":[{"active":true,"panes":[{"active":true,"location":{"kind":"home"}}]}]},
            {"hwnd":"0xBB","active":false,"tabs":[{"active":true,"panes":[{"active":true,"location":{"kind":"search","query":"x"}}]}]}]}"#;
        let first = the_place_in(json, 0xAA).expect("the first window");
        assert_eq!(first.kind.as_deref(), Some("home"));
        let second = the_place_in(json, 0xBB).expect("the second window");
        assert_eq!(second.kind.as_deref(), Some("search"));
        assert!(second.folder.is_none());
    }

    #[test]
    fn a_window_that_is_not_named_falls_back_to_the_one_used_last() {
        let place = the_place_in(ONE_WINDOW, 0x999999).expect("the active window");
        assert_eq!(place.kind.as_deref(), Some("folder"));
    }

    #[test]
    fn a_handle_is_read_out_of_its_hex_string() {
        let window: serde_json::Value =
            serde_json::from_str(r#"{"hwnd":"0x1A2B3C"}"#).expect("json");
        assert_eq!(handle_of(&window), Some(0x1A2B3C));
        let bare: serde_json::Value = serde_json::from_str(r#"{"hwnd":"FF"}"#).expect("json");
        assert_eq!(handle_of(&bare), Some(0xFF));
        let none: serde_json::Value = serde_json::from_str(r#"{}"#).expect("json");
        assert_eq!(handle_of(&none), None);
    }

    #[test]
    fn a_search_names_the_item_under_the_pointer() {
        let here = std::env::temp_dir().join("rhp-arke-selection.txt");
        let _ = std::fs::write(&here, b"x");
        let json = format!(
            r#"{{"v":1,"windows":[{{"hwnd":"0x10","active":true,"tabs":[{{"active":true,"panes":[
                {{"active":true,"location":{{"kind":"search","query":"x"}},"selection":["{}"]}}]}}]}}]}}"#,
            here.display().to_string().replace('\\', "\\\\")
        );
        assert_eq!(the_selection_of(&json, 0x10), Some(here.clone()));
        let _ = std::fs::remove_file(&here);
    }

    #[test]
    fn a_reply_that_is_not_json_answers_nothing() {
        assert!(the_place_in("not json", 1).is_none());
        assert!(the_selection_of("not json", 1).is_none());
        assert!(the_place_in(r#"{"v":1}"#, 1).is_none());
    }

    #[test]
    fn the_request_is_the_documented_one() {
        assert_eq!(
            THE_STATE_REQUEST,
            "{\"v\":1,\"cmd\":\"state\",\"selection\":false}"
        );
    }
}

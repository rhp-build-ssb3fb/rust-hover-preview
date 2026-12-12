//! File managers that are not Explorer, Everything or Q-Dir: the hovered row is read through UI
//! Automation, and the folder it sits in is read from the window.
//!
//! **No manager is assumed to give a path.** A row of such a program reports a display name (Arke
//! reports `name, type, size, date` as the one name), and the folder is the window's own: an address
//! field's text, a breadcrumb of links, or a title that is a folder. The answer is a file only where
//! the file is there to vouch for it (`normalize_media_path` reads its own entry), so a manager that
//! tells this reader nothing leaves the hover unanswered and Explorer's road is never touched.
//!
//! The managers it is tried on are the classes in `window_classes::other_manager_class_matches`;
//! adding one is adding its window class there.

use windows::Win32::UI::Accessibility::UIA_HyperlinkControlTypeId;
use windows::Win32::UI::WindowsAndMessaging::GetWindowTextW;

use super::*;

/// A line in `%TEMP%\\rhp-other-manager.log`, so a hover that is not answered says where it stopped. The same line twice
/// in a row is written once, and the file stops growing at 256 KB. Never fails.
pub(super) fn other_log(line: &str) {
    use std::io::Write;
    use std::sync::Mutex;
    static LAST: Mutex<String> = Mutex::new(String::new());
    if let Ok(mut last) = LAST.lock() {
        if *last == line {
            return;
        }
        *last = line.to_string();
    }
    let path = std::env::temp_dir().join("rhp-other-manager.log");
    if std::fs::metadata(&path)
        .map(|m| m.len() > 256 * 1024)
        .unwrap_or(false)
    {
        return;
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() % 86400)
            .unwrap_or(0);
        let _ = writeln!(
            file,
            "{:02}:{:02}:{:02} {}",
            secs / 3600,
            secs / 60 % 60,
            secs % 60,
            line
        );
    }
}

/// The programs the user has named as file managers: one executable name per line, in
/// `other-managers.txt` beside `config.ini` (`xyplorer.exe`, `doublecmd.exe`, one per line).
///
/// **A name here is a window to ask, not a manager known to work.** What is asked of it is the reader
/// the classes in `window_classes` get: a UI Automation hit-test at the pointer, the row's own name, and
/// the folder the window shows. A program that answers none of that is unanswered exactly as it was
/// before it was named. The file is read at most once a second, so an edit is taken without a restart,
/// and a file that is missing or unreadable names nothing.
pub(super) fn listed_manager_exes() -> Vec<String> {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    static CACHE: Mutex<Option<(Instant, Vec<String>)>> = Mutex::new(None);

    let now = Instant::now();
    if let Ok(cache) = CACHE.lock() {
        if let Some((read_at, exes)) = cache.as_ref() {
            if now.duration_since(*read_at) < Duration::from_secs(1) {
                return exes.clone();
            }
        }
    }

    let mut exes = Vec::new();
    if let Some(path) = crate::config::config::AppConfig::config_path()
        .map(|path| path.with_file_name("other-managers.txt"))
    {
        if let Ok(text) = std::fs::read_to_string(&path) {
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                    continue;
                }
                exes.push(line.to_string());
            }
        }
    }

    if let Ok(mut cache) = CACHE.lock() {
        *cache = Some((now, exes.clone()));
    }
    exes
}

/// Whether the program behind `frame` is one the user named in `other-managers.txt` (see
/// `listed_manager_exes`), memoized per frame for a second: a hover asks this on every tick, and the
/// desktop is not asked about the same window twice for an answer that cannot have changed.
pub(super) fn a_listed_manager_is_previewed(frame: HWND) -> bool {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    static MEMO: Mutex<Option<std::collections::HashMap<isize, (bool, Instant)>>> =
        Mutex::new(None);

    let exes = listed_manager_exes();
    if exes.is_empty() || frame.is_invalid() {
        return false;
    }

    let key = frame.0 as isize;
    let now = Instant::now();
    if let Ok(memo) = MEMO.lock() {
        if let Some((answer, at)) = memo.as_ref().and_then(|answers| answers.get(&key)) {
            if now.duration_since(*at) < Duration::from_secs(1) {
                return *answer;
            }
        }
    }

    let answer = the_image_name_of(frame)
        .is_some_and(|name| exes.iter().any(|exe| exe.eq_ignore_ascii_case(&name)));

    if let Ok(mut memo) = MEMO.lock() {
        let answers = memo.get_or_insert_with(Default::default);
        if answers.len() >= 256 {
            answers.clear();
        }
        answers.insert(key, (answer, now));
    }
    answer
}

/// The file name of the program behind a window, or `None` where the desktop will not say â a process
/// this app may not ask about, or one already gone.
fn the_image_name_of(frame: HWND) -> Option<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

    let mut pid = 0u32;
    // Safety: asks the desktop for the process of a handle it gave out; dereferences nothing.
    unsafe { GetWindowThreadProcessId(frame, Some(&mut pid)) };
    if pid == 0 {
        return None;
    }

    let mut name = [0u16; 260];
    let mut length = name.len() as u32;
    // Safety: the buffer is this call's own and its length is handed over with it; a process that
    // cannot be opened answers `None` rather than a name.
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

    let path = String::from_utf16_lossy(&name[..length as usize]);
    Some(path.rsplit(['\\', '/']).next().unwrap_or(&path).to_string())
}

/// How many link or edit elements of a window are read before the walk is given up on.
const THE_MOST_ELEMENTS_READ: i32 = 64;

/// The folder a window is showing, memoized per frame for `FOLDER_PROBE_MS` (see `dialog_folder`).
pub(super) fn other_manager_folder(resolver: &mut ItemResolver, frame: isize) -> Option<PathBuf> {
    let frame_window = HWND(frame as *mut core::ffi::c_void);
    if frame_window.is_invalid() {
        return None;
    }

    let kept = resolver
        .other_manager_folder
        .as_ref()
        .filter(|memo| {
            memo.frame == frame && memo.read_at.elapsed() < Duration::from_millis(FOLDER_PROBE_MS)
        })
        .map(|memo| memo.answer.clone());
    if let Some(answer) = kept {
        return answer;
    }

    let answer = read_folder(resolver, frame_window);
    resolver.other_manager_folder = Some(DialogFolderMemo {
        frame,
        answer: answer.clone(),
        read_at: Instant::now(),
    });

    answer
}

fn read_folder(resolver: &ItemResolver, frame: HWND) -> Option<PathBuf> {
    // **Arke is asked its own question first**, because it is the one manager here that will name
    // the folder it is showing rather than leave it to be guessed out of its window: its path bar is
    // a row of links with no drive in them, and its title is not a path, so the three roads below
    // all answer nothing for it (see `arke`).
    let answer = super::arke::the_folder_arke_shows(frame)
        .or_else(|| folder_from_the_learned_field(resolver, frame))
        .or_else(|| folder_from_the_title(frame))
        .or_else(|| folder_from_fields(resolver, frame))
        .or_else(|| folder_from_crumbs(resolver, frame));
    other_log(&format!(
        "folder of frame {:?} -> {}",
        frame.0,
        answer
            .as_deref()
            .map_or_else(|| "none".to_string(), |p| p.display().to_string())
    ));
    answer
}

/// A folder out of the window's title: the whole title, or any ` - ` separated piece of it, that
/// names a folder that is there.
fn folder_from_the_title(frame: HWND) -> Option<PathBuf> {
    let mut text = [0u16; 1024];
    let len = unsafe { GetWindowTextW(frame, &mut text) }.max(0) as usize;
    let title = String::from_utf16_lossy(&text[..len.min(text.len())]);
    folder_in_text(&title)
}

/// The folder a piece of text names, whole or as one of its ` - ` / ` | ` parts.
pub(super) fn folder_in_text(text: &str) -> Option<PathBuf> {
    let text = text.trim();
    let whole = std::iter::once(text);
    let parts = text.split(" - ").chain(text.split(" | "));
    whole
        .chain(parts)
        .map(|piece| {
            let piece = piece.trim();
            piece.strip_prefix("Address: ").unwrap_or(piece).trim()
        })
        .filter(|piece| is_valid_file_path(piece))
        .map(PathBuf::from)
        .find(|path| path.is_absolute() && path.is_dir())
}

/// A folder out of an address field: an edit element, or a link or text, whose value or name is a
/// folder that is there.
fn folder_from_fields(resolver: &ItemResolver, frame: HWND) -> Option<PathBuf> {
    let automation = resolver.automation.as_ref()?;
    let cache = resolver.cache.as_ref()?;
    unsafe {
        let root = automation.ElementFromHandle(frame).ok()?;
        let condition = automation
            .CreatePropertyCondition(
                UIA_ControlTypePropertyId,
                &VARIANT::from(UIA_EditControlTypeId.0),
            )
            .ok()?;
        let found = root
            .FindAllBuildCache(TreeScope_Subtree, &condition, cache)
            .ok()?;
        for index in 0..found.Length().unwrap_or(0).min(THE_MOST_ELEMENTS_READ) {
            let Ok(element) = found.GetElement(index) else {
                continue;
            };
            let texts = [element_value(&element), element_name(&element)];
            other_log(&format!(
                "edit field: value={:?} name={:?}",
                texts[0], texts[1]
            ));
            if let Some(path) = texts.iter().flatten().find_map(|text| folder_in_text(text)) {
                return Some(path);
            }
        }
    }
    None
}

/// The file that says which element of a program is its path: one line per program, the program's
/// executable name and the element's own key, separated by a tab.
///
/// A program whose path is drawn in a way nothing here recognises is taught once, by writing its line
/// by hand: `totalcmd64.exe<TAB>id:1001` reads the element whose AutomationId is `1001`, and
/// `dopus.exe<TAB>name:C:\Work` the element whose own name is that. It is the same shape as
/// `other-managers.txt` next door — a file beside `config.ini` rather than a row of the settings,
/// because what it holds is a fact about another program rather than a choice of this one.
const LEARNED_PATH_FIELDS: &str = "path-fields.txt";

/// The key a program's path element was taught under, read at most once a second.
fn learned_path_field(exe: &str) -> Option<String> {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    static CACHE: Mutex<Option<(Instant, Vec<(String, String)>)>> = Mutex::new(None);

    let now = Instant::now();
    if let Ok(cache) = CACHE.lock() {
        if let Some((read_at, lines)) = cache.as_ref() {
            if now.duration_since(*read_at) < Duration::from_secs(1) {
                return answer_for(lines, exe);
            }
        }
    }

    let mut lines = Vec::new();
    if let Some(path) = crate::config::config::AppConfig::config_path()
        .map(|path| path.with_file_name(LEARNED_PATH_FIELDS))
    {
        if let Ok(text) = std::fs::read_to_string(&path) {
            for line in text.lines() {
                let line = line.trim_end();
                if line.trim().is_empty() || line.starts_with('#') || line.starts_with(';') {
                    continue;
                }
                if let Some((program, key)) = line.split_once('\t') {
                    lines.push((program.trim().to_string(), key.trim().to_string()));
                }
            }
        }
    }

    let answer = answer_for(&lines, exe);
    if let Ok(mut cache) = CACHE.lock() {
        *cache = Some((now, lines));
    }
    answer
}

fn answer_for(lines: &[(String, String)], exe: &str) -> Option<String> {
    lines
        .iter()
        .find(|(program, _)| program.eq_ignore_ascii_case(exe))
        .map(|(_, key)| key.clone())
}

/// The folder the element a program was taught for names, read through the key `learned_path_field`
/// gives: `id:<automation id>` or `name:<the element's own name>`.
fn folder_from_the_learned_field(resolver: &ItemResolver, frame: HWND) -> Option<PathBuf> {
    let exe = the_image_name_of(frame)?;
    let key = learned_path_field(&exe)?;
    let (property, wanted) = if let Some(id) = key.strip_prefix("id:") {
        (UIA_AutomationIdPropertyId, id.to_string())
    } else if let Some(name) = key.strip_prefix("name:") {
        (UIA_NamePropertyId, name.to_string())
    } else {
        (UIA_AutomationIdPropertyId, key.clone())
    };
    let automation = resolver.automation.as_ref()?;
    let cache = resolver.cache.as_ref()?;
    unsafe {
        let root = automation.ElementFromHandle(frame).ok()?;
        let condition = automation
            .CreatePropertyCondition(property, &VARIANT::from(wanted.as_str()))
            .ok()?;
        let found = root
            .FindAllBuildCache(TreeScope_Subtree, &condition, cache)
            .ok()?;
        for index in 0..found.Length().unwrap_or(0).min(THE_MOST_ELEMENTS_READ) {
            let Ok(element) = found.GetElement(index) else {
                continue;
            };
            let texts = [element_value(&element), element_name(&element)];
            if let Some(path) = texts.iter().flatten().find_map(|text| folder_in_text(text)) {
                other_log(&format!(
                    "learned field {key:?} of {exe}: {}",
                    path.display()
                ));
                return Some(path);
            }
        }
    }
    None
}

/// A folder out of any **text** the window draws, for a manager that shows its path as a line of
/// its own rather than in an address field: a header, a status line, a page.
///
/// **It is the last route, and it is the one that has to be right**, because what it reads is a line
/// rather than the answer to a question about the item: a window with two panes shows two paths, and
/// the one that is not the pointer's would name another folder in which a file of the same name may
/// exist. So a line is only read when it can be the item's own — it spans most of the window
/// (`A_PATH_IS_WIDE`), its box covers the item's centre across, and it is drawn **above** the item,
/// which is where a path bar stands over its own listing and never over another pane's. Of the lines
/// that qualify the nearest above wins, and none qualifying answers nothing at all: no preview is
/// better than another folder's file of the same name.
fn folder_from_text(resolver: &ItemResolver, frame: HWND, item: RECT) -> Option<PathBuf> {
    let mut lines = folder_lines_of_a_control_type(resolver, frame, UIA_TextControlTypeId);
    lines.extend(folder_lines_of_a_control_type(
        resolver,
        frame,
        UIA_DocumentControlTypeId,
    ));
    let answer = the_line_over_the_item(item, &lines);
    if let Some(path) = answer.as_ref() {
        other_log(&format!(
            "text line above the item at {}: {}",
            item.top,
            path.display()
        ));
    }
    answer
}

/// How much of a window's width a line has to span to be read as a path.
const A_PATH_IS_WIDE: i32 = 40;

/// Every line of one control type that is wide enough to be a path, with the box it is drawn in.
fn folder_lines_of_a_control_type(
    resolver: &ItemResolver,
    frame: HWND,
    control_type: UIA_CONTROLTYPE_ID,
) -> Vec<(RECT, PathBuf)> {
    let mut lines = Vec::new();
    let (Some(automation), Some(cache)) = (resolver.automation.as_ref(), resolver.cache.as_ref())
    else {
        return lines;
    };
    let mut frame_rect = RECT::default();
    // Safety: the rectangle is this call's own and a handle the desktop gave out is asked about.
    if unsafe { GetWindowRect(frame, &mut frame_rect) }.is_err() {
        return lines;
    }
    let wide_enough = (frame_rect.right - frame_rect.left) * A_PATH_IS_WIDE / 100;
    unsafe {
        let Ok(root) = automation.ElementFromHandle(frame) else {
            return lines;
        };
        let Ok(condition) = automation
            .CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(control_type.0))
        else {
            return lines;
        };
        let Ok(found) = root.FindAllBuildCache(TreeScope_Subtree, &condition, cache) else {
            return lines;
        };
        for index in 0..found.Length().unwrap_or(0).min(THE_MOST_ELEMENTS_READ) {
            let Ok(element) = found.GetElement(index) else {
                continue;
            };
            let Some(bounds) = element_bounds(&element) else {
                continue;
            };
            if bounds.right - bounds.left < wide_enough {
                continue;
            }
            let texts = [element_value(&element), element_name(&element)];
            if let Some(path) = texts.iter().flatten().find_map(|text| folder_in_text(text)) {
                lines.push((bounds, path));
            }
        }
    }
    lines
}

/// The folder of the nearest line drawn above `item` whose box covers the item across, or nothing
/// where no line does. This is the whole of the rule that keeps a window with two panes from
/// answering with the other pane's folder (see `folder_from_text`).
fn the_line_over_the_item(item: RECT, lines: &[(RECT, PathBuf)]) -> Option<PathBuf> {
    let middle = (item.left + item.right) / 2;
    lines
        .iter()
        .filter(|(box_of, _)| {
            box_of.left <= middle && middle <= box_of.right && box_of.bottom <= item.top
        })
        .min_by_key(|(box_of, _)| item.top - box_of.bottom)
        .map(|(_, path)| path.clone())
}

/// A folder out of a breadcrumb: the link elements in the top part of the window, left to right,
/// joined onto the drive the first of them names. Anything that does not join into a folder that is
/// there (a hidden crumb, a localized name) answers nothing.
fn folder_from_crumbs(resolver: &ItemResolver, frame: HWND) -> Option<PathBuf> {
    let automation = resolver.automation.as_ref()?;
    let cache = resolver.cache.as_ref()?;
    let mut crumbs: Vec<(i32, i32, String)> = Vec::new();
    unsafe {
        let root = automation.ElementFromHandle(frame).ok()?;
        let condition = automation
            .CreatePropertyCondition(
                UIA_ControlTypePropertyId,
                &VARIANT::from(UIA_HyperlinkControlTypeId.0),
            )
            .ok()?;
        let found = root
            .FindAllBuildCache(TreeScope_Subtree, &condition, cache)
            .ok()?;
        for index in 0..found.Length().unwrap_or(0).min(THE_MOST_ELEMENTS_READ) {
            let Ok(element) = found.GetElement(index) else {
                continue;
            };
            let (Some(bounds), Some(name)) = (element_bounds(&element), element_name(&element))
            else {
                continue;
            };
            if bounds.right > bounds.left && !name.trim().is_empty() {
                crumbs.push((bounds.top, bounds.left, name.trim().to_string()));
            }
        }
    }

    // Every row of links is tried, topmost first, because the window may hold links above the path bar
    // (a title bar, a sidebar): the row that reads as a folder that is there is the answer.
    crumbs.sort();
    let mut rows: Vec<(i32, Vec<&str>)> = Vec::new();
    for (top, _, name) in &crumbs {
        let same_row = rows
            .last()
            .is_some_and(|(row_top, _)| (*top - *row_top).abs() <= 8);
        if same_row {
            if let Some((_, names)) = rows.last_mut() {
                names.push(name.as_str());
            }
        } else {
            rows.push((*top, vec![name.as_str()]));
        }
    }
    for (top, names) in &rows {
        other_log(&format!("link row at y={top}: {names:?}"));
    }
    rows.iter()
        .find_map(|(_, names)| folder_from_crumb_names(names))
}

/// The folder a row of crumb names stands for, where one of the leading names is a drive.
///
/// A crumb row may start with places that are not on the path (`This PC`, `Home`), so the path is
/// started at the first name that reads as a drive â `C:`, `C:\` or `Local Disk (C:)` â and every
/// name after it is a folder. The result is only an answer where it is a folder that is there.
pub(super) fn folder_from_crumb_names(names: &[&str]) -> Option<PathBuf> {
    let start = names.iter().position(|name| drive_of(name).is_some())?;
    let mut path = PathBuf::from(format!("{}\\", drive_of(names[start])?));
    for name in &names[start + 1..] {
        path.push(name.trim_matches(['\\', '/']));
    }
    path.is_dir().then_some(path)
}

/// The drive a crumb names: `C:` out of `C:`, `C:\` or a label that ends in `(C:)`.
fn drive_of(name: &str) -> Option<String> {
    let name = name.trim();
    let letter_of = |text: &str| {
        let mut chars = text.chars();
        let letter = chars.next().filter(char::is_ascii_alphabetic)?;
        (chars.next() == Some(':')).then(|| format!("{}:", letter.to_ascii_uppercase()))
    };
    let bare = name.trim_end_matches(['\\', '/']);
    if bare.chars().count() == 2 {
        return letter_of(bare);
    }
    let open = name.rfind('(')?;
    let inside = name.get(open + 1..)?.strip_suffix(')')?;
    (inside.chars().count() == 2)
        .then(|| letter_of(inside))
        .flatten()
}

/// The names a row's accessible name may stand for: the name up to each `, ` in it, shortest first,
/// because a row reads `name, type, size, date` and a file name may hold a comma itself.
pub(super) fn candidate_names(row: &str) -> Vec<&str> {
    let row = row.trim();
    let mut names: Vec<&str> = row
        .match_indices(", ")
        .map(|(at, _)| row[..at].trim())
        .filter(|name| !name.is_empty())
        .collect();
    names.push(row);
    names
}

/// The file the hovered row of another manager stands for, or nothing where nothing vouches for it.
pub(super) fn item_path(
    resolver: &mut ItemResolver,
    window: &ItemWindow,
    item: &HoveredItem,
) -> Option<PathBuf> {
    other_log(&format!("row name {:?}", item.name));
    if let Some(path) = resolve_media_path_from_text(&item.name) {
        other_log(&format!("row name is a path: {}", path.display()));
        return Some(path);
    }
    // **A search is the one place Arke names the file itself**: its selection in a search pane is
    // the result under the cursor, as a full path, so a row whose folder is a search needs no join
    // (see `arke`).
    if let Some(path) = super::arke::the_item_arke_has_under_the_pointer(HWND(
        window.frame as *mut core::ffi::c_void,
    )) {
        if let Some(path) = normalize_media_path(path) {
            other_log(&format!("arke search item: {}", path.display()));
            return Some(path);
        }
    }

    let name = item.name.trim();
    if name.is_empty() || is_container_name(name) {
        other_log("row name is empty or a container: no answer");
        return None;
    }

    let Some(folder) = other_manager_folder(resolver, window.frame).or_else(|| {
        folder_from_text(
            resolver,
            HWND(window.frame as *mut core::ffi::c_void),
            item.bounds,
        )
    }) else {
        other_log("no folder could be read from the window: no answer");
        return None;
    };
    let answer = candidate_names(name)
        .into_iter()
        .filter(|candidate| !folder.join(candidate).is_dir())
        .find_map(|candidate| normalize_media_path(folder.join(candidate)));

    other_log(&format!(
        "row {:?} in {} -> {}",
        name,
        folder.display(),
        answer.as_deref().map_or_else(
            || "no previewable file".to_string(),
            |p| p.display().to_string()
        )
    ));
    note_pin_click!(
        "other manager item  {}  in {}  -> {}",
        name,
        folder.display(),
        answer
            .as_deref()
            .map_or_else(|| "-".to_string(), |path| path.display().to_string()),
    );

    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_name_gives_its_candidates_shortest_first() {
        assert_eq!(
            candidate_names("a, b.txt, Text, 1 KB"),
            vec!["a", "a, b.txt", "a, b.txt, Text", "a, b.txt, Text, 1 KB"]
        );
        assert_eq!(candidate_names("plain.png"), vec!["plain.png"]);
    }

    #[test]
    fn a_drive_is_named_three_ways() {
        assert_eq!(drive_of("C:").as_deref(), Some("C:"));
        assert_eq!(drive_of("d:\\").as_deref(), Some("D:"));
        assert_eq!(drive_of("Local Disk (E:)").as_deref(), Some("E:"));
        assert_eq!(drive_of("Documents"), None);
    }
}

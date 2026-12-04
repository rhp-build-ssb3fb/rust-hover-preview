//! A hand on a row of a folder's page.
//!
//! A folder's preview is a list of what the folder holds, and a list is something a pointer is read
//! on: the row under the hand is the child the hand is on, and resting there for a moment shows that
//! file in the window the page was standing in. The page is remembered while its child is shown and
//! comes back when the hand leaves the window — the pointer is outside at that moment, so nothing
//! drills again until it comes back in and rests, which is what keeps the page and its child from
//! fighting over the same pixel.
//!
//! **One level only, and files only.** A folder row is a place to go rather than a file to show, and a
//! child of a child would be a walk with no way back out of it.
//!
//! Nothing here touches a window or loads anything: what it answers is the message the loop sends
//! itself, which is the same message the Explorer hook sends a hover with (see `PreviewMessage::Show`).

use super::*;
use crate::text::archive_preview;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long a hand rests on a row before the row's file is shown. A pointer crossing a page on its way
/// somewhere else is not asking for anything, and a page that swapped under a moving hand would be a
/// list nobody could read.
const DWELL: Duration = Duration::from_millis(400);

/// What a folder's page is doing under the hand, tick to tick.
#[derive(Default)]
pub(super) struct FolderHover {
    /// The row the hand is on, and since when: the dwell is measured from the tick the row first came
    /// under the hand rather than from the one it was last seen on.
    resting: Option<(String, Instant)>,
    /// The page a drill left behind, so it can be brought back when the hand leaves the window.
    page: Option<PathBuf>,
}

impl FolderHover {
    /// What the tick owes the window, if anything: a file to show in place of the page, or the page to
    /// put back.
    ///
    /// `window` is the preview window's own rectangle on screen and `cursor` is the pointer in the
    /// same coordinates, so what the page is asked for is the row the hand is actually over rather
    /// than one the layout only guessed at (see `archive_preview::entry_at`).
    pub(super) fn follow(
        &mut self,
        shown: Option<&Path>,
        kind: Option<MediaType>,
        cursor: Option<(i32, i32)>,
        window: Option<(i32, i32, i32, i32)>,
        dpi: u32,
        now: Instant,
    ) -> Option<PreviewMessage> {
        let inside = match (cursor, window) {
            (Some((x, y)), Some((left, top, right, bottom)))
                if x >= left && x < right && y >= top && y < bottom =>
            {
                Some((x, y, left, top, right, bottom))
            }
            _ => None,
        };

        // **A page with a hand on it.** Which row the hand is on is the page's own answer, because the
        // rows are the page's layout and nothing else knows where they fell.
        if kind == Some(MediaType::Folder) {
            let (Some(folder), Some((x, y, left, top, right, bottom))) = (shown, inside) else {
                self.resting = None;
                return None;
            };

            let row = archive_preview::entry_at(
                folder,
                y - top,
                (right - left).max(1) as u32,
                (bottom - top).max(1) as u32,
                dpi,
                current_archive_options(),
            );

            let Some((name, is_dir)) = row else {
                self.resting = None;
                return None;
            };
            if is_dir {
                self.resting = None;
                return None;
            }

            match &self.resting {
                Some((resting, since)) if resting == &name => {
                    if now.duration_since(*since) < DWELL {
                        return None;
                    }
                }
                _ => {
                    self.resting = Some((name, now));
                    return None;
                }
            }

            // The hand has rested on a file: the file is shown where the page stood, and the page is
            // kept so it can come back.
            self.resting = None;
            self.page = Some(folder.to_path_buf());
            return Some(PreviewMessage::Show(folder.join(&name), x, y, None));
        }

        // **And a child with the hand off the window.** The page goes back once, asked for from
        // outside the window, so the pointer that brought it back is not resting on a row when it
        // arrives.
        if let Some(page) = self.page.take_if(|_| inside.is_none()) {
            let (x, y) = cursor.unwrap_or((0, 0));
            return Some(PreviewMessage::Show(page, x, y, None));
        }

        None
    }
}

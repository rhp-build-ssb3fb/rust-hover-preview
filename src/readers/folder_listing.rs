//! What a folder holds, read the way an archive's table of contents is read.
//!
//! A folder has no format to probe and no member to extract: its own directory listing is the whole
//! of its table, and reading it is one `read_dir` under a cap. What comes back is the same
//! [`Listing`] an archive produces, which is the whole of why a folder is drawn by the archive page
//! with nothing of its own — the rows, the size column, the folders-first order and the header's
//! counts are that page's, and this module is only the read (see `text::archive_preview`).
//!
//! **Nothing is read below the top level.** A preview is something to glance at, and a folder whose
//! preview walked every folder under it would be a hover that reads a disk — so a subfolder is one
//! row saying what it is, and what is inside it is the next hover's business.
//!
//! The listing is remembered under the folder's own key in the cache an archive's table lives in,
//! because the page asks for its listing by path on both of its passes: the measure that sizes a
//! hover and the render that fills it (see `archive_listing::remember_engine_listing`).

use super::archive_listing::{self, ArchiveEntry, Listing};
use std::path::Path;

/// Entries one read takes before it stops counting. The page draws a hundred rows and says how many
/// are left, so this is a bound on the read rather than on the page: a folder of a hundred thousand
/// files is a folder whose listing says a hundred thousand, not one that reads them all.
const MAX_ENTRIES: usize = 5000;

/// Characters kept of one entry's name, which is the bound an archive's names are cut to as well.
const MAX_NAME_CHARS: usize = 300;

/// Read `path`'s own contents and hold the listing where the page will ask for it.
///
/// A folder that cannot be read at all — a permission the run does not have, a share that has gone
/// away — leaves the cache as it was and answers nothing, and the load that asked for it has no page
/// to draw, which is the same answer a file this app cannot read gives.
pub(crate) fn remember(path: &Path) {
    if let Some(listing) = listing(path) {
        archive_listing::remember_engine_listing(path, listing);
    }
}

/// The folder's own contents as a listing: one entry per child, and the folders' own sizes left at
/// nothing because a folder's size is the sum of a subtree this read never walks.
pub(crate) fn listing(path: &Path) -> Option<Listing> {
    let read = std::fs::read_dir(path).ok()?;

    let mut entries: Vec<ArchiveEntry> = Vec::new();
    let mut scan_capped = false;

    for child in read {
        if entries.len() >= MAX_ENTRIES {
            scan_capped = true;
            break;
        }

        // A child the read cannot name or classify is skipped rather than counted as a file of no
        // size: a row that says nothing is worse than a row that is not there.
        let Ok(child) = child else {
            continue;
        };
        let Ok(kind) = child.file_type() else {
            continue;
        };

        let name: String = child
            .file_name()
            .to_string_lossy()
            .chars()
            .take(MAX_NAME_CHARS)
            .collect();
        if name.is_empty() {
            continue;
        }

        let is_dir = kind.is_dir();
        // A link is neither read through nor measured: what it points at is not what this folder
        // holds, and following one is a read of another place entirely (see the module note).
        let size = if is_dir || kind.is_symlink() {
            0
        } else {
            child.metadata().map(|entry| entry.len()).unwrap_or(0)
        };

        entries.push(ArchiveEntry {
            name,
            size,
            packed: None,
            is_dir,
            encrypted: false,
        });
    }

    let total_size = entries
        .iter()
        .filter(|entry| !entry.is_dir)
        .map(|entry| entry.size)
        .sum();

    Some(Listing {
        entries,
        // A folder has no file of its own to weigh, and nothing here was compressed: the two totals
        // the archive page can speak of are the entries' own, and the packed one it is not given.
        file_size: 0,
        total_size,
        packed_total: None,
        scan_capped,
        read_truncated: false,
        encrypted_headers: false,
        multi_volume: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A listing of a folder made for the test: the rows are its children, the folders say so, and
    /// the size the header counts is the files' own.
    #[test]
    fn a_folder_lists_its_own_children_and_the_folders_are_folders() {
        let root = std::env::temp_dir().join(format!(
            "rhp-folder-listing-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("inner")).expect("a folder to list");
        std::fs::write(root.join("note.txt"), b"four").expect("a file to list");

        let listing = listing(&root).expect("a listing");

        assert_eq!(listing.entries.len(), 2);
        let inner = listing
            .entries
            .iter()
            .find(|entry| entry.name == "inner")
            .expect("the folder is one of the rows");
        assert!(inner.is_dir, "and it says it is a folder");
        assert_eq!(inner.size, 0, "a folder's own size is not this read's");
        let note = listing
            .entries
            .iter()
            .find(|entry| entry.name == "note.txt")
            .expect("the file is the other row");
        assert!(!note.is_dir);
        assert_eq!(note.size, 4);
        assert_eq!(listing.total_size, 4, "and the total is the file's own");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// A folder that is not there answers nothing rather than an empty page: a page of no rows would
    /// be a preview saying a folder that has gone away is empty.
    #[test]
    fn a_folder_that_cannot_be_read_has_no_listing() {
        let missing = std::env::temp_dir().join("rhp-folder-listing-not-there");
        assert!(listing(&missing).is_none());
    }
}

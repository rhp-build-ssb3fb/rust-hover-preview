// The settings module is reached as `config::config` from every reader and engine,
// which is the path this app has always named it by: renaming it would touch a
// hundred import sites to answer a lint about the name itself.
#[allow(clippy::module_inception)]
pub(crate) mod config;
pub(crate) mod theme_files;

use crate::app::seam::{self, PreviewMessage};

/// Consistent point-in-time copy of `AppConfig` under one lock acquisition (recovers if poisoned).
pub(crate) fn snapshot() -> config::AppConfig {
    crate::CONFIG
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Whether a press anywhere outside the pin closes it, as the configuration has it (see
/// `Pin Mode -> Click Outside Dismisses` and `pin_click_outside_dismiss`).
///
/// One field under the lock rather than a whole `snapshot()`: the pin's caption asks it on every
/// paint, beside the same question for `Always On Top`, and a caption repaint is not a place to clone
/// a configuration for a bool.
pub(crate) fn pin_click_outside_dismiss() -> bool {
    crate::CONFIG
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pin_click_outside_dismiss
}

/// Whether a book is drawn as two pages lying open, as the configuration has it (see
/// `Pin Mode -> Two-Page Spread` and `pin_two_page_spread`).
pub(crate) fn pin_two_page_spread() -> bool {
    crate::CONFIG
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pin_two_page_spread
}

/// Whether a pin's chrome is laid out right to left, as the configuration has it (see
/// `Pin Mode -> Right-to-Left Layout` and `pin_rtl_layout`).
///
/// One field under the lock rather than a whole `snapshot()`: the caption asks it on every paint, the
/// way it asks `pin_click_outside_dismiss` for the pin button's own state.
pub(crate) fn pin_rtl_layout() -> bool {
    crate::CONFIG
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pin_rtl_layout
}

/// Which way round a two-page spread is read, resolved: the configuration's choice, and for `Auto`
/// the direction this Windows is read in.
///
/// A book's page one is a right-hand page, so an even-indexed page sits on the right of its spread
/// and an odd one on the left when a book is read left to right, and the other way round when it is
/// read right to left (see `pdf_preview::render_book_spread`).
pub(crate) fn pin_page_order() -> crate::readers::pdf_preview::PageOrder {
    use crate::readers::pdf_preview::PageOrder;

    let order = crate::CONFIG
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pin_page_order;

    // The configuration's own spelling of the order, read as the word `config.ini` holds, so this
    // module needs no view of the setting's type (see `PinPageOrder::as_str`).
    match order.as_str() {
        "ltr" => PageOrder::Ltr,
        "rtl" => PageOrder::Rtl,
        _ => {
            if reads_right_to_left() {
                PageOrder::Rtl
            } else {
                PageOrder::Ltr
            }
        }
    }
}

/// Whether the language this Windows is read in is written right to left: Arabic, Hebrew, Persian
/// and Urdu are, and every other language this app names is written left to right.
fn reads_right_to_left() -> bool {
    use windows::Win32::Globalization::GetUserDefaultUILanguage;

    // The primary language identifier is the low ten bits of the language id, and the languages
    // written right to left are Arabic (1), Hebrew (0x0d), Urdu (0x20) and Persian (0x29).
    let primary = unsafe { GetUserDefaultUILanguage() } & 0x3ff;

    matches!(primary, 0x01 | 0x0d | 0x20 | 0x29)
}

/// Mutate `CONFIG`, persist `config.ini`, bump cross-process config generation, and dispatch
/// `PreviewMessage::ConfigChanged` (waking the viewer loop). Lock drops before seam notifications.
pub(crate) fn commit_config<R>(mutate: impl FnOnce(&mut config::AppConfig) -> R) -> R {
    let result = {
        let mut cfg = crate::CONFIG.lock().unwrap_or_else(|e| e.into_inner());
        let out = mutate(&mut cfg);
        cfg.save();
        out
    };
    seam::bump_config_generation();
    seam::send_preview(PreviewMessage::ConfigChanged);
    result
}

/// Commit a config mutation and dispatch follow-up preview messages strictly AFTER `ConfigChanged`.
pub(crate) fn publish_config_change<R>(
    mutate: impl FnOnce(&mut config::AppConfig) -> R,
    follow_ups: &[PreviewMessage],
) -> R {
    let result = commit_config(mutate);
    for msg in follow_ups {
        seam::send_preview(msg.clone());
    }
    result
}

#[cfg(test)]
mod publication_tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn publish_config_change_sends_config_changed_before_follow_ups_and_bumps_generation() {
        let _folder = config::ConfigFolderOfItsOwn::take();
        let (tx, rx) = channel();
        let prev_sender = seam::PREVIEW_SENDER
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replace(tx);

        let gen_before = seam::config_generation();
        let follow_ups = [
            PreviewMessage::TrimCaches,
            PreviewMessage::TrayVolume { audio: false },
            PreviewMessage::PinChanged,
            PreviewMessage::RefreshTypes,
            PreviewMessage::ClosePdfPins,
        ];
        publish_config_change(
            |cfg| {
                cfg.image_cache_mb = 256;
            },
            &follow_ups,
        );
        let gen_after = seam::config_generation();

        *seam::PREVIEW_SENDER
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = prev_sender;

        assert!(
            gen_after > gen_before,
            "generation must advance on config publication"
        );
        let drained: Vec<PreviewMessage> = rx.try_iter().collect();
        assert_eq!(drained.len(), 1 + follow_ups.len());
        assert!(
            matches!(drained[0], PreviewMessage::ConfigChanged),
            "ConfigChanged must precede all follow-up commands"
        );
        assert!(matches!(drained[1], PreviewMessage::TrimCaches));
        assert!(matches!(
            drained[2],
            PreviewMessage::TrayVolume { audio: false }
        ));
        assert!(matches!(drained[3], PreviewMessage::PinChanged));
        assert!(matches!(drained[4], PreviewMessage::RefreshTypes));
        assert!(matches!(drained[5], PreviewMessage::ClosePdfPins));
    }

    #[test]
    fn snapshot_returns_consistent_copy_after_commit() {
        let _folder = config::ConfigFolderOfItsOwn::take();
        commit_config(|cfg| {
            cfg.video_volume = 70;
            cfg.audio_volume = 40;
            cfg.pin_always_on_top = false;
        });
        let snap = snapshot();
        assert_eq!(snap.video_volume, 70);
        assert_eq!(snap.audio_volume, 40);
        assert!(!snap.pin_always_on_top);
    }
}

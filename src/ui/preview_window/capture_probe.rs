//! Asking a window to paint itself into a surface of ours, for the tests that capture one.
//!
//! `PrintWindow` is the call a window manager makes, and for a window that has never been on screen
//! it answers with a black rectangle: the message it sends arrives at a window whose own device
//! context was never composed, and nothing in it was ever drawn. The tests here make their windows
//! off the screen on purpose, so they ask the window directly instead — the same `WM_PRINTCLIENT` a
//! print sends, into a surface this side owns.
//!
//! The surface is grounded in white first, so a window that paints nothing comes back as a white
//! page rather than as a black rectangle that a test cannot tell from ink.

use crate::text::text_paint::{fill_rect, DibSurface};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, SendMessageW, WM_PRINTCLIENT};

/// `PRF_CLIENT`: what is asked for is the window's client area.
const PRF_CLIENT: usize = 0x0000_0004;

/// The window's own drawing, as the pixels it put there.
pub(super) fn window_pixels(hwnd: HWND) -> Option<(Vec<u8>, u32, u32)> {
    let mut area = RECT::default();
    unsafe { GetClientRect(hwnd, &mut area) }.ok()?;
    let width = (area.right - area.left).max(0) as u32;
    let height = (area.bottom - area.top).max(0) as u32;
    if width == 0 || height == 0 {
        return None;
    }

    let surface = DibSurface::create(width, height)?;
    fill_rect(
        &surface,
        RECT {
            left: 0,
            top: 0,
            right: width as i32,
            bottom: height as i32,
        },
        [255, 255, 255],
    );

    unsafe {
        SendMessageW(
            hwnd,
            WM_PRINTCLIENT,
            WPARAM(PRF_CLIENT),
            LPARAM(surface.dc.0 as isize),
        );
    }

    let pixels = unsafe {
        std::slice::from_raw_parts(surface.bits(), width as usize * height as usize * 4).to_vec()
    };
    Some((pixels, width, height))
}

/// How much of a capture is ink and how much is paper, which is what tells a picture of a window
/// from a capture that painted nothing: a blank one is all paper or all black, and neither is a
/// document. Answers `(ink, paper)` counted over the pixels the two channels agree on.
pub(super) fn ink_and_paper(pixels: &[u8]) -> (usize, usize) {
    let mut ink = 0;
    let mut paper = 0;
    for pixel in pixels.chunks_exact(4) {
        let (blue, green, red) = (pixel[0], pixel[1], pixel[2]);
        if blue < 200 && green < 200 && red < 200 {
            ink += 1;
        } else if blue > 245 && green > 245 && red > 245 {
            paper += 1;
        }
    }
    (ink, paper)
}

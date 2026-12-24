//! The two marks a document's hover carries, and the arrows that turn its pages.
//!
//! A hover has no keyboard — the window is `WS_EX_NOACTIVATE` — and pinning the preview to reach a
//! setting in the tray is the round trip the user asked to be rid of. What is left is the pointer and
//! the wheel: the wheel turns the page (see `hover_page`), and these are the things a hand can press.
//!
//! They are drawn in the strips the frame keeps for them — an arrow beside the page on each side, the
//! two marks under it in the foot — and they are small and quiet on purpose: a page is what the user
//! is looking at, and a control drawn on top of it is a control in the way of reading. The shapes carry the meaning because this window has no text
//! drawing of its own: two facing pages for `PDF → Two Page`, two pages with an arrow over them
//! running right to left for `Right to Left`, lit when the setting is on and outlined when it is off,
//! and a triangle at each edge for the page before and the page after.

use super::*;

/// The strip along each side of a document's hover that the page arrows stand in, and the strip
/// along its foot that the two setting marks and the page number stand in.
///
/// **A page is the thing being read, so nothing is drawn over it.** A hover used to be the page and
/// the marks were drawn on top of it — on the page's own margin if the document had one, and across
/// its text if it did not, which is what a hand looking at a page of Arabic saw first. The frame is
/// therefore the page plus these two strips: the arrows are beside the page and the marks are under
/// it, and the page keeps every pixel the box the layout planned has left over.
pub(super) const GUTTER: i32 = 40;
pub(super) const FOOT: i32 = 30;

/// The frame a page of this size is drawn in: the page, a strip at each side and the foot.
pub(super) fn frame_size_for(page: (u32, u32)) -> (u32, u32) {
    (
        page.0 + 2 * GUTTER as u32,
        page.1 + FOOT as u32,
    )
}

/// What the strips take out of the room a page is fitted into, so that the frame — page and strips
/// together — is what fits the box the layout planned.
pub(super) fn the_strips_fit(width: u32, height: u32) -> (u32, u32) {
    (
        width.saturating_sub(2 * GUTTER as u32),
        height.saturating_sub(FOOT as u32),
    )
}

/// Where the page's own top-left corner is inside the frame.
pub(super) fn page_origin() -> (u32, u32) {
    (GUTTER as u32, 0)
}

/// How far in from the frame's edges the marks are kept.
pub(super) const INSET: i32 = 10;
/// The side of one mark's box.
const MARK: i32 = 30;
/// The gap between the two marks.
const GAP: i32 = 8;
/// The side of the square an arrow is drawn in.
const ARROW: i32 = 30;
/// The colour a mark is drawn in when its setting is on.
const LIT: [u8; 4] = [38, 118, 214, 255];
/// And when it is off.
const OFF: [u8; 4] = [104, 104, 104, 235];
/// The colour of the arrows that turn a page: chrome, not a setting, so quieter than either mark.
const QUIET: [u8; 4] = [64, 64, 64, 215];
/// What the marks sit on, so they read on a page of any colour rather than only on white.
const BACKING: [u8; 4] = [255, 255, 255, 150];
/// The paper of the two pages a lit mark is cut out of its own colour with.
const PAPER: [u8; 4] = [255, 255, 255, 255];

/// The boxes the marks and the arrows stand in, in the pixels of the frame on screen.
#[derive(Clone, Copy, Debug)]
pub(super) struct HoverBand {
    pub(super) two_page: (i32, i32, i32, i32),
    pub(super) right_to_left: (i32, i32, i32, i32),
    pub(super) before: (i32, i32, i32, i32),
    pub(super) after: (i32, i32, i32, i32),
}

/// What a press on a document's hover landed on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mark {
    TwoPage,
    RightToLeft,
    Before,
    After,
}

/// Where the marks and the arrows are on a frame of `width` by `height`.
///
/// A frame too small to hold them holds none of them: every box comes back empty, and a press finds
/// nothing rather than a control drawn where there is no room for one.
pub(super) fn boxes(width: i32, height: i32) -> HoverBand {
    // The arrow keeps a little air between itself and the page, which is what makes it read as
    // sitting beside the page rather than on it.
    let arrow = ARROW.min(GUTTER - INSET - 4).min((height - FOOT) / 2);
    // The two marks share the foot, from its left: two squares and the gap between them. The foot
    // runs under the page as well as under the strips, so they are below the page rather than over
    // its corner, which is where a hand reading Arabic met them before.
    let mark = MARK.min(FOOT);
    let foot_top = height - FOOT;
    // The page's own middle, which is what the arrows are centred on: the arrows belong to the page,
    // so they sit beside its middle rather than beside the middle of the frame with the foot in it.
    let middle = (height - FOOT) / 2;

    let empty = (0, 0, 0, 0);
    if arrow < 8 || mark < 8 || foot_top <= 0 {
        return HoverBand {
            two_page: empty,
            right_to_left: empty,
            before: empty,
            after: empty,
        };
    }

    HoverBand {
        two_page: (INSET, foot_top, INSET + mark, foot_top + mark),
        right_to_left: (
            INSET + mark + GAP,
            foot_top,
            INSET + mark + GAP + mark,
            foot_top + mark,
        ),
        before: (INSET, middle - arrow / 2, INSET + arrow, middle + arrow / 2),
        after: (
            width - INSET - arrow,
            middle - arrow / 2,
            width - INSET,
            middle + arrow / 2,
        ),
    }
}

/// Which mark a press at `x`, `y` landed on, if any.
pub(super) fn mark_at(band: &HoverBand, x: i32, y: i32) -> Option<Mark> {
    if super::pointer::box_holds(x, y, band.two_page) {
        return Some(Mark::TwoPage);
    }
    if super::pointer::box_holds(x, y, band.right_to_left) {
        return Some(Mark::RightToLeft);
    }
    if super::pointer::box_holds(x, y, band.before) {
        return Some(Mark::Before);
    }
    if super::pointer::box_holds(x, y, band.after) {
        return Some(Mark::After);
    }
    None
}

/// Do what a mark asks, and have the frame drawn again with the answer: a setting turned is the
/// tray's own two settings, so it is set once here and stays (see `crate::engines::pdf_viewer`), and
/// a page turned is the page the hover is on (see `hover_page`).
///
/// The redraw is the answer the user sees: the spread becomes two pages in the same instant, or the
/// two pages change sides, which is why nothing else is drawn to say the press landed.
pub(super) fn press(mark: Mark) {
    match mark {
        Mark::TwoPage => {
            if let Ok(mut config) = crate::CONFIG.lock() {
                config.pdf_two_page = !config.pdf_two_page;
                config.save();
            }
            crate::app::seam::send_preview(crate::app::seam::PreviewMessage::Refresh);
        }
        Mark::RightToLeft => {
            if let Ok(mut config) = crate::CONFIG.lock() {
                config.pdf_right_to_left = !config.pdf_right_to_left;
                config.save();
            }
            crate::app::seam::send_preview(crate::app::seam::PreviewMessage::Refresh);
        }
        Mark::Before => {
            if super::hover_page::turn_the_page(-1) {
                crate::app::seam::send_preview(crate::app::seam::PreviewMessage::Refresh);
            }
        }
        Mark::After => {
            if super::hover_page::turn_the_page(1) {
                crate::app::seam::send_preview(crate::app::seam::PreviewMessage::Refresh);
            }
        }
    }
}

/// Draw the marks and the arrows over a composed frame of BGRA pixels.
pub(super) fn draw(
    pixels: &mut [u8],
    width: i32,
    height: i32,
    two_page: bool,
    right_to_left: bool,
) {
    let band = boxes(width, height);
    if band.two_page == band.right_to_left {
        return;
    }

    arrow_shape(pixels, width, height, band.before, true, QUIET);
    arrow_shape(pixels, width, height, band.after, false, QUIET);

    backing(pixels, width, height, band.two_page);
    backing(pixels, width, height, band.right_to_left);
    two_facing_pages(pixels, width, height, band.two_page, two_page);
    pages_read_right_to_left(pixels, width, height, band.right_to_left, right_to_left);
}

/// The quiet wash under a mark, so a grey mark on a dark page is still a mark.
fn backing(pixels: &mut [u8], width: i32, height: i32, rect: (i32, i32, i32, i32)) {
    fill(pixels, width, height, rect, BACKING);
}

/// Two pages facing each other: filled when the document is read two at a time, outlined when not.
fn two_facing_pages(
    pixels: &mut [u8],
    width: i32,
    height: i32,
    rect: (i32, i32, i32, i32),
    on: bool,
) {
    let (left, top, right, bottom) = rect;
    let middle = (left + right) / 2;
    let (page_top, page_bottom) = (top + 7, bottom - 7);
    let left_page = (left + 6, page_top, middle - 2, page_bottom);
    let right_page = (middle + 2, page_top, right - 6, page_bottom);

    // **A setting that is on is a square of its own colour with the two pages cut out of it**, which
    // is what makes it read across a desk; a setting that is off is the two pages outlined and
    // nothing else, so the difference between the two is the difference between a mark and a page.
    if on {
        fill(pixels, width, height, rect, LIT);
        fill(pixels, width, height, left_page, PAPER);
        fill(pixels, width, height, right_page, PAPER);
    } else {
        outline(pixels, width, height, left_page, OFF);
        outline(pixels, width, height, right_page, OFF);
    }
}

/// Two pages with an arrow over them running right to left, which is the order they are read in when
/// the setting is on: the arrow is filled and the pages are filled, and an off setting is the same
/// arrow outlined, pointing the other way — the direction is the setting.
fn pages_read_right_to_left(
    pixels: &mut [u8],
    width: i32,
    height: i32,
    rect: (i32, i32, i32, i32),
    on: bool,
) {
    let (left, top, right, bottom) = rect;
    let middle = (left + right) / 2;
    let page_top = bottom - 12;
    let page_bottom = bottom - 6;
    let left_page = (left + 5, page_top, middle - 1, page_bottom);
    let right_page = (middle + 1, page_top, right - 5, page_bottom);
    let ink = if on { PAPER } else { OFF };

    if on {
        fill(pixels, width, height, rect, LIT);
        fill(pixels, width, height, left_page, ink);
        fill(pixels, width, height, right_page, ink);
    } else {
        outline(pixels, width, height, left_page, ink);
        outline(pixels, width, height, right_page, ink);
    }

    // The arrow over the pages, pointing the way they are read: right to left when the setting is
    // on, and the other way when it is off, so the direction itself says which way the book is held.
    arrow_shape(
        pixels,
        width,
        height,
        (left + 5, top + 6, right - 5, page_top - 2),
        on,
        ink,
    );
}

/// A triangle filling its box, pointing left or right.
fn arrow_shape(
    pixels: &mut [u8],
    width: i32,
    height: i32,
    rect: (i32, i32, i32, i32),
    pointing_left: bool,
    colour: [u8; 4],
) {
    let (left, top, right, bottom) = rect;
    let middle = (top + bottom) / 2;
    let half = ((bottom - top) / 2).max(1);

    for y in top..bottom {
        let reach = half - (y - middle).abs();
        if reach <= 0 {
            continue;
        }
        if pointing_left {
            fill(pixels, width, height, (left, y, left + reach, y + 1), colour);
        } else {
            fill(pixels, width, height, (right - reach, y, right, y + 1), colour);
        }
    }
}

/// One pixel of the frame, given in RGBA and written as the BGRA the frame holds.
fn put(pixels: &mut [u8], width: i32, height: i32, x: i32, y: i32, colour: [u8; 4]) {
    if x < 0 || y < 0 || x >= width || y >= height {
        return;
    }
    let at = ((y as usize) * (width as usize) + (x as usize)) * 4;
    if at + 3 >= pixels.len() {
        return;
    }
    pixels[at] = colour[2];
    pixels[at + 1] = colour[1];
    pixels[at + 2] = colour[0];
    pixels[at + 3] = colour[3];
}

fn fill(
    pixels: &mut [u8],
    width: i32,
    height: i32,
    rect: (i32, i32, i32, i32),
    colour: [u8; 4],
) {
    let (left, top, right, bottom) = rect;
    for y in top..bottom {
        for x in left..right {
            put(pixels, width, height, x, y, colour);
        }
    }
}

fn outline(
    pixels: &mut [u8],
    width: i32,
    height: i32,
    rect: (i32, i32, i32, i32),
    colour: [u8; 4],
) {
    let (left, top, right, bottom) = rect;
    if right - left < 2 || bottom - top < 2 {
        fill(pixels, width, height, rect, colour);
        return;
    }
    fill(pixels, width, height, (left, top, right, top + 1), colour);
    fill(pixels, width, height, (left, bottom - 1, right, bottom), colour);
    fill(pixels, width, height, (left, top, left + 1, bottom), colour);
    fill(pixels, width, height, (right - 1, top, right, bottom), colour);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A white frame of BGRA pixels, as a page is composed into.
    fn a_page(width: i32, height: i32) -> Vec<u8> {
        let mut pixels = vec![0u8; (width as usize) * (height as usize) * 4];
        for pixel in pixels.chunks_mut(4) {
            pixel[0] = 255;
            pixel[1] = 255;
            pixel[2] = 255;
            pixel[3] = 255;
        }
        pixels
    }

    fn inked(pixels: &[u8], width: i32, rect: (i32, i32, i32, i32)) -> usize {
        let mut count = 0;
        for y in rect.1..rect.3 {
            for x in rect.0..rect.2 {
                let at = ((y as usize) * (width as usize) + (x as usize)) * 4;
                if pixels[at] != 255 || pixels[at + 1] != 255 || pixels[at + 2] != 255 {
                    count += 1;
                }
            }
        }
        count
    }

    #[test]
    fn pdf_hover_marks_sit_in_the_corner_and_the_arrows_at_the_edges() {
        let band = boxes(700, 1000);

        assert!(band.two_page.2 <= 700 && band.two_page.1 >= 900, "the marks are in the bottom corner");
        assert!(band.two_page.2 <= band.right_to_left.0, "the two marks do not overlap");
        assert!(band.before.0 < 20, "the page before is at the left edge");
        assert!(band.after.2 > 680, "the page after is at the right edge");

        let centre = |rect: (i32, i32, i32, i32)| ((rect.0 + rect.2) / 2, (rect.1 + rect.3) / 2);
        assert_eq!(mark_at(&band, centre(band.two_page).0, centre(band.two_page).1), Some(Mark::TwoPage));
        assert_eq!(
            mark_at(&band, centre(band.right_to_left).0, centre(band.right_to_left).1),
            Some(Mark::RightToLeft)
        );
        assert_eq!(mark_at(&band, centre(band.before).0, centre(band.before).1), Some(Mark::Before));
        assert_eq!(mark_at(&band, centre(band.after).0, centre(band.after).1), Some(Mark::After));
        assert_eq!(mark_at(&band, 350, 500), None, "the middle of the page is not a control");
    }

    #[test]
    fn pdf_hover_a_frame_too_small_for_the_marks_holds_none() {
        let band = boxes(20, 20);
        assert_eq!(band.two_page, (0, 0, 0, 0));
        assert_eq!(mark_at(&band, 20, 20), None);
    }

    #[test]
    fn pdf_hover_the_marks_are_drawn_lit_and_off_and_leave_the_page_alone() {
        let (width, height) = (700, 1000);
        let band = boxes(width, height);

        let mut off = a_page(width, height);
        draw(&mut off, width, height, false, false);
        assert!(inked(&off, width, band.two_page) > 20, "the off mark is drawn");
        assert!(inked(&off, width, band.before) > 20, "the page before is drawn");
        assert_eq!(
            inked(&off, width, (250, 400, 450, 600)),
            0,
            "nothing is drawn over the middle of the page"
        );

        let mut lit = a_page(width, height);
        draw(&mut lit, width, height, true, true);
        assert!(inked(&lit, width, band.two_page) > inked(&off, width, band.two_page), "a lit mark is fuller than an off one");
        assert!(lit != off, "the two settings are not the same picture");
    }
}

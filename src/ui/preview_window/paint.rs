//! Compositing a media into a window: the layered surfaces drawn at a position, the bands a
//! pinned window is divided into, and the compose, stretch, resample and blend each is filled
//! by.

use super::pin_trace::note_pin_trace;
use super::*;

thread_local! {
    /// The strip a document's page number is written on: the frame's width and the foot's height,
    /// which is all of the frame it is carried onto (see `draw_page_indicator`).
    static PAGE_SURFACE: RefCell<Option<DibSurface>> = const { RefCell::new(None) };
    /// The band the hover card's caption line is written on: the card's width and the caption's own
    /// height, because that is all of it that is carried off onto the card (see `draw_card_caption`).
    static CAPTION_SURFACE: RefCell<Option<DibSurface>> = const { RefCell::new(None) };
    /// The membrane a pinned sound's playlist band is written on: its rows are measured and drawn
    /// through GDI, which needs a device context of its own, and it is the band's own size rather
    /// than the window's because the band is all that is carried off it (see
    /// `pin_playlist::paint_the_band`, and `surfaces` for the surfaces kept the same way).
    static PLAYLIST_SURFACE: RefCell<Option<DibSurface>> = const { RefCell::new(None) };
}

pub(super) unsafe fn render_layered_preview(hwnd: HWND) {
    // **A pin is painted into the window the pin stands in**, and the handle a road carries is only
    // whichever window its message came to: the loop's own is the hover's, which a picture pin has put
    // down (see `pinned_window`). Asked of the state instead, so a road that runs on the loop — a
    // spinner put away, a playhead turned, a frame laid out again, a menu dismissed — reaches the window
    // the user is looking at rather than a hidden one. It was the tick's restore that used to catch a
    // picture pin up every tick, and that road is asked of the pin's own window now (see
    // `the_pin_window_is_down`), so nothing catches it up any more.
    //
    // The answer is the same handle for every other pin: one that is not its own window stands in the
    // preview's, and a hover is not a pin at all. The window and the painter it is owed are one
    // answer rather than two asks of the same question.
    let (window, a_pin) = if pinned() {
        (pinned_window(), true)
    } else {
        (hwnd, false)
    };

    let mut rect = RECT::default();
    if GetWindowRect(window, &mut rect).is_err() {
        return;
    }

    // The window is two things: the hover's own frame, and — while a preview is pinned — a
    // window with a caption and a bar of its own. Which of the two it is showing is not a
    // question about its size, so it is settled with the window rather than worked out by each
    // painter.
    if a_pin {
        render_pinned_preview_at(window, rect.left, rect.top);
    } else {
        render_layered_preview_at(window, rect.left, rect.top);
    }
}

/// Paint the frame the window is holding at a given place on screen, sizing the
/// window to the frame.
///
/// The window is the frame's size, which is what makes drawing a frame into the box
/// the layout planned a rule every loader follows rather than a detail of one of them
/// (see `load_media`): the box is what was fitted to the display, so a frame that grew
/// past it takes the preview past the display's edge with it.
///
/// `UpdateLayeredWindow` applies the place, the size and the surface in one call,
/// which is what lets a window that is already on screen take a frame of another
/// size — the spinner's box first, the page's after it — without a moment of the
/// frame it is holding stretched into the new box: between one call and the next, a
/// layered window shows the surface it already has, at whatever size the window
/// has.
pub(super) unsafe fn render_layered_preview_at(hwnd: HWND, x: i32, y: i32) {
    let Some((width, height)) = (|| {
        let media_guard = CURRENT_MEDIA.lock().ok()?;
        let media = media_guard.as_ref()?;

        // Three kinds are not this window's to draw: a video is played by the player's own
        // window, and a document and a font specimen are drawn by the engine's.
        if matches!(
            media.media_type,
            MediaType::Video | MediaType::EngineSvg | MediaType::EngineFont
        ) {
            return None;
        }

        let page_width = media.current_width();
        let page_height = media.current_height();
        let page_size = page_width as usize * page_height as usize * 4;
        if page_width == 0 || page_height == 0 || media.current_pixels().len() < page_size {
            return None;
        }

        // The spinner is nothing but an arc, and what is behind it is the desktop:
        // a backdrop of the configured kind would put back the square its frame is
        // transparent to avoid. Everything else this window draws is composited over
        // the backdrop of its kind — a picture's, the one the tray keeps for a texture, or
        // the one it keeps for the picture a design document is previewed from, each a
        // setting of its own for the reason `dds_image` gives. A document is composited by
        // the engine, over the backdrop of its own, and none of them reaches here.
        // **The card is larger than the page.** A hover used to be the page and nothing else, so the
        // window and the page were one size. It is a card the page sits on now, with a margin around
        // it and a caption line under it (see `card_size_for`), and the window is the card's size
        // while the page is composed into the box the card leaves for it.
        //
        // **Two kinds are given no card at all.** The spinner is one: it is an arc over the desktop in
        // a frame that is transparent on purpose, so it is painted at the page's own size. A page of a
        // document is the other, and it is the page and nothing else, exactly as it was before there
        // was a card: the page fills the window it is given, with no margin around it and no caption
        // line under it (see `a_bare_page`).
        let loading = media.should_draw_streaming_overlay();
        let a_document = !loading && a_bare_page(media.media_type);
        let a_card = !loading && !a_document;
        let (width, height) = if a_card {
            card_size_for((page_width, page_height))
        } else if a_document {
            // The page, and the strips its own controls stand in — the arrows beside it and the
            // marks under it (see `hover_band`). Nothing of the frame is drawn over the page.
            super::hover_band::frame_size_for((page_width, page_height))
        } else {
            (page_width, page_height)
        };
        let card_size = width as usize * height as usize * 4;

        let background = preview_background(media.media_type);
        let bits = ensure_layered_surface(hwnd.0 as isize, width, height)?;
        let out = unsafe { std::slice::from_raw_parts_mut(bits, card_size) };

        // The frame is composed once, and the spinner — where there is one — is drawn over
        // what came out rather than into a copy of the frame that has to be composed again:
        // what is copied is the box the arc sits in, a few thousand pixels of it, and what is
        // composed back is that same box (see `OVERLAY_SCRATCH`).
        if a_document {
            // The strips first — the page's own colour, so the frame reads as one sheet with room
            // made around it — and then the page laid between them.
            let surface = card_surface_colour(media.current_pixels());
            fill_card_surface(out, width, height, surface);
            let (page_x, page_y) = super::hover_band::page_origin();
            compose_preview_pixels_into_band(
                media.current_pixels(),
                page_width,
                page_height,
                background,
                media.current_frame_is_opaque(),
                BandTarget {
                    out: &mut out[..],
                    width,
                    origin_y: page_y,
                    height: page_height,
                    frame: (
                        page_x as i32,
                        page_y as i32,
                        page_width as i32,
                        page_height as i32,
                    ),
                    exact: (
                        page_x as f32,
                        page_y as f32,
                        page_width as f32,
                        page_height as f32,
                    ),
                },
            );
        } else if a_card {
            // The card's own surface first, then the page laid on it: a card is a thing the page is
            // on rather than the page itself, which is what the margin is for.
            let surface = card_surface_colour(media.current_pixels());
            fill_card_surface(out, width, height, surface);
            compose_preview_pixels_into_band(
                media.current_pixels(),
                page_width,
                page_height,
                background,
                media.current_frame_is_opaque(),
                BandTarget {
                    out: &mut out[..],
                    width,
                    origin_y: CARD_INSET_PIXELS,
                    height: page_height,
                    frame: (
                        CARD_INSET_PIXELS as i32,
                        CARD_INSET_PIXELS as i32,
                        page_width as i32,
                        page_height as i32,
                    ),
                    exact: (
                        CARD_INSET_PIXELS as f32,
                        CARD_INSET_PIXELS as f32,
                        page_width as f32,
                        page_height as f32,
                    ),
                },
            );
        } else {
            // The spinner: an arc over the desktop in a frame that is transparent on purpose.
            compose_preview_pixels_into(
                media.current_pixels(),
                page_width,
                page_height,
                background,
                media.current_frame_is_opaque(),
                out,
            );
        }

        if media.should_draw_streaming_overlay() {
            let elapsed = media
                .loading_start
                .map(|s| s.elapsed().as_secs_f32())
                .unwrap_or(0.0);
            let angle = elapsed * 2.0 * std::f32::consts::PI * 1.2;

            if let Some(area) = spinner_overlay_box(width, height) {
                OVERLAY_SCRATCH.with(|cell| {
                    let mut box_pixels = cell.borrow_mut();
                    copy_frame_box_into(media.current_pixels(), width, area, &mut box_pixels);
                    overlay_loading_spinner(&mut box_pixels, area, width, height, angle);
                    compose_preview_block_into(&box_pixels, area, background, out, width);
                });
            }
        }

        // **A document's marks are drawn over the page it composed**, and only on a hover: a pinned
        // window carries its own band and its own chrome, and the two marks are a hover's way of
        // reaching the two settings without a trip to the tray (see `hover_band`). They are drawn
        // into the composed frame rather than into a window of their own, so the press that reaches
        // them reaches the page's window — the one the pointer is already in.
        if !loading {
            if a_bare_page(media.media_type) {
                // A document's frame is its page and the strips its controls stand in: the page
                // number in the foot, and the arrows and the two marks around it (see `hover_band`).
                // Every box is worked out from the frame, so a press is read against the same
                // geometry the hand is looking at.
                draw_page_indicator(out, width, height, card_surface_colour(media.current_pixels()));
                super::hover_band::draw(
                    out,
                    width as i32,
                    height as i32,
                    crate::engines::pdf_viewer::pdf_two_page(),
                    crate::engines::pdf_viewer::pdf_right_to_left(),
                );
            } else {
                // A document's two marks are drawn against the page's own edges, so on a card they are
                // drawn on the page rather than on the card: the band's boxes are worked out from the
                // frame it is given, and the card's frame is the page's plus a margin and a caption.
                if media.media_type == MediaType::Pdf {
                    let mut marks = page_box_of(out, width, (page_width, page_height));
                    super::hover_band::draw(
                        &mut marks,
                        page_width as i32,
                        page_height as i32,
                        crate::engines::pdf_viewer::pdf_two_page(),
                        crate::engines::pdf_viewer::pdf_right_to_left(),
                    );
                    put_page_box_into(out, width, (page_width, page_height), &marks);
                }

                // **The card's chrome goes over everything**: the page, the marks and the caption
                // line. A hover used to be the page and nothing else, so what stood over the file
                // manager was a raw page rather than a card laid over it (see `draw_card_chrome`).
                draw_card_caption(out, width, height, card_surface_colour(media.current_pixels()));
                draw_card_chrome(out, width, height);
            }
        }

        Some((width, height))
    })() else {
        return;
    };

    let Some(mem_dc) = layered_surface_dc(hwnd.0 as isize) else {
        return;
    };

    let dst_point = POINT { x, y };
    let size = SIZE {
        cx: width as i32,
        cy: height as i32,
    };
    let src_point = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };

    let _ = UpdateLayeredWindow(
        hwnd,
        None,
        Some(&dst_point),
        Some(&size),
        mem_dc,
        Some(&src_point),
        COLORREF(0),
        Some(&blend),
        ULW_ALPHA,
    );

    // The hold is deliberately not published from here. Both render paths used to publish it on
    // every frame, which is four lock round-trips and a `GetWindowRect` per painted frame, and it
    // defeated the throttle entirely: the tick's own publish (see `POINTER_HOLD_HEARTBEAT_MS`)
    // asks the same question 500 ms later and was always arriving second. What a paint changes
    // is the window's position, and the tick's key already carries the generation a move or
    // resize bumps, so the region is one heartbeat behind the paint at worst.
}

/// Whether the band of a pinned window is a place Windows hands to the pin, or a hole it hands to
/// whatever stands behind it.
///
/// A pin whose media is a film a player of its own draws is a pin whose band is not its pixels at
/// all: the band is a hole onto that player's window, and a hole is click-through, because hit
/// testing of a layered window is answered by the shape of its pixels. **A film's band is never
/// that hole.** What a hole hands the press to is the player's own window, so every press on the
/// picture is a press the pin never sees: the window it is over cannot be carried by its picture,
/// and the player is handed a pointer it uses for itself — a double click in FFmpeg's player is
/// its fullscreen toggle, which leaves the film blown up over the screen under a hand that was
/// carrying a window. The band is therefore given the least coverage a pixel can have, which is a
/// change no eye can see and the pin's own point to win (see `fill_band_hit_testable`).
///
/// The kind is what is read, because a film is the only band a player of somebody else's stands
/// in; every other kind's band is this app's own pixels already. The chrome's own rows are the
/// same claim wherever they are not the media's own: a kind whose chrome stands in bands around its
/// media owes them the same least pixel (see `chrome_rows_are_hit_testable`), and a kind whose
/// chrome is drawn over its media has no such rows — they are the band's own, answered here.
pub(super) fn film_band_is_hit_testable(media: MediaType) -> bool {
    matches!(media, MediaType::Video)
}

/// Whether a pinned model's band is a window of somebody else's standing in a host of this app's
/// rather than a frame this window draws — the same band a film's is.
///
/// **It is the one kind whose band is a host's picture on every road** (see `f3d_player`), and what
/// this app holds for it while f3d starts is not that picture at all: it is a stand-in rectangle of
/// this app's own, the box the viewer's window will be (see `load_model_preview`). Painting it over
/// the host's picture is a wash of its own colour across the whole of the scene — 40 of 255 grey on
/// a transparent backdrop is the picture's every pixel dimmed by a sixth and lifted off its blacks,
/// and on an opaque one it is the scene gone altogether — because the pin's window is an *owned*
/// window of the host and so composites **over** it (see `pin_film_host`). The band is therefore
/// answered like a film's: the pin's least claim on the pixel where the host is drawing, and black
/// where a host taken up at the band has nothing in it yet.
pub(super) fn a_models_band_is_a_hosts_picture(media: MediaType) -> bool {
    matches!(media, MediaType::Model)
}

/// Whether the band of a pinned window is the pin's own claim because the picture in it is a page the
/// pin *carries* rather than a page the user works in.
///
/// A document or a specimen the browser draws stands in the pin's band as a window of its own, invisible
/// and click-through while the pin draws it through the Shell's thumbnail (see
/// `webview_preview`'s `ex_style_for`), and the pin's picture of it is that thumbnail — so a press on it
/// means the pin, and the band is given the least coverage a pixel can have for the press to land on
/// (see `fill_band_hit_testable`). **A page that runs is the exception**: it is clicked into, and a band
/// that claimed its pixels would be a page whose links, selection and wheel the user never reached.
///
/// Asked of the page rather than of the kind, because the kind does not carry the difference: an SVG, a
/// specimen and a page of HTML all arrive as `EngineSvg` or `EngineFont` (see `pinned_engine_media`).
pub(super) fn a_pages_band_is_hit_testable(media: MediaType, runs: bool) -> bool {
    media.is_engine() && !runs
}

/// Whether a pinned document's band is Chromium's in the middle and this app's around it: a PDF
/// whose viewer stands in *this pin* has the whole of its band handed to the browser, and what is
/// left of it for this window is the margin the viewer is inset by (see
/// `PIN_DOCUMENT_MARGIN_PIXELS`).
///
/// Asked of the pin rather than of the kind, because a kind says nothing about what arrived: a
/// viewer that never came up leaves the band this app's, and a pin whose viewer failed keeps
/// painting the raster it was taken up with (see `engines::pdf_viewer::is_up_for`).
pub(super) fn a_documents_band_is_the_viewers(media: MediaType, owner: isize) -> bool {
    media == MediaType::Pdf && crate::engines::pdf_viewer::is_up_for(owner)
}

/// Whether the pin's band is a document's to fill on every road this window draws it.
///
/// **It is the row and the file's kind, and nothing about a viewer.** `PDF → Pin Mode → Full Mode` hands
/// every pinned page to Chromium, so the band is the document's from the moment the pin is taken up
/// rather than from the moment a browser arrives: a frame filled from a raster of page one there is a
/// page standing where a document is about to be, which is the two-loads flicker a walk used to read
/// as. And a raster is not even in hand to fill it with any more — a pinned page is loaded as a kind
/// and nothing more (see `media_data::a_documents_media`).
///
/// The owner is not asked because the answer is the same for every pin: a page's band is the
/// document's while the row says the document is Chromium's, and it is the same question the placement
/// road asks with the viewer lists in hand (see `engines::pdf_viewer`). Where the row is off, the band
/// is the single page this app reads and draws itself, exactly as before.
pub(super) fn the_document_holds_the_band(media: MediaType, owner: isize) -> bool {
    let _ = owner;
    media == MediaType::Pdf && crate::engines::pdf_viewer::a_document_is_chromiums()
}

/// Whether the chrome's own rows of a pinned window are the pin's claim rather than its chrome:
/// they always are where they are not the media's own. The strips carry the chrome on every road,
/// so the bitmap owes those rows only the least pixel a press can land on — the same one part in
/// 255 the film's band is given, and for the same reason (see `pin_chrome_strips`).
///
/// Asked of the overlay because rows that are the band's own are the band's answer rather than
/// this one's: a kind whose chrome is drawn over its media has its chrome rows inside the band,
/// already the media, the cover, or the film's claim (see `film_band_is_hit_testable`). A kind
/// whose chrome stands in bands around its media leaves its first and last rows to the strips, and
/// what stands in them is this.
pub(super) fn chrome_rows_are_hit_testable(overlay: bool) -> bool {
    !overlay
}

/// Paint a pinned window: the media in its band, and the pin's alpha-1 claim on the chrome's
/// rows for the strips to stand over — for a kind that plays, the transport bar's rows below the
/// band as well (see `pin_chrome_strips`).
///
/// It is the same composition `render_layered_preview_at` performs, for a window that is no
/// longer the frame's size: the surface is the window's whole box, the frame is composed into
/// the band the media occupies, and the chrome is drawn over the rest. What makes a pinned
/// preview worth a painter of its own is exactly that band: a frame lands at the row its band
/// starts at rather than at the top of the surface, and the window is as large as the media
/// plus what was added above and below it.
///
/// Three kinds leave the band empty of this app's own pixels, because the thing really
/// drawn there is a window of somebody else's: the two the browser engine draws, whose
/// windows stand in the band, and a video a player of this app's plays, whose window
/// stands in the whole of it — a pin whose chrome is drawn over its media is media the
/// whole of the window down (see `pinned_band_rows`). What the band is then is nothing at
/// all — alpha zero, which is what lets the window underneath be seen through it and,
/// for an engine's page, be *clicked*: hit testing of a layered window is answered by the
/// shape of its pixels, so a band of transparent ones is a band the page keeps for itself.
/// A film is the one band that is painted instead, the least a pixel can be, because a
/// press on a picture is the pin's own (see `film_band_is_hit_testable`). A pinned document's
/// band is the fourth, and the one painted *whole*: Chromium's viewer stands in the middle of
/// it and the margin the viewer is inset by is the pin's own frame (see
/// `the_document_holds_the_band` and `PIN_DOCUMENT_MARGIN_PIXELS`).
pub(super) unsafe fn render_pinned_preview_at(hwnd: HWND, x: i32, y: i32) -> bool {
    // The temporary `RHP_RESIZE_TRACE` diagnostic's own clock, taken only where a resize step is being
    // measured (see `pin_resize_probe`).
    let started = pin_resize_probe::a_step_started();
    // **The pan the pin holds is what this paint draws, so it owes nothing more.** Spent here rather than
    // at the end of the paint because of the road that finds no pin at all: a latch left standing by a
    // paint that could not happen is a repaint the loop owes on every tick for the rest of the pin's life
    // (see `A_PAN_OWES_A_REPAINT`). Nothing can move the pan between here and the compose below, since
    // a point that moves it arrives as a message on this same thread.
    the_pan_was_drawn();
    let Some(paint) = pinned_paint() else {
        return false;
    };

    let (width, height) = (paint.width, paint.height);
    let caption_height = paint.caption_height;
    let (padding, slack) =
        the_slack_a_resize_paints_with(a_resize_asks_the_surface_for_a_row_of_slack(
            paint.resizing,
            pin_film_host::film_host().is_some(),
        ));
    let rows = height + slack;
    let Some(bits) = ensure_layered_surface(hwnd.0 as isize, width as u32, rows as u32) else {
        return false;
    };
    let stride = width as usize * 4;
    let whole = std::slice::from_raw_parts_mut(bits, stride * rows as usize);
    whole.fill(0);
    // The pin's own rows, which stand in the surface at the row the paint gave them: the rest of the
    // surface is the slack, and it is left transparent (see `the_slack_a_resize_paints_with`).
    let out = &mut whole[padding as usize * stride..(padding as usize + height as usize) * stride];

    // The palette the chrome is drawn in — and the frame a pinned document's band is filled with,
    // which is the caption's own colour — read once for the paint, and not at all where neither is
    // drawn.
    let palette = if paint.caption || (paint.transport_height > 0 && paint.bar) {
        pin_chrome::ChromePalette::current()
    } else {
        None
    };

    // The media band. A frame of the band's own size is composed into it row for row; one that is
    // not — which is a window whose edge is under the hand — is sampled into it, so the band is
    // filled by the media at the size it is being dragged to rather than holding a frame of the
    // size it had (see `compose_media_into_band`). Where the band is is a question about the kind:
    // a pin whose chrome is drawn over its media is media the whole of the window down, and one
    // whose chrome has bands of its own is media between them (see `pinned_band_rows`).
    let (band_top, band_height) = pinned_band_rows(
        height,
        caption_height,
        paint.transport_height,
        paint.overlay,
        paint.playlist,
    );
    let band_height = band_height.max(1) as u32;
    let band_width = width.max(1) as u32;
    let mem_dc = layered_surface_dc(hwnd.0 as isize);

    // Where in that band the media lands. A picture is the band's own box unless the wheel has
    // zoomed it into a window that stopped growing, in which case it lands on a box larger than the
    // band and is carried around inside it — and a box outside the band is left to GDI to clip, since
    // what makes it whole is the placement and not the size (see `PinZoom::picture_box`).
    //
    // What `picture_box` answers is a *rectangle* — a left, a top and the two edges the picture runs
    // to — and what a band is filled from is a left, a top and the two *extents* it covers, so the one
    // is turned into the other here. Handing an edge over as an extent is a picture drawn at the
    // window's own size plus the size it overhangs by over two, which is a picture that shrinks as it
    // is zoomed in and is carried the wrong way as it is panned: the whole of what a zoom past the cap
    // must not be.
    //
    // And the place the picture *really* lands is read beside it, which is the same box in the floats the
    // zoom is walked in: a picture in motion is drawn at a place and a size a whole-pixel box cannot hold,
    // and the box is the one thing a sampler may not map through (see `PinZoom::picture_place`).
    let (frame, exact) = match paint.zoom {
        Some(zoom) => {
            let (left, top, right, bottom) =
                zoom.picture_box((band_width as i32, band_height as i32));

            (
                (left, top, right - left, bottom - top),
                zoom.picture_place((band_width as i32, band_height as i32)),
            )
        }
        None => (
            (0, 0, band_width as i32, band_height as i32),
            (0.0, 0.0, band_width as f32, band_height as f32),
        ),
    };

    // Whether the picture is drawn on a box other than the band's own, which is the case a backdrop is
    // filled for at all (see `pinned_band_backdrop`).
    let zoomed = frame != (0, 0, band_width as i32, band_height as i32);

    // And whether this window is going to compose the media into the band itself: an engine's page and a
    // player's window stand in the band and are somebody else's to draw, and a band with no media behind
    // it is one nothing is composed into at all. A band that is not composed into is filled *whole*,
    // because the surface's own pixels are then the last frame this window drew.
    let composed_here = mem_dc.is_some()
        && CURRENT_MEDIA
            .lock()
            .ok()
            .and_then(|media| {
                media.as_ref().map(|media| {
                    !media.media_type.is_engine()
                        && !matches!(media.media_type, MediaType::Video)
                        // A pinned PDF's band is Chromium's while its viewer stands in it — or is on
                        // its way to it: what this window would compose there is a raster of page one
                        // underneath the document the user is working in (see
                        // `the_document_holds_the_band`).
                        && !the_document_holds_the_band(media.media_type, hwnd.0 as isize)
                        // A model holds a stand-in frame of this app's and shows a picture of f3d's
                        // through the host, so what is composed here is nothing but the stand-in
                        // over the scene (see `a_models_band_is_a_hosts_picture`).
                        && !a_models_band_is_a_hosts_picture(media.media_type)
                })
            })
            .unwrap_or(false);

    // The rows a zoomed picture has been carried off are the backdrop's rather than nobody's, and they
    // are filled before the picture goes on top: a layered window is hit-tested by the shape of its
    // pixels, so a band left transparent where the picture used to be would be a band a press falls
    // through (see `fill_band_backdrop`). What is filled is the band *less* the box the picture lands
    // on, since the compose below writes that box — which on a band of a display's own size is 2.0 ms
    // of the 6.94 ms a 144 Hz frame has that was spent painting pixels the picture then covered.
    if zoomed && mem_dc.is_some() {
        // What fills it is the zoom's own backdrop for a picture with no transparency in it and the
        // picture's own for one that has, which is what the compose below draws the picture over too
        // (see `pinned_band_backdrop`). A band with no picture on screen yet is filled with the zoom's
        // own: there is no transparency for the picture's setting to answer.
        let backdrop = CURRENT_MEDIA
            .lock()
            .ok()
            .and_then(|media| {
                media.as_ref().map(|media| {
                    pinned_band_backdrop(media.media_type, true, media.current_frame_is_opaque())
                })
            })
            .unwrap_or_else(zoom_background);

        fill_band_backdrop(
            out,
            band_width,
            band_top.max(0) as u32,
            band_height,
            if composed_here {
                frame
            } else {
                (0, 0, band_width as i32, band_height as i32)
            },
            backdrop,
        );
    }

    if mem_dc.is_some() {
        if let Ok(media) = CURRENT_MEDIA.lock() {
            if let Some(media) = media.as_ref() {
                if composed_here {
                    // What the picture is composited over, and what the band beside it was filled with:
                    // the tray's own backdrop for a zoom when the wheel has taken the picture off its
                    // window and the picture has no transparency in it, and the backdrop the file's kind
                    // asks for otherwise — which is what stands behind a picture with a transparent pixel
                    // in it at any size, the zoom's band included (see `pinned_band_backdrop`).
                    let backdrop = pinned_band_backdrop(
                        media.media_type,
                        zoomed,
                        media.current_frame_is_opaque(),
                    );

                    compose_media_into_band(
                        media.current_pixels(),
                        media.current_width(),
                        media.current_height(),
                        (band_width, band_height),
                        backdrop,
                        media.current_frame_is_opaque(),
                        BandTarget {
                            out,
                            width: band_width,
                            origin_y: band_top.max(0) as u32,
                            height: band_height,
                            frame,
                            // The place the picture really lands, which for a picture the wheel has taken
                            // past its window is not the box: a zoom in motion is drawn at a fraction of a
                            // pixel (see `PinZoom::picture_place`).
                            exact,
                        },
                    );
                } else if a_pages_band_is_hit_testable(
                    media.media_type,
                    webview_preview::the_shown_page_runs(),
                ) {
                    // A page the pin carries: what this window draws there is nothing but the claim on
                    // the pixel, and the picture itself is the Shell's thumbnail of the page (see
                    // `a_pages_band_is_hit_testable` and `pin_page_thumbnail`).
                    fill_band_hit_testable(out, band_width, band_top.max(0) as u32, band_height);
                } else if the_document_holds_the_band(media.media_type, hwnd.0 as isize) {
                    // **A pinned document's band is Chromium's in the middle and this app's around
                    // it.** The viewer stands in the band inset by the pin's own margin, and the
                    // rows and columns that margin leaves are painted here rather than left
                    // transparent: a transparent pixel of a layered window is a press that falls
                    // through to the desktop, so the frame would be the one part of the pin a hand
                    // could neither resize nor carry, and it would read as a hole between the
                    // caption and the document (see `PIN_DOCUMENT_MARGIN_PIXELS`). It is filled in
                    // the caption's own colour, which makes it the document's frame.
                    //
                    // What is filled is the whole band and not the frame alone: the rows and
                    // columns under the viewer are the viewer's to draw, and the browser's window
                    // composites over this one — filling them costs a fill of the band and saves
                    // the four spans a frame-shaped fill would walk.
                    match palette.as_ref().map(|palette| palette.background) {
                        Some(background) => fill_band_opaque_with(
                            out,
                            band_width,
                            band_top.max(0) as u32,
                            band_height,
                            background,
                        ),
                        // No theme at all is no chrome anywhere in this app, and a band is still
                        // owed its claim on the pixel (see `fill_band_hit_testable`).
                        None => fill_band_hit_testable(
                            out,
                            band_width,
                            band_top.max(0) as u32,
                            band_height,
                        ),
                    }
                } else if film_band_is_hit_testable(media.media_type)
                    || a_models_band_is_a_hosts_picture(media.media_type)
                {
                    // Nothing is composed into this band — the film is in a window under it — so
                    // what is written here is only ever the pin's own claim on the pixel (see
                    // `film_band_is_hit_testable`). **A model is the same band and one word
                    // further on** (see `a_models_band_is_a_hosts_picture`): its picture is f3d's
                    // window through this same host, and the stand-in frame the loader left in the
                    // media is not that picture and is never painted over it. A hosted film with
                    // no first frame in the host yet is not a hole to see through: the band stays
                    // opaque until the player's shown child arrives, so chrome up over an empty host
                    // is chrome over black rather than over the desktop (see `pin_film_host`).
                    //
                    // **Except where this app's own cover stands in the host**, which is the frame a
                    // relaunch holds for the whole of the wait: that picture is the host's, drawn
                    // under this band, and an opaque fill here paints over it. Measured without this
                    // line, the pin's next repaint — ~70 ms after the seek — is a lit band and then a
                    // black one for the rest of the gap (see `pin_film_host::the_cover_stands`).
                    //
                    // **And except where the host is already drawing a picture of any player's**,
                    // which is the outgoing film standing while the next one is opened and adopted
                    // (see `pin_film_host::the_host_is_drawing`). The player's own window is under
                    // this band, so an opaque fill here is the black frame between the two films.
                    //
                    // Only where the host stands: a pin never shown has no host yet, and its
                    // bitmap keeps the pin's claim the way the strips' own test reads it (see
                    // `the_pins_bitmap_carries_no_chrome_only_the_claim_on_its_rows`).
                    //
                    // **And only where a host with nothing in it really does stand there**, which is
                    // the answer `the_band_is_a_standing_host` carries rather than three separate
                    // questions: a film taken off the band has left a host that is hidden and a
                    // registration that is gone, and a band still claiming that pixel would be the
                    // black rectangle that stands where the film was for the whole rest of the run
                    // (see `pin_film_host::take_the_film_off_the_band`).
                    // **And where there is no host at all**, which a take-up that adopts a hover's
                    // film leaves for as long as its promotion is away: the band is a hole with
                    // nothing of this app's behind it there, so the pin's own black is the only
                    // truth (see `pin_film_host::the_band_has_no_host`).
                    let a_film_stands_in_the_band = pin_film_host::the_band_is_a_standing_host()
                        || (film_band_is_hit_testable(media.media_type)
                            && pin_film_host::the_band_has_no_host());
                    if a_film_stands_in_the_band {
                        match pin_film_host::film_host() {
                            Some(host) => note_pin_trace!(
                                "pin band filled black: host {:?} drawing 0 cover 0",
                                host,
                            ),
                            None => note_pin_trace!("pin band filled black: no host"),
                        }
                        fill_band_opaque(out, band_width, band_top.max(0) as u32, band_height);
                    } else {
                        if pin_film_host::film_host().is_none() {
                            note_pin_trace!("pin band left a hole: no host");
                        }
                        fill_band_hit_testable(
                            out,
                            band_width,
                            band_top.max(0) as u32,
                            band_height,
                        );
                    }
                }
            }
        }
    }

    // The arc of a window that is waiting for a file, over the band and under the chrome: a
    // caption drawn over it is a caption a hand can still read, which is the whole of what the
    // wait is not allowed to cost the window (see `paint_pin_spinner`).
    //
    // **Except over a film**, whose band is a picture that plays: a step that lands on a slow file
    // keeps the film it was showing and plays it on, and the arc turning over a picture that is
    // plainly moving reads as a spinner stuck on a video rather than as a wait (see
    // `the_band_shows_a_film`).
    if !the_band_shows_a_film() {
        paint_pin_spinner(out, width.max(1) as u32, band_top, band_height as i32);
    }

    // The caret a pinned page is holding, drawn over the frame rather than into it: it goes away
    // again every half of a blink, and a frame drawn again for each phase would restyle a screenful
    // of text twice a second for a bar one pixel wide (see `text_caret::caret_mark` and
    // `pin_chrome::paint_text_caret`).
    paint_pin_caret(out, width, band_top, &paint);

    // The find bar over a pinned page: a card floating over the page's top-right corner, drawn into
    // the band's own pixels. There is no hosted window under a page of text for it to stand over,
    // which is the whole of how it differs from the volume popup's road (see `pin_chrome_strips` and
    // `text_find::find_bar`).
    paint_pin_find_bar(out, width, &paint);

    // The playlist band under a pinned sound's card, which is the pin's own rows rather than the
    // media's: it is painted opaque for the reason a band of a layered window has to be — a press
    // on it is a press on the pin, and a band of transparent pixels is a band the listing behind
    // the window keeps for itself (see `pin_playlist`).
    if paint.playlist > 0 {
        PLAYLIST_SURFACE.with(|cell| {
            let mut surface = cell.borrow_mut();
            let wanted = (width.max(1) as u32, paint.playlist.max(1) as u32);
            if surface
                .as_ref()
                .map(|surface| (surface.width, surface.height))
                != Some(wanted)
            {
                *surface = DibSurface::create(wanted.0, wanted.1);
            }
            if let Some(surface) = surface.as_ref() {
                pin_playlist::paint_the_band(out, surface, stride, width, height, &paint);
            }
        });
    }

    // The chrome, for the strips to carry: each strip whole, or not painted at all, which is what
    // makes a picture whose chrome has gone a picture and nothing else — and the two are asked
    // about one at a time, so a hand at one end of a window does not bring out what is at the
    // other end of it (see `PinChrome`). The bitmap carries none of it: the strips composite over
    // the rows, and what stands in them is the pin's own claim (see `chrome_rows_are_hit_testable`).
    // The caption, for the window's first rows.
    if paint.caption {
        if let Some(palette) = palette.as_ref() {
            let caption = pin_chrome::Caption {
                title: &paint.title,
                maximized: paint.maximized,
                read_only: paint.read_only,
                maximizable: paint.maximizable,
                detachable: paint.detachable,
                always_on_top: paint.always_on_top,
                hovered: paint.hovered,
                pressed: paint.pressed,
            };

            CHROME_SURFACE.with(|cell| {
                let mut surface = cell.borrow_mut();
                let wanted = (width.max(1) as u32, caption_height.max(1) as u32);
                if surface
                    .as_ref()
                    .map(|surface| (surface.width, surface.height))
                    != Some(wanted)
                {
                    *surface = DibSurface::create(wanted.0, wanted.1);
                }
                if let Some(surface) = surface.as_ref() {
                    pin_chrome::paint_caption(surface, palette, &caption, paint.dpi);
                }
            });
        }
    }

    // The chrome's own rows, where they are not the media's: a kind whose chrome stands in bands
    // around its media leaves its first rows and its last to the strips, and what stands in them
    // is the pin's claim rather than a hole a press falls through — a layered window is hit-tested
    // by the shape of its pixels (see `chrome_rows_are_hit_testable`). A kind whose chrome is drawn
    // over its media has no such rows — they are the band's own, painted above, and the claim its
    // compose takes is the least pixel on every hole the picture leaves (see `claim_the_holes`), so
    // a picture with transparency in it is a caption a hand can still press.
    //
    // A caption too narrow to hold one, or asked away, leaves the same claim: the strips carry
    // nothing where the pin paints nothing, and the rows stay the pin's either way.
    if chrome_rows_are_hit_testable(paint.overlay) {
        if caption_height > 0 {
            fill_band_hit_testable(out, width.max(1) as u32, 0, caption_height.max(1) as u32);
        }
        if paint.transport_height > 0 {
            fill_band_hit_testable(
                out,
                width.max(1) as u32,
                (height - paint.transport_height).max(0) as u32,
                paint.transport_height.max(1) as u32,
            );
        }
    } else {
        // A band this app painted nothing into — no media in hand for the moment a step is between
        // two files — is rows of nothing under a strip that is showing, so the claim is taken here
        // as well, and only for the rows a strip is actually standing over: the media's own band
        // already carries its claim from the compose above (see `claim_the_holes`).
        if caption_height > 0 && paint.caption {
            claim_the_holes(out, width.max(1) as u32, 0, caption_height.max(1) as u32);
        }
        if paint.transport_height > 0 && paint.bar {
            claim_the_holes(
                out,
                width.max(1) as u32,
                (height - paint.transport_height).max(0) as u32,
                paint.transport_height.max(1) as u32,
            );
        }
    }

    // The transport bar, for the kinds that play, for the window's last rows — painted for the
    // strips and never into the bitmap, the way the caption is.
    if paint.transport_height > 0 && paint.bar {
        if let Some(palette) = palette.as_ref() {
            let state = pin_chrome::TransportState {
                interactive: paint.transport_live,
                playing: paint.playing,
                position: paint.position,
                duration: paint.duration,
                hovered: paint.transport.hovered,
                pressed: paint.transport.pressed,
                volume: paint.volume.level,
                volume_open: paint.volume.open,
                animated: paint.transport_animated,
                controllable: paint.transport_controllable,
                // A picture that plays is taken to a frame rather than a second, so the bar's
                // playhead is the share of the run the hand let go on while it is being dragged,
                // and the frame the picture is on otherwise.
                fps_open: paint.fps.open,
                // The frame under the hand of a drag, and the file's own count of them: the two are
                // written beside the clock so that a track of a few hundred columns over a file of a
                // few thousand frames says which frame it is on (see `paint_frame_count`).
                frames: paint.frames,
            };

            TRANSPORT_SURFACE.with(|cell| {
                let mut surface = cell.borrow_mut();
                let wanted = (width.max(1) as u32, paint.transport_height.max(1) as u32);
                if surface
                    .as_ref()
                    .map(|surface| (surface.width, surface.height))
                    != Some(wanted)
                {
                    *surface = DibSurface::create(wanted.0, wanted.1);
                }
                if let Some(surface) = surface.as_ref() {
                    pin_chrome::paint_transport(surface, palette, &state, paint.dpi);
                }
            });
        }
    }

    // The volume popup, over the media above the button it came out of: it is drawn last of
    // everything because it is over everything, and the band it floats over is the media's own —
    // this app's pixels for a picture the media engine draws, this app's own card for a sound, and
    // the hole the player's window stands in for a video FFmpeg plays (see `pin_volume_open`).
    //
    // Which of the three it hangs off is the pin's own question and not this one's: a video's
    // button is on the transport strip and a sound's is on its card, and both open the same panel
    // from the button's own box (see `pinned_volume_geometry`).
    if let (true, Some(popup)) = (paint.volume.open, paint.volume_popup.as_ref()) {
        if let Some(palette) = pin_chrome::ChromePalette::current() {
            pin_chrome::paint_volume_popup(
                out,
                width,
                &palette,
                popup,
                paint.volume.level,
                paint.volume.dragging,
            );

            // And into a strip of its own, carrying only the popup's footprint: a hosted film is
            // a child of this window and composites over the surface painted above, so the panel
            // drawn into this surface is a panel under the picture (see `pin_chrome_strips`). The
            // popup is shifted to the strip's own corner, and the surface is cleared first because
            // the paint blends onto a transparency rather than onto the window.
            let bounds = pin_chrome::volume_popup_bounds(popup, width, height);
            let wanted = (
                (bounds.right - bounds.left).max(0) as u32,
                (bounds.bottom - bounds.top).max(0) as u32,
            );
            if wanted.0 > 0 && wanted.1 > 0 {
                let shifted = pin_chrome::VolumePopup {
                    panel: RECT {
                        left: popup.panel.left - bounds.left,
                        top: popup.panel.top - bounds.top,
                        right: popup.panel.right - bounds.left,
                        bottom: popup.panel.bottom - bounds.top,
                    },
                    track: RECT {
                        left: popup.track.left - bounds.left,
                        top: popup.track.top - bounds.top,
                        right: popup.track.right - bounds.left,
                        bottom: popup.track.bottom - bounds.top,
                    },
                };

                VOLUME_SURFACE.with(|cell| {
                    let mut surface = cell.borrow_mut();
                    if surface
                        .as_ref()
                        .map(|surface| (surface.width, surface.height))
                        != Some(wanted)
                    {
                        *surface = DibSurface::create(wanted.0, wanted.1);
                    }
                    if let Some(surface) = surface.as_ref() {
                        let stride = wanted.0 as usize * 4;
                        let bits = surface.bits();
                        let whole =
                            std::slice::from_raw_parts_mut(bits, stride * wanted.1 as usize);
                        whole.fill(0);
                        pin_chrome::paint_volume_popup(
                            whole,
                            wanted.0 as i32,
                            &palette,
                            &shifted,
                            paint.volume.level,
                            paint.volume.dragging,
                        );
                    }
                });
            }
        }
    }

    // The FPS popup, drawn over the media above the button it came out of: the panel and groove the
    // volume panel is, a knob at the pace the picture is being held at, and that number written over
    // it (see `paint_fps_popup` and `PinFps`).
    if let (true, Some(popup)) = (paint.fps.open, paint.fps_popup.as_ref()) {
        if let Some(palette) = pin_chrome::ChromePalette::current() {
            let bounds = pin_chrome::volume_popup_bounds(popup, width, height);
            let wanted = (
                (bounds.right - bounds.left).max(0) as u32,
                (bounds.bottom - bounds.top).max(0) as u32,
            );
            if wanted.0 > 0 && wanted.1 > 0 {
                let shifted = pin_chrome::VolumePopup {
                    panel: RECT {
                        left: popup.panel.left - bounds.left,
                        top: popup.panel.top - bounds.top,
                        right: popup.panel.right - bounds.left,
                        bottom: popup.panel.bottom - bounds.top,
                    },
                    track: RECT {
                        left: popup.track.left - bounds.left,
                        top: popup.track.top - bounds.top,
                        right: popup.track.right - bounds.left,
                        bottom: popup.track.bottom - bounds.top,
                    },
                };

                FPS_SURFACE.with(|cell| {
                    let mut surface = cell.borrow_mut();
                    if surface
                        .as_ref()
                        .map(|surface| (surface.width, surface.height))
                        != Some(wanted)
                    {
                        *surface = DibSurface::create(wanted.0, wanted.1);
                    }
                    let Some(surface) = surface.as_ref() else {
                        return;
                    };

                    let stride = wanted.0 as usize * 4;
                    let bits = surface.bits();
                    let whole = std::slice::from_raw_parts_mut(bits, stride * wanted.1 as usize);
                    whole.fill(0);
                    pin_chrome::paint_fps_popup(
                        whole,
                        wanted.0 as i32,
                        &palette,
                        &shifted,
                        paint.fps.pace(),
                        current_animated_fps_max(),
                        paint.fps.dragging,
                    );

                    // The number over the groove's own top, in the strip's text: the pace a hand set
                    // is the whole of what the panel is for, and a slider without it would be a level
                    // read off a groove with no figure beside it.
                    pin_chrome::paint_fps_popup_text(
                        surface,
                        &palette,
                        &shifted,
                        paint.fps.pace(),
                        paint.dpi,
                    );
                });
            }
        }
    }

    // The caption's tooltip, floated over the media below the strip — which is where it is
    // because a name like "Open With Adobe Photoshop" is wider than the buttons it describes,
    // and a tooltip drawn inside the strip would cover them for as long as it was up (see
    // `tooltip_layout`). It is drawn last of everything, like the volume popup, because it is
    // over everything.
    paint_pin_tooltip(out, width, height, &paint, caption_height);

    // Where the window stands: one row higher for every row the picture is pushed down into the
    // surface, so that the picture itself lands exactly on the box the pin gave this paint.
    let place = (x, y - padding);
    let dst_point = POINT {
        x: place.0,
        y: place.1,
    };
    let size = SIZE {
        cx: width,
        cy: rows,
    };
    let src_point = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };

    // **Whether the surface reached the window**, which is what a caller that is about to show it
    // needs: a window shown without one is the desktop through an empty frame (see
    // `show_pinned_window` and `the_pin_paint_is_owed`).
    let painted = match layered_surface_dc(hwnd.0 as isize) {
        Some(mem_dc) => UpdateLayeredWindow(
            hwnd,
            None,
            Some(&dst_point),
            Some(&size),
            mem_dc,
            Some(&src_point),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        )
        .is_ok(),
        None => false,
    };

    // And the strips the chrome stands in, which carry what this paint just painted into their own
    // surfaces — the bitmap carries none of it (see `pin_chrome_strips`): asked here because the
    // chrome's own show and hide is answered on this paint everywhere else (see `PinChrome`).
    pin_chrome_strips::sync_the_chrome_strips();
    PIN_PAINTS.fetch_add(1, Ordering::Relaxed);
    pin_resize_probe::note_the_paint(started);
    painted

    // As in `render_layered_preview_at`: the hold is the tick's to publish, because a publish
    // per painted frame is what made the 500 ms throttle suppress nothing.
}

/// How many times a pinned window has finished a paint, and the one number a probe has to watch to
/// know a frame reached the screen: `UpdateLayeredWindow` is the last thing a paint does, so a count
/// that moved is a press that is on the display (see `pin_text_caret_lag_probe`).
pub(super) static PIN_PAINTS: AtomicU64 = AtomicU64::new(0);

/// Whether a resize's paint asks the surface for the row of slack it paints with.
///
/// **A pin whose film is drawn in a host asks for none.** The picture there is another window the
/// Shell composes, so the row the slack moves the pin's window by would be the band moving while the
/// film stayed — moving on every paint is exactly the jitter the hand sees. A native strip's picture
/// is this app's own pixels and lands on the box the paint gives it, so it keeps the slack that
/// clears the ghost of a shrink (see `the_slack_a_resize_paints_with`).
pub(super) fn a_resize_asks_the_surface_for_a_row_of_slack(
    resizing: bool,
    a_film_host_stands: bool,
) -> bool {
    resizing && !a_film_host_stands
}

/// How many rows of the surface stand above the pin's own picture, and how many rows the surface has
/// more than the pin has: the row of slack a resize is painted with, and where the picture stands in
/// it.
///
/// **The slack is the whole of the ghost.** A pinned window resized from its bottom right corner, or
/// from its right edge or its bottom edge, leaves a frozen copy of itself standing in the strip it
/// gives up. Every drag that is clean *moves* the window while it shrinks — the corners that drag its
/// top left corner along — and a window that moves has the desk under the place it has left drawn
/// again. A window whose only change is a *size*, standing where it stood, keeps the strip, because
/// nothing has asked for the ground under it to be drawn.
///
/// So the paints of a resize are made to move as well, and made to move without being seen: the
/// surface carries a row of slack, the picture stands on that row or under it from one paint to the
/// next, and the window stands a row higher for every row the picture is pushed down. The window
/// therefore changes place by a pixel on every paint of the drag — which is what puts the desk under
/// the strip it gave up — while the picture lands on exactly the box the pointer asked for on every
/// one of them. A step that moved the *window* instead was tried, and it is seen: the picture is a
/// pixel off for as long as the drag gives the window less than it had, and a hand that jitters a
/// pixel makes it a picture that shivers.
///
/// The slack costs nothing else: the surface is the same surface, one row taller, and the row that
/// is not the picture's is left transparent. It is kept for the whole of a drag and given back with
/// the last paint of it, which is the paint that puts the window back on the box it stands on.
pub(super) fn the_slack_a_resize_paints_with(resizing: bool) -> (i32, i32) {
    /// Which side of the slack the picture stood on last, so that the next paint of the drag stands
    /// it on the other one.
    static STANDING_ON: Lazy<Mutex<bool>> = Lazy::new(|| Mutex::new(false));

    if !resizing {
        THE_ROW_A_RESIZE_PAINTS_THE_PICTURE_DOWN.store(0, Ordering::SeqCst);
        return (0, 0);
    }

    let Ok(mut on) = STANDING_ON.lock() else {
        THE_ROW_A_RESIZE_PAINTS_THE_PICTURE_DOWN.store(0, Ordering::SeqCst);
        return (0, 0);
    };
    *on = !*on;

    let chosen = if *on { (1, 1) } else { (0, 1) };
    THE_ROW_A_RESIZE_PAINTS_THE_PICTURE_DOWN.store(chosen.0, Ordering::SeqCst);
    chosen
}

/// The row the last paint chose to push the pin's own picture down into the slack, which is the row
/// the window itself was moved up by (see `the_slack_a_resize_paints_with`).
///
/// **It exists for the children of the pin's window.** The chrome strips are placed in the pin's
/// client coordinates, so they ride every move of the window — and the slack moves the window a pixel
/// on every paint of a resize, which leaves the chrome bobbing at paint rate while the hand's own
/// resize should be smooth. Asked here so they can put themselves back down by the same row and stay
/// on the band (see `pin_chrome_strips::place_the_chrome_strips`). The film is not one of these: it
/// is a window of the desktop's the Shell composes, so moving the pin does not move it.
///
/// **It answers nothing unless a resize is the drag in flight**, so a release or a lost capture that
/// never repaints cannot leave a row standing over children whose window has stopped moving. The
/// cost of that guard is the single paint at a drag's end: between the release and the last paint of
/// it the window is still a row up while the row asked for is already zero.
static THE_ROW_A_RESIZE_PAINTS_THE_PICTURE_DOWN: AtomicI32 = AtomicI32::new(0);

pub(super) fn the_row_a_resize_paints_the_picture_down() -> i32 {
    let resizing = pin_state()
        .and_then(|pinned| {
            pinned
                .pin()
                .and_then(|pin| pin.dragging.map(|drag| drag.action))
        })
        .is_some_and(|action| matches!(action, PinDragAction::Resize(_)));

    if !resizing {
        return 0;
    }

    THE_ROW_A_RESIZE_PAINTS_THE_PICTURE_DOWN.load(Ordering::SeqCst)
}

/// Everything a repaint of a pinned window needs, taken in one look: what the caption says and
/// how large the bands are.
///
/// It is taken as a value rather than borrowed because a repaint may not hold the lock the
/// pointer's own answers are written under — the hold regions are asked for at the end of it,
/// and that question takes the same lock (see `publish_pointer_hold`).
pub(super) struct PinnedPaint {
    pub(super) width: i32,
    pub(super) height: i32,
    /// Whether a resize is the drag in flight, which is the one thing that makes a paint of this
    /// window a paint that may give part of it up — and so, where no film host stands, the one thing
    /// that asks the surface for a row of slack (see `a_resize_asks_the_surface_for_a_row_of_slack`).
    pub(super) resizing: bool,
    pub(super) caption_height: i32,
    pub(super) transport_height: i32,
    /// The rows a pinned sound's card grows a playlist band with, below the media — nothing at all
    /// for every other kind and for a card whose band is down (see `pin_playlist`).
    pub(super) playlist: i32,
    /// How the media is drawn inside its band, or nothing for a kind the wheel does not zoom: what
    /// a picture the wheel has taken inside its window is placed by, rather than the band itself (see
    /// `PinZoom`).
    ///
    /// Nothing means the media lands on the whole of its band, which is every repaint of everything
    /// but a zoomed picture.
    pub(super) zoom: Option<PinZoom>,
    /// Whether the chrome is drawn over the media rather than in bands around it, which is what
    /// says where the media's band of the window is and even whether there is one.
    pub(super) overlay: bool,
    /// Whether each strip of it is drawn this frame: each is whole or not there at all, with
    /// nothing in between to draw, and the two are asked about apart (see `PinChrome`).
    pub(super) caption: bool,
    pub(super) bar: bool,
    pub(super) dpi: u32,
    pub(super) title: String,
    /// Whether this pin is a page of text, which is the one kind whose caption says **Read only**.
    /// It is read out of the media here rather than asked at the paint, so that the strip is drawn
    /// from the same answer the press road is given (see `pin_chrome::Caption::read_only`).
    pub(super) read_only: bool,
    pub(super) maximized: bool,
    /// Whether this pin's caption offers a maximize at all (see `PinFrame`).
    pub(super) maximizable: bool,
    /// Whether this pin's caption offers its **Detach** button as one a hand can have: a window of its
    /// own has no more to hand over, so its detach answers nothing and says so in the ink a state of the
    /// window's own is read in (see `pin_chrome::Caption::detachable` and `app::detach`).
    pub(super) detachable: bool,
    pub(super) always_on_top: bool,
    pub(super) hovered: Option<pin_chrome::CaptionButton>,
    pub(super) pressed: Option<pin_chrome::CaptionButton>,
    /// What the caption's button under the pointer is saying, and which one it is — nothing,
    /// and nothing at all, while the pointer is somewhere that says nothing.
    ///
    /// It is a value rather than a reference because the paint takes the pin's lock in one look
    /// and gives it up again before anything is drawn, so a name has to be copied out of the
    /// lock rather than held across the drawing (see `PinTooltip::text_for`).
    pub(super) tooltip: Option<PinTooltipPaint>,
    pub(super) transport: PinTransport,
    /// The level this pin plays at, and whether its popup is open (see `PinVolume`).
    pub(super) volume: PinVolume,
    /// Where the volume popup goes, or nothing while it is closed. It is asked of the pin rather
    /// than recomputed at the paint, so that the panel drawn is the panel a press is answered
    /// against (see `pinned_volume_geometry`).
    pub(super) volume_popup: Option<pin_chrome::VolumePopup>,
    /// The find bar over a pinned page: where its card is and what it says, or nothing while it is
    /// down or the pin holds anything but a page. It is asked the same way and for the same reason as
    /// the volume popup — the card drawn is the card a press is answered against (see
    /// `text_find::find_bar`).
    pub(super) find_bar: Option<text_find::FindBarPlacement>,
    /// Whether the bar's controls do anything for the engine playing this file (see
    /// `PinnedPreview::transport_live`).
    pub(super) transport_live: bool,
    /// Whether the bar is one a picture that plays carries, which is what its own seek and its
    /// FPS button answer to (see `PinnedPreview::transport_animated`).
    pub(super) transport_animated: bool,
    /// Whether the button at the bar's start is this app's own hold rather than a player's pause
    /// (see `PinnedPreview::transport_controllable`).
    pub(super) transport_controllable: bool,
    /// The pace a picture that plays is held at, and whether its slider is up (see `PinFps`).
    pub(super) fps: PinFps,
    /// The frame a hand on a picture's track is standing at, and how many frames the file plays:
    /// nothing while no hand is on the track, which is the state the count is not written in.
    pub(super) frames: Option<(usize, usize)>,
    /// Where the FPS popup goes, or nothing while it is closed: asked of the pin rather than
    /// recomputed at paint, so that the panel drawn is the panel a press is answered against (see
    /// `pinned_fps_geometry`).
    pub(super) fps_popup: Option<pin_chrome::VolumePopup>,
    pub(super) playing: bool,
    pub(super) position: Option<f64>,
    pub(super) duration: Option<f64>,
}

/// Whether the pin is showing a page of text, which is the one kind whose caption says **Read only**.
///
/// It is the media's kind and not the file's name: a page of text is the only thing this app draws
/// that a reader can move a caret through without being able to change a character of it, and a
/// picture, a film, a sound's card and a bubble all carry no such mark (see
/// `pin_chrome::Caption::read_only`). The media is the same answer the page's own keys are read
/// against, so a caption cannot say a page is read-only while the keys are walking the folder.
fn pinned_read_only() -> bool {
    CURRENT_MEDIA
        .lock()
        .ok()
        .and_then(|media| {
            media
                .as_ref()
                .map(|media| media.media_type == MediaType::Text && media.text_state.is_some())
        })
        .unwrap_or(false)
}

/// A repaint's one tooltip, taken out of the pin as a value: which button is saying it and what
/// it is saying. Owned rather than borrowed because the pin's lock is let go of before anything
/// is drawn, and a caption drawn from a name that lived under a lock would be a caption holding
/// that lock for the length of a paint.
pub(super) struct PinTooltipPaint {
    pub(super) kind: pin_chrome::CaptionButton,
    pub(super) text: String,
}

/// What a repaint of a pinned window is composed of, read out of the pin in one look: the pin's
/// lock is let go of before the media engine is asked anything, because the playhead and the
/// length are COM calls and the Explorer hook asks `pinned_path` on a tick of its own (see
/// `pin_media_is_alive`, which lets go for the same reason).
pub(super) fn pinned_paint() -> Option<PinnedPaint> {
    let mut paint = {
        let pinned = pin_state()?;
        let pin = pinned.pin()?;
        let (width, height) = pin.window_size();

        PinnedPaint {
            width,
            height,
            resizing: matches!(
                pin.dragging.map(|drag| drag.action),
                Some(PinDragAction::Resize(_))
            ),
            caption_height: pin.caption,
            transport_height: pinned_transport_height(pin.dpi, pin.transport_bar),
            playlist: pin_playlist::playlist_rows(pin),
            zoom: pin.zoom,
            overlay: pin.overlay,
            // A kind with no caption of its own is asked for none whatever its chrome is doing:
            // there is no row above the media for one to be drawn in, and a strip painted over the
            // first row of a card is a title bar with the controls underneath it (see
            // `pinned_caption_height`).
            //
            // And a caption is drawn for any width the window has, however narrow: the name goes first
            // and then the buttons one at a time, and a bar that has outlasted all of them is still a
            // strip (see `caption_fits`). A narrow caption is not a caption given up, so a narrowed
            // window does not lose the band and get it back on the way out. It is the same question the
            // press is answered by, asked of the same width, so the buttons the caption draws are the
            // ones it answers for.
            caption: pin.caption > 0
                && pin.chrome.caption
                && pin_chrome::caption_fits(width, pin.dpi, pin.frame != PinFrame::None),
            bar: pin.chrome.bar,
            dpi: pin.dpi,
            // The file, kept for the walk a picture that plays places its playhead against: the
            // timeline is held under the file's own version, so this is a cache read per paint.
            title: pin
                .path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default(),
            // A page of text and nothing else: a picture, a film, a sound's card and a bubble are
            // not read-only, and a pill on one of them would be a caption telling the reader
            // something that is not true of the file in it.
            read_only: pinned_read_only(),
            maximized: pin.restore.is_some(),
            maximizable: pin.frame != PinFrame::None,
            // A pin is a window this process is showing the file in, and a detached window is one of
            // its own: the road out of being a pin is spent, and what says so in the strip is its ink
            // (see `app::detach`).
            detachable: !crate::app::detach::is_detached(),
            always_on_top: pin_always_on_top(),
            hovered: pin.hovered,
            pressed: pin.pressed,
            tooltip: pin.tooltip.shown.and_then(|button| {
                pin.tooltip
                    .text_for(button)
                    .map(|text| PinTooltipPaint { kind: button, text })
            }),
            position: None,
            duration: None,
            playing: false,
            transport: pin.transport,
            volume: pin.volume,
            transport_animated: pin.transport_animated,
            transport_controllable: pin.transport_controllable,
            fps: pin.fps,
            frames: None,
            fps_popup: None,
            volume_popup: None,
            find_bar: None,
            transport_live: pin.transport_live,
        }
    };

    // The panel, asked for after the pin's lock is let go of rather than read out of it, because
    // where it goes is a question about the geometry of a window this one only holds a lock for
    // while it is up — and because a panel placed from the pin's own numbers is the same panel
    // every press and every drag is answered against (see `pinned_volume_geometry`).
    paint.volume_popup = pinned_volume_geometry();
    // And the pace's own panel, asked the same way and for the same reason (see `pinned_fps_geometry`).
    paint.fps_popup = pinned_fps_geometry();

    // The find bar over a pinned page, asked the same way and for the same reason: it is placed from
    // the window's bands and the page's own box, so the card painted is the card a press answers (see
    // `text_find::find_bar`).
    paint.find_bar = text_find::find_bar();

    // Where the bar is drawn: where the pointer has dragged it while a drag is going, and where
    // the file really is otherwise (see `PinTransport`).
    //
    // A picture that plays is measured against its own run of frames rather than a player behind
    // it: a hand on its track names a share of that run, and where the picture stands otherwise is
    // the frame it is on, placed by the walk the container's own blocks answered (see
    // `animation_frames` and `pin_frame_playhead`).
    let transport = paint.transport;
    paint.position = match paint.transport_animated {
        true => pin_frame_playhead(paint.fps.seeking),
        false => transport.seeking.or_else(|| pin_playhead(&transport)),
    };
    paint.duration = pin_duration(&transport);
    paint.playing = pin_is_playing(&transport);
    // The frame a drag of a picture that plays is standing at, and the count of frames it plays:
    // asked of the same walk of the container the playhead was placed by, and only while a hand is
    // on the track, since it is the read-out of that hand (see `paint_frame_count`).
    paint.frames = match (paint.transport_animated, paint.fps.seeking_frame) {
        (true, Some(frame)) => animation_total().map(|total| (frame + 1, total)),
        _ => None,
    };

    Some(paint)
}

/// Where a frame that is not the whole of a window is composed: the surface it goes on, its own row
/// width, the row the band the frame goes in begins at, and how tall that band is.
pub(super) struct BandTarget<'a> {
    pub(super) out: &'a mut [u8],
    pub(super) width: u32,
    pub(super) origin_y: u32,
    pub(super) height: u32,
    /// Where in the band the media lands, `(left, top, width, height)` measured from the band's own
    /// top-left — the whole of the band for every caller but a zoomed pin, whose picture is drawn
    /// larger than the window it is inside and carried around by the hand (see `PinZoom`).
    ///
    /// It is what makes the band a *box* rather than a frame to be filled: the rows and columns
    /// outside it are left exactly as they were, so a caller that wants a backdrop around a picture
    /// smaller than its band fills one in first (see `fill_band_backdrop`).
    ///
    /// **It is the box the picture is written *into* and not where its pixels are *drawn*.** Those two
    /// are the same box for every caller whose picture lands on whole pixels, and they are a fraction of
    /// a pixel apart for the one caller whose picture does not: a zoom's picture in motion is drawn at a
    /// size and a place the release walks by a fraction of a pixel a frame, and a frame mapped through a
    /// whole-pixel box is a picture placed on the pixel grid — every time the place crosses a half pixel
    /// the picture steps a pixel, which a hand that is holding still reads as a jolt backwards at the end
    /// of a zoom (`exact` is that place, and `resample_into_band` is where it is owed).
    pub(super) frame: (i32, i32, i32, i32),
    /// Where the picture *really* lands, in the window's own coordinates: the same box as `frame` and
    /// the fraction of a pixel a box of whole ones cannot hold (see `PinZoom::picture_place`).
    ///
    /// A caller with nothing of its own to say sets it to `frame`'s own numbers, which is what every
    /// caller but a zoomed pin has, and what a test of the sampler's scaling is written with.
    pub(super) exact: (f32, f32, f32, f32),
}

/// Put the media of a pinned window into the band its window has left for it.
///
/// A frame that is already the band's size is composed into it row for row, which is the whole of
/// the cost of an ordinary paint. One that is not is *scaled* into it, which is the one thing a
/// window being resized needs and the reason this is a question rather than a call: a box that
/// changed a moment ago holds a frame of the size it had, and what a drag has to show is that
/// frame filling the box it is being dragged to rather than standing at its old size inside it.
///
/// The scaling is this app's own sampler, and it is the only road there is. It used to be GDI's
/// wherever the frame was opaque — a `HALFTONE` `StretchBlt` straight into the surface
/// `UpdateLayeredWindow` reads — on the belief that the platform's own scaler is what keeps a box
/// under a hand up with the pointer, and on the idea that a per-pixel question only had to be asked
/// of a frame that had an alpha channel to composite. Measured on a band of 2490 by 1400, that road
/// is 16 ms a frame for a picture drawn a third larger than its window, 33 ms for one drawn half
/// again as large out of a file's own pixels, and 50 ms for one drawn back down from them, against
/// 4.3, 3.7 and 2.0 ms for the sampler beside it. A frame of a 144 Hz display is 6.9 ms, so what the
/// road a photograph's zoom was taken down bought was a picture that could not keep up with the
/// wheel — and paid four to twelve times what the same pixels would have cost with an alpha channel
/// in them. It is a frame the layout at the size it settles on replaces in any case (see
/// `resample_into_band`).
///
/// And a frame that is drawn at the size it was *decoded* at is a copy of the rows that land on the
/// band, which is the road a zoomed picture takes and the one the sampler would charge for: a
/// bilinear sample per pixel of a frame that has nothing to sample (see `copy_frame_into_band`).
pub(super) fn compose_media_into_band(
    bgra: &[u8],
    width: u32,
    height: u32,
    band: (u32, u32),
    background: TransparentBackground,
    opaque: bool,
    mut target: BandTarget<'_>,
) {
    if width == 0 || height == 0 || band.0 == 0 || band.1 == 0 {
        return;
    }

    // A frame that is the band's own size and lands on the whole of it is composed row for row,
    // which is the whole of the cost of an ordinary paint. A frame that lands on *part* of the
    // band is not that case however its size compares, since the rows it lands on are the ones that
    // matter and the rest of the band belongs to the caller (see `BandTarget::frame`).
    let frame = target.frame;
    let lands_on_everything = frame == (0, 0, band.0 as i32, band.1 as i32);

    if lands_on_everything && (width, height) == band {
        compose_preview_pixels_into_band(bgra, width, height, background, opaque, target);
    } else if !copy_frame_into_band(bgra, (width, height), opaque, &mut target) {
        resample_into_band(bgra, (width, height), band, background, opaque, target);
    }
}

/// Fill a band from a frame that is drawn at exactly the size it was decoded at, a row at a time,
/// answering whether it did.
///
/// It is the road the sampler cannot be asked for and should not be: a picture drawn at the size its
/// own frame is is a scaling with nothing to do, and the cheap way to do nothing is a copy of the rows
/// the band has and the columns of them that land on it rather than a bilinear sample of every one of
/// them (see `resample_into_band`).
///
/// Only a frame whose every pixel is opaque comes here: a frame with an alpha channel is a per-pixel
/// question about what stands behind it, and what this is is a copy (see `current_frame_is_opaque`).
///
/// And the frame has to be the size of the box it lands in, which is the whole of what makes a copy the
/// right answer: a frame of any other size is one the band has to be filled *from* (see
/// `compose_media_into_band`).
pub(super) fn copy_frame_into_band(
    bgra: &[u8],
    source: (u32, u32),
    opaque: bool,
    target: &mut BandTarget<'_>,
) -> bool {
    let (source_width, source_height) = source;
    let frame = target.frame;

    if !opaque || (source_width as i32, source_height as i32) != (frame.2, frame.3) {
        return false;
    }

    let row_bytes = source_width as usize * 4;
    if row_bytes == 0 || source_height == 0 || bgra.len() < row_bytes * source_height as usize {
        return false;
    }

    let (out_width, band_height, origin_y) = (target.width, target.height, target.origin_y);
    let out_row_bytes = out_width as usize * 4;
    let top = origin_y as i32 + frame.1;

    // The same cuts the two roads below make, and for the same reasons: the columns to the surface,
    // because a picture carried wholly off one side is a frame with no columns on the band at all, and
    // the rows to the band, because a picture carried a long way off is a frame whose rows are mostly
    // not on screen.
    //
    // **The picture's own column for a band's column is that column *less where the picture's left edge
    // is*, and the two are not the same column unless the picture begins at the band's own left.** A
    // picture carried off one side — which is every picture a zoom has taken past its window — begins
    // to the left of the band, so a copy that read the band's column as the frame's is a crop taken from
    // the wrong end of the picture: measured through `render_pinned_preview_at` on a picture drawn twice
    // its window's width and carried 37 pixels right, the whole band was drawn from the picture's own
    // first column instead of its hundred and twenty-third, which is the picture snapping back to where
    // it stood before the hand took it (see `resample_into_band`, which maps the whole frame across the
    // box and so is right about this).
    let first = frame.0.max(0);
    let last = (frame.0 + frame.2).min(out_width as i32).max(first);
    let source_first = (first - frame.0) as usize;
    let source_last = (last - frame.0) as usize;
    let (first, last) = (first as usize, last as usize);
    let first_row = top.max(origin_y as i32).max(0);
    let last_row = (top + frame.3)
        .min(origin_y as i32 + band_height as i32)
        .max(first_row);
    let out = &mut *target.out;

    for row in first_row as usize..last_row as usize {
        // Which row of the frame this row of the band is: one for one, since the two are the same size
        // and the frame's top is the picture's own top.
        let source_row = (row as i32 - top) as usize;
        let start = row * out_row_bytes;
        let (Some(destination), Some(source)) = (
            out.get_mut(start + first * 4..start + last * 4),
            bgra.get(
                source_row * row_bytes + source_first * 4..source_row * row_bytes + source_last * 4,
            ),
        ) else {
            break;
        };

        destination.copy_from_slice(source);
    }

    true
}

/// How round the hover card's corners are, in pixels of the frame.
///
/// A card is a thing with an edge, and a corner is what says so before any line is drawn. Fourteen
/// pixels is the radius a window of a modern desktop wears at 100% scale, and it is taken down for a
/// frame too small to carry it (see `card_radius`), because a radius that is a large share of the
/// card is a card that reads as a lozenge.
pub(super) const CARD_RADIUS_PIXELS: f32 = 14.0;

/// How far up from the card's foot the shadow it casts is laid, in pixels.
const CARD_SHADOW_PIXELS: f32 = 12.0;

/// How much of the card's own colour the shadow takes at the foot, as a share of the whole.
///
/// It is a shade rather than a shadow — a real drop shadow falls on what is *behind* the card, and
/// there is nothing behind this frame to fall on (see `draw_card_chrome`) — so it is kept to a
/// weight the eye reads as depth and never as a stain.
const CARD_SHADOW_STRENGTH: f32 = 0.10;

/// The radius a card of this size wears: the constant, or a quarter of the shorter side where the
/// frame is too small to hold it.
fn card_radius(width: u32, height: u32) -> f32 {
    let smallest = width.min(height) as f32;
    CARD_RADIUS_PIXELS.min(smallest / 4.0).max(0.0)
}

/// Draw the card the hover's frame is: its corners cut to a radius, a hairline edge along the cut,
/// and a shadow laid up from its foot.
///
/// **Everything here is inside the frame, and that is the whole design.** The window is the frame's
/// size — `UpdateLayeredWindow` is given the frame's width and height as the window's own — and the
/// frame is what the layout fitted to the display (see `render_layered_preview_at`). A card drawn in
/// a margin *around* the frame would therefore be a window larger than the frame, which costs twice:
/// the preview takes the margin past the display's edge on a card that was fitted to it, and a
/// layered window answers the pointer with the shape of its pixels, so the margin's own pixels would
/// hold the mouse in a ring around the card where the list underneath should have it. So the card is
/// the frame: the corners are cut out of the page, the edge is drawn a pixel inside it, and the page
/// keeps every pixel it was laid out with. A drop shadow that falls outside the card needs a window
/// margin and a placement that knows about it, which is a change to the window layer rather than to
/// this one; what is drawn here instead is the shade of one, at the foot of the card.
///
/// The edge is drawn in the ink the page's own colour calls for rather than the ink of a theme
/// setting: a hairline is the line between the card and what is behind it, and what is behind it is
/// the desktop, so a dark page wants a light line and a light page wants a dark one whatever theme
/// the page was laid out in (see `card_edge_ink`).
pub(super) fn draw_card_chrome(out: &mut [u8], width: u32, height: u32) {
    let radius = card_radius(width, height);
    if width < 8 || height < 8 || radius < 1.0 {
        return;
    }
    let Some(expected) = (width as usize).checked_mul(height as usize).and_then(|n| n.checked_mul(4))
    else {
        return;
    };
    if out.len() < expected {
        return;
    }

    let ink = card_edge_ink(out, width, height);
    let w = width as usize;
    let h = height as usize;
    let left = radius - 0.5;
    let right = w as f32 - radius - 0.5;
    let top = radius - 0.5;
    let bottom = h as f32 - radius - 0.5;
    // The hairline's own width: a pixel and a fifth, which is a line the eye sees as a line at 100%
    // and as a soft edge at 200%, rather than the staircase a one-pixel line makes on a curve.
    let line = 1.2f32;

    for y in 0..h {
        let dy = (top - y as f32).max(0.0).max(y as f32 - bottom);
        let row = y * w * 4;
        // The foot's shade is a share of the card's own colour, laid over the last rows of it and
        // fading up to nothing, so the card sits on the desktop rather than being pasted onto it.
        let foot = {
            let up = (h as f32 - y as f32 - 1.0) / CARD_SHADOW_PIXELS;
            if up < 1.0 {
                CARD_SHADOW_STRENGTH * (1.0 - up).powi(2)
            } else {
                0.0
            }
        };

        for x in 0..w {
            let dx = (left - x as f32).max(0.0).max(x as f32 - right);
            // The middle of the card is already the card: no corner reaches it, no line is drawn
            // through it, and no shade is laid there. Walking it is the cost of the paint, so it is
            // the one thing skipped rather than computed and thrown away.
            if dx <= 0.0 && dy <= 0.0 && foot <= 0.0 {
                continue;
            }
            let distance = (dx * dx + dy * dy).sqrt();
            let coverage = (radius - distance + 0.5).clamp(0.0, 1.0);
            let at = row + x * 4;

            if coverage <= 0.0 {
                out[at..at + 4].fill(0);
                continue;
            }

            // The edge line is the part of the corner's coverage the inner radius does not reach:
            // the same arc, a pixel and a fifth inside the one the corners are cut on.
            let inner = (radius - line - distance + 0.5).clamp(0.0, 1.0);
            let on_the_edge = (coverage - inner).clamp(0.0, 1.0) * ink[3] as f32 / 255.0;

            let mut pixel = [out[at], out[at + 1], out[at + 2], out[at + 3]];
            // **The surface is premultiplied**, because that is what `UpdateLayeredWindow` takes and
            // what the composition above writes (see `compose_preview_row`): a colour is already the
            // colour of its coverage, so a corner pixel is the whole of it taken down rather than its
            // alpha alone. Scaling the alpha on its own would leave a page's brightness standing at a
            // corner that is half cut away, which is a bright fringe along every arc.
            if coverage < 1.0 {
                for channel in 0..4 {
                    pixel[channel] = (pixel[channel] as f32 * coverage).round() as u8;
                }
            }
            if on_the_edge > 0.0 {
                for channel in 0..4 {
                    // The line is opaque, so its own coverage is the whole of its alpha.
                    let to = if channel == 3 { 255.0 } else { ink[channel] as f32 };
                    pixel[channel] = (pixel[channel] as f32 * (1.0 - on_the_edge)
                        + to * on_the_edge)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                }
            }
            if foot > 0.0 && coverage >= 1.0 {
                for channel in 0..3 {
                    pixel[channel] = (pixel[channel] as f32 * (1.0 - foot)).round() as u8;
                }
            }
            out[at..at + 4].copy_from_slice(&pixel);
        }
    }
}

/// The ink the card's edge is drawn in, read from the page it holds.
///
/// The middle of the frame is sampled rather than all of it: a page's own margins are its lightest
/// part and a picture's subject is rarely in the middle of its border, so the middle is the honest
/// answer to what colour the card is. A dark card takes a light line and a light card a dark one,
/// and the line is drawn at the weight that reads as an edge rather than as a frame.
fn card_edge_ink(out: &[u8], width: u32, height: u32) -> [u8; 4] {
    let w = width as usize;
    let h = height as usize;
    let mut sum = 0u64;
    let mut taken = 0u64;
    let step = 7usize;
    for y in (h / 4..h * 3 / 4).step_by(step) {
        let row = y * w * 4;
        for x in (w / 4..w * 3 / 4).step_by(step) {
            let at = row + x * 4;
            if at + 2 >= out.len() {
                continue;
            }
            // BGRA, and a page's colour is not its channels: the eye's own weighting of them.
            let luminance = 0.0722 * out[at] as f32
                + 0.7152 * out[at + 1] as f32
                + 0.2126 * out[at + 2] as f32;
            sum += luminance as u64;
            taken += 1;
        }
    }
    if taken == 0 {
        return [0, 0, 0, 40];
    }
    let mean = sum as f32 / taken as f32;
    if mean < 140.0 {
        // A dark card: a light line, at a weight a dark surface shows without a glow.
        [235, 235, 238, 60]
    } else {
        // A light card: a dark line, lighter than the ink a page's text is set in.
        [24, 24, 28, 46]
    }
}

/// How far the page sits inside the card, in pixels of the card: the margin that makes the page a
/// sheet laid on a card rather than the card itself.
pub(super) const CARD_INSET_PIXELS: u32 = 10;

/// The band at the card's foot that carries the file's name and its size.
pub(super) const CARD_CAPTION_PIXELS: u32 = 34;

/// The narrowest card that carries a caption. Below it the caption is a name cut to nothing, and a
/// small hover is better as the page with its chrome than as a card with a clipped line in it.
const CARD_CAPTION_MIN_WIDTH: u32 = 260;

/// The face the caption line is set in, the same one the pin's own caption is set in.
const CARD_CAPTION_FACE: &str = "Segoe UI";

/// Whether this kind of media is drawn as the page itself rather than as a card around one.
///
/// **A document is the page and nothing else**, which is what a hover of one was before there was a
/// card: the window is the page, the marks sit on the page's own edges, and there is no margin and no
/// caption line. It was asked for by name after the card reached documents — the page fitted into a
/// card is a page smaller than the box the layout placed, on a window larger than it, and a document
/// is the one kind whose preview is the size of the display and so the one kind that noticed.
pub(super) fn a_bare_page(media: MediaType) -> bool {
    media == MediaType::Pdf && !pinned()
}

/// Whether a hover of this file is drawn as a card, asked of the file rather than of the media the
/// load came back with.
///
/// The layout sizes the box a hover is fitted into **before** anything is loaded, so it cannot ask
/// the media; what it can ask is the file's name, and a document's name is what `a_bare_page` answers
/// the same way for. A book converted to a page of one is the one place the two can differ — the name
/// is not a PDF's and the page is — and what that costs is a page fitted for a card it is not drawn
/// on, which is a preview a few pixels smaller than it could be rather than a preview that is wrong.
pub(super) fn a_hover_is_a_card(path: &std::path::Path) -> bool {
    // The name and nothing else, asked of the rule the router reads the three spellings by: this is
    // called on the thread that draws, and `pdf_preview::is_pdf_file` takes the configuration's lock
    // to ask the same question of the book list (`pdf_preview::is_pdf_file_in` says why that is not a
    // question to ask twice on one thread). What the name cannot answer is an `.ai` that holds a page,
    // which is drawn bare and fitted for a card — a preview a few pixels smaller, not a wrong one.
    !crate::formats::ebook_formats::page_spelling(path)
}

/// The card a page of this size is drawn on: a margin on every side and a caption's band at the
/// foot. A page with no size has no card.
pub(super) fn card_size_for(page: (u32, u32)) -> (u32, u32) {
    let (width, height) = page;
    if width == 0 || height == 0 {
        return (width, height);
    }
    (
        width + 2 * CARD_INSET_PIXELS,
        CARD_INSET_PIXELS + height + CARD_CAPTION_PIXELS,
    )
}

/// The colour the card is, taken from the page it carries: a light page is on a card a shade darker
/// than it, a dark page on one a shade lighter. That difference is what makes the page read as a
/// sheet laid on the card rather than as a picture printed on it, and taking it from the page means
/// it holds for a picture and a PDF as well as for a page of text.
fn card_surface_colour(page: &[u8]) -> [u8; 3] {
    let mean = mean_luminance_of_page(page);
    if mean >= 140.0 {
        let level = (mean - 14.0).clamp(210.0, 244.0) as u8;
        [level.saturating_sub(2), level.saturating_sub(1), level]
    } else {
        let level = (mean + 12.0).clamp(16.0, 64.0) as u8;
        [level, level, level.saturating_add(4)]
    }
}

/// The average lightness of a frame of BGRA pixels, sampled rather than walked: the colour a card is
/// and the ink its edge is drawn in are both this number, and neither is worth a pass over every
/// pixel of a 4K frame.
fn mean_luminance_of_page(pixels: &[u8]) -> f32 {
    let mut sum = 0.0f64;
    let mut taken = 0u64;
    for pixel in pixels.chunks_exact(4).step_by(11) {
        let luminance =
            0.0722 * pixel[0] as f32 + 0.7152 * pixel[1] as f32 + 0.2126 * pixel[2] as f32;
        sum += luminance as f64;
        taken += 1;
    }
    if taken == 0 {
        0.0
    } else {
        (sum / taken as f64) as f32
    }
}

/// Fill the whole card with its own surface colour, opaque: what the page, the margin and the
/// caption's band all stand on.
fn fill_card_surface(out: &mut [u8], width: u32, height: u32, surface: [u8; 3]) {
    let length = width as usize * height as usize * 4;
    if out.len() < length {
        return;
    }
    let pixel = [surface[2], surface[1], surface[0], 255];
    for at in (0..length).step_by(4) {
        out[at..at + 4].copy_from_slice(&pixel);
    }
}

/// The page's own pixels, copied out of the card: what a document's marks are drawn on, because they
/// are drawn against the page's edges rather than against the card's.
fn page_box_of(out: &[u8], card_width: u32, page: (u32, u32)) -> Vec<u8> {
    let (page_width, page_height) = page;
    let mut page_box = Vec::with_capacity(page_width as usize * page_height as usize * 4);
    let card_row = card_width as usize * 4;
    let page_row = page_width as usize * 4;
    for row in 0..page_height as usize {
        let start = (CARD_INSET_PIXELS as usize + row) * card_row + CARD_INSET_PIXELS as usize * 4;
        let end = start + page_row;
        if end > out.len() {
            break;
        }
        page_box.extend_from_slice(&out[start..end]);
    }
    page_box
}

/// Put the page back where it came from, once the marks have been drawn on it.
fn put_page_box_into(out: &mut [u8], card_width: u32, page: (u32, u32), page_box: &[u8]) {
    let (page_width, page_height) = page;
    let card_row = card_width as usize * 4;
    let page_row = page_width as usize * 4;
    for row in 0..page_height as usize {
        let start = (CARD_INSET_PIXELS as usize + row) * card_row + CARD_INSET_PIXELS as usize * 4;
        let end = start + page_row;
        let from = row * page_row;
        if end > out.len() || from + page_row > page_box.len() {
            break;
        }
        out[start..end].copy_from_slice(&page_box[from..from + page_row]);
    }
}

/// How a file's size reads on the card's caption line.
fn human_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let size = bytes as f64;
    if size >= GB {
        format!("{:.1} GB", size / GB)
    } else if size >= MB {
        format!("{:.1} MB", size / MB)
    } else if size >= KB {
        format!("{:.0} KB", size / KB)
    } else {
        format!("{bytes} B")
    }
}

/// The caption line at the card's foot: the name of the file this frame is of, and its size.
///
/// It is drawn on a band of its own and carried onto the card row for row, rather than drawn into the
/// card's surface directly, because the app's text is painted through a `DibSurface` and the card's
/// surface is the layered one `UpdateLayeredWindow` reads (see `pin_playlist::paint_the_band`, which
/// carries a band the same way). The band is opaque, so what lands on the card is the caption over
/// the card's own colour.
fn draw_card_caption(out: &mut [u8], card_width: u32, card_height: u32, surface: [u8; 3]) {
    if card_width < CARD_CAPTION_MIN_WIDTH || card_height <= CARD_INSET_PIXELS + CARD_CAPTION_PIXELS {
        return;
    }
    let Some((name, bytes)) = super::media_data::card_caption() else {
        return;
    };
    let text = format!("{name}   ·   {}", human_size(bytes));
    let ink = if surface[0] > 140 {
        [40, 42, 48]
    } else {
        [206, 210, 218]
    };

    CAPTION_SURFACE.with(|cell| {
        let mut held = cell.borrow_mut();
        let fits = held
            .as_ref()
            .is_some_and(|band| band.width == card_width && band.height == CARD_CAPTION_PIXELS);
        if !fits {
            *held = DibSurface::create(card_width, CARD_CAPTION_PIXELS);
        }
        let Some(band) = held.as_ref() else {
            return;
        };

        let length = card_width as usize * CARD_CAPTION_PIXELS as usize * 4;
        unsafe {
            let pixels = std::slice::from_raw_parts_mut(band.bits(), length);
            let fill = [surface[2], surface[1], surface[0], 255];
            for at in (0..length).step_by(4) {
                pixels[at..at + 4].copy_from_slice(&fill);
            }
        }

        let style = crate::text::text_paint::TextStyle {
            foreground: ink,
            background: None,
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            level: crate::text::text_paint::BODY_LEVEL,
            face: CARD_CAPTION_FACE,
        };
        let rect = RECT {
            left: CARD_INSET_PIXELS as i32,
            top: 2,
            right: card_width as i32 - CARD_INSET_PIXELS as i32,
            bottom: CARD_CAPTION_PIXELS as i32 - 2,
        };
        let mut painter = crate::text::text_paint::RunPainter::new(band, 1.0);
        painter.draw(&text, CARD_INSET_PIXELS as i32, rect, &style, ink, surface);

        // **The band is opaque, and GDI does not leave it that way.** A run is drawn with
        // `ETO_OPAQUE`, which writes the rectangle's four bytes per pixel with the alpha byte zeroed:
        // a band carried onto the card as it comes back would be a caption line over a hole, and the
        // desktop would show through the foot of the card. So the coverage is put back where the
        // band's own drawing wrote over it.
        unsafe {
            let pixels = std::slice::from_raw_parts_mut(band.bits(), length);
            for at in (3..length).step_by(4) {
                pixels[at] = 255;
            }
        }

        let stride = card_width as usize * 4;
        let top = (card_height - CARD_CAPTION_PIXELS) as usize;
        let source = unsafe { std::slice::from_raw_parts(band.bits(), length) };
        for row in 0..CARD_CAPTION_PIXELS as usize {
            let from = row * stride;
            let to = (top + row) * stride;
            if to + stride > out.len() {
                break;
            }
            out[to..to + stride].copy_from_slice(&source[from..from + stride]);
        }
    });
}

/// The page a document's hover is on, said in its foot: `3 / 8`, right-aligned in the strip the
/// marks stand in.
///
/// **A turn that nothing says happened is a turn the user cannot tell from a broken control**, which
/// is what a hand pressing an arrow on a page of Arabic reported: the marks were there and nothing
/// moved. The number moves with the page, so the press answers whether or not the page under it is
/// one the eye can tell apart from the one before.
///
/// It is drawn the way the card's caption is — on a band of its own, through the run painter, and
/// carried onto the frame row for row — because the app's text is painted through a `DibSurface` and
/// the frame is the layered surface `UpdateLayeredWindow` reads.
fn draw_page_indicator(out: &mut [u8], width: u32, height: u32, surface: [u8; 3]) {
    let Some((page, count)) = super::media_data::page_position() else {
        return;
    };
    let strip = super::hover_band::FOOT as u32;
    if count < 2 || height <= strip || width < 160 {
        return;
    }
    let text = format!("{} / {}", page + 1, count);
    let ink = if surface[0] > 140 {
        [40, 42, 48]
    } else {
        [206, 210, 218]
    };
    let style = crate::text::text_paint::TextStyle {
        foreground: ink,
        background: None,
        bold: false,
        italic: false,
        underline: false,
        strike: false,
        level: crate::text::text_paint::BODY_LEVEL,
        face: CARD_CAPTION_FACE,
    };
    // Where the number starts: the frame's right edge, less the strip's own inset, less the width
    // the run takes. Measured rather than guessed, so a document of a hundred pages still reads.
    let measured = crate::text::text_paint::character_advances(&style, &text, 1.0)
        .as_ref()
        .map(|table| table.iter().sum::<i32>())
        .unwrap_or(text.len() as i32 * 7);
    let right = width as i32 - super::hover_band::INSET;
    let left = (right - measured).max(super::hover_band::GUTTER + 4);

    PAGE_SURFACE.with(|cell| {
        let mut held = cell.borrow_mut();
        let fits = held
            .as_ref()
            .is_some_and(|band| band.width == width && band.height == strip);
        if !fits {
            *held = DibSurface::create(width, strip);
        }
        let Some(band) = held.as_ref() else {
            return;
        };
        let length = width as usize * strip as usize * 4;
        unsafe {
            let pixels = std::slice::from_raw_parts_mut(band.bits(), length);
            let fill = [surface[2], surface[1], surface[0], 255];
            for at in (0..length).step_by(4) {
                pixels[at..at + 4].copy_from_slice(&fill);
            }
        }
        let rect = RECT {
            left,
            top: 2,
            right,
            bottom: strip as i32 - 2,
        };
        let mut painter = crate::text::text_paint::RunPainter::new(band, 1.0);
        painter.draw(&text, left, rect, &style, ink, surface);
        // `ETO_OPAQUE` writes the alpha byte zeroed, and a band carried onto the frame as it comes
        // back would be a hole in the foot (see `draw_card_caption`).
        unsafe {
            let pixels = std::slice::from_raw_parts_mut(band.bits(), length);
            for at in (3..length).step_by(4) {
                pixels[at] = 255;
            }
        }
        let stride = width as usize * 4;
        let top = (height - strip) as usize;
        let source = unsafe { std::slice::from_raw_parts(band.bits(), length) };
        for row in 0..strip as usize {
            let from = row * stride;
            let to = (top + row) * stride;
            if to + stride > out.len() {
                break;
            }
            out[to..to + stride].copy_from_slice(&source[from..from + stride]);
        }
    });
}

/// `compose_preview_pixels_into` for a frame that is not the whole surface: the frame is
/// composed into the rows the media band of a pinned window occupies, which is what makes a
/// window larger than its frame possible.
///
/// The frame's own rows are what the checkerboard is placed by, so a picture keeps the same
/// squares it had at its own size.
pub(super) fn compose_preview_pixels_into_band(
    bgra: &[u8],
    width: u32,
    height: u32,
    background: TransparentBackground,
    opaque: bool,
    target: BandTarget<'_>,
) {
    let BandTarget {
        out,
        width: out_width,
        origin_y,
        height: band_height,
        ..
    } = target;

    if width == 0 || height == 0 || out_width == 0 || band_height == 0 {
        return;
    }

    let row_bytes = width as usize * 4;
    let out_row_bytes = out_width as usize * 4;
    let offset_x = out_width.saturating_sub(width) as usize / 2;
    let start_x = offset_x * 4;
    let rows = (height as usize).min(band_height as usize);

    for (row, src_row) in bgra.chunks_exact(row_bytes).take(rows).enumerate() {
        let destination_row = origin_y as usize + row;
        let start = destination_row * out_row_bytes + start_x;
        let end = start + row_bytes;
        if end > out.len() {
            break;
        }

        let destination = &mut out[start..end];
        if opaque && src_row.len() == row_bytes {
            destination.copy_from_slice(src_row);
            continue;
        }

        compose_preview_row(src_row, destination, background, 0, row as u32, true);
    }
}

/// Sample a frame into a band of another size: what a pinned window draws while an edge of it is
/// being dragged.
///
/// It is the scaling an image viewer does with the picture it is already holding — a destination
/// pixel is the four source pixels around the point that maps back from it, weighted by how far
/// into the square between them it falls — rather than the media laid out again for the box, which
/// is a decode and not something a hand can be made to wait for on every pixel of a drag. The
/// media is laid out properly once the drag is over, so what this owes the eye is a picture that
/// fills the window while it moves rather than a sharper one.
///
/// What goes in is the straight-alpha BGRA a frame is composed in, and what comes out is what the
/// layered surface wants: the sample composited over the backdrop at the place it lands, with the
/// squares of a checkerboard placed by where a pixel is in the *band* rather than by where it came
/// from, so a picture being resized keeps the backdrop it had instead of dragging it around.
///
/// The rows are split across the cores rather than walked in one thread, which is the one thing about
/// this that is not a plain loop. A window's band is millions of pixels, and a frame of a 144 Hz
/// display has 6.9 ms to be drawn in: the same arithmetic on the same pixels over the machine's cores
/// is what a zoom of a 4K picture costs, and one thread of it is what a band with a few rows in it is
/// left with (see `resample_threads`).
pub(super) fn resample_into_band(
    bgra: &[u8],
    source: (u32, u32),
    band: (u32, u32),
    background: TransparentBackground,
    opaque: bool,
    target: BandTarget<'_>,
) {
    let BandTarget {
        out,
        width: out_width,
        origin_y,
        height: band_height,
        frame,
        exact,
        ..
    } = target;

    if out_width == 0 || band_height == 0 || frame.2 <= 0 || frame.3 <= 0 {
        return;
    }
    // A place with no room in it is nothing to map through, and neither is one that is not a number at
    // all: a caller hands over a box, and every box a caller hands over has a pixel in each direction.
    if !exact.0.is_finite()
        || !exact.1.is_finite()
        || !exact.2.is_finite()
        || !exact.3.is_finite()
        || exact.2 < 1.0
        || exact.3 < 1.0
    {
        return;
    }

    let (source_width, source_height) = source;
    let row_bytes = source_width as usize * 4;
    let expected = row_bytes * source_height as usize;
    if row_bytes == 0 || bgra.len() < expected {
        return;
    }

    let out_row_bytes = out_width as usize * 4;
    // Where a destination pixel's center maps back to in the source, in 32.32 fixed point: the mapping
    // is two multiplies a row and two a pixel, and there is no division in the loop.
    //
    // The two are the *place's* own widths rather than the box's, because the picture is drawn where it
    // is and not where the box of pixels it is written into says (see `BandTarget::exact`): a picture a
    // release is walking is a tenth of a pixel wider than the box it is written into on one frame and
    // half a pixel wider on the next, and a scale read off the box is a picture that steps the way the
    // box does. It is the frame's own place inside the band that the box is measured from, so a picture
    // drawn larger than its window still maps the whole of the source into the frame.
    //
    // Sixteen bits of fraction would not be enough to keep a step in: the quotient a step is made of is
    // truncated to the last of them, which is a sixteenth of a pixel of drift over a four-thousand-pixel
    // band, and a place whose fraction is a place's own has nowhere to go in it at all (see `SAMPLE_ONE`).
    let step_x = ((source_width as f64 / exact.2 as f64) * SAMPLE_ONE) as u64;
    let step_y = ((source_height as f64 / exact.3 as f64) * SAMPLE_ONE) as u64;
    // And the source point the first column's own centre maps back to, less the half pixel the four taps
    // are taken around: the half of a destination pixel a centre sits at, and where the picture really
    // begins relative to the box the walk counts from. Everything the walk adds to it is a whole step.
    let base_x =
        ((0.5 - (exact.0 - frame.0 as f32) as f64) * step_x as f64 - SAMPLE_ONE / 2.0) as i64;
    let base_y =
        ((0.5 - (exact.1 - frame.1 as f32) as f64) * step_y as f64 - SAMPLE_ONE / 2.0) as i64;
    let rows = (band.1 as usize).min(band_height as usize);

    // The rows of the surface this is to write: the band's own, and never past the end of the
    // surface a caller has handed over.
    let first_row = origin_y as usize;
    let last_row = (first_row + rows).min(out.len() / out_row_bytes);
    if last_row <= first_row {
        return;
    }

    // And the rows are split across the cores rather than walked one after the other, because the
    // rows of a band are one another's business and a scale is millions of pixels: it is the same
    // arithmetic writing the same pixels, and it is the whole of what keeps a zoom of a 4K picture
    // inside one frame of a 144 Hz display (see `resample_threads`).
    let rows_each = (last_row - first_row).div_ceil(resample_threads(last_row - first_row));
    let band_rows = &mut out[first_row * out_row_bytes..last_row * out_row_bytes];

    std::thread::scope(|scope| {
        for (index, rows_of_a_thread) in band_rows.chunks_mut(rows_each * out_row_bytes).enumerate()
        {
            let first_row_of_a_thread = index * rows_each;

            scope.spawn(move || {
                for (row, destination) in rows_of_a_thread.chunks_mut(out_row_bytes).enumerate() {
                    // The row of the *band* this is, and not of the surface: the frame a picture lands
                    // in and the squares of a checkerboard are both measured from the band's own
                    // top-left (see `BandTarget::frame`), and which rows of the surface those are is
                    // what the slice this thread was handed already says.
                    let y = first_row_of_a_thread + row;

                    // A row the picture does not land on is left exactly as the caller left it,
                    // which is the backdrop a picture carried off its band has left behind (see
                    // `fill_band_backdrop`).
                    let offset_y = y as i32 - frame.1;
                    if offset_y < 0 || offset_y >= frame.3 {
                        continue;
                    }

                    let sy = (offset_y as i64 * step_y as i64 + base_y).max(0) as u64;
                    let top_row = ((sy >> 32) as usize).min(source_height as usize - 1);
                    let bottom_row = (top_row + 1).min(source_height as usize - 1);
                    let wy = ((sy >> 24) & 0xFF) as u32;
                    let top = &bgra[top_row * row_bytes..top_row * row_bytes + row_bytes];
                    let bottom = &bgra[bottom_row * row_bytes..bottom_row * row_bytes + row_bytes];

                    for (x, pixel) in destination.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                        let offset_x = x as i32 - frame.0;
                        if offset_x < 0 || offset_x >= frame.2 {
                            continue;
                        }

                        let sx = (offset_x as i64 * step_x as i64 + base_x).max(0) as u64;
                        let left_column = ((sx >> 32) as usize).min(source_width as usize - 1);
                        let right_column = (left_column + 1).min(source_width as usize - 1);
                        let wx = ((sx >> 24) & 0xFF) as u32;

                        let [b, g, r, a] =
                            sample_bilinear(top, bottom, left_column * 4, right_column * 4, wx, wy);

                        if opaque {
                            pixel.copy_from_slice(&[b, g, r, a]);
                            continue;
                        }

                        match background {
                            TransparentBackground::Transparent => {
                                // The least claim where the picture leaves nothing, for the reason
                                // `compose_preview_row` gives it: a band a picture with
                                // transparency in it is drawn over is the pin's band, and a pixel
                                // of it with no coverage is a pixel Windows hands the press
                                // through to whatever stands behind the window.
                                if a == 0 {
                                    *pixel = [1, 1, 1, 1];
                                    continue;
                                }

                                let alpha = a as u32;
                                pixel[0] = ((b as u32 * alpha + 127) / 255) as u8;
                                pixel[1] = ((g as u32 * alpha + 127) / 255) as u8;
                                pixel[2] = ((r as u32 * alpha + 127) / 255) as u8;
                                pixel[3] = a;
                            }
                            TransparentBackground::Black => {
                                blend_pixel_over(&[b, g, r, a], pixel, 0, 0, 0);
                            }
                            TransparentBackground::White => {
                                blend_pixel_over(&[b, g, r, a], pixel, 255, 255, 255);
                            }
                            TransparentBackground::Checkerboard => {
                                let (square_r, square_g, square_b) =
                                    checkerboard_color(x as u32, y as u32);
                                blend_pixel_over(
                                    &[b, g, r, a],
                                    pixel,
                                    square_b as u32,
                                    square_g as u32,
                                    square_r as u32,
                                );
                            }
                        }
                    }
                }
            });
        }
    });
}

/// How many threads a band's worth of rows is worth being scaled by.
///
/// One per core, and never more than the rows can give a few each: a spawn costs a fraction of a
/// millisecond (eight of them measure 0.20 ms on the machine this was written on, sixteen 0.36 ms),
/// which is worth paying for a band with a window's worth of pixels in it and is not worth paying for
/// a caption strip or a thumbnail. Below that floor the caller's own thread scales the whole band,
/// which is what every band did before this existed.
pub(super) fn resample_threads(rows: usize) -> usize {
    /// The rows a thread is given before more of them are worth spawning: with a full window's band
    /// a few thousand rows, this is sixteen on a sixteen-core machine and three on a band of a
    /// hundred.
    const ROWS_A_THREAD_HAS_TO_HAVE: usize = 32;

    if rows < ROWS_A_THREAD_HAS_TO_HAVE {
        return 1;
    }

    std::thread::available_parallelism()
        .map(|cores| cores.get())
        .unwrap_or(1)
        .min(rows / ROWS_A_THREAD_HAS_TO_HAVE)
        .max(1)
}

/// How many units of a destination pixel the sampler's own mapping is kept in: the fraction of a pixel a
/// step is carried at, as `2^32` of them to the pixel.
///
/// It is the whole of what keeps a place that is not a whole pixel from being rounded away. Sixteen bits
/// of fraction — which is what the walk used to be kept in — has room for a *scale* and none at all for a
/// place's own fraction, and the quotient the step is made of is truncated to the last of its sixteen bits,
/// which is a sixteenth of a pixel of drift over a four-thousand-pixel band and a picture that creeps
/// sideways as it is scaled. Thirty-two bits leaves a hundred-thousandth of one, which is nothing any eye
/// or any display has; what it costs is one add and one clamp per pixel, measured at 0.47 ms of a band of
/// 3440 by 1440 with a 6000-pixel source against the 5.57 ms the same frame costs without it (see
/// `resample_into_band`).
pub(super) const SAMPLE_ONE: f64 = 4_294_967_296.0;

/// One sample of a frame at a point between four of its pixels: the four are weighted by how far
/// the point is from each of them, in 256ths, and the sum of the four weights is 65536.
#[inline]
pub(super) fn sample_bilinear(
    top: &[u8],
    bottom: &[u8],
    left: usize,
    right: usize,
    wx: u32,
    wy: u32,
) -> [u8; 4] {
    let (left_near, right_near) = (256 - wx, wx);
    let (top_near, bottom_near) = (256 - wy, wy);

    // The four taps of the square, named as the row and the column each is, rather than walked as
    // one array of corners with the row picked per tap: what the compiler makes of a walk is a
    // bounds check and a branch for every channel of every pixel, and what it makes of this is the
    // multiplies a vector multiply-add takes. A band's worth of pixels is millions of these, so it
    // is the one piece of the sampler worth writing out by hand.
    let (top_left, top_right) = (left_near * top_near, right_near * top_near);
    let (bottom_left, bottom_right) = (left_near * bottom_near, right_near * bottom_near);

    let mut sample = [0u8; 4];
    for channel in 0..4 {
        let value = (top[left + channel] as u32) * top_left
            + (top[right + channel] as u32) * top_right
            + (bottom[left + channel] as u32) * bottom_left
            + (bottom[right + channel] as u32) * bottom_right;

        sample[channel] = ((value + 32_768) >> 16) as u8;
    }

    sample
}

/// Draw the name of a pinned window's caption button over its media, if it has one to say.
///
/// It is a panel of its own hanging below the caption rather than a part of the caption, and it
/// is the one piece of chrome that is not a strip of its own: it needs a name measured through
/// GDI, a surface with a device context to measure and draw it on, and a place in the window
/// that is neither the strip nor the bar (see `pin_chrome::tooltip_layout`).
///
/// Nothing about it is asked of the window while it is up, and nothing is asked of it beyond
/// the one string the pin already holds: a name is a word or two of a program's own name, and
/// this is the whole of the drawing.
///
/// # Safety
///
/// `out` must be the window's own premultiplied surface, of at least `width * height` pixels,
/// and `width`/`height` that surface's own size. Nothing else is dereferenced.
/// Paint the find bar over a pinned page, wherever the paint says it is (see `text_find::find_bar`).
///
/// The card's panel and its three marks are put down straight into the window's own pixels, because
/// that is what they are: a card over the page, with the page behind it. The text is not, because GDI
/// needs a device context — it is drawn onto a surface of the card's own size and carried across (see
/// `pin_chrome::paint_find_bar`), the road the caption's tooltip takes.
///
/// A pin that holds no page, or a page whose bar is down, has nothing here and this is one answer of
/// `None`: nothing is allocated and nothing is drawn.
/// Draw the caret a pinned page is holding, in the row of the band the page's own frame begins at.
///
/// The place comes from the page and the line it is on comes from the frame the page last drew, so
/// the two are asked together and a caret whose line is not in that frame is a caret with nothing to
/// draw (see `text_preview::caret_rect`). Nothing is drawn for any other kind, and nothing is drawn
/// while the blink is in its dark half.
pub(super) fn paint_pin_caret(out: &mut [u8], width: i32, band_top: i32, paint: &PinnedPaint) {
    let Some(caret) = text_caret::caret_mark().filter(|caret| caret.lit) else {
        return;
    };
    let Some(palette) = pin_chrome::ChromePalette::current() else {
        return;
    };
    let Some(rect) = CURRENT_MEDIA.lock().ok().and_then(|media| {
        media
            .as_ref()
            .and_then(|media| media.text_state.as_ref())
            .and_then(|state| text_preview::caret_rect(&state.lines, caret.at))
    }) else {
        return;
    };

    pin_chrome::paint_text_caret(out, width, rect, band_top.max(0), &palette, paint.dpi);
}

pub(super) fn paint_pin_find_bar(out: &mut [u8], width: i32, paint: &PinnedPaint) {
    let (Some(placed), Some(palette)) = (
        paint.find_bar.as_ref(),
        pin_chrome::ChromePalette::current(),
    ) else {
        return;
    };

    let card = &placed.card;
    // The surface is the card's own size plus the row a switch's tooltip hangs in below it: the card's
    // text and that name are written on the one surface, and the name is carried across the window
    // below the card (see `find_bar_surface_size` and `paint_find_bar`).
    let wanted = pin_chrome::find_bar_surface_size(card, paint.dpi);
    FIND_SURFACE.with(|cell| {
        let mut surface = cell.borrow_mut();
        if surface
            .as_ref()
            .map(|surface| (surface.width, surface.height))
            != Some(wanted)
        {
            *surface = DibSurface::create(wanted.0, wanted.1);
        }
        let Some(surface) = surface.as_ref() else {
            return;
        };

        // The surface is blanked before it is used rather than left as the last query left it: what is
        // carried off it is decided by the alpha byte GDI leaves behind, and a run left opaque from
        // the last paint is a run drawn twice (see `TOOLTIP_SURFACE`).
        let blanked = unsafe {
            std::slice::from_raw_parts_mut(
                surface.bits(),
                surface.width as usize * surface.height as usize * 4,
            )
        };
        blanked.fill(0);

        pin_chrome::paint_find_bar(
            out,
            width,
            &palette,
            card,
            &placed.state,
            surface,
            paint.dpi,
        );
    });
}

pub(super) unsafe fn paint_pin_tooltip(
    out: &mut [u8],
    width: i32,
    height: i32,
    paint: &PinnedPaint,
    caption_height: i32,
) {
    let (Some(tooltip), Some(palette)) =
        (paint.tooltip.as_ref(), pin_chrome::ChromePalette::current())
    else {
        return;
    };

    // The buttons the caption was drawn with, so the name hangs off the button it belongs to
    // rather than off a box worked out a second time and a half a step out of step with it.
    let Some(anchor) =
        pin_chrome::button_boxes(width, caption_height, paint.dpi, paint.maximizable)
            .into_iter()
            .find(|button| button.kind == tooltip.kind)
            .map(|button| button.rect)
    else {
        return;
    };

    // A surface of the window's own size, because the name is measured and drawn through GDI
    // and GDI needs a device context — the layered surface has none of its own, and the
    // caption's is only as tall as the bar. It is a DIB section, so the text lands in memory
    // that is carried across rather than on a device, and it is kept between paints and rebuilt
    // only when the window changes size (see `TOOLTIP_SURFACE`).
    let wanted = (width.max(1) as u32, height.max(1) as u32);
    TOOLTIP_SURFACE.with(|cell| {
        let mut surface = cell.borrow_mut();
        if surface
            .as_ref()
            .map(|surface| (surface.width, surface.height))
            != Some(wanted)
        {
            *surface = DibSurface::create(wanted.0, wanted.1);
        }
        let Some(surface) = surface.as_ref() else {
            return;
        };

        // The surface is blanked before it is used rather than left as the last name left it:
        // what is carried off it afterwards is decided by the alpha byte GDI leaves behind, so a
        // run left opaque from the last paint is a run drawn twice.
        let blanked = unsafe {
            std::slice::from_raw_parts_mut(
                surface.bits(),
                surface.width as usize * surface.height as usize * 4,
            )
        };
        blanked.fill(0);

        let text_width = pin_chrome::measure_caption_text(surface, &tooltip.text, paint.dpi);
        let Some(panel) = pin_chrome::tooltip_layout(
            width,
            height,
            caption_height,
            anchor,
            text_width,
            paint.dpi,
        ) else {
            return;
        };

        pin_chrome::paint_tooltip(
            out,
            width,
            &palette,
            panel,
            pin_chrome::TooltipText {
                text: &tooltip.text,
                width: text_width,
                surface,
            },
            paint.dpi as f32 / 96.0,
        );
    });
}

/// A window that is not on screen is moved before the spinner is installed, so a
/// `WM_DPICHANGED` reset from crossing displays cannot discard it, and the spinner
/// is painted before the window is revealed, so the previous preview cannot flash
/// at the new place. It is also what moves a spinner whose box has changed size
/// while it was up: the frame is drawn at the size of the box it goes into.
pub(super) unsafe fn show_loading_spinner(hwnd: HWND, pl: &PendingLoad) {
    // A wait for a hover the pointer has left is not put up, and nothing of the
    // spinner is built for it — no media, no frame, no window — so a load the hook
    // has already dismissed cannot blink a box on screen in the meantime. The
    // guard is held for the rest of the function, which is what makes this check
    // and the window it writes one step (see `HIDDEN_EPOCH`), and the pointer is
    // asked the same question the reveal is: a wait belongs at the hand that is
    // still on the file, and not at one that has crossed to another item
    // (see `POINTER_ITEM_BOX`).
    let hidden = HIDDEN_EPOCH.lock().ok();
    if !hover_still_wanted(&hidden, pl) || !pointer_on_the_hovered_item() {
        return;
    }

    show_at_the_wait(
        hwnd,
        pl,
        create_loading_media(pl.spinner_side, pl.spinner_side),
    );
}

/// How long the mark a hover that came to nothing ends as stands before it goes: long enough to be
/// read by a hand that is not looking at the corner of the screen, and short enough not to sit over
/// the file it says nothing about.
pub(super) const FAILURE_MARK_MS: u64 = 3000;

/// Whether the mark a hover that came to nothing ended as has stood its three seconds and is to come
/// down.
///
/// Asked of the frame the window holds rather than of a clock the loop keeps, which is what makes it
/// safe to ask anywhere: a mark is the media of a hover that answered nothing, so a window that has
/// since become a pin's or shown a file is not a mark and is not taken down by a mark's clock. The
/// time is the mark's own `loading_start`, which is the one thing a kind that cannot load keeps
/// there — a pinned file's own cross carries none, and the two are otherwise the same frame (see
/// `show_failure_mark` and `unplayable_media`).
pub(super) fn failure_mark_due() -> bool {
    let Ok(media) = CURRENT_MEDIA.lock() else {
        return false;
    };

    media
        .as_ref()
        .filter(|media| matches!(media.media_type, MediaType::Unplayable))
        .and_then(|media| media.loading_start)
        .is_some_and(|up_at| up_at.elapsed() >= Duration::from_millis(FAILURE_MARK_MS))
}

/// The answer a hover whose wait ended with nothing is left with, in the box the wait had: the cross
/// a pin shows for a file that could not be drawn (see `unplayable_media`), standing where the arc
/// stood and taken down after `FAILURE_MARK_MS` (see `failure_mark_due`).
///
/// A wait that ends by vanishing cannot be told from one still going, which over a file this app can
/// read nothing of is a spinner that blinks out and a hand left waiting for a preview that is never
/// coming. The mark is the answer a pin gives to the same failure, so the two read as one thing, and
/// what it says is that the file was tried rather than that it is on its way. It stands where the
/// wait stood rather than following the hand as the arc did: a hand that moves along the item is a
/// hand reading the answer, and an answer carried around is a badge rather than a word.
///
/// Answers whether the mark is up: a hover the pointer has left is answered as it was before there
/// was a mark to show.
pub(super) unsafe fn show_failure_mark(hwnd: HWND, pl: &PendingLoad) -> bool {
    let hidden = HIDDEN_EPOCH.lock().ok();
    if !hover_still_wanted(&hidden, pl) || !pointer_on_the_hovered_item() {
        return false;
    }

    let mut mark = unplayable_media((pl.spinner_side, pl.spinner_side));
    // The clock the mark is taken down by rides on the frame it is: what is on screen is what says
    // how long it has been there, so a mark a pin has taken the place of is a mark that has gone.
    mark.loading_start = Some(Instant::now());
    show_at_the_wait(hwnd, pl, mark);

    true
}

/// The end of a hover whose wait answered nothing: the mark every failed file ends as, in the box
/// the wait had, or the window taken down where there is no hover left to answer.
///
/// The file the wait was for goes first — cancelled, since nothing on screen will be handed the
/// frame it was making, and cleared, so the mark is what the window holds rather than the frame
/// that failed (see `cancel_background_work`).
pub(super) unsafe fn take_the_wait_as_failed(hwnd: HWND, pending_load: &mut Option<PendingLoad>) {
    if let Ok(mut current) = CURRENT_MEDIA.lock() {
        if let Some(ref mut existing) = *current {
            existing.cancel_background_work();
        }
        *current = None;
    }

    if !pending_load
        .take()
        .is_some_and(|pl| show_failure_mark(hwnd, &pl))
    {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

/// Put a wait's own box on screen holding the frame it is given — the arc while the file is still
/// coming, the mark once it never will.
unsafe fn show_at_the_wait(hwnd: HWND, pl: &PendingLoad, media: MediaData) {
    let (x, y) = pl.spinner_pos;
    let side = pl.spinner_side as i32;

    // A window that is already on screen is not moved ahead of its frame, for the
    // reason the page's install gives: what a layered window shows between one
    // paint and the next is the surface it already has, stretched into whatever
    // box the window has, so a spinner whose box changed under it would be drawn
    // as a bar until the new frame lands. `UpdateLayeredWindow` applies the place
    // and the size with the frame, which is where the move below happens instead.
    let visible = IsWindowVisible(hwnd).as_bool();
    if !visible {
        let _ = MoveWindow(hwnd, x, y, side, side, false);
    }

    if let Ok(mut current) = CURRENT_MEDIA.lock() {
        *current = Some(media);
    }

    if visible {
        render_layered_preview_at(hwnd, x, y);
    } else {
        render_layered_preview(hwnd);
    }
    pin_lifecycle::cancel_deferred_preview_hide();
    let _ = SetWindowPos(
        hwnd,
        band_place(),
        x,
        y,
        side,
        side,
        SWP_NOACTIVATE | SWP_SHOWWINDOW,
    );
    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }

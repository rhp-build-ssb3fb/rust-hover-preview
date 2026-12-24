//! One loader per kind of file, each answering a room with a `MediaData`: pictures, engine
//! drawings, comics, vectors, documents, text, archives and a film's first frame.

use super::*;

/// Load a static image (JPG, PNG, BMP, static WebP, etc.)
///
/// Decoding one costs a full decode, a resample and two whole-buffer conversions,
/// and a file list is a place a pointer is swept back and forth over, so a frame
/// that has already been built is handed back rather than built again.
pub(super) fn load_static_image(
    path: &PathBuf,
    max_width: u32,
    max_height: u32,
    preview_scale: PreviewScale,
) -> Option<MediaData> {
    // The header carries the image's own size, which is what the layout and the
    // resample are computed from, so it is read first: it names the box the frame
    // would be decoded into, and so the key that frame is held under.
    let dimensions = image_dimensions_with_header_check(path);

    // A texture is a picture to everything below this line, and a kind of its own to what
    // draws it: what a `.dds` preview is composited over is the tray's texture backdrop
    // rather than a picture's (see the `Background` submenu and `dds_image`).
    let kind = if dds_image::is_dds_file(path) {
        MediaType::Dds
    } else {
        MediaType::StaticImage
    };

    let cache_key = dimensions.map(|(width, height)| {
        let (target_width, target_height) =
            scale_dimensions(width, height, max_width, max_height, preview_scale);

        ImageCacheKey {
            path: path.to_path_buf(),
            version: file_version(path),
            width: target_width,
            height: target_height,
            page: 0,
            spread: false,
            right_to_left: false,
        }
    });

    if let Some(key) = cache_key.as_ref() {
        if let Some(frame) = image_cache_get(key) {
            return Some(static_image_media(frame, kind));
        }
    }

    // A header that would not report its dimensions is not a reason to refuse the
    // file: the decoder has the last word on whether it is an image at all, and a
    // frame measured this way is simply not held.
    //
    // A picture of a format this app's own decoder does not read is asked of the codec
    // Windows has for it instead, and that one is handed the box the layout planned
    // rather than the file's own size: what it decodes is the preview, and what it
    // hands back is already in the pixel order the frame is composed in, so the
    // resample and the two conversions are not paid for either; see `wic_image`.
    let (pixels, target_width, target_height) = if wic_image::is_codec_file(path) {
        let (width, height) = match cache_key.as_ref() {
            Some(key) => (key.width, key.height),
            // A picture whose size would not be read has no size to take a share of,
            // so what it is decoded into is the box the layout has.
            None => (max_width, max_height),
        };

        // The WebP codec is the one of them that is a Store package rather than
        // something Windows has, so a machine without it — a Windows 10 machine,
        // usually — is answered by libwebp instead, which is in the binary for the
        // picture that moves; see `webp_image`. A `.dds` is the one of them the codec
        // reads a smaller set of than the format holds, so what it has no answer for —
        // the uncompressed formats, BC4 and BC5 — is asked of a decoder of this app's
        // own; see `dds_image`. Both are guarded by the file's own header, so being
        // asked about a picture that is neither costs a header rather than a file.
        let pixels = wic_image::decode(path, width, height)
            .or_else(|| dds_image::decode(path, width, height))
            .or_else(|| webp_image::decode(path, width, height))?;

        (pixels, width, height)
    } else {
        let img = decode_image_with_header_check(path)?;

        // A picture whose samples are light rather than levels — an EXR, a Radiance HDR —
        // is brought into eight bits before anything else is done with it. It is the one
        // thing that has to see the whole of the file's range, and the order is also the
        // cheaper one: what follows is a resample, and resampling one byte to the channel
        // is a quarter of the memory and a fraction of the time of resampling four bytes
        // of float (see `tone_map`).
        let img = match tone_mapped_image(&img) {
            Some(toned) => image::DynamicImage::ImageRgba8(toned),
            None => img,
        };

        let (orig_width, orig_height) = img.dimensions();
        let (width, height) = match cache_key.as_ref() {
            Some(key) => (key.width, key.height),
            None => scale_dimensions(
                orig_width,
                orig_height,
                max_width,
                max_height,
                preview_scale,
            ),
        };

        let resized = if width != orig_width || height != orig_height {
            img.resize_exact(width, height, image::imageops::FilterType::Triangle)
        } else {
            img
        };

        let rgba = resized.to_rgba8();

        (rgba_to_bgra(rgba.as_raw()), width, height)
    };

    let frame = Arc::new(ImageFrame::new(pixels, target_width, target_height, 0));

    if let Some(key) = cache_key {
        image_cache_put(key, Arc::clone(&frame));
    }

    Some(static_image_media(frame, kind))
}

/// The picture a design document is previewed from.
///
/// Three answers, in one order. Where an engine is installed the document itself is drawn
/// by it — `libreoffice_render` — and what comes back is a page, sharp at whatever size the
/// preview is shown at. Behind it are the pictures these formats keep of their own work,
/// which is what a machine without the engine is answered with, and what a document the
/// engine cannot read is answered with as well: the planar merged picture Photoshop writes
/// at the end of a file, decoded by `psd_image`, and the picture a project container, a
/// CorelDRAW document or a PostScript one holds, read by `project_image`, `cdr_image` and
/// `eps_image`. Which of those is asked is settled by the file's own header rather than by
/// its name, and each hands back the picture decoded into the box the layout planned rather
/// than at the size it is — which for a layered document can be enormous, and is why the
/// box is what is asked for rather than the size.
///
/// Everywhere else a design preview is a frame of this app's own: it is composed like a
/// picture, held in the image cache like one under the size it was made for, drawn over the
/// backdrop the tray keeps for this kind — `design_background`, a setting of its own — and
/// laid out at the share of the display `design_scale` names, which is what
/// `effective_preview_scale` has already read by the time this is called.
pub(super) fn load_design_preview(
    path: &Path,
    max_width: u32,
    max_height: u32,
    preview_scale: PreviewScale,
) -> Option<MediaData> {
    let (source_width, source_height) = design_dimensions(path)?;
    let (target_width, target_height) = scale_dimensions(
        source_width,
        source_height,
        max_width,
        max_height,
        preview_scale,
    );

    let key = ImageCacheKey {
        path: path.to_path_buf(),
        version: file_version(path),
        width: target_width,
        height: target_height,
        page: 0,
        spread: false,
        right_to_left: false,
    };

    if let Some(frame) = image_cache_get(&key) {
        return Some(static_image_media(frame, MediaType::Design));
    }

    // The page the engine drew comes first, where there is one; the readers below are the
    // fallback for a machine without the engine and for a document it has not drawn — a
    // name this list and the `[libre]` list both hold is drawn by the engine, and this is
    // only reached for one of those where these previews are what is being asked for. What
    // the engine drew comes back at the size the page fitted into the box rather than at
    // the box, so the frame is built from what was drawn.
    let (pixels, width, height) = if let Some(page) = libreoffice_render::rendered_page(path) {
        pdf_preview::render_first_page(&page, target_width, target_height)?
    } else {
        let pixels = if psd_image::is_psd_file(path) {
            psd_image::decode(path, target_width, target_height)
        } else {
            project_image::decode(path, target_width, target_height)
                .or_else(|| eps_image::decode(path, target_width, target_height))
        }?;

        (pixels, target_width, target_height)
    };

    let frame = Arc::new(ImageFrame::new(pixels, width, height, 0));

    image_cache_put(key, Arc::clone(&frame));

    Some(static_image_media(frame, MediaType::Design))
}

/// The page a render engine drew for a document, as a frame of `kind`.
///
/// What the engine hands back is a PDF, and this is the whole of what is asked of it: the
/// page's own size, the box the layout would place that size in, and page 1 rendered into
/// it — drawn at the size it is shown at rather than scaled up from a picture, which is the
/// reason a document an engine drew is worth asking for at all. The pages are cached by the
/// PDF path itself, under the size they were drawn at.
pub(super) fn load_engine_page(
    page: &Path,
    kind: MediaType,
    max_width: u32,
    max_height: u32,
    preview_scale: PreviewScale,
) -> Option<MediaData> {
    let (page_width, page_height) = pdf_preview::page_dimensions(page)?;
    let (target_width, target_height) = scale_dimensions(
        page_width,
        page_height,
        max_width,
        max_height,
        preview_scale,
    );

    // Held like any other still, by the file's version and the box it was drawn into: a
    // document a render engine drew is the same page every time it is asked for, and a raster
    // of it is what a second ask costs (see `load_pdf_first_page`).
    let key = ImageCacheKey {
        path: page.to_path_buf(),
        version: file_version(page),
        width: target_width,
        height: target_height,
        page: 0,
        spread: false,
        right_to_left: false,
    };

    if let Some(frame) = image_cache_get(&key) {
        return Some(static_image_media(frame, kind));
    }

    let (pixels, width, height) =
        pdf_preview::render_first_page(page, target_width, target_height)?;

    let frame = Arc::new(ImageFrame::new(pixels, width, height, 0));

    image_cache_put(key, Arc::clone(&frame));

    Some(static_image_media(frame, kind))
}

/// The first plate of a comic, drawn into the box the layout measured it for.
///
/// It is `load_pdf_first_page` for a book that is a container rather than a document: what is drawn
/// is a picture that is already in the file, decoded at the size the box asks for and composited
/// over the backdrop the book kind is drawn over. Nothing is waited on and nothing is converted —
/// the plate is read out of the archive, decoded and scaled in one go — so this is the one book of
/// the kind whose preview is made on the side that shows it.
pub(super) fn load_comic_page(
    path: &Path,
    max_width: u32,
    max_height: u32,
    preview_scale: PreviewScale,
) -> Option<MediaData> {
    let (page_width, page_height) = comic_preview::dimensions(path)?;

    let (target_width, target_height) = scale_dimensions(
        page_width,
        page_height,
        max_width,
        max_height,
        preview_scale,
    );
    let pixels = comic_preview::decode(path, target_width, target_height)?;

    Some(static_image_media(
        Arc::new(ImageFrame::new(pixels, target_width, target_height, 0)),
        MediaType::Comic,
    ))
}

/// The page a converted book is drawn from, drawn into the box the layout measured it for.
///
/// It is `load_engine_page` for the one engine whose page is a whole book rather than a page of a
/// document: what is drawn is the first page of that book which says anything about it, and the box
/// is that page's own size, so a book whose first page is a cover of one colour is previewed from
/// the page behind it rather than as the colour (see `pdf_preview::book_page`).
pub(super) fn load_book_page(
    page: &Path,
    max_width: u32,
    max_height: u32,
    preview_scale: PreviewScale,
) -> Option<MediaData> {
    let book = pdf_preview::book_page(page)?;
    let (page_width, page_height) = book.size;

    let (target_width, target_height) = scale_dimensions(
        page_width,
        page_height,
        max_width,
        max_height,
        preview_scale,
    );
    // The page a book is drawn from is the same page until the file is saved again, and finding
    // it walks the opening pages of the book: the frame is held like any other still, so the
    // walk and the raster behind it are paid once per file rather than once per hover (see
    // `load_pdf_first_page`).
    let key = ImageCacheKey {
        path: page.to_path_buf(),
        version: file_version(page),
        width: target_width,
        height: target_height,
        page: 0,
        spread: false,
        right_to_left: false,
    };

    if let Some(frame) = image_cache_get(&key) {
        return Some(static_image_media(frame, MediaType::Calibre));
    }

    let (pixels, width, height) = pdf_preview::render_book_page(page, target_width, target_height)?;

    let frame = Arc::new(ImageFrame::new(pixels, width, height, 0));

    image_cache_put(key, Arc::clone(&frame));

    Some(static_image_media(frame, MediaType::Calibre))
}

/// The page the render engine has drawn for an Office document — the fallback for a document
/// whose own application is not installed, and the page itself where the tray has asked the
/// engine for every Office document. Shown as the Office document it is either way.
///
/// Nothing is converted here, and nothing is waited on: a document the engine has not drawn
/// yet is answered with nothing, which is the wait the hover is already in — the loop has
/// asked the engine for the page, and the hover is replayed when it lands (see
/// `libre_render_is_due`). The page that *is* there is read at the share the layout measured
/// it for, and that share is the Office kind's: the file is what it is whichever engine drew
/// it (see `effective_preview_scale`).
///
/// A page the engine drew while it was the one being asked is not read once the choice is the
/// application's: a page is what the engine that is drawn by is asked for, and a document the
/// application is drawing is not shown the other engine's page until it is ready (see
/// `office_formats::page_engine`).
pub(super) fn load_engine_page_for_office(
    path: &Path,
    max_width: u32,
    max_height: u32,
    preview_scale: PreviewScale,
) -> Option<MediaData> {
    if office_formats::page_engine(path) != Some(OfficeEngine::LibreOffice) {
        return None;
    }

    let page = libreoffice_render::rendered_page(path)?;
    load_engine_page(
        &page,
        MediaType::Office,
        max_width,
        max_height,
        preview_scale,
    )
}

/// The picture the ImageMagick engine developed for a file, drawn as the picture it is.
///
/// Nothing is converted here, and nothing is waited on. Three things answer a hover in the
/// order they are worth asking:
///
/// * the frame this app has already built for this file at this box, which is the image cache
///   every other picture is kept in — a hit costs a lookup and no engine at all, which is what
///   a pointer swept back and forth over a folder of raws is answered with;
/// * the picture the engine developed, which is what the frame is built from: the one held in
///   the engine's hand for the hover that asked, or the page it wrote down for the hovers after
///   it — decoded from the bytes the engine wrote the picture as rather than from the source
///   file, resampled into the box the layout planned, and held in that same cache under the
///   file, its version and that box;
/// * and nothing at all, which is the wait the hover is already in — the loop has asked the
///   engine for the picture, and the hover is replayed when the answer lands (see
///   `magick_render_is_due`).
///
/// What the frame is composited over is `image_background` and what share of its own size it
/// is drawn at is the picture's, because that is what it is: a picture of this app's, in the
/// format a frame is composed in, held like any other.
pub(super) fn load_magick_picture(
    path: &Path,
    max_width: u32,
    max_height: u32,
    preview_scale: PreviewScale,
    cancel: &Arc<AtomicBool>,
) -> Option<MediaData> {
    // The size the engine developed this file at — which is the picture's own size rather
    // than the file's, since what the engine writes is a picture fitted into the room — and
    // what the frame is keyed by, together with the box it is drawn in.
    let cache_key = match imagemagick_render::dimensions(path) {
        Some((width, height)) => {
            let (target_width, target_height) =
                scale_dimensions(width, height, max_width, max_height, preview_scale);

            Some(ImageCacheKey {
                path: path.to_path_buf(),
                version: file_version(path),
                width: target_width,
                height: target_height,
                page: 0,
                spread: false,
                right_to_left: false,
            })
        }
        // A file the engine has developed nothing for is a file with no size to key a frame
        // by: what is coming is the engine's answer, and the frame it is drawn as is built
        // from that answer rather than placed in the cache under a size nothing knows.
        None => None,
    };

    if let Some(key) = cache_key.as_ref() {
        if let Some(frame) = image_cache_get(key) {
            return Some(static_image_media(frame, MediaType::Magick));
        }
    }

    // The picture the engine developed: the one in its hand, which is what a hover that asked
    // for it is waiting for — a hover that has moved on leaves it where it is, since what it is
    // waiting for is its own replay — or the page it wrote for the hovers after that one, which
    // is every hover since a restart.
    let developed = match imagemagick_render::take_developed(path) {
        Some(developed) => developed,
        None => imagemagick_render::read_page(path)?,
    };
    if cancel.load(Ordering::Acquire) {
        return None;
    }

    let (target_width, target_height) = scale_dimensions(
        developed.width,
        developed.height,
        max_width,
        max_height,
        preview_scale,
    );
    // A page that is there but does not decode is not a picture: it is given up, so that the
    // file behind it is developed again rather than read into the same nothing on every hover.
    let Some(image) = decode_png(&developed.png) else {
        imagemagick_render::forget_page(path);
        return None;
    };
    let (orig_width, orig_height) = image.dimensions();
    let resized = if target_width != orig_width || target_height != orig_height {
        image.resize_exact(
            target_width,
            target_height,
            image::imageops::FilterType::Triangle,
        )
    } else {
        image
    };

    let rgba = resized.to_rgba8();
    let frame = Arc::new(ImageFrame::new(
        rgba_to_bgra(rgba.as_raw()),
        target_width,
        target_height,
        0,
    ));

    if let Some(key) = cache_key {
        image_cache_put(key, Arc::clone(&frame));
    }

    Some(static_image_media(frame, MediaType::Magick))
}

/// The picture the engine wrote, decoded from the bytes it wrote it as — under the budget
/// every other decode of this app is answered under, and with the format asked for rather
/// than taken on trust.
pub(super) fn decode_png(png: &[u8]) -> Option<image::DynamicImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(png))
        .with_guessed_format()
        .ok()?;
    reader.limits(image_decode_limits());

    reader.decode().ok()
}

/// The drawing a vector file is previewed from.
///
/// Two readers answer for these files and both hand back a frame of the same kind: the
/// records an `.eps` carries, and the records a `.wmf` or an `.emf` is. Both ask the file
/// itself what it is rather than trusting its name, so which is asked first is only a
/// question of which is cheaper to turn down — the metafile reader is asked first for the
/// two names it is written as, and the encapsulated PostScript reader first for everything
/// else, since either of them refuses a file that is not its own after a header.
///
/// What comes back is the drawing replayed at the box the layout planned rather than a
/// picture resampled into it, which is what makes a preview of one sharp at any size the
/// display has. A file carrying a picture instead — a TIFF preview, which is what some
/// writers leave in an `.eps` — is resampled the way every other picture is.
pub(super) fn load_vector_preview(
    path: &Path,
    max_width: u32,
    max_height: u32,
    preview_scale: PreviewScale,
) -> Option<MediaData> {
    let (source_width, source_height) = vector_dimensions(path)?;
    let (target_width, target_height) = scale_dimensions(
        source_width,
        source_height,
        max_width,
        max_height,
        preview_scale,
    );

    let key = ImageCacheKey {
        path: path.to_path_buf(),
        version: file_version(path),
        width: target_width,
        height: target_height,
        page: 0,
        spread: false,
        right_to_left: false,
    };

    if let Some(frame) = image_cache_get(&key) {
        return Some(static_image_media(frame, MediaType::Vector));
    }

    let pixels = if metafile_image::is_metafile_name(path) {
        metafile_image::decode(path, target_width, target_height)
            .or_else(|| eps_image::decode(path, target_width, target_height))
    } else {
        eps_image::decode(path, target_width, target_height)
            .or_else(|| metafile_image::decode(path, target_width, target_height))
    }?;

    let frame = Arc::new(ImageFrame::new(pixels, target_width, target_height, 0));

    image_cache_put(key, Arc::clone(&frame));

    Some(static_image_media(frame, MediaType::Vector))
}

/// Render the first page of a PDF through the PDF engine built into Windows.
pub(super) fn load_pdf_first_page(
    path: &Path,
    max_width: u32,
    max_height: u32,
    preview_scale: PreviewScale,
) -> Option<MediaData> {
    let (page_width, page_height) = pdf_preview::page_dimensions(path).unwrap_or((
        pdf_preview::DEFAULT_PAGE_WIDTH,
        pdf_preview::DEFAULT_PAGE_HEIGHT,
    ));

    // A document drawn two pages at a time is a document two pages wide, and it is the *spread* that
    // is fitted into the room rather than one page of it: two pages each drawn at the size a single
    // page is drawn would be a preview wider than the display it is shown on (see `pdf_two_page`).
    let two_page = crate::engines::pdf_viewer::pdf_two_page();
    let right_to_left = crate::engines::pdf_viewer::pdf_right_to_left();
    // The page of the document the hover is on: its first, unless a wheel over the hover
    // turned it (see `hover_page`).
    let page = super::hover_page::page_for(path);
    let (drawn_width, drawn_height) = if two_page {
        (page_width.saturating_mul(2), page_height)
    } else {
        (page_width, page_height)
    };

    let (target_width, target_height) = scale_dimensions(
        drawn_width,
        drawn_height,
        max_width,
        max_height,
        preview_scale,
    );

    // A page is drawn where it is shown at, and drawing one is the document opened and a page
    // rastered — the whole of what a PDF hover costs. So the frame is held the way every other
    // still is held: by the file's version and the box it was drawn into (see
    // `load_static_image`). The pointer swept back over the same file, the same page shown
    // again by a pin, and a second look at a page a hand only passed over once are a lookup
    // rather than a second raster.
    let key = ImageCacheKey {
        path: path.to_path_buf(),
        version: file_version(path),
        width: target_width,
        height: target_height,
        page,
        spread: two_page,
        right_to_left: two_page && right_to_left,
    };

    if let Some(frame) = image_cache_get(&key) {
        if let Some(count) = super::hover_page::count_for(path) {
            super::media_data::set_page_position(page, count);
        }
        return Some(static_image_media(frame, MediaType::Pdf));
    }

    // **How many pages there are to turn to**, counted here where the document is about to be opened
    // anyway: the foot of the frame says which page this is of how many, and a press on an arrow
    // turns against the same number (see `hover_page::turn_the_page` and
    // `paint::draw_page_indicator`).
    if let Some(count) = pdf_preview::page_count(path) {
        super::hover_page::note_count(path, count);
        super::media_data::set_page_position(page, count);
    }

    let (pixels, width, height) = if two_page {
        pdf_preview::render_spread(path, page, target_width, target_height, right_to_left)?
    } else {
        pdf_preview::render_page_at(path, page, target_width, target_height)?
    };

    let frame = Arc::new(ImageFrame::new(pixels, width, height, 0));

    image_cache_put(key, Arc::clone(&frame));

    Some(static_image_media(frame, MediaType::Pdf))
}

/// Render a page of an Office document into the box the layout planned.
///
/// One source, and it is one this side reads rather than produces: the page the render tier
/// is holding in memory for the document — drawn by Office itself, or by the render engine
/// beside it where the document's own application is not installed, and shown under this
/// kind either way. A document with no page yet is answered with nothing, which is the wait
/// the hover is in, and the page is asked for by the loop the moment the hover is up (see
/// `request_office_render` and `libre_render_is_due`). The source's own aspect ratio is
/// preserved inside the box, so a page that is not the shape the layout assumed is
/// letterboxed instead of stretched.
pub(super) fn load_office_preview(
    path: &Path,
    max_width: u32,
    max_height: u32,
    preview_scale: PreviewScale,
    cancel: &Arc<AtomicBool>,
) -> Option<MediaData> {
    let (source_width, source_height) =
        office_preview::measure(path).unwrap_or_else(|| office_formats::default_page_size(path));
    let (target_width, target_height) = scale_dimensions(
        source_width,
        source_height,
        max_width,
        max_height,
        preview_scale,
    );

    let (pixels, width, height) =
        office_preview::render(path, target_width, target_height, Some(cancel))?;

    let frame = ImageFrame::new(pixels, width, height, 0);

    Some(MediaData {
        frames: vec![Arc::new(frame)],
        shared_frames: None,
        all_frames_loaded: None,
        current_frame: 0,
        last_frame_time: Instant::now(),
        media_type: MediaType::Office,
        stream_cancel: None,
        video_process: None,
        loading_start: None,
        text_state: None,
        audio_scale: None,
        animation: AnimationPlayback::default(),
        paused: false,
        shown_for_the_hand: None,
    })
}

/// Render a text file into the box the layout planned for it.
///
/// Unlike an image, text is not scaled to the box: the font is a fixed,
/// display-scaled size, and the box decides how many lines and columns are shown.
/// That is why the caller hands over the planned preview size rather than the
/// free space around the cursor — the two are the same thing to this renderer,
/// and using the planned size keeps the painted frame and the window in step.
pub(super) fn load_text_preview(
    path: &Path,
    width: u32,
    height: u32,
    dpi: u32,
    options: TextPreviewOptions,
) -> Option<MediaData> {
    let frame = text_preview::render_scrolled(path, 0, width, height, dpi, options, None, None)?;

    // Any text preview in full mode keeps its state, scrollable or not: the
    // pointer rests on it, its text can be selected, and a document that happens to
    // fit is simply one that cannot be scrolled.
    let state = options.full_mode.then(|| TextPreviewState {
        path: path.to_path_buf(),
        options,
        dpi,
        width: frame.width,
        height: frame.height,
        first_line: frame.first_line,
        visible_lines: frame.visible_lines,
        scrollable_lines: frame.scrollable_lines,
        scrollbar: frame.scrollbar,
        dragging: false,
        lines: frame.lines,
        selection: None,
        selecting: false,
        // A page that has just been drawn has no caret and no focus: the first press in the page puts
        // both down, and a bar blinking in a window nobody has worked in would be a field nobody has
        // clicked into (see `text_caret::page_has_focus`).
        focused: false,
        caret: None,
        caret_goal: None,
        caret_blink: text_find_field::CaretBlink::default(),
        pending_caret: Vec::new(),
        word_drag: None,
        click_run: None,
        drag_pointer: None,
        find: FindState::default(),
    });

    let frame = ImageFrame::new(frame.pixels, frame.width, frame.height, 0);

    Some(MediaData {
        frames: vec![Arc::new(frame)],
        shared_frames: None,
        all_frames_loaded: None,
        current_frame: 0,
        last_frame_time: Instant::now(),
        media_type: MediaType::Text,
        stream_cancel: None,
        video_process: None,
        loading_start: None,
        text_state: state,
        audio_scale: None,
        animation: AnimationPlayback::default(),
        paused: false,
        shown_for_the_hand: None,
    })
}

/// Load an archive's contents as a page of its own, the way a text preview is
/// loaded: measured first, then painted into exactly the box the layout planned.
///
/// Which kind the page comes out as is the caller's to say, because the same page is drawn for
/// two of them: an archive this app read itself is shown under `Archives`, and one an engine
/// listed under `Peazip` — the same reader of the same listing and the same painted frame, with
/// only the gate over the preview on screen differing between them.
pub(super) fn load_archive_preview(
    path: &Path,
    width: u32,
    height: u32,
    dpi: u32,
    options: ArchivePreviewOptions,
    media_type: MediaType,
    cancel: &AtomicBool,
) -> Option<MediaData> {
    let (pixels, width, height) = archive_preview::render(path, width, height, dpi, options)?;
    if cancel.load(Ordering::Acquire) {
        return None;
    }

    Some(MediaData {
        frames: vec![Arc::new(ImageFrame::new(pixels, width, height, 0))],
        shared_frames: None,
        all_frames_loaded: None,
        current_frame: 0,
        last_frame_time: Instant::now(),
        media_type,
        stream_cancel: None,
        video_process: None,
        loading_start: None,
        text_state: None,
        audio_scale: None,
        animation: AnimationPlayback::default(),
        paused: false,
        shown_for_the_hand: None,
    })
}

/// Extract video thumbnail using ffmpeg and create frames for preview
pub(super) fn load_video_thumbnail(
    path: &PathBuf,
    max_width: u32,
    max_height: u32,
    preview_scale: PreviewScale,
) -> Option<MediaData> {
    // Which engine plays this file is settled here, once, and everything below follows from it:
    // the media engine Windows has draws it into this app's own window, and FFmpeg's player or mpv
    // draws it in a window of its own (see `media_engine_plays`). The third answer is what this arm
    // is — a file nothing on this machine will play has no preview at all, which is the whole of
    // what a name only `[ffmpeg]` carries means on a machine with no FFmpeg, and what a name of
    // `[video]` means there once the engine has turned the file down. A box nothing would ever be
    // drawn into is not a preview, and the load that returned nothing is the branch that takes
    // the window down rather than one that fills it with a placeholder.
    let native = match video_route(path) {
        VideoRoute::MediaEngine => true,
        VideoRoute::Ffplay | VideoRoute::Mpv => false,
        VideoRoute::NoPreview => return None,
    };

    let geometry = match probe_video_geometry(path) {
        ProbedGeometry::Measured(geometry) => geometry,
        // No geometry, and the engine that would play the file cannot open it either: a
        // file this machine has no reader for is answered with no preview rather than with
        // a 16:9 box nothing would be drawn into.
        ProbedGeometry::Unmeasurable if native => return None,
        // FFmpeg is the one that would play it, so the box the layout uses is the one it
        // has always used for a file ffprobe could not measure.
        ProbedGeometry::Unmeasurable => VideoGeometry {
            width: 1920,
            height: 1080,
            frame_width: 1920,
            frame_height: 1080,
            crop: None,
            duration: None,
            // A file nothing could read is a file whose subtitle streams are unknown, which is
            // answered the same way as a file known to have none: the player is told nothing,
            // because a `-sst` guessed at is a specifier it may refuse outright (see
            // `video_subtitles`).
            subtitles: SubtitleStreams::default(),
            // And no sidecar either, which is the same answer for the same reason: this box is
            // built here rather than read out of the cache, and the only thing that answers the
            // question — the folder beside the film — is a read this thread has no reason to make
            // for a file nothing could read in the first place (see `video_sidecar`).
            sidecar: None,
            // And nothing derived either, for the same reason once more: no extraction runs for
            // a film nothing could read, so there are no small files and no pass to have failed
            // (see `subtitle_files`).
            derived: None,
            // And nothing this box's launch could ask for a copy from: the codec names come out
            // of a header read, and this box is built for a file whose header could not be read
            // at all (see `subtitle_files::request_extraction`).
            subtitle_codecs: Vec::new(),
            attachment_codecs: Vec::new(),
            subtitle_extraction_failed: false,
        },
    };

    let (target_width, target_height) = scale_dimensions(
        geometry.width,
        geometry.height,
        max_width,
        max_height,
        preview_scale,
    );

    // Create a placeholder frame (dark gray) while video plays
    let placeholder_pixels = vec![40u8; (target_width * target_height * 4) as usize];

    let frame = ImageFrame::new(placeholder_pixels, target_width, target_height, 0);

    Some(MediaData {
        frames: vec![Arc::new(frame)],
        shared_frames: None,
        all_frames_loaded: None,
        current_frame: 0,
        last_frame_time: Instant::now(),
        media_type: if native {
            MediaType::NativeVideo
        } else {
            MediaType::Video
        },
        stream_cancel: None,
        video_process: None,
        loading_start: None,
        text_state: None,
        audio_scale: None,
        animation: AnimationPlayback::default(),
        paused: false,
        shown_for_the_hand: None,
    })
}

#[cfg(test)]
mod pdf_hover_tests {
    /// One of these tests at a time.
    ///
    /// The capture test turns `PDF -> Two Page` on in the process's own configuration to draw a
    /// spread, and the hover measured beside it was measured with that row on: a page of 706 by
    /// 1000 was answered with a frame of 1400 by 991, which is a spread and not the page that was
    /// drawn (see `pdf_hover_is_a_lookup_after_the_first_draw`). The configuration is one value for
    /// the whole process, so a test that changes it owns the process while it does.
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    use super::super::paint::{compose_media_into_band, BandTarget};
    use super::super::surfaces::print_window_pixels;
    use super::*;
    use crate::config::config::PreviewScale;

    /// A two-page PDF, written the way the format is written: a cross-reference table of the byte
    /// offset each object begins at, and a trailer naming the catalogue.
    fn two_page_pdf() -> Vec<u8> {
        fn page_content(page: &str) -> String {
            format!(
                "1 0 0 RG 3 w 40 40 515 762 re S BT /F1 36 Tf 72 700 Td ({page}) Tj ET \
                 0 0 1 RG 3 w 72 660 m 523 660 l S"
            )
        }

        let first = page_content("Page one");
        let second = page_content("Page two");

        let objects: Vec<String> = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R 6 0 R] /Count 2 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>".to_string(),
            format!("<< /Length {} >>\nstream\n{first}\nendstream", first.len() + 1),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 5 0 R >> >> /Contents 7 0 R >>".to_string(),
            format!("<< /Length {} >>\nstream\n{second}\nendstream", second.len() + 1),
        ];

        let mut document: Vec<u8> = Vec::new();
        document.extend_from_slice(b"%PDF-1.4\n");

        let mut offsets: Vec<usize> = Vec::with_capacity(objects.len());
        for (index, body) in objects.iter().enumerate() {
            offsets.push(document.len());
            document.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
        }

        let xref_at = document.len();
        document.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
        document.extend_from_slice(b"0000000000 65535 f \n");
        for offset in &offsets {
            document.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        document.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_at}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );

        document
    }

    /// The frame a preview is drawn from, as the RGBA a PNG holds: the frame's own pixels are
    /// BGRA, which is what a Windows surface is.
    fn rgba_of(frame: &ImageFrame) -> Vec<u8> {
        let mut rgba = Vec::with_capacity(frame.pixels.len());
        for pixel in frame.pixels.chunks_exact(4) {
            rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
        }
        rgba
    }

    /// What a hover on a PDF pays, measured through the loader a hover goes through: the document
    /// opened and a page rastered the first time, and the frame the image cache holds the second
    /// time — which is the whole of the change, said in numbers rather than by inspection.
    #[test]
    fn pdf_hover_is_a_lookup_after_the_first_draw() {
        let _one = ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|held| held.into_inner());
        pdf_preview::initialize_apartment();

        let folder = std::env::temp_dir().join("rust-hover-preview-pdf-instant");
        std::fs::create_dir_all(&folder).expect("a folder to write the document into");
        let path = folder.join("two-pages.pdf");
        std::fs::write(&path, two_page_pdf()).expect("a document to hover");

        let (room_width, room_height) = (1400, 1000);

        let started = Instant::now();
        let cold_media =
            load_pdf_first_page(&path, room_width, room_height, PreviewScale::FitToScreen)
                .expect("the first page of the document");
        let cold = started.elapsed();

        let started = Instant::now();
        let warm_media =
            load_pdf_first_page(&path, room_width, room_height, PreviewScale::FitToScreen)
                .expect("the same page, handed back");
        let warm = started.elapsed();

        println!("PDF hover, first ask of the file: {cold:?}");
        println!("PDF hover, next ask of the same file: {warm:?}");

        assert_eq!(
            (cold_media.current_width(), cold_media.current_height()),
            (warm_media.current_width(), warm_media.current_height()),
            "the frame handed back is the page that was drawn"
        );
        assert!(
            warm_media.current_width() > 0 && warm_media.current_height() > 0,
            "the page was drawn at a size rather than not at all"
        );
        assert!(
            warm < Duration::from_millis(20),
            "a second hover of the same file is a lookup rather than a second raster, and took {warm:?}"
        );
        assert!(
            warm * 4 < cold,
            "the frame the cache holds is what a second hover pays, and it took {warm:?} against the \
             first ask's {cold:?}"
        );

        let frame = &warm_media.frames[0];
        let shots = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("preview-shots");
        std::fs::create_dir_all(&shots).expect("a folder to write the picture into");
        let shot = shots.join("pdf-hover-page.png");
        image::save_buffer(
            &shot,
            &rgba_of(frame),
            frame.width,
            frame.height,
            image::ExtendedColorType::Rgba8,
        )
        .expect("a picture of the page");

        println!(
            "PDF hover, the frame the second ask drew: {}",
            shot.display()
        );
    }

    /// **A hover's page box is measured on a thread that can read it.**
    ///
    /// A PDF is measured off the preview thread, and the reader that measure asks is
    /// `Windows.Data.Pdf`, which needs an apartment on the thread that calls it (see
    /// `pdf_preview::initialize_apartment`). This thread deliberately takes none: the only
    /// thread that reads the document here is the measure thread, so what the test proves is
    /// that the measure thread takes its own. A read that cannot answer is the hover that never
    /// shows, because the layout goes on placing the spinner for as long as the file is on the
    /// list of reads running (see `measure_waiting`) — the "it keeps loading" a hover of a PDF
    /// was reported as.
    #[test]
    fn pdf_hover_measure_answers_on_a_thread_of_its_own() {
        let folder = std::env::temp_dir().join("rust-hover-preview-pdf-measure");
        std::fs::create_dir_all(&folder).expect("a folder to write the document into");
        let path = folder.join("measured.pdf");
        std::fs::write(&path, multi_page_pdf(6)).expect("a document of six pages");

        // A file nothing has measured is the wait for its box rather than a box, which is what
        // the layout places the spinner by (see `measured_off_the_tick`).
        let started = Instant::now();
        assert_eq!(
            super::super::dimensions::pdf_page_box(&path),
            Some((office_preview::WAITING_BOX, office_preview::WAITING_BOX)),
            "a file nothing has measured yet is the wait for its box"
        );

        // The measure answers, on its own thread, within the cap the layout waits for it.
        while super::super::hover_facts::measure_waiting(&path) {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "the measure of a PDF never answered, which is a hover that spins forever"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let took = started.elapsed();

        // And what it answered with is the page's own size, which is the same answer the reader
        // gives when it is asked on a thread that has an apartment.
        let held = super::super::hover_facts::held_box(
            &path,
            &file_version(&path),
            &super::super::hover_facts::MeasureScope::File,
        );
        println!("PDF hover, the box measured off the tick in {took:?}: {held:?}");
        // The page is A4 in points, 595 by 842, and what the reader answers in is DIPs, which are
        // 96ths of an inch rather than 72nds: the box is the same page said in the units the
        // layout is measured in (see `page_size_in_dips`).
        assert_eq!(
            held,
            Some(Some((793, 1123))),
            "the measure thread answered with the page's own size rather than with nothing"
        );
        assert!(
            took < super::super::hover_facts::MEASURE_WAIT_CAP,
            "the box landed inside the wait a hover is given, and took {took:?}"
        );
    }
    /// A document of several pages, written the way the format is written: a cross-reference table of
    /// the byte offset each object begins at, and a trailer naming the catalogue. Every page carries
    /// its own number and a rule of its own colour, so a picture of two of them side by side says
    /// which page is on which side.
    fn multi_page_pdf(pages: usize) -> Vec<u8> {
        fn page_content(number: usize) -> String {
            let red = ((number * 37) % 190) as f32 / 190.0;
            let green = ((number * 73) % 190) as f32 / 190.0;
            let blue = ((number * 111) % 190) as f32 / 190.0;
            format!(
                "0 0 0 RG 3 w 40 40 515 762 re S \
                 {red:.3} {green:.3} {blue:.3} rg 60 640 475 70 re f \
                 BT /F1 56 Tf 0 0 0 rg 60 400 Td (Page {number}) Tj ET"
            )
        }

        let font_number = 3 + 2 * pages;
        let kids: String = (0..pages)
            .map(|index| format!("{} 0 R ", 3 + 2 * index))
            .collect();

        let mut objects: Vec<String> = Vec::new();
        objects.push("<< /Type /Catalog /Pages 2 0 R >>".to_string());
        objects.push(format!("<< /Type /Pages /Kids [{kids}] /Count {pages} >>"));
        for index in 0..pages {
            objects.push(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 \
                 {font_number} 0 R >> >> /Contents {} 0 R >>",
                4 + 2 * index
            ));
            let content = page_content(index + 1);
            objects.push(format!(
                "<< /Length {} >>\nstream\n{content}\nendstream",
                content.len() + 1
            ));
        }
        objects.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string());

        let mut document: Vec<u8> = Vec::new();
        document.extend_from_slice(b"%PDF-1.4\n");

        let mut offsets: Vec<usize> = Vec::with_capacity(objects.len());
        for (index, body) in objects.iter().enumerate() {
            offsets.push(document.len());
            document.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
        }

        let xref_at = document.len();
        document.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
        document.extend_from_slice(b"0000000000 65535 f \n");
        for offset in &offsets {
            document.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        document.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_at}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );

        document
    }

    /// A frame of BGRA pixels as the RGBA a PNG holds, laid over the backdrop a card is looked at
    /// against.
    ///
    /// **The card's corners are cut through to what is behind it** (see `draw_card_chrome`), and the
    /// surface's alpha is what says so. A PNG that kept that alpha would show the cut as whatever the
    /// viewer makes of transparency — black, in most of them — which is a picture of a card with black
    /// corners rather than of the card. So the frame is composited over a slate stand-in for the
    /// desktop: the surface is premultiplied, so the composite is the pixel plus the backdrop taken
    /// at what the pixel does not cover, and a corner comes out as the backdrop the way the desktop
    /// shows through it on screen.
    fn rgba_of_pixels(pixels: &[u8]) -> Vec<u8> {
        const BACKDROP: [u8; 3] = [0x6E, 0x74, 0x80];
        let mut rgba = Vec::with_capacity(pixels.len());
        for pixel in pixels.chunks_exact(4) {
            let alpha = pixel[3] as u32;
            let mut out = [0u8; 4];
            for channel in 0..3 {
                let over = pixel[channel] as u32 + BACKDROP[channel] as u32 * (255 - alpha) / 255;
                out[channel] = over.min(255) as u8;
            }
            out[3] = 255;
            rgba.extend_from_slice(&[out[2], out[1], out[0], out[3]]);
        }
        rgba
    }

    /// The app's drawing in a real window, captured with the call the app captures a window with.
    ///
    /// The window is made off the screen and never shown to a hand: what `PrintWindow` reads back is
    /// the frame the app composed into it, which is the picture a hover of the document is. Two of
    /// them are captured — the single page a hover shows, and the same document as a two-page spread
    /// read right to left, which is what the pin's band shows with the row on — so the pictures are of
    /// the feature rather than of a test's own drawing.
    /// The hover's own card, painted by the app's real paint entry and read back out of the layered
    /// surface it composed, in both bundled themes.
    ///
    /// The window handle is only the key the surface is kept under: `ensure_layered_surface` makes a
    /// DIB for a handle, and `render_layered_preview_at` composes the whole frame into it before any
    /// window is asked to show anything — which is what makes a card lookable at on a runner with no
    /// hand on the mouse.
    #[test]
    fn the_hover_card_is_captured_in_both_themes() {
        let _one = ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|held| held.into_inner());

        let folder = std::env::temp_dir().join("rust-hover-preview-windows");
        std::fs::create_dir_all(&folder).expect("a folder to write the source into");
        let path = folder.join("card-fixture.rs");
        std::fs::write(
            &path,
            r#"//! A fixture for the card's own picture.
//!
//! Every kind of token the highlighter paints, so the card is a picture of a page
//! rather than of a blank box.

use std::collections::HashMap;

pub struct Greeting {
    pub name: String,
    pub times: u32,
}

impl Greeting {
    pub fn new(name: &str) -> Self {
        Self { name: name.to_string(), times: 1 }
    }

    pub fn say(&self) -> String {
        let mut line = String::from("hello, ");
        line.push_str(&self.name);
        line.push('!');
        line
    }
}

fn main() {
    let mut seen: HashMap<String, u32> = HashMap::new();
    for word in ["alpha", "beta", 42.to_string().as_str()] {
        let greeting = Greeting::new(word);
        *seen.entry(word.to_string()).or_insert(0) += 1;
        println!("{} {}", greeting.say(), 0xff_u8 as char);
    }
    // A comment that is long enough to wrap the line and show the layout's own margin.
    assert!(seen.len() == 3, "three words were counted, not {}", seen.len());
}
"#,
        )
        .expect("a source file to hover");

        let shots = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("preview-shots");
        std::fs::create_dir_all(&shots).expect("a folder to write the pictures into");

        for (name, theme, key) in [
            ("card-light.png", TextTheme::Light, 0x5A17_0001isize),
            ("card-dark.png", TextTheme::Dark, 0x5A17_0002isize),
        ] {
            let options = TextPreviewOptions {
                theme,
                markdown_mode: MarkdownMode::Rendered,
                font_scale_percent: 125,
                full_mode: false,
            };
            let media =
                load_text_preview(&path, 900, 620, 96, options).expect("the page a hover shows");
            let width = media.current_width();
            let height = media.current_height();
            assert!(width > 0 && height > 0, "{name} has a box to paint");
            // The caption line is read where the path is, which the loader the paint path is handed
            // a frame by is not: the picture is of the card a hover puts up, so the caption is set the
            // way a hover sets it.
            super::super::media_data::set_card_caption(&path);
            let (card_width, card_height) = super::super::paint::card_size_for((width, height));
            assert!(
                card_width > width && card_height > height,
                "{name} is a card around the page, not the page"
            );
            if let Ok(mut current) = super::super::media_data::CURRENT_MEDIA.lock() {
                *current = Some(media);
            }
            unsafe {
                super::super::paint::render_layered_preview_at(
                    HWND(key as *mut core::ffi::c_void),
                    0,
                    0,
                )
            };
            let pixels = super::super::surfaces::LAYERED_SURFACES.with(|cell| {
                cell.borrow()
                    .iter()
                    .find(|(held, _)| *held == key)
                    .map(|(_, surface)| unsafe {
                        std::slice::from_raw_parts(
                            surface.bits,
                            card_width as usize * card_height as usize * 4,
                        )
                        .to_vec()
                    })
            });
            let pixels = pixels.expect("the surface the card was composed into");
            // A card that painted nothing is nothing everywhere, and that is not a card worth
            // looking at: a quarter of it has to be something before it is saved.
            let painted = pixels.chunks_exact(4).filter(|pixel| pixel[3] > 0).count();
            assert!(
                painted > pixels.len() / 4 / 4,
                "{name} painted a card: {painted} of {} pixels are not nothing",
                pixels.len() / 4
            );
            // **The caption line is a line of text on the card's foot**, and a card without one is a
            // card whose caption the paint did not reach: the band holds pixels the card's own colour
            // does not, or it does not.
            let band_top =
                (card_height - super::super::paint::CARD_CAPTION_PIXELS) as usize;
            let stride = card_width as usize * 4;
            let surface = pixels[band_top * stride + (card_width as usize - 3) * 4];
            let glyphs = (band_top..card_height as usize)
                .flat_map(|row| (0..card_width as usize).map(move |x| (row, x)))
                .filter(|(row, x)| {
                    let at = row * stride + x * 4;
                    (pixels[at] as i32 - surface as i32).abs() > 24
                })
                .count();
            assert!(
                glyphs > 40,
                "{name} carries a caption line: {glyphs} pixels of it are not the card's colour"
            );
            // The band is opaque on the card: a caption line drawn over a hole in the card would be
            // a foot the desktop shows through (see `draw_card_caption`). The card's own corners are
            // cut through the band as they are cut through everything else, so the check is of the
            // band inside them rather than of its last few pixels on each side.
            let edge = 20usize;
            let clear = (band_top..card_height as usize)
                .flat_map(|row| (edge..card_width as usize - edge).map(move |x| (row, x)))
                .filter(|(row, x)| pixels[row * stride + x * 4 + 3] != 255)
                .count();
            assert!(clear == 0, "{name} has {clear} see-through pixels in its caption band");
            image::save_buffer(
                shots.join(name),
                &rgba_of_pixels(&pixels),
                card_width,
                card_height,
                image::ExtendedColorType::Rgba8,
            )
            .expect("the picture is written");
        }
        if let Ok(mut current) = super::super::media_data::CURRENT_MEDIA.lock() {
            *current = None;
        }
    }

    #[test]
    fn pdf_hover_and_a_right_to_left_spread_are_captured_in_windows() {
        let _one = ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|held| held.into_inner());
        use windows::core::w;
        use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
        use windows::Win32::Graphics::Gdi::{BitBlt, HDC, SRCCOPY};
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassExW, ShowWindow,
            SW_SHOWNOACTIVATE, WINDOW_EX_STYLE, WM_ERASEBKGND, WM_PRINT, WM_PRINTCLIENT,
            WNDCLASSEXW, WS_POPUP,
        };

        // The frame the window is painted with: the surface the app's own composition wrote into,
        // and its size. The window procedure is called on this thread, so the surface is this
        // thread's too.
        thread_local! {
            static THE_FRAME: std::cell::RefCell<Option<(HDC, i32, i32)>> =
                std::cell::RefCell::new(None);
        }

        unsafe extern "system" fn paint_the_frame(
            hwnd: HWND,
            message: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            if message == WM_PRINT || message == WM_PRINTCLIENT {
                let target = HDC(lparam.0 as *mut core::ffi::c_void);
                THE_FRAME.with(|held| {
                    if let Some((source, width, height)) = *held.borrow() {
                        let _ = BitBlt(target, 0, 0, width, height, source, 0, 0, SRCCOPY);
                    }
                });
                return LRESULT(0);
            }

            if message == WM_ERASEBKGND {
                return LRESULT(1);
            }

            DefWindowProcW(hwnd, message, wparam, lparam)
        }

        /// The class the capture window is made from, registered once for the run.
        fn register_the_capture_class() {
            static REGISTERED: std::sync::Once = std::sync::Once::new();
            REGISTERED.call_once(|| unsafe {
                let hinstance = GetModuleHandleW(None).expect("the module's own handle");
                let class = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(paint_the_frame),
                    hInstance: hinstance.into(),
                    lpszClassName: w!("RHP_PDF_CAPTURE"),
                    ..Default::default()
                };
                RegisterClassExW(&class);
            });
        }

        pdf_preview::initialize_apartment();

        let folder = std::env::temp_dir().join("rust-hover-preview-windows");
        std::fs::create_dir_all(&folder).expect("a folder to write the document into");
        let path = folder.join("six-pages.pdf");
        std::fs::write(&path, multi_page_pdf(6)).expect("a document of six pages");

        let shots = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("preview-shots");
        std::fs::create_dir_all(&shots).expect("a folder to write the pictures into");

        // The frame the app composed, in a window, captured.
        let capture = |pixels: &[u8], width: u32, height: u32, name: &str| -> Option<(u32, u32)> {
            let surface = DibSurface::create(width, height)?;
            unsafe {
                let out = std::slice::from_raw_parts_mut(
                    surface.bits(),
                    (width as usize) * (height as usize) * 4,
                );
                compose_media_into_band(
                    pixels,
                    width,
                    height,
                    (width, height),
                    TransparentBackground::Black,
                    true,
                    BandTarget {
                        out,
                        width,
                        origin_y: 0,
                        height,
                        frame: (0, 0, width as i32, height as i32),
                        exact: (0.0, 0.0, width as f32, height as f32),
                    },
                );
            }

            THE_FRAME.with(|held| {
                *held.borrow_mut() = Some((surface.dc, width as i32, height as i32));
            });

            register_the_capture_class();
            let window = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("RHP_PDF_CAPTURE"),
                    w!(""),
                    WS_POPUP,
                    -4000,
                    -4000,
                    width as i32,
                    height as i32,
                    None,
                    None,
                    None,
                    None,
                )
            }
            .ok()?;
            unsafe {
                ShowWindow(window, SW_SHOWNOACTIVATE);
            }

            let captured = super::super::capture_probe::window_pixels(window);

            unsafe {
                let _ = DestroyWindow(window);
            }
            THE_FRAME.with(|held| *held.borrow_mut() = None);

            let (pixels, captured_width, captured_height) = captured?;
            // A capture that painted nothing is all black or all paper, and neither is a page: the
            // picture has to hold both ink and the paper around it before it is worth saving.
            let (ink, paper) = super::super::capture_probe::ink_and_paper(&pixels);
            let total = pixels.len() / 4;
            assert!(
                ink > 200 && paper > total / 2,
                "the window painted a page: {ink} inked pixels of {total}, {paper} of paper"
            );
            image::save_buffer(
                shots.join(name),
                &rgba_of_pixels(&pixels),
                captured_width,
                captured_height,
                image::ExtendedColorType::Rgba8,
            )
            .ok()?;

            Some((captured_width, captured_height))
        };

        let hover = load_pdf_first_page(&path, 1400, 1000, PreviewScale::FitToScreen)
            .expect("the page a hover shows");
        let page = &hover.frames[0];
        let (width, height) = capture(
            &page.pixels,
            page.width,
            page.height,
            "pdf-hover-window.png",
        )
        .expect("a window of the hover");
        println!(
            "PDF hover window: {width} by {height}, {}",
            shots.join("pdf-hover-window.png").display()
        );

        // The same document as a two-page spread read the ordinary way, which is the band a pinned
        // document shows with `PDF -> Two Page` on and `Right to Left` off. Both directions are
        // captured, because a spread drawn in the wrong order is a picture someone can see rather
        // than a setting someone has to trust.
        if let Ok(mut config) = crate::CONFIG.lock() {
            config.pdf_two_page = true;
            config.pdf_right_to_left = false;
        }

        let spread_left_to_right =
            load_pdf_first_page(&path, 1400, 1000, PreviewScale::FitToScreen)
                .expect("the spread a pinned document shows left to right");

        if let Ok(mut config) = crate::CONFIG.lock() {
            config.pdf_two_page = false;
            config.pdf_right_to_left = false;
        }

        let left_to_right = &spread_left_to_right.frames[0];
        let (width, height) = capture(
            &left_to_right.pixels,
            left_to_right.width,
            left_to_right.height,
            "pdf-pin-spread-left-to-right.png",
        )
        .expect("a window of the spread read left to right");
        println!(
            "PDF hover spread, left to right: {width} by {height}, {}",
            shots.join("pdf-pin-spread-left-to-right.png").display()
        );

        // And the same document as a two-page spread read right to left, which is the band a pinned
        // document shows with `PDF -> Two Page` and `Right to Left` on.
        if let Ok(mut config) = crate::CONFIG.lock() {
            config.pdf_two_page = true;
            config.pdf_right_to_left = true;
        }

        let spread = load_pdf_first_page(&path, 1400, 1000, PreviewScale::FitToScreen)
            .expect("the spread a pinned document shows");

        if let Ok(mut config) = crate::CONFIG.lock() {
            config.pdf_two_page = false;
            config.pdf_right_to_left = false;
        }

        let two_pages = &spread.frames[0];
        assert!(
            two_pages.width > page.width,
            "a spread is wider than one page: {} against {}",
            two_pages.width,
            page.width
        );
        let (width, height) = capture(
            &two_pages.pixels,
            two_pages.width,
            two_pages.height,
            "pdf-pin-spread-right-to-left.png",
        )
        .expect("a window of the spread");
        println!(
            "PDF hover spread, right to left: {width} by {height}, {}",
            shots.join("pdf-pin-spread-right-to-left.png").display()
        );

        // The setting is the order the two pages are drawn in, so the two pictures are not the same
        // picture: a spread read the other way round has the other page on the left.
        assert!(
            two_pages.pixels != left_to_right.pixels,
            "a spread read right to left is not the one read left to right"
        );

        // **And a wheel over the hover turns the page of the document it shows.** The window a hover
        // is drawn in is `WS_EX_NOACTIVATE`, so no key reaches it and the wheel is the one control a
        // hand has over a hover that is not pinned. What is proved here is the whole road: the
        // message through the window procedure this app answers, the page it moves, and the frame
        // the loader makes of that page, drawn by the app's own composition into a window and
        // captured — a picture of the page a hand would be looking at.
        let _page_one = super::super::hover_page::ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|held| held.into_inner());
        super::super::hover_page::note_shown(&path);

        let first_page = load_pdf_first_page(&path, 1400, 1000, PreviewScale::FitToScreen)
            .expect("the page the hover opens on");
        let first = &first_page.frames[0];
        assert_eq!(
            super::super::hover_page::page_for(&path),
            0,
            "a document opens at its first page"
        );

        register_the_capture_class();
        let wheel_window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("RHP_PDF_CAPTURE"),
                w!(""),
                WS_POPUP,
                -4000,
                -4000,
                200,
                200,
                None,
                None,
                None,
                None,
            )
        }
        .expect("a window to send the wheel to");

        let opens_before = pdf_preview::opens_of(&path);
        // A notch turned towards the reader, which is the notch that goes on to the next page: the
        // high word of `wParam` carries it, and the negative one is the hand pulling the wheel down
        // over the page rather than pushing it away (see the arm in `window_proc`).
        unsafe {
            super::super::window_proc(
                wheel_window,
                windows::Win32::UI::WindowsAndMessaging::WM_MOUSEWHEEL,
                WPARAM(0xFF88usize << 16),
                LPARAM(0),
            );
        }
        assert_eq!(
            super::super::hover_page::page_for(&path),
            1,
            "the wheel turned the page of the document on screen"
        );

        let turn = std::time::Instant::now();
        let second_page = load_pdf_first_page(&path, 1400, 1000, PreviewScale::FitToScreen)
            .expect("the page the wheel turned to");
        let turn = turn.elapsed();
        let second = &second_page.frames[0];
        assert_eq!(
            pdf_preview::opens_of(&path),
            opens_before,
            "the page the wheel turned to was drawn from the document already open"
        );
        assert!(
            second.pixels != first.pixels,
            "the page the wheel turned to is not the page before it"
        );
        let (width, height) = capture(
            &second.pixels,
            second.width,
            second.height,
            "pdf-hover-page-two.png",
        )
        .expect("a window of the page the wheel turned to");
        println!(
            "PDF hover page turn: {} by {}, {}, drawn in {turn:?}",
            width,
            height,
            shots.join("pdf-hover-page-two.png").display()
        );

        // And a notch the other way is the page before it, through the same procedure: the wheel is
        // a turn in both directions, not a step that only ever goes on.
        unsafe {
            super::super::window_proc(
                wheel_window,
                windows::Win32::UI::WindowsAndMessaging::WM_MOUSEWHEEL,
                WPARAM(120usize << 16),
                LPARAM(0),
            );
        }
        assert_eq!(
            super::super::hover_page::page_for(&path),
            0,
            "a wheel turned the other way is the page before"
        );

        unsafe {
            let _ = DestroyWindow(wheel_window);
        }

        // **The two marks are drawn over the page, and a press on one turns the setting it stands
        // for.** The marks are this app's own drawing over the frame this app composed (see
        // `hover_band`), and the press goes through the window procedure this app answers: what
        // follows is the picture a hand would be looking at, and the change the press makes.
        // **The frame is the page and the strips its controls stand in** (see `hover_band`), so the
        // picture is of the frame: the page in the middle, the arrows beside it and the marks under
        // it, which is what a hand looking at a document's hover sees.
        let frame_of = |page: &ImageFrame| {
            let (frame_width, frame_height) =
                super::super::hover_band::frame_size_for((page.width, page.height));
            let (page_x, _) = super::super::hover_band::page_origin();
            let mut frame = vec![255u8; frame_width as usize * frame_height as usize * 4];
            for row in 0..page.height as usize {
                let from = row * page.width as usize * 4;
                let to = (row * frame_width as usize + page_x as usize) * 4;
                frame[to..to + page.width as usize * 4]
                    .copy_from_slice(&page.pixels[from..from + page.width as usize * 4]);
            }
            (frame, frame_width, frame_height)
        };

        let (mut off, band_width, band_height) = frame_of(second);
        let band = super::super::hover_band::boxes(band_width as i32, band_height as i32);
        super::super::hover_band::draw(
            &mut off,
            band_width as i32,
            band_height as i32,
            false,
            false,
        );
        let (width, height) = capture(&off, band_width, band_height, "pdf-hover-marks-off.png")
            .expect("a window of the frame with its marks");
        println!(
            "PDF hover marks, both off: {width} by {height}, {}",
            shots.join("pdf-hover-marks-off.png").display()
        );

        // A window of the frame's own size, because a press is read against the frame it landed in.
        let marks_window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("RHP_PDF_CAPTURE"),
                w!(""),
                WS_POPUP,
                -4000,
                -4000,
                band_width as i32,
                band_height as i32,
                None,
                None,
                None,
                None,
            )
        }
        .expect("a window of the frame");

        let (mark_x, mark_y) = (
            (band.two_page.0 + band.two_page.2) / 2,
            (band.two_page.1 + band.two_page.3) / 2,
        );
        unsafe {
            super::super::window_proc(
                marks_window,
                windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONDOWN,
                WPARAM(0),
                LPARAM(((mark_y as isize) << 16) | (mark_x as isize & 0xffff)),
            );
        }
        assert!(
            crate::engines::pdf_viewer::pdf_two_page(),
            "the press on the Two Page mark turned the setting on"
        );

        let (mut lit, _, _) = frame_of(second);
        super::super::hover_band::draw(&mut lit, band_width as i32, band_height as i32, true, false);
        assert!(
            lit != off,
            "a mark that is on is not the same picture as one that is off"
        );
        let (width, height) = capture(&lit, band_width, band_height, "pdf-hover-marks-on.png")
            .expect("a window of the frame with its mark lit");
        println!(
            "PDF hover marks, Two Page on: {width} by {height}, {}",
            shots.join("pdf-hover-marks-on.png").display()
        );

        // The setting is put back, because the tests of one binary share it.
        if let Ok(mut config) = crate::CONFIG.lock() {
            config.pdf_two_page = false;
            config.pdf_right_to_left = false;
        }
        unsafe {
            let _ = DestroyWindow(marks_window);
        }
        super::super::hover_page::forget();
    }

    /// **A page turn is a render of the document already open, not a second parse of the file.**
    ///
    /// The parse is the whole of what a hover of a PDF costs, so a reader turning to the next
    /// spread must not pay it again: the document the first draw opened is the one the turn draws
    /// from. Proved by counting the opens rather than by timing, because a tiny document's parse is
    /// not slower than its render, and what is being promised is that the file is not read again.
    #[test]
    fn pdf_hover_page_turn_does_not_open_the_document_again() {
        let _one = ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|held| held.into_inner());

        let folder = std::env::temp_dir().join("rust-hover-preview-pdf-turn");
        std::fs::create_dir_all(&folder).expect("a folder to write the document into");
        let path = folder.join("turn.pdf");
        std::fs::write(&path, two_page_pdf()).expect("a document");

        let cold = std::time::Instant::now();
        crate::readers::pdf_preview::render_spread(&path, 0, 900, 1200, false)
            .expect("the spread a first look draws");
        let cold = cold.elapsed();
        let opened = crate::readers::pdf_preview::opens_of(&path);
        assert!(
            crate::readers::pdf_preview::is_holding(&path),
            "the document is held after the first draw"
        );

        let turn = std::time::Instant::now();
        crate::readers::pdf_preview::render_spread(&path, 1, 900, 1200, false)
            .expect("the spread a turn draws");
        let turn = turn.elapsed();
        assert_eq!(
            crate::readers::pdf_preview::opens_of(&path),
            opened,
            "the page turn did not open the document again"
        );
        println!("PDF page turn: first spread {cold:?}, next spread {turn:?}");
    }

    /// **A real Arabic document — eight pages, a picture on every one — drawn by the app's own paint
    /// entry**, and the whole of what a hover of it is: the page at the size the room gives it, the
    /// arrows' strips beside it and the foot under it that carries the marks and the page number, and
    /// nothing drawn over the page itself.
    ///
    /// The document is the one thing this app cannot make for itself: shaped Arabic is a font's work,
    /// and a page of it is the case a preview is most likely to get wrong. So the file is in the tree
    /// (`tests/fixtures/pdf/arabic-report.pdf`, written by LibreOffice from an RTL page with a picture
    /// on it) and what is proved here is that the app reads it, rasters it and draws it — the same
    /// loader and the same paint entry a pointer over the file goes through.
    #[test]
    fn pdf_hover_of_a_real_arabic_document_is_the_page_and_nothing_else() {
        use windows::Win32::Foundation::HWND;

        let _one = ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|held| held.into_inner());
        pdf_preview::initialize_apartment();
        // One page at a time, whatever the row was left as by a test that drew a spread.
        if let Ok(mut config) = crate::CONFIG.lock() {
            config.pdf_two_page = false;
            config.pdf_right_to_left = false;
        }

        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("pdf")
            .join("arabic-report.pdf");
        assert!(path.is_file(), "the fixture is in the tree: {}", path.display());

        // The layout answers before the load does, and it answers about the file: a document is not a
        // card, so the room it is fitted into is the whole of the box the layout planned.
        assert!(
            !super::super::paint::a_hover_is_a_card(&path),
            "a document is not fitted for a card"
        );
        assert!(
            super::super::paint::a_bare_page(super::super::MediaType::Pdf),
            "and a page is what the paint draws bare"
        );

        let (room_width, room_height) = (1400, 1000);
        let media = load_pdf_first_page(&path, room_width, room_height, PreviewScale::FitToScreen)
            .expect("the first page of an Arabic document");
        let width = media.current_width();
        let height = media.current_height();
        assert!(width > 0 && height > 0, "the page has a box");

        // **The page took the whole of the room.** An A4 page in a room of 1400 by 1000 is fitted by
        // its height, so the height is the room's; a page fitted for a card would have been fitted to
        // the room less the card's margin and caption and come back shorter than this.
        assert!(
            (980..=1000).contains(&height),
            "the page is fitted to the whole of the room's height, and came back {height} tall"
        );
        assert!(
            (690..=720).contains(&width),
            "an A4 page at that height is this wide, and came back {width} wide"
        );

        // The page is not blank: shaped Arabic, an English line and a picture of four colours.
        let ink = media
            .current_pixels()
            .chunks_exact(4)
            .filter(|pixel| pixel[0] < 200 || pixel[1] < 200 || pixel[2] < 200)
            .count();
        assert!(
            ink > 5_000,
            "the page carries its text and its picture: {ink} pixels are not paper"
        );

        if let Ok(mut current) = super::super::media_data::CURRENT_MEDIA.lock() {
            *current = Some(media);
        }
        // A handle is only the key the layered surface is kept under (see `ensure_layered_surface`):
        // no window is created, and the composition is the app's real paint entry.
        const KEY: isize = 0x5A17_0004;
        unsafe {
            super::super::paint::render_layered_preview_at(HWND(KEY as *mut core::ffi::c_void), 0, 0)
        };
        let (pixels, surface_size) = super::super::surfaces::LAYERED_SURFACES.with(|cell| {
            cell.borrow()
                .iter()
                .find(|(held, _)| *held == KEY)
                .map(|(_, surface)| {
                    let size = (surface.width, surface.height);
                    let pixels = unsafe {
                        std::slice::from_raw_parts(
                            surface.bits,
                            size.0 as usize * size.1 as usize * 4,
                        )
                        .to_vec()
                    };
                    (pixels, size)
                })
        })
        .expect("the surface the page was composed into");

        // **The surface the paint made is the page and the strips its own controls stand in**, and
        // nothing else: an arrow's strip beside the page on each side and the foot under it (see
        // `hover_band::frame_size_for`). A card would have come back with a margin and a caption band
        // of other sizes, and a bare page with no room for the arrows at all — this is the check that
        // fails if either comes back.
        assert_eq!(
            surface_size,
            super::super::hover_band::frame_size_for((width, height)),
            "the frame is the page and the strips its controls stand in"
        );

        // And the picture on it is the document's: the page's own ink is still ink once composed.
        let ink = pixels
            .chunks_exact(4)
            .filter(|pixel| pixel[0] < 200 || pixel[1] < 200 || pixel[2] < 200)
            .count();
        assert!(ink > 5_000, "the composed page carries the document: {ink} pixels of ink");

        let shots = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("preview-shots");
        std::fs::create_dir_all(&shots).expect("a folder to write the picture into");
        image::save_buffer(
            shots.join("pdf-arabic-hover.png"),
            &rgba_of_pixels(&pixels),
            surface_size.0,
            surface_size.1,
            image::ExtendedColorType::Rgba8,
        )
        .expect("the picture is written");
        println!(
            "Arabic PDF hover: {} by {}, the page {} by {} inside it, {}",
            surface_size.0,
            surface_size.1,
            width,
            height,
            shots.join("pdf-arabic-hover.png").display()
        );

        if let Ok(mut current) = super::super::media_data::CURRENT_MEDIA.lock() {
            *current = None;
        }
    }

    /// Draw what is on screen through the app's real paint entry, and write the frame it composed out
    /// as a picture. The handle is only the key the layered surface is kept under (see
    /// `ensure_layered_surface`), so no window is created and the picture is of the frame a hover
    /// would show.
    fn capture_the_hover(media: MediaData, key: isize, name: &str) -> (u32, u32) {
        use windows::Win32::Foundation::HWND;

        if let Ok(mut current) = super::super::media_data::CURRENT_MEDIA.lock() {
            *current = Some(media);
        }
        unsafe {
            super::super::paint::render_layered_preview_at(HWND(key as *mut core::ffi::c_void), 0, 0)
        };
        let (pixels, size) = super::super::surfaces::LAYERED_SURFACES.with(|cell| {
            cell.borrow()
                .iter()
                .find(|(held, _)| *held == key)
                .map(|(_, surface)| {
                    let size = (surface.width, surface.height);
                    let pixels = unsafe {
                        std::slice::from_raw_parts(
                            surface.bits,
                            size.0 as usize * size.1 as usize * 4,
                        )
                        .to_vec()
                    };
                    (pixels, size)
                })
        })
        .expect("the surface the frame was composed into");

        let shots = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("preview-shots");
        std::fs::create_dir_all(&shots).expect("a folder to write the picture into");
        image::save_buffer(
            shots.join(name),
            &rgba_of_pixels(&pixels),
            size.0,
            size.1,
            image::ExtendedColorType::Rgba8,
        )
        .expect("the picture is written");
        println!("{}: {} by {}", shots.join(name).display(), size.0, size.1);
        size
    }

    /// **A press on an arrow turns the page, and the number in the foot says so.**
    ///
    /// The marks a document's hover carries were drawn and nothing happened when they were pressed:
    /// what is proved here is the whole road a press takes — the message through the window procedure
    /// this app answers, the page it moves, the count it turns against, and the frame the app's own
    /// paint entry composes of the page it landed on. The two pictures it leaves behind are the page
    /// before the press and the page after it, with the foot saying which is which.
    #[test]
    fn pdf_hover_a_press_on_an_arrow_turns_the_page_and_the_foot_says_so() {
        use windows::core::w;
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassExW, WINDOW_EX_STYLE,
            WM_LBUTTONDOWN, WNDCLASSEXW, WS_POPUP,
        };

        let _one = ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|held| held.into_inner());
        // The page state is one for the process, so the tests that move it take turns — the same
        // lock, taken in the same order, as the capture beside this one.
        let _page_one = super::super::hover_page::ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(|held| held.into_inner());
        pdf_preview::initialize_apartment();
        if let Ok(mut config) = crate::CONFIG.lock() {
            config.pdf_two_page = false;
            config.pdf_right_to_left = false;
        }

        let folder = std::env::temp_dir().join("rust-hover-preview-arrows");
        std::fs::create_dir_all(&folder).expect("a folder to write the document into");
        let path = folder.join("arrows.pdf");
        std::fs::write(&path, multi_page_pdf(6)).expect("a document of six pages");

        super::super::hover_page::note_shown(&path);
        let first = load_pdf_first_page(&path, 1400, 1000, PreviewScale::FitToScreen)
            .expect("the page the hover opens on");
        let (page_width, page_height) = (first.current_width(), first.current_height());
        let (frame_width, frame_height) =
            super::super::hover_band::frame_size_for((page_width, page_height));
        assert!(
            frame_width > page_width && frame_height > page_height,
            "the frame keeps room for its own controls"
        );
        assert_eq!(
            super::super::media_data::page_position(),
            Some((0, 6)),
            "the foot says the first page of six"
        );

        let (before_w, before_h) = capture_the_hover(first, 0x5A17_0005, "pdf-arrows-before.png");
        assert_eq!(
            (before_w, before_h),
            (frame_width, frame_height),
            "the picture is the whole frame, page and strips"
        );

        /// A window that answers nothing: the press is given to the app's own procedure by hand, so
        /// the class it is created from only has to exist.
        unsafe extern "system" fn an_empty_window(
            hwnd: windows::Win32::Foundation::HWND,
            message: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> windows::Win32::Foundation::LRESULT {
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }

        fn register_a_window_class() {
            static REGISTERED: std::sync::Once = std::sync::Once::new();
            REGISTERED.call_once(|| unsafe {
                let hinstance = GetModuleHandleW(None).expect("the module's own handle");
                let class = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(an_empty_window),
                    hInstance: hinstance.into(),
                    lpszClassName: w!("RHP_PDF_ARROWS"),
                    ..Default::default()
                };
                RegisterClassExW(&class);
            });
        }

        // A window of the frame's own size, because a press is read against the frame it landed in.
        register_a_window_class();
        let window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("RHP_PDF_ARROWS"),
                w!(""),
                WS_POPUP,
                -4000,
                -4000,
                frame_width as i32,
                frame_height as i32,
                None,
                None,
                None,
                None,
            )
        }
        .expect("a window to press");

        let band = super::super::hover_band::boxes(frame_width as i32, frame_height as i32);
        // **The arrows are beside the page and the marks are under it.** No control of the frame is
        // drawn over the page, which is what a hand reading a page of Arabic asked for.
        assert!(
            band.after.0 >= page_width as i32,
            "the page-after arrow is outside the page: {:?} against a page {} wide",
            band.after,
            page_width
        );
        assert!(
            band.before.2 <= super::super::hover_band::GUTTER,
            "the page-before arrow is outside the page"
        );
        assert!(
            band.two_page.1 >= page_height as i32,
            "the two marks are under the page"
        );

        let press = |rect: (i32, i32, i32, i32)| {
            let (x, y) = ((rect.0 + rect.2) / 2, (rect.1 + rect.3) / 2);
            unsafe {
                super::super::window_proc(
                    window,
                    WM_LBUTTONDOWN,
                    WPARAM(0),
                    LPARAM(((y as isize) << 16) | (x as isize & 0xffff)),
                );
            }
        };

        press(band.after);
        assert_eq!(
            super::super::hover_page::page_for(&path),
            1,
            "the arrow on the right is the page after"
        );

        let second = load_pdf_first_page(&path, 1400, 1000, PreviewScale::FitToScreen)
            .expect("the page the press turned to");
        assert_eq!(
            super::super::media_data::page_position(),
            Some((1, 6)),
            "the foot says the second page of six"
        );
        let (after_w, after_h) = capture_the_hover(second, 0x5A17_0005, "pdf-arrows-after.png");
        assert_eq!((after_w, after_h), (frame_width, frame_height));

        press(band.before);
        assert_eq!(
            super::super::hover_page::page_for(&path),
            0,
            "the arrow on the left is the page before"
        );
        press(band.before);
        assert_eq!(
            super::super::hover_page::page_for(&path),
            0,
            "the first page has nothing before it"
        );
        for _ in 0..12 {
            press(band.after);
        }
        assert_eq!(
            super::super::hover_page::page_for(&path),
            5,
            "the last page is the last"
        );

        unsafe {
            let _ = DestroyWindow(window);
        }
        super::super::hover_page::forget();
    }
}

use super::*;
use crate::media::{ClipItem, Instant, Store};
use clip_core::model::{ClipFormat, FormatKind};
use gpui_kit::Result;
use image::{Rgba, RgbaImage};
use std::io::Cursor;

pub(in crate::media) fn clip(width: u32, height: u32, red: u8) -> Result<ClipItem> {
    let pixels = RgbaImage::from_pixel(width, height, Rgba([red, 20, 30, 255]));
    let mut data = Cursor::new(Vec::new());
    pixels.write_to(&mut data, image::ImageFormat::Png)?;
    Ok(ClipItem {
        primary_kind: FormatKind::Image,
        formats: vec![ClipFormat {
            name: "PNG".into(),
            win_format_id: None,
            data: data.into_inner(),
            priority: 1,
        }],
        ..Default::default()
    })
}

#[test]
fn thumbnail_budget_tracks_decoded_bytes_recency_and_hidden_generation() -> Result<()> {
    let mut cache = Thumbnails {
        limit: 2 * 8 * 4 * 4,
        ..Default::default()
    };
    let thumb = Thumbnail {
        image: preview::render_image(RgbaImage::new(8, 4)),
        dimensions: (800, 400),
        hash: Some("test".into()),
    };
    let mut removed = Vec::new();
    for id in [1, 2] {
        cache.insert((id, ROW_EDGE), thumb.clone(), |image| removed.push(image));
    }
    cache.touch((1, ROW_EDGE));
    cache.insert((3, ROW_EDGE), thumb.clone(), |image| removed.push(image));
    assert!(cache.row(1).is_some() && cache.row(2).is_none() && cache.row(3).is_some());
    assert_eq!(removed.len(), 1);
    assert_eq!(cache.bytes, cache.limit);
    assert!(!cache.insert(
        (9, PREVIEW_EDGE),
        Thumbnail {
            image: preview::render_image(RgbaImage::new(16, 8)),
            ..thumb.clone()
        },
        |_| {}
    ));
    assert_eq!(cache.bytes, cache.limit);
    let (ui, events) = async_channel::unbounded();
    cache.request_rows([4, 5, 6, 7, 8], &ui, true);
    cache.request_rows([4, 5, 6, 7, 8], &ui, true);
    assert_eq!(events.len(), MAX_IN_FLIGHT);
    let Ok(Message::Inspect(Request::Thumbnail { id, ticket })) = events.try_recv() else {
        return Err(std::io::Error::other("missing thumbnail request").into());
    };
    cache.request_rows([5, 6, 7], &ui, true);
    assert_eq!(ticket.strong_count(), 0);
    assert_eq!(cache.pending.len(), MAX_IN_FLIGHT);
    assert!(cache.pending.contains_key(&7));
    cache.request_rows([], &ui, false);
    assert!(cache.pending.is_empty());
    cache.clear_cache(|image| removed.push(image));
    assert_eq!(removed.len(), 3);
    assert_eq!(cache.bytes, 0);
    assert!(cache.entries.is_empty());
    assert_eq!(ticket.strong_count(), 0);
    cache.request_rows([id], &ui, true);
    assert!(!cache.accept(id, ticket, Some(thumb), |_| {}));
    assert!(cache.row(id).is_none());
    Ok(())
}

#[test]
fn clearing_images_revokes_both_decoders_before_the_same_row_is_requested_again() -> Result<()> {
    let mut cache = Thumbnails::default();
    let (ui, events) = async_channel::unbounded();
    let theme = SyntaxPalette::default_dark();
    cache.request_rows([7], &ui, true);
    assert!(cache.inspect(1, 7, false, theme, &ui));
    let Message::Inspect(Request::Thumbnail { ticket, .. }) = events.try_recv()? else {
        return Err(std::io::Error::other("missing row request").into());
    };
    let Message::Inspect(Request::Inspect { active, .. }) = events.try_recv()? else {
        return Err(std::io::Error::other("missing preview request").into());
    };
    cache.clear_cache(|_| {});
    cache.request_rows([7], &ui, true);
    assert_eq!(active.strong_count(), 0);
    assert_eq!(ticket.strong_count(), 0);
    assert!(!cache.accept(7, ticket, None, |_| {}));
    assert!(cache.pending.contains_key(&7));
    assert!(!cache.transient.contains_key(&7));
    Ok(())
}

#[test]
fn preview_cache_excludes_originals_secrets_and_changed_content() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    let ids = db.insert_batch(&[clip(800, 20, 10)?, clip(32, 32, 11)?, clip(800, 20, 12)?])?;
    let reader = db.reader()?;
    let theme = SyntaxPalette::default_dark();
    let rules = PrivacyRules::default();
    let large = preview::build(&reader, ids[0], false, &theme, None, &rules)?;
    let cached = large
        .thumbnail
        .ok_or_else(|| std::io::Error::other("missing scaled preview"))?;
    let different = preview::build(&reader, ids[2], false, &theme, Some(cached.clone()), &rules)?;
    assert_ne!(different.image.as_ref(), Some(&cached.image));
    assert!(
        preview::build(&reader, ids[0], true, &theme, Some(cached.clone()), &rules)?
            .thumbnail
            .is_none()
    );
    assert!(
        preview::build(&reader, ids[1], false, &theme, None, &rules)?
            .thumbnail
            .is_none()
    );
    let mut private = clip(800, 20, 10)?;
    private.ocr_text = "password=synthetic;".into();
    let private_id = db.insert_batch(&[private])?[0];
    let sensitive = preview::build(&reader, private_id, false, &theme, Some(cached), &rules)?;
    assert!(sensitive.sensitive);
    assert!(sensitive.thumbnail.is_none());
    assert!(row_image(&reader, private_id, &rules)?.is_none());
    // Custom keyword rules also prevent caching and row thumbnail decoding.
    let custom = PrivacyRules::compile(clip_core::policy::PrivacySettings {
        keywords: vec!["top-secret-badge".into()],
        ..Default::default()
    })
    .unwrap();
    let text = db.insert_batch(&[ClipItem::text("employee top-secret-badge 99")])?[0];
    assert!(preview::build(&reader, text, false, &theme, None, &custom)?.sensitive);
    assert!(!preview::build(&reader, text, false, &theme, None, &rules)?.sensitive);
    let mut custom_private = clip(800, 20, 14)?;
    custom_private.ocr_text = "employee top-secret-badge 99".into();
    let custom_id = db.insert_batch(&[custom_private])?[0];
    assert!(
        preview::build(&reader, custom_id, false, &theme, None, &custom)?
            .thumbnail
            .is_none()
    );
    assert!(row_image(&reader, custom_id, &custom)?.is_none());
    Ok(())
}

#[test]
fn alternating_preview_reuses_scaled_pixels() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    let ids = db.insert_batch(&[clip(1280, 800, 10)?, clip(1280, 800, 55)?])?;
    let reader = db.reader()?;
    let theme = SyntaxPalette::default_dark();
    let mut cache = Thumbnails::default();
    let start = Instant::now();
    let mut decoded = 0;
    let rules = PrivacyRules::default();
    for id in ids.into_iter().cycle().take(12) {
        let key = (id, PREVIEW_EDGE);
        let previous = cache.touch(key).map(|thumb| thumb.as_ref().clone());
        let image = preview::build(&reader, id, false, &theme, previous.clone(), &rules)?;
        let entry = image
            .thumbnail
            .ok_or_else(|| std::io::Error::other("expected scaled image"))?;
        decoded += usize::from(previous.is_none_or(|old| old.image != entry.image));
        cache.insert(key, entry, |_| {});
    }
    eprintln!(
        "preview_png=1280x800 edge=720 requests=12 decodes={decoded} hits={} bytes={} elapsed_ms={:.3}",
        12 - decoded,
        cache.bytes,
        start.elapsed().as_secs_f64() * 1000.
    );
    assert_eq!(decoded, 2);
    assert_eq!(cache.bytes, 2 * 720 * 450 * 4);
    Ok(())
}

#[test]
fn thumbnail_queue_does_not_hold_old_pixels_or_retry_failed_visible_rows() -> Result<()> {
    let (ui, events) = async_channel::unbounded();
    let mut cache = Thumbnails::default();
    let thumb = Thumbnail {
        image: preview::render_image(RgbaImage::new(4, 4)),
        dimensions: (800, 800),
        hash: Some("entry".into()),
    };
    let pixels = Arc::downgrade(&thumb.image);
    assert!(cache.insert((7, PREVIEW_EDGE), thumb, |_| {}));
    assert!(cache.inspect(1, 7, false, SyntaxPalette::default_dark(), &ui));
    let Ok(Message::Inspect(Request::Inspect {
        cached: Some(queued),
        active,
        ..
    })) = events.try_recv()
    else {
        return Err(std::io::Error::other("expected cached preview request").into());
    };
    assert!(queued.upgrade().is_some());
    assert_eq!(active.strong_count(), 1);
    cache.clear_cache(drop);
    assert!(queued.upgrade().is_none() && pixels.upgrade().is_none());
    assert_eq!(active.strong_count(), 0);
    cache.request_rows([11], &ui, true);
    let Ok(Message::Inspect(Request::Thumbnail { id, ticket })) = events.try_recv() else {
        return Err(std::io::Error::other("expected row decode").into());
    };
    assert!(cache.accept(id, ticket, None, drop));
    cache.request_rows([11], &ui, true);
    assert!(events.is_empty());
    cache.private.insert(12);
    cache.request_rows([12], &ui, true);
    assert!(events.is_empty());
    Ok(())
}

#[test]
fn invalid_image_is_diagnosed_once_without_logging_private_content() -> Result<()> {
    use crate::media::MediaLog;
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    let mut bad = clip(16, 16, 26)?;
    bad.formats[0].data = b"private sample, not a PNG".to_vec();
    let mut secret = bad.clone();
    secret.ocr_text = "password=synthetic;".into();
    let ids = db.insert_batch(&[bad, secret, clip(16, 16, 27)?])?;
    let reader = db.reader()?;
    let path = dir.path().join("thumbnail.log");
    let mut log = MediaLog::new(path.clone());
    let rules = PrivacyRules::default();
    assert!(row_image(&reader, ids[0], &rules).is_err());
    assert!(row_image(&reader, ids[1], &rules)?.is_none());
    assert!(log.row(Ok(&reader), ids[1], &rules).is_none());
    assert!(!path.exists());
    assert!(
        log.row(Err(clip_store::StoreError::HistoryChanged), ids[2], &rules)
            .is_none()
    );
    assert!(log.row(Ok(&reader), ids[2], &rules).is_some());
    for _ in 0..4 {
        assert!(log.row(Ok(&reader), ids[0], &rules).is_none());
    }
    let text = std::fs::read_to_string(path)?;
    assert_eq!(text.lines().count(), 1);
    assert!(
        text.trim_end()
            .ends_with("WARN thumbnail cannot read source image")
    );
    assert!(!text.contains("private"));
    Ok(())
}

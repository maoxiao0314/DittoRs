//! Create a new, capture-disabled profile for bilingual screenshots.
use std::{env, error::Error, fs, path::PathBuf};

use clip_core::model::{ClipFormat, ClipItem, FormatKind};
use clip_store::Store;
use image::{Rgb, RgbImage};

fn main() -> Result<(), Box<dyn Error>> {
    let dir = PathBuf::from(
        env::args_os()
            .nth(1)
            .ok_or("Pass a new profile directory")?,
    );
    fs::create_dir(&dir)?;
    fs::write(
        dir.join("config.toml"),
        r#"language = "en"
theme = "light"
preview = true
anchor = "center"
hide_on_blur = false
hotkey = "Ctrl+Alt+F8"
queue_hotkey = "Ctrl+Alt+F9"
ocr_enabled = false
max_format_bytes = 0
max_total_bytes = 0
"#,
    )?;
    let mut items = [
        (
            r#"{"app":"DittoRs","search":["type:link","剪贴板"],"limit":20}"#,
            "Code.exe",
            2,
        ),
        ("dittors-cli search \"type:code pin:true\"", "pwsh.exe", 6),
        ("#D97757", "Figma.exe", 11),
        (
            "fn is_pinned(clip: &Clip) -> bool { clip.is_sticky }",
            "Code.exe",
            19,
        ),
        ("https://github.com/maoxiao0314/DittoRs", "msedge.exe", 25),
        ("周五 10:30 · Search review", "Teams.exe", 42),
        (
            "SELECT id, note FROM clips WHERE is_sticky = 1",
            "Code.exe",
            130,
        ),
    ]
    .map(|(text, app, minutes)| {
        let mut clip = ClipItem::text(text);
        clip.source_app = Some(app.into());
        clip.created_at_ms -= minutes * 60_000;
        clip.last_used_at_ms = clip.created_at_ms;
        clip
    });
    items[0].is_sticky = true;
    items[0].sticky_order = 1.;
    items[0].quick_paste_key = Some("lookup".into());
    let mut samples = Vec::from(items);
    let mut png = std::io::Cursor::new(Vec::new());
    let landscape = RgbImage::from_fn(960, 640, |x, y| {
        let (x, y) = (x as i32, y as i32);
        Rgb(if y > 328 + (x - 705).abs() / 3 {
            [29, 72, 92]
        } else if y > 196 + (x - 245).abs() / 2 {
            [52, 144, 144]
        } else if (x - 637).pow(2) + (y - 230).pow(2) < 154 * 154 {
            [242, 135, 87]
        } else {
            [255, 229, 186]
        })
    });
    landscape.write_to(&mut png, image::ImageFormat::Png)?;
    let created = jiff::Timestamp::now().as_millisecond() - 8 * 60_000;
    samples.push(ClipItem {
        primary_kind: FormatKind::Image,
        formats: vec![ClipFormat {
            name: "PNG".into(),
            data: png.into_inner(),
            win_format_id: None,
            priority: 1,
        }],
        image_width: Some(960),
        image_height: Some(640),
        source_app: Some("Photos.exe".into()),
        created_at_ms: created,
        last_used_at_ms: created,
        ..Default::default()
    });
    Store::open(&dir)?.insert_batch(&samples)?;
    Ok(())
}

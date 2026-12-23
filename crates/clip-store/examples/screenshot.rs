//! Create a new, capture-disabled profile for bilingual screenshots.
use std::{env, error::Error, fs, path::PathBuf};

use clip_core::model::ClipItem;
use clip_store::Store;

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
            concat!(
                r#"{"name":"DittoRs","version":""#,
                env!("CARGO_PKG_VERSION"),
                r#"","platform":"Windows 11","languages":["en","zh-CN"]}"#
            ),
            "Code.exe",
            2,
        ),
        ("scoop install dittors/dittors", "pwsh.exe", 6),
        ("#305ECA", "Figma.exe", 11),
        ("fn double(n: u32) -> u32 { n * 2 }", "Code.exe", 19),
        ("https://github.com/maoxiao0314/DittoRs", "msedge.exe", 25),
        ("周五 10:30 · Design review", "Teams.exe", 42),
        ("Release notes · 更新说明", "Notepad.exe", 65),
        ("SELECT * FROM clips LIMIT 10", "Code.exe", 130),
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
    items[0].quick_paste_key = Some("release".into());
    Store::open(&dir)?.insert_batch(&items)?;
    Ok(())
}

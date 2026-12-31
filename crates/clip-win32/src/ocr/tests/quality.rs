use super::*;

#[test]
#[ignore = "Local comparison requires both Chinese and English Windows OCR packs"]
fn synthetic_screenshot_quality() -> Result<()> {
    let mut engine = Engine::new()?;
    eprintln!(
        "languages={:?} limit={}",
        installed_languages()?,
        engine.limit
    );
    assert!(engine.alternate.is_some());
    let mut score = Score::default();
    for (label, phrase) in [
        ("han", "剪贴板历史记录\n设置自动识别文字"),
        ("mixed", "编号 2026 中文测试\nProject Report 3842"),
        ("latin", "Windows Terminal 2026\nCopy files to Desktop"),
        ("code", "cargo test --locked\nversion = 0.11.9"),
    ] {
        for (variant, size) in [
            ("standard", 23),
            ("small", 11),
            ("dark", 13),
            ("faint", 14),
            ("panorama", 15),
            ("tall", 14),
        ] {
            let mut frame = sample(phrase, size)?;
            if variant == "dark" || variant == "faint" {
                for p in frame.pixels_mut() {
                    let v = if variant == "dark" {
                        246 - p[0] / 5 * 4
                    } else {
                        185 + p[0] / 4
                    };
                    *p = image::Rgba([v, v, v, 255]);
                }
            }
            let (width, height) = match variant {
                "panorama" => (11520, 120),
                "tall" => (560, 9600),
                _ => frame.dimensions(),
            };
            if frame.dimensions() != (width, height) {
                frame = RgbaImage::from_fn(width, height, |x, y| {
                    if x < 560 && y < 120 {
                        *frame.get_pixel(x, y)
                    } else {
                        image::Rgba([255; 4])
                    }
                });
            }
            let max_edge = engine.max_dimension();
            if width.max(height) > max_edge {
                let dim = |x: u32| (x * max_edge / width.max(height)).max(1);
                frame = imageops::thumbnail(&frame, dim(width), dim(height));
            }
            score.record(label, variant, phrase, &engine.recognize(frame)?);
        }
    }
    for (case, text, size) in [
        ("receipt", "订单编号 952701\n合计金额 123.50 元", 16),
        ("page", "文件 编辑 查看 历史记录\n浏览器窗口快捷键", 17),
        ("small", "常规设置 通知和隐私\n版本更新 2026", 12),
        ("dark", "处理结果已保存\n完成时间 15:30", 15),
        ("english", "Download release 0.11.9\nSearch and replace", 14),
        ("code", "git status --short\nfn main() { return; }", 13),
        ("faint", "输入关键词进行搜索\nConfiguration saved", 14),
        ("receipt2", "发票抬头 上海测试公司\n总金额 1,024.65", 24),
        ("path", "Open C:\\Temp\\demo.png\nhello@example.com", 21),
        ("dark", "第六章 统计与分布\nCommand Line Tools", 20),
        ("small", "Quick Paste 123\n1234567890", 11),
        ("faint", "Good morning\nSample 2400", 11),
    ] {
        let mut rgba = sample(text, size)?;
        if case == "dark" || case == "faint" {
            for p in rgba.pixels_mut() {
                let v = if case == "dark" {
                    242 - p[0] / 5 * 4
                } else {
                    155 + p[0] / 3
                };
                *p = image::Rgba([v, v, v, 255]);
            }
        }
        score.record("validation", case, text, &engine.recognize(rgba)?);
    }
    assert_eq!(score.cases, 36);
    eprintln!(
        "samples={} exact={} edits={}/{} CER={:.2}%",
        score.cases,
        score.exact,
        score.edits,
        score.characters,
        100.0 * score.edits as f64 / score.characters as f64
    );
    Ok(())
}

#[derive(Default)]
struct Score {
    cases: usize,
    exact: usize,
    edits: usize,
    characters: usize,
}

impl Score {
    // Score all non-whitespace characters, including punctuation. Exact also checks spacing.
    fn record(&mut self, label: &str, case: &str, text: &str, actual: &str) {
        let reference = text
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<Vec<_>>();
        let n = reference.len();
        let mut row: Vec<_> = (0..=n).collect();
        for ch in actual.chars().filter(|c| !c.is_whitespace()) {
            let mut diag = row[0];
            row[0] += 1;
            for (i, &expected) in reference.iter().enumerate() {
                let cost = (row[i].min(row[i + 1]) + 1).min(diag + usize::from(ch != expected));
                diag = std::mem::replace(&mut row[i + 1], cost);
            }
        }
        eprintln!("{label}/{case} edits={}/{n}", row[n]);
        self.characters += n;
        self.cases += 1;
        self.exact += usize::from(text == actual);
        self.edits += row[n];
    }
}

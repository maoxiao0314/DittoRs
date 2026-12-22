use std::path::Path;
use std::process::{Command, Output};

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_dittors-cli"))
        .arg("--data-dir")
        .arg(dir)
        .args(args)
        .output()
        .unwrap()
}

fn success(dir: &Path, args: &[&str]) -> String {
    let out = run(dir, args);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn bench_persists_searchable_history_across_commands() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let output = success(dir, &["bench", "--count", "12"]);
    assert!(output.contains("inserted=12 "));
    assert!(output.contains("query=剪贴板 plan=FTS5 returned=3 "));
    assert!(output.contains("query=中文 plan=LIKE returned=3 "));
    assert_eq!(output.matches("<15ms=").count(), 2);

    let short = success(dir, &["search", "中文", "--limit", "1"]);
    assert!(short.contains("plan=LIKE returned=1 "));
    assert!(short.contains("剪贴板中文检索测试"));
    assert!(success(dir, &["search", "季"]).contains("plan=LIKE returned=3 "));
    assert!(success(dir, &["search", "无匹配"]).contains("plan=FTS5 returned=0 "));
    let combined = success(dir, &["search", "app:code ocr:报错 file:.rs pin:true"]);
    assert!(combined.contains("plan=FTS5+LIKE returned=1 "));
    assert!(combined.contains("剪贴板中文检索测试 #0"));

    success(dir, &["bench", "--count", "1"]);
    let stats = success(dir, &["stats"]);
    assert!(stats.contains("clips=13 blobs=13 references=13 "));
    assert_eq!(success(dir, &["gc"]).trim(), "removed=0");
    assert_eq!(success(dir, &["stats"]), stats);
}

#[test]
fn invalid_arguments_and_unusable_data_dir_fail_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    for args in [
        &["bench", "--count", "0"][..],
        &["search"],
        &["search", "pin:maybe"],
        &["search", "x", "--limit", "0"],
    ] {
        let out = run(tmp.path(), args);
        assert!(!out.status.success());
        assert!(!out.stderr.is_empty());
    }
    let file = tempfile::NamedTempFile::new_in(tmp.path()).unwrap();
    let out = run(file.path(), &["stats"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).starts_with("error:"));
}

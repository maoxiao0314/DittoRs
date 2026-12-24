use std::path::Path;
use std::process::{Command, Output};

fn cli() -> Command {
    // Keep the test executable's drive or UNC share for a rooted path without a prefix.
    let test = std::env::current_exe().unwrap();
    Command::new(test.join(env!("CARGO_BIN_EXE_dittors-cli")))
}

fn run(dir: &Path, args: &[&str]) -> Output {
    let mut cmd = cli();
    #[cfg(target_os = "linux")]
    if args.first() == Some(&"doctor") {
        cmd.env("XDG_CONFIG_HOME", dir)
            .env("XDG_RUNTIME_DIR", dir)
            .env_remove("DBUS_SESSION_BUS_ADDRESS");
        if std::env::var("DITTORS_TEST_X11").as_deref() != Ok("1") {
            cmd.env_remove("DISPLAY")
                .env_remove("WAYLAND_DISPLAY")
                .env_remove("WAYLAND_SOCKET");
        }
    }
    cmd.arg("--data-dir").arg(dir).args(args).output().unwrap()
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
fn version_reports_the_distributed_binary_and_workspace_version() {
    assert!(Path::new(cli().get_program()).is_absolute());
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        success(dir.path(), &["--version"]).trim(),
        concat!("dittors-cli ", env!("CARGO_PKG_VERSION"))
    );
    assert!(success(dir.path(), &["--help"]).contains("DittoRs history tools"));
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
fn closed_output_pipe_does_not_panic() {
    let dir = tempfile::tempdir().unwrap();
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let result = cli()
        .arg("--data-dir")
        .arg(dir.path())
        .arg("stats")
        .stdout(writer)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn search_previews_cannot_inject_terminal_commands_or_extra_rows() {
    let dir = tempfile::tempdir().unwrap();
    let mut db = clip_store::Store::open(dir.path()).unwrap();
    let item = clip_core::model::ClipItem::text("甲\n\t\u{1b}[2J\r\u{9b}0m乙");
    db.insert_batch(&[item]).unwrap();
    let output = success(dir.path(), &["search", ""]);
    assert_eq!(output.lines().count(), 2);
    let (_, preview) = output.lines().nth(1).unwrap().split_once('\t').unwrap();
    assert!(preview.starts_with('甲') && preview.ends_with('乙'));
    assert!(!preview.contains(char::is_control));
}

#[test]
fn count_only_matches_ordered_pages_without_reading_preview_bytes() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    success(dir, &["bench", "--count", "48"]);
    let all = success(dir, &["search", "", "--limit", "48"]);
    let args = ["search", "", "--limit", "4", "--offset", "46"];
    let page = success(dir, &args);
    assert!(page.lines().skip(1).eq(all.lines().skip(47)));
    let only = success(dir, &[&args[..], &["--count-only"]].concat());
    assert_eq!(only.lines().count(), 1);
    assert!(only.contains("returned=2 "), "{only}");
    // A count is independent of the display encoding of a damaged preview.
    let db = rusqlite::Connection::open(dir.join("history.db")).unwrap();
    db.execute(
        "UPDATE clips SET preview_text=CAST(x'ff' AS TEXT) WHERE id=1",
        [],
    )
    .unwrap();
    assert!(success(dir, &["search", "pin:true", "--count-only"]).contains("returned=1 "));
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

#[test]
fn import_samples_newest_clips_and_retries_without_exposing_previews() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("Ditto sample.db");
    let out = tmp.path().join("history");
    let db = rusqlite::Connection::open(&source).unwrap();
    db.execute_batch(
        "CREATE TABLE Main(lID INTEGER PRIMARY KEY, lDate INTEGER, mText TEXT,
                           bIsGroup INTEGER, lParentID INTEGER);
         CREATE TABLE Data(lID INTEGER PRIMARY KEY, lParentID INTEGER,
                           strClipBoardFormat TEXT, ooData BLOB);
         INSERT INTO Main VALUES (1, 1700000000, '测试组', 1, -1),
                                 (2, 1700000002, '中文私有预览', 0, 1),
                                 (3, 1700000001, '旧记录', 0, -1);
         INSERT INTO Data VALUES (1, 2, 'CF_UNICODETEXT', x'2d4e8765c17909678498c8890000'),
                                 (2, 3, 'CF_TEXT', x'6f6c6400');",
    )
    .unwrap();
    drop(db);
    let before = std::fs::read(&source).unwrap();
    let first = cli()
        .current_dir(tmp.path())
        .args([
            "import-ditto",
            "Ditto sample.db",
            "--out",
            "history",
            "--limit",
            "1",
        ])
        .output()
        .unwrap();
    let progress = String::from_utf8(first.stderr).unwrap();
    assert!(first.status.success(), "{progress}");
    assert!(progress.contains("progress "));
    let report = String::from_utf8(first.stdout).unwrap();
    assert!(report.contains("scanned=1 imported=1 skipped=0 existing=0 groups=1 formats=1"));
    assert!(report.contains("raw_bytes=14 unique_bytes=14 "));
    assert!(!report.contains("私有预览") && !progress.contains("私有预览"));
    assert!(!tmp.path().join(".dittors").exists());
    let count = success(&out, &["search", "中文", "--count-only"]);
    assert!(count.starts_with("plan=LIKE returned=1 "));
    assert_eq!(count.lines().count(), 1);
    assert!(!count.contains("私有预览"));
    assert!(success(&out, &["search", "旧记录"]).contains("returned=0 "));

    let retry = success(
        &out,
        &["import-ditto", source.to_str().unwrap(), "--limit", "1"],
    );
    assert!(retry.contains("imported=0 skipped=0 existing=1 "));
    assert!(retry.contains("total_saved=0.00%"));
    assert!(
        success(&out, &["stats"])
            .contains("clips=1 blobs=0 references=0 raw_bytes=14 stored_bytes=18")
    );
    assert!(success(&out, &["search", "中文"]).contains("中文私有预览"));
    assert_eq!(std::fs::read(&source).unwrap(), before);
}

#[test]
fn full_backup_round_trip_refuses_overwrite_and_follows_active_profile() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let archive = root.join("full backup.tar");
    let file = archive.to_str().unwrap();
    success(root, &["bench", "--count", "8"]);
    let stats = success(root, &["stats"]);
    assert!(success(root, &["backup", file]).contains("backup=ok blobs=8"));
    assert!(!run(root, &["backup", file]).status.success());
    assert!(!run(root, &["restore", file]).status.success());
    let restored = root.join("restored-test");
    assert!(success(&restored, &["restore", file]).contains("restore=ok blobs=8"));
    assert_eq!(success(&restored, &["stats"]), stats);
    success(root, &["bench", "--count", "1"]);
    clip_store::profile::activate(root, "restored-test").unwrap();
    assert_eq!(success(root, &["stats"]), stats);
}

#[cfg(not(windows))]
#[test]
fn doctor_does_not_create_history_or_ignore_corruption() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    assert!(success(dir, &["doctor"]).contains("storage=uninitialized"));
    assert!(!dir.join("history.db").exists());
    success(dir, &["bench", "--count", "4"]);
    let ok = success(dir, &["doctor"]);
    assert!(ok.starts_with(concat!("DittoRs ", env!("CARGO_PKG_VERSION"), " data_dir=")));
    assert!(ok.contains("sqlite=ok wal=true foreign_keys=ok clips=4 cas=ok blobs=4 orphans=0"));
    #[cfg(target_os = "linux")]
    if std::env::var("DITTORS_TEST_X11").as_deref() == Ok("1") {
        assert!(ok.contains("host=linux session=x11 listener=true"), "{ok}");
        assert!(ok.contains("clipboard_protocol=XFixes"));
        assert!(
            ok.contains("global_hotkeys=true auto_paste=true offline_ocr=false"),
            "{ok}"
        );
    }
    #[cfg(target_os = "macos")]
    {
        assert!(
            ok.contains("host=macos clipboard_protocol=NSPasteboard accessibility_trusted="),
            "{ok}"
        );
        assert!(ok.contains("ocr_available="), "{ok}");
        assert!(ok.contains("instance_running=false"), "{ok}");
    }
    std::fs::write(dir.join("history.db"), b"bad").unwrap();
    assert!(!run(dir, &["doctor"]).status.success());
}

#[cfg(windows)]
#[test]
fn doctor_reports_host_and_storage_without_clipboard_previews() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    std::fs::write(
        dir.join("config.toml"),
        "hotkey = 'Ctrl+Alt+Shift+F22'\nqueue_hotkey = 'Ctrl+Alt+Shift+F23'\n",
    )
    .unwrap();
    success(dir, &["bench", "--count", "12"]);
    let probe = run(dir, &["doctor"]);
    let report = String::from_utf8(probe.stdout).unwrap();
    assert!(report.starts_with(concat!("DittoRs ", env!("CARGO_PKG_VERSION"), " data_dir=")));
    assert!(
        report.contains("sqlite=ok wal=true foreign_keys=ok clips=12 cas=ok blobs=12 orphans=0")
    );
    assert!(report.contains("permissions elevated=") && report.contains("integrity_rid="));
    assert!(report.contains("ocr_available="));
    assert!(report.contains("host=windows dpi=PerMonitorV2 listener=true"));
    assert!(report.contains("F22 registered=") && report.contains("F23 registered="));
    assert!(!report.contains("剪贴板中文检索测试"));
    let registered = report.matches(" registered=true").count() == 2;
    assert_eq!(
        probe.status.success(),
        registered && report.contains("tray=true wts=true")
    );
}

#[test]
fn migration_commands_expose_the_same_destination_and_sampling_flags() {
    let dir = tempfile::tempdir().unwrap();
    for source in ["ditto", "jsonl", "copyq", "ecopaste", "clipboardx"] {
        let help = success(dir.path(), &[&format!("import-{source}"), "--help"]);
        for flag in ["--out", "--data-dir", "--limit"] {
            assert!(help.contains(flag), "{source} missing {flag}");
        }
    }
}

#[test]
fn jsonl_round_trip_keeps_text_out_of_reports_and_respects_out() {
    let tmp = tempfile::tempdir().unwrap();
    let original = tmp.path().join("original");
    let dest = tmp.path().join("merged");
    let archive = tmp.path().join("history.jsonl");
    let path = archive.to_str().unwrap();
    success(&original, &["bench", "--count", "12"]);
    let export = success(&original, &["export-jsonl", path]);
    assert!(export.contains("exported=12"));
    assert!(!export.contains("剪贴板"));
    let import = success(
        &original,
        &["import-jsonl", path, "--out", dest.to_str().unwrap()],
    );
    assert!(import.contains("imported=12"));
    assert!(!import.contains("剪贴板"));
    assert!(success(&dest, &["search", "中文"]).contains("returned=3 "));
    let retry = success(&dest, &["import-jsonl", path, "--limit", "2"]);
    assert!(retry.contains("existing=2 "));
}

#[cfg(target_os = "linux")]
#[test]
fn linux_doctor_reports_headless_sessions_and_profile_lock_without_waking() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let lock = std::fs::File::create(dir.join(".dittors.lock")).unwrap();
    lock.try_lock().unwrap();
    for backend in ["x11", "wayland"] {
        let out = cli()
            .env_clear()
            .env("DITTORS_LINUX_BACKEND", backend)
            .env("XDG_CONFIG_HOME", dir)
            .env("XDG_RUNTIME_DIR", dir)
            .arg("--data-dir")
            .arg(dir)
            .arg("doctor")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let report = String::from_utf8(out.stdout).unwrap();
        assert!(report.contains("storage=uninitialized"));
        assert!(report.contains("instance_running=true"));
        assert!(report.contains("login_startup=false"));
        assert!(report.contains(&format!(
            "host=linux session={backend} listener=false tray=false"
        )));
        assert!(report.contains("clipboard_protocol=unavailable reason="));
        assert!(report.contains("global_hotkeys=false auto_paste=false offline_ocr=false"));
        assert_eq!(report.contains("dittors --toggle"), backend == "wayland");
        assert!(!report.contains("registered=true"));
    }
    assert!(!dir.join("history.db").exists());
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn unix_profile_precedence_is_explicit_env_portable_then_desktop_default() {
    // A concurrent fork can inherit a copy's writable descriptor and make exec fail with ETXTBSY.
    let binary = std::path::PathBuf::from(cli().get_program());
    let tmp = tempfile::tempdir_in(binary.parent().unwrap()).unwrap();
    let root = tmp.path();
    let exe = root.join("dittors-cli");
    std::fs::hard_link(binary, &exe).unwrap();
    let check = |env: &[(&str, &str)], args: &[&str], expected: &str| {
        let mut cmd = Command::new(&exe);
        cmd.env_clear().current_dir(root).env("HOME", root);
        for &(key, value) in env {
            cmd.env(key, root.join(value));
        }
        let output = cmd.args(args).arg("doctor").output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let line = String::from_utf8(output.stdout).unwrap();
        assert!(
            line.lines()
                .next()
                .unwrap()
                .ends_with(&format!("data_dir={expected}")),
            "{line}"
        );
    };
    let xdg = ("XDG_DATA_HOME", "xdg");
    let data = ("DITTORS_DATA_DIR", "env");
    #[cfg(target_os = "linux")]
    {
        check(
            &[],
            &[],
            root.join(".local/share/dittors").to_str().unwrap(),
        );
        check(&[xdg], &[], root.join("xdg/dittors").to_str().unwrap());
    }
    #[cfg(target_os = "macos")]
    check(
        &[xdg],
        &[],
        root.join("Library/Application Support/DittoRs")
            .to_str()
            .unwrap(),
    );
    std::fs::write(root.join("portable.flag"), "").unwrap();
    check(&[xdg], &[], root.join("data").to_str().unwrap());
    check(&[xdg, data], &[], root.join("env").to_str().unwrap());
    check(&[xdg, data], &["--data-dir", "explicit"], "explicit");
}

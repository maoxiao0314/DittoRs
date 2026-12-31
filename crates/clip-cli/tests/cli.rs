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
#[cfg(target_os = "linux")]
fn doctor_probes_the_companion_instead_of_assuming_it_works() {
    let root = tempfile::tempdir().unwrap();
    let renamed = root.path().join("renamed-cli");
    std::fs::copy(cli().get_program(), &renamed).unwrap();
    for reason in ["helper_missing", "model_load_failed"] {
        if reason == "model_load_failed" {
            std::fs::copy("/usr/bin/false", root.path().join("dittors-cli")).unwrap();
        }
        let output = Command::new(&renamed)
            .env_clear()
            .arg("--data-dir")
            .arg(root.path())
            .arg("doctor")
            .output()
            .unwrap();
        let report = String::from_utf8(output.stdout).unwrap();
        assert!(
            report.contains("ocr_available=false ocr_engine=rten") && report.contains(reason),
            "{report}"
        );
    }
}

#[test]
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
fn doctor_never_discloses_model_paths_or_falls_back_to_a_default() {
    let profile = tempfile::tempdir().unwrap();
    let dir = profile.path();
    let model = dir
        .join("private-location")
        .join("personal-model.traineddata");
    std::fs::write(
        dir.join("config.toml"),
        format!("ocr_model='{}'", model.display()),
    )
    .unwrap();
    let report = run(dir, &["doctor"]);
    let output = String::from_utf8(report.stdout).unwrap();
    assert!(output.contains("ocr_available=false ocr_engine=tesseract ocr_model=custom"));
    for value in ["private-location", "personal-model"] {
        assert!(!output.contains(value));
        assert!(!String::from_utf8_lossy(&report.stderr).contains(value));
    }
    assert!(!dir.join("history.db").exists());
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
    assert!(stats.contains("clips=13 blobs=0 references=0 "));
    assert_eq!(success(dir, &["gc"]).trim(), "removed=0");
    assert_eq!(
        success(dir, &["recompress"]).trim(),
        "scanned=0 improved=0 saved_bytes=0 deferred=0 reclaimed_bytes=0"
    );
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
    assert!(report.contains("raw_bytes=14 unique_bytes=14 stored_bytes=18 "));
    assert!(report.contains("inline_utf16_bytes=14 inline_utf8_bytes=18 "));
    assert!(report.contains("compression_saved=0.00% total_saved=-28.57%"));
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
            .contains("clips=1 blobs=0 references=0 raw_bytes=14 stored_bytes=18 inline_utf16_bytes=14 inline_utf8_bytes=18")
    );
    let disk = success(&out, &["stats", "--disk"]);
    let expected = clip_store::profile::history_bytes(&out).unwrap();
    assert!(expected > 18);
    assert_eq!(
        disk.lines().nth(1).unwrap(),
        format!("history_bytes={expected}")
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
    assert!(success(root, &["backup", file]).contains("backup=ok blobs=0"));
    assert!(!run(root, &["backup", file]).status.success());
    assert!(!run(root, &["restore", file]).status.success());
    let restored = root.join("restored-test");
    assert!(success(&restored, &["restore", file]).contains("restore=ok blobs=0"));
    assert_eq!(success(&restored, &["stats"]), stats);
    success(root, &["bench", "--count", "1"]);
    clip_store::profile::activate(root, "restored-test").unwrap();
    assert_eq!(success(root, &["stats"]), stats);
}

#[test]
fn explicit_config_errors_identify_the_actual_file_without_echoing_settings() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let path = dir.join("qa rules.toml");
    let config = path.to_str().unwrap();
    for contents in [
        None,
        Some(b"\xff".as_slice()),
        Some(b"# synthetic\nprivate-sample = ["),
        Some(b"[privacy]\nregex=['(private-sample']"),
    ] {
        if let Some(bytes) = contents {
            std::fs::write(&path, bytes).unwrap();
        }
        for args in [
            &["import-jsonl", "source.jsonl", "--config", config][..],
            &["export-jsonl", "out.jsonl", "--config", config],
            &["doctor", "--config", config],
        ] {
            let result = run(dir, args);
            assert_eq!(result.status.code(), Some(1));
            let err = String::from_utf8(result.stderr).unwrap();
            assert!(err.contains(config), "{err}");
            assert!(
                !err.contains("config.toml") && !err.contains("private-sample"),
                "{err}"
            );
        }
    }
}

#[test]
fn compound_credentials_use_the_same_filter_on_jsonl_import_and_export() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source");
    let dest = tmp.path().join("dest");
    let input = tmp.path().join("input.jsonl");
    let output = tmp.path().join("output.jsonl");
    let rules = tmp.path().join("disable.toml");
    std::fs::write(&rules, "[privacy]\npasswords = false").unwrap();
    let mut lines = String::new();
    for field in [
        "登录密码：",
        "WiFi密码：",
        "支付密码：",
        "账号密码：",
        "新密码：",
        "临时密码：",
        "当前密码=",
        "密码＝",
    ] {
        lines.push_str(&format!("{{\"text\":\"{field}Synthetic-Zoo432\"}}\n"));
    }
    for description in [
        "登录密码：请在这里填写",
        "请勿将密码发送给他人。",
        "忘记密码：点击找回",
        "密码长度至少 8 位",
    ] {
        lines.push_str(&format!("{{\"text\":\"{description}\"}}\n"));
    }
    std::fs::write(&input, lines).unwrap();
    let path = input.to_str().unwrap();
    let filtered = success(&dest, &["import-jsonl", path]);
    assert!(filtered.contains("imported=4 skipped=8"), "{filtered}");
    assert!(success(&dest, &["search", "Synthetic"]).contains("returned=0"));
    let all = success(
        &source,
        &["import-jsonl", path, "--config", rules.to_str().unwrap()],
    );
    assert!(all.contains("imported=12"), "{all}");
    let export = success(&source, &["export-jsonl", output.to_str().unwrap()]);
    assert!(
        export.contains("exported=4") && export.contains("skipped=8"),
        "{export}"
    );
    assert!(
        !std::fs::read_to_string(output)
            .unwrap()
            .contains("Synthetic")
    );
}

#[cfg(windows)]
#[test]
fn doctor_skips_registration_for_a_running_profile_but_still_checks_storage() {
    use clip_platform::{InstanceResult, Platform};
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let InstanceResult::Primary(_owner) = clip_win32::Windows::acquire(dir).unwrap() else {
        panic!("expected unique synthetic profile")
    };
    success(dir, &["bench", "--count", "4"]);
    let report = success(dir, &["doctor"]);
    assert!(report.contains("instance_running=true"), "{report}");
    assert!(report.contains("hotkey_probe=skipped"), "{report}");
    assert!(!report.contains("hotkey_conflict=") && !report.contains(" registered="));
    assert!(report.contains("sqlite=ok") && report.contains("ocr_available="));
    std::fs::write(dir.join("history.db"), b"bad").unwrap();
    assert_eq!(run(dir, &["doctor"]).status.code(), Some(1));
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
    assert!(ok.contains("sqlite=ok wal=true foreign_keys=ok clips=4 cas=ok blobs=0 orphans=0"));
    assert!(ok.contains("ocr_available="), "{ok}");
    #[cfg(target_os = "linux")]
    if std::env::var("DITTORS_TEST_X11").as_deref() == Ok("1") {
        assert!(ok.contains("host=linux session=x11 listener=true"), "{ok}");
        assert!(ok.contains("clipboard_protocol=XFixes"));
        assert!(
            ok.contains("global_hotkeys=true auto_paste=true offline_ocr="),
            "{ok}"
        );
    }
    #[cfg(target_os = "macos")]
    {
        assert!(
            ok.contains("host=macos clipboard_protocol=NSPasteboard accessibility_trusted="),
            "{ok}"
        );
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
        report.contains("sqlite=ok wal=true foreign_keys=ok clips=12 cas=ok blobs=0 orphans=0")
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
    std::fs::write(dir.join("config.toml"), "ocr_language='zz-ZZ'").unwrap();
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
        assert!(report.contains("global_hotkeys=false auto_paste=false offline_ocr=true"));
        // An obsolete system-language preference never disables bundled recognition.
        assert!(
            report.contains("ocr_available=true ocr_engine=rten ocr_model=builtin"),
            "{report}"
        );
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

#[test]
fn jsonl_version_errors_include_the_line_and_stop_before_later_records() {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("version.jsonl");
    let dir = tmp.path().join("out");
    for invalid in [
        "-1",
        "4294967296",
        "1e999",
        r#"1,"version":1"#,
        r#"2,"version":1"#,
        r#"{"$serde_json::private::Number":"1"}"#,
        r#"{"$serde_json::private::Number":"junk"}"#,
        "99999999999999999999999999999999999999999999",
        "2",
        "null",
        r#""1""#,
        "true",
        "1.0",
        "[]",
        "{}",
    ] {
        std::fs::write(
            &input,
            format!("bad json\n{{\"version\":{invalid},\"future\":true}}\n{{\"text\":\"tail\"}}"),
        )
        .unwrap();
        let result = run(&dir, &["import-jsonl", input.to_str().unwrap()]);
        assert!(!result.status.success(), "{invalid}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("line 2"),
            "{invalid}: {:?}",
            result.stderr
        );
        assert!(!String::from_utf8_lossy(&result.stdout).contains("complete"));
    }
    assert!(success(&dir, &["stats"]).contains("clips=0"));
}

#[test]
fn jsonl_missing_or_empty_asset_directory_fails_without_claiming_completion() {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("history.jsonl");
    let assets = tmp.path().join("history.jsonl.assets");
    let dir = tmp.path().join("out");
    std::fs::write(
        &input,
        format!(
            r#"{{"id":1,"group":{{"name":"group"}}}}
{{"formats":[{{"name":"PNG","asset":"{}"}}]}}
{{"text":"password=Synthetic-Blocked921"}}"#,
            "0".repeat(64)
        ),
    )
    .unwrap();
    for empty in [false, true] {
        if empty {
            std::fs::create_dir(&assets).unwrap();
        }
        let result = run(&dir, &["import-jsonl", input.to_str().unwrap()]);
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains(".assets"));
        assert!(!String::from_utf8_lossy(&result.stdout).contains("complete"));
    }
    let mut mixed = std::fs::read_to_string(&input).unwrap();
    mixed.push_str("\n{\"text\":\"recoverable\"}");
    std::fs::write(&input, mixed).unwrap();
    assert!(success(&dir, &["import-jsonl", input.to_str().unwrap()]).contains("imported=1"));
}

#[test]
fn profile_rules_and_explicit_config_filter_exchange_in_both_directions() {
    use std::fs;
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("source.jsonl");
    let source = tmp.path().join("original");
    let dest = tmp.path().join("filtered");
    let rules = tmp.path().join("rules.toml");
    let output = tmp.path().join("filtered.jsonl");
    let contents = r#"[privacy]
keywords = ["qa-only"]
regex = ['^fixture-[0-9]+$']
allow_keywords = ["allowed"]
"#;
    fs::write(&rules, contents).unwrap();
    fs::write(
        &input,
        r#"{"text":"qa-only"}
{"text":"fixture-123"}
{"text":"allowed qa-only"}
{"text":"normal"}
{"text":"sensitive-note","item":{"note":"qa-only"}}
"#,
    )
    .unwrap();
    let input_path = input.to_str().unwrap();
    assert!(success(&source, &["import-jsonl", input_path]).contains("imported=5"));
    fs::write(source.join("config.toml"), contents).unwrap();
    let export = success(&source, &["export-jsonl", output.to_str().unwrap()]);
    assert!(
        export.contains("exported=2") && export.contains("skipped=3"),
        "{export}"
    );
    assert_eq!(
        fs::read_dir(tmp.path().join("filtered.jsonl.assets"))
            .unwrap()
            .count(),
        2
    );
    let exported = fs::read_to_string(&output).unwrap();
    assert!(!exported.contains("fixture-123") && !exported.contains("sensitive-note"));
    assert!(exported.contains("allowed qa-only"));
    fs::create_dir(&dest).unwrap();
    fs::write(dest.join("config.toml"), contents).unwrap();
    let report = success(
        tmp.path(),
        &["import-jsonl", input_path, "--out", dest.to_str().unwrap()],
    );
    assert!(
        report.contains("imported=2") && report.contains("skipped=3"),
        "{report}"
    );
    assert!(success(&dest, &["search", "qa-only"]).contains("returned=1"));
    assert!(success(&dest, &["search", "fixture-123"]).contains("returned=0"));
    let other = tmp.path().join("other");
    assert!(
        success(
            &other,
            &[
                "import-jsonl",
                input_path,
                "--config",
                rules.to_str().unwrap()
            ]
        )
        .contains("imported=2")
    );
    assert!(
        success(
            &other,
            &[
                "export-jsonl",
                tmp.path().join("other.jsonl").to_str().unwrap(),
                "--config",
                rules.to_str().unwrap()
            ]
        )
        .contains("exported=2")
    );
    fs::write(other.join("config.toml"), "[privacy]\nregex = ['(']").unwrap();
    assert!(
        !run(
            &other,
            &[
                "export-jsonl",
                tmp.path().join("invalid.jsonl").to_str().unwrap()
            ]
        )
        .status
        .success()
    );
}

#[test]
fn jsonl_corrupt_assets_fail_with_reason_counts_and_no_empty_groups() {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("input.jsonl");
    let assets = tmp.path().join("input.jsonl.assets");
    let dir = tmp.path().join("out");
    std::fs::create_dir(&assets).unwrap();
    let hash = "1".repeat(64);
    std::fs::write(assets.join(&hash), []).unwrap();
    std::fs::write(
        &input,
        format!(
            r#"{{"id":1,"group":{{"name":"ordinary"}}}}
{{"formats":[{{"name":"PNG","asset":"{hash}"}}]}}
{{"formats":[{{"name":"PNG","asset":"{}"}}]}}
{{"text":"password=Synthetic-Blocked921"}}"#,
            "0".repeat(64)
        ),
    )
    .unwrap();
    let result = run(&dir, &["import-jsonl", input.to_str().unwrap()]);
    assert_eq!(result.status.code(), Some(1));
    assert!(!String::from_utf8_lossy(&result.stdout).contains("complete"));
    let stderr = String::from_utf8(result.stderr).unwrap();
    for token in ["missing_assets=1", "corrupt_assets=1", "privacy_skipped=1"] {
        assert!(stderr.contains(token), "{stderr}");
    }
    assert!(!stderr.contains("Synthetic-Blocked921"));
    let store = clip_store::Store::open(&dir).unwrap();
    assert!(store.groups().unwrap().is_empty());
    let mixed = std::fs::read_to_string(&input).unwrap() + "\n{\"text\":\"ordinary\"}";
    std::fs::write(&input, mixed).unwrap();
    let result = success(&dir, &["import-jsonl", input.to_str().unwrap()]);
    for token in [
        "imported=1",
        "skipped=3",
        "missing_assets=1",
        "corrupt_assets=1",
        "privacy_skipped=1",
    ] {
        assert!(result.contains(token), "{result}");
    }
    let config = dir.join("config.toml");
    std::fs::write(config, "[privacy]\nkeywords = ['ordinary']\n").unwrap();
    let out = tmp.path().join("out.jsonl");
    let result = success(&dir, &["export-jsonl", out.to_str().unwrap()]);
    assert!(result.contains("skipped=1 skipped_groups=1"), "{result}");
}

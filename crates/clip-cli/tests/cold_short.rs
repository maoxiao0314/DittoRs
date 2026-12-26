//! Opt-in timing gate. Each probe executes a new CLI process. Cold refers to
//! the first search after an import, without evicting the operating system cache.
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, UNIX_EPOCH},
};

fn run(cli: &Path, profile: &Path, args: &[&str]) -> String {
    let output = Command::new(cli)
        .arg("--data-dir")
        .arg(profile)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
#[ignore = "needs an idle host and a release CLI, or DITTORS_RELEASE_CLI"]
fn first_short_queries_reuse_the_writers_image() -> Result<(), Box<dyn std::error::Error>> {
    let cli = match env::var_os("DITTORS_RELEASE_CLI") {
        Some(path) => PathBuf::from(path),
        None if !cfg!(debug_assertions) => {
            env::current_exe()?.join(env!("CARGO_BIN_EXE_dittors-cli"))
        }
        None => return Err("set DITTORS_RELEASE_CLI or run cargo test --release".into()),
    };
    let root = tempfile::tempdir()?;
    // The WSL harness can reside on a UNC share. Page faults over the
    // transport would measure network loading of the executable on every
    // invocation. Stage only the binary, exactly as for a native installation.
    #[cfg(windows)]
    let cli = {
        let local = root.path().join("dittors-cli.exe");
        fs::copy(cli, &local)?;
        local
    };
    let source = root.path().join("synthetic.db");
    let db = rusqlite::Connection::open(&source)?;
    db.execute_batch(
        "PRAGMA encoding='UTF-16le';
         CREATE TABLE Main(lID INTEGER PRIMARY KEY, lDate INTEGER, mText TEXT,
                           bIsGroup INTEGER, lParentID INTEGER);
         CREATE TABLE Data(lID INTEGER PRIMARY KEY, lParentID INTEGER,
                           strClipBoardFormat TEXT, ooData BLOB);
         CREATE INDEX data_parent ON Data(lParentID);
         WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<20000)
         INSERT INTO Main SELECT x,1700000000+x,
           (CASE WHEN x=7 THEN '无' WHEN x%4=0 THEN '中文' ELSE '检索' END)||x,0,-1 FROM n;
         INSERT INTO Data SELECT lID,lID,'CF_UNICODETEXT',CAST(mText||char(0) AS BLOB) FROM Main;",
    )?;
    drop(db);
    for (term, expected) in [("无", 1), ("中文", 20)] {
        let dir = root.path().join(term);
        let report = run(
            &cli,
            &dir,
            &["import-ditto", source.to_str().unwrap(), "--limit", "20000"],
        );
        assert!(report.contains("imported=20000 "));
        let image = dir.join(".short-terms-v2");
        let original = fs::read(&image)?;
        assert!(original.starts_with(b"DTST\x03\0\0\0"));
        // Detect a byte-identical rebuild even on filesystems with coarse timestamps.
        fs::File::options()
            .write(true)
            .open(&image)?
            .set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000))?;
        let stamp = image.metadata()?.modified()?;
        for phase in ["cold", "warm"] {
            let result = run(
                &cli,
                &dir,
                &["search", term, "--limit", "20", "--count-only"],
            );
            assert!(result.starts_with(&format!("plan=LIKE returned={expected} ")));
            let ms: f64 = result.trim().split_once("elapsed_ms=").unwrap().1.parse()?;
            eprintln!("term={term} phase={phase} elapsed_ms={ms:.3}");
            assert!(ms < 1.5, "{term} {phase} took {ms} ms");
            assert_eq!(image.metadata()?.modified()?, stamp);
            assert_eq!(fs::read(&image)?, original);
        }
    }
    Ok(())
}

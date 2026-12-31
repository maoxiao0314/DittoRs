#![forbid(unsafe_code)]

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
mod host;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
mod neural;
#[cfg(target_os = "linux")]
use clip_linux::Linux as Host;
#[cfg(target_os = "macos")]
use clip_macos::MacOS as Host;
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
use clip_platform::{Platform as _, unsupported::Unsupported as Host};
#[cfg(target_os = "windows")]
use clip_win32::Windows as Host;

use std::{
    error::Error,
    io::{self, Write},
    num::NonZeroUsize,
    path::{Path, PathBuf},
    process::ExitCode,
    time::{Duration, Instant, SystemTime},
};

use clap::{Parser, Subcommand};
use clip_core::{model::ClipItem, query::Query};
use clip_migrate::{ImportKind, Progress};
use clip_store::{Store, backup, profile};

#[derive(Parser)]
#[command(name = "dittors-cli", version, about = "DittoRs history tools")]
struct Cli {
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Recognize one image locally without opening a history profile.
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    Ocr {
        /// Use the built-in PP-OCRv6 Tiny or a .onnx, .rten or .traineddata file.
        #[arg(long, default_value = "builtin")]
        model: PathBuf,
        image: PathBuf,
    },
    /// Write an online snapshot and all referenced blobs to a new .tar file.
    Backup { archive: PathBuf },
    /// Verify and restore a trusted .tar into a new or empty data directory.
    Restore { archive: PathBuf },
    /// Check SQLite, blob integrity and desktop services.
    Doctor {
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        #[command(flatten)]
        settings: host::Options,
    },
    /// Watch new clipboard updates. Only metadata is printed, nothing is persisted.
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    WatchStdout {
        #[command(flatten)]
        settings: host::Options,
        /// Optionally replay the last eligible capture on a global hotkey.
        #[arg(long, value_enum, default_value = "inspect")]
        on_hotkey: host::Action,
        /// Stop after a bounded observation period. Otherwise wait until Ctrl+C.
        #[arg(long)]
        seconds: Option<std::num::NonZeroU32>,
    },
    #[command(flatten)]
    Import(ImportCommand),
    /// Export ordinary history to a new JSONL file and its assets. Excludes the vault.
    ExportJsonl {
        path: PathBuf,
        /// Override the source profile's privacy rules with this config file.
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Append synthetic records and time two searches.
    Bench {
        #[arg(long, default_value = "10000")]
        count: NonZeroUsize,
    },
    /// Quote queries containing spaces, e.g. "app:code 中文".
    Search {
        query: String,
        #[arg(long, default_value = "20")]
        limit: NonZeroUsize,
        /// Skip this many results in the usual pinned/recent order.
        #[arg(long, default_value_t = 0)]
        offset: usize,
        /// Report the number returned up to --limit without printing previews.
        #[arg(long)]
        count_only: bool,
    },
    /// Show history and blob statistics.
    Stats {
        /// Also measure the current database, journals, index and payload files.
        #[arg(long)]
        disk: bool,
    },
    /// Recompress history losslessly while the app stays open.
    Recompress,
    /// Reclaim unreferenced blobs.
    Gc,
}

#[derive(clap::Args)]
struct ImportArgs {
    path: PathBuf,
    /// Destination directory, overriding --data-dir.
    #[arg(long)]
    out: Option<PathBuf>,
    /// Sample at most this many clips, excluding group rows.
    #[arg(long)]
    limit: Option<usize>,
    /// Override destination privacy rules for filtered imports (not Ditto).
    #[arg(long)]
    config: Option<PathBuf>,
}

#[derive(Subcommand)]
enum ImportCommand {
    /// Import a read-only Ditto database, newest clips first.
    #[command(name = "import-ditto")]
    Ditto(ImportArgs),
    /// Import a JSONL file with its adjacent assets.
    #[command(name = "import-jsonl")]
    Jsonl(ImportArgs),
    /// Import a CopyQ archive, JSON, text file or directory.
    #[command(name = "import-copyq")]
    CopyQ(ImportArgs),
    /// Import an offline EcoPaste SQLite database.
    #[command(name = "import-ecopaste")]
    EcoPaste(ImportArgs),
    /// Import an offline ClipboardX SQLite database.
    #[command(name = "import-clipboardx")]
    ClipboardX(ImportArgs),
}

fn load_config(dir: &Path, config: Option<&Path>) -> Result<clip_platform::Config, Box<dyn Error>> {
    use clip_platform::Config;
    use std::{
        fs,
        io::{ErrorKind, Read},
    };
    const MAX_CONFIG_BYTES: u64 = 4 * 1024 * 1024;
    let optional = config.is_none();
    let path = config
        .map(Path::to_path_buf)
        .unwrap_or_else(|| dir.join("config.toml"));
    let source = sanitize(&path.to_string_lossy()).into_owned();
    let config = match fs::File::open(&path) {
        Ok(file) => {
            let mut text = String::new();
            file.take(MAX_CONFIG_BYTES + 1)
                .read_to_string(&mut text)
                .map_err(|e| format!("{source}: {e}"))?;
            if text.len() as u64 > MAX_CONFIG_BYTES {
                return Err(format!("{source}: config exceeds 4 MiB").into());
            }
            Config::parse_named(&text, &source)?
        }
        Err(e) if optional && e.kind() == ErrorKind::NotFound => Config::default(),
        Err(e) => return Err(format!("{source}: {e}").into()),
    };
    Ok(config)
}

impl ImportCommand {
    fn parts(&self) -> (ImportKind, &ImportArgs) {
        match self {
            Self::Ditto(a) => (ImportKind::Ditto, a),
            Self::Jsonl(a) => (ImportKind::Jsonl, a),
            Self::CopyQ(a) => (ImportKind::CopyQ, a),
            Self::EcoPaste(a) => (ImportKind::EcoPaste, a),
            Self::ClipboardX(a) => (ImportKind::ClipboardX, a),
        }
    }

    fn run(self, root: &Path) -> Result<(), Box<dyn Error>> {
        let (kind, args) = self.parts();
        let dir = profile::active(args.out.as_deref().unwrap_or(root))?;
        let start = Instant::now();
        let rules = if kind == ImportKind::Ditto {
            if args.config.is_some() {
                return Err(
                    "import-ditto preserves all history and does not accept --config".into(),
                );
            }
            clip_core::policy::PrivacyRules::default()
        } else {
            load_config(&dir, args.config.as_deref())?.policy.privacy
        };
        let report =
            clip_migrate::import_with_rules(kind, &args.path, &dir, args.limit, &rules, |p| {
                let _ = writeln!(
                    io::stderr(),
                    "progress {}",
                    import_stats(p, start.elapsed())
                );
            })?;
        writeln!(
            io::stdout(),
            "complete {}",
            import_stats(&report, start.elapsed())
        )?;
        Ok(())
    }
}

pub(crate) fn sanitize(text: &str) -> std::borrow::Cow<'_, str> {
    if text.chars().any(char::is_control) {
        std::borrow::Cow::Owned(text.replace(char::is_control, " "))
    } else {
        std::borrow::Cow::Borrowed(text)
    }
}

fn main() -> ExitCode {
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--ocr-tile")) {
        let result = std::env::args_os()
            .nth(2)
            .and_then(|path| neural::worker(Path::new(&path)));
        return if result.is_some() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error)
            if error
                .downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe) =>
        {
            ExitCode::SUCCESS
        }
        Err(error) => {
            let _ = writeln!(io::stderr(), "error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn profile_dir(cli: &Cli) -> Result<PathBuf, Box<dyn Error>> {
    let explicit_out = match &cli.command {
        Command::Import(cmd) => cmd.parts().1.out.clone(),
        _ => None,
    };
    let root = match explicit_out
        .or_else(|| cli.data_dir.clone())
        .or_else(profile::configured_root)
    {
        Some(dir) => dir,
        None if matches!(cli.command, Command::Bench { .. }) => ".dittors".into(),
        None => profile::default_root()?,
    };
    Ok(match &cli.command {
        Command::Restore { .. } | Command::Import(_) => root,
        _ => profile::active(&root)?,
    })
}

fn run(cli: Cli) -> Result<(), Box<dyn Error>> {
    let dir = match &cli.command {
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        Command::Ocr { .. } => PathBuf::new(),
        _ => profile_dir(&cli)?,
    };
    match cli.command {
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        Command::Ocr { model, image } => neural::read(&model, &image)?,
        Command::Backup { archive } => report("backup", backup::export(&dir, &archive)?)?,
        Command::Restore { archive } => report("restore", backup::restore(&archive, &dir)?)?,
        Command::Doctor {
            #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
            settings,
        } => {
            writeln!(
                io::stdout(),
                "DittoRs {} data_dir={}",
                env!("CARGO_PKG_VERSION"),
                dir.display()
            )?;
            let health = storage_health(&dir);
            #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
            let host = settings
                .load(&dir)
                .and_then(|config| host::doctor(&dir, config));
            #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
            let host: Result<(), Box<dyn Error>> = {
                if !Host::CAPABILITIES.clipboard_monitoring {
                    writeln!(
                        io::stdout(),
                        "host={} clipboard=unavailable",
                        std::env::consts::OS
                    )?;
                }
                Ok(())
            };
            if let (Err(storage), Err(_)) = (&health, &host) {
                let _ = writeln!(io::stderr(), "storage_error={storage}");
            }
            host?;
            health?;
        }
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        Command::WatchStdout {
            settings,
            on_hotkey,
            seconds,
        } => {
            host::watch(settings.load(&dir)?, on_hotkey, seconds)?;
        }
        Command::Import(command) => command.run(&dir)?,
        Command::ExportJsonl { path, config } => {
            let rules = load_config(&dir, config.as_deref())?.policy.privacy;
            let p = clip_migrate::export_jsonl_with_rules(&dir, &path, &rules)?;
            writeln!(
                io::stdout(),
                "exported={} groups={} formats={} skipped={} skipped_groups={}",
                p.imported,
                p.groups,
                p.formats,
                p.skipped,
                p.skipped_groups
            )?;
        }
        Command::Bench { count } => bench(&mut Store::open(&dir)?, count.get())?,
        Command::Search {
            query,
            limit,
            offset,
            count_only,
        } => {
            let reader = Store::open(&dir)?.reader()?;
            let start = Instant::now();
            let query = Query::parse(&query)?;
            let (plan, count, hits) = if count_only {
                let (plan, count) = reader.count_page(&query, offset, limit.get())?;
                (plan, count, Vec::new())
            } else {
                let result = reader.search_page(&query, offset, limit.get())?;
                (result.plan, result.hits.len(), result.hits)
            };
            let mut out = io::stdout().lock();
            writeln!(
                out,
                "plan={plan} returned={count} elapsed_ms={:.3}",
                start.elapsed().as_secs_f64() * 1000.0
            )?;
            for hit in hits {
                // A clipboard preview is untrusted terminal input. Keep each hit on one line.
                writeln!(out, "{}\t{}", hit.id, sanitize(&hit.preview_text))?;
            }
        }
        Command::Stats { disk } => {
            let s = Store::open(&dir)?.reader()?.stats()?;
            writeln!(
                io::stdout(),
                "clips={} blobs={} references={} raw_bytes={} stored_bytes={} \
                 inline_utf16_bytes={} inline_utf8_bytes={}",
                s.clips,
                s.blobs,
                s.references,
                s.raw_bytes,
                s.stored_bytes,
                s.inline_utf16_bytes,
                s.inline_utf8_bytes
            )?;
            if disk {
                writeln!(
                    io::stdout(),
                    "history_bytes={}",
                    profile::history_bytes(&dir)?
                )?;
            }
        }
        Command::Recompress => {
            let mut last = Instant::now();
            let result = Store::open(&dir)?.recompress(&false.into(), |p| {
                if last.elapsed() >= Duration::from_secs(2) {
                    let _ = writeln!(
                        io::stderr(),
                        "scanned={}/{} saved_bytes={} reclaimed_bytes={}",
                        p.scanned,
                        p.total,
                        p.saved_bytes,
                        p.reclaimed_bytes
                    );
                    last = Instant::now();
                }
            })?;
            writeln!(
                io::stdout(),
                "scanned={} improved={} saved_bytes={} deferred={} reclaimed_bytes={}",
                result.scanned,
                result.improved,
                result.saved_bytes,
                result.deferred,
                result.reclaimed_bytes
            )?;
        }
        Command::Gc => writeln!(io::stdout(), "removed={}", Store::open(&dir)?.gc()?)?,
    }
    Ok(())
}

fn report(action: &str, summary: backup::Summary) -> io::Result<()> {
    writeln!(
        io::stdout(),
        "{action}=ok blobs={} bytes={} vault={}",
        summary.blobs,
        summary.bytes,
        summary.vault
    )
}

fn storage_health(dir: &Path) -> Result<(), Box<dyn Error>> {
    if !dir.try_exists()? {
        writeln!(io::stdout(), "storage=uninitialized data_dir_exists=false")?;
        return Ok(());
    }
    let writable = tempfile::NamedTempFile::new_in(dir).is_ok();
    writeln!(io::stdout(), "data_dir_writable={writable}")?;
    if dir.join("capture.log").try_exists()? {
        writeln!(
            io::stdout(),
            "capture_log=capture.log contents=reason-codes-only"
        )?;
    }
    if dir.join("history.db").try_exists()? {
        let h = backup::inspect(dir)?;
        writeln!(
            io::stdout(),
            "sqlite=ok wal={} foreign_keys=ok clips={} cas=ok blobs={} orphans={} vault={}",
            h.wal,
            h.clips,
            h.blobs,
            h.orphans,
            h.vault
        )?;
        if !h.wal {
            return Err("WAL is disabled".into());
        }
    } else {
        writeln!(io::stdout(), "storage=uninitialized")?;
    }
    if !writable {
        return Err("data directory is not writable".into());
    }
    Ok(())
}

fn import_stats(p: &Progress, elapsed: Duration) -> String {
    format!(
        "batches={} scanned={} imported={} skipped={} existing={} groups={} formats={} \
         skipped_groups={} missing_assets={} corrupt_assets={} privacy_skipped={} \
         raw_bytes={} unique_bytes={} stored_bytes={} zstd_bytes={} webp_bytes={} plain_bytes={} \
         inline_utf16_bytes={} inline_utf8_bytes={} \
         dedup_saved={:.2}% compression_saved={:.2}% total_saved={:.2}% elapsed_ms={:.3}",
        p.batches,
        p.scanned,
        p.imported,
        p.skipped,
        p.existing,
        p.groups,
        p.formats,
        p.skipped_groups,
        p.missing_assets,
        p.corrupt_assets,
        p.privacy_skipped,
        p.raw_bytes,
        p.unique_bytes,
        p.stored_bytes,
        p.stored_bytes
            .saturating_sub(p.webp_bytes)
            .saturating_sub(p.plain_bytes),
        p.webp_bytes,
        p.plain_bytes,
        p.inline_utf16_bytes,
        p.inline_utf8_bytes,
        p.dedup_saved(),
        p.compression_saved(),
        p.total_saved(),
        elapsed.as_secs_f64() * 1000.0,
    )
}

fn bench(store: &mut Store, count: usize) -> Result<(), Box<dyn Error>> {
    let run = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let start = Instant::now();
    let mut inserted = 0;
    for first in (0..count).step_by(500) {
        let batch: Vec<_> = (first..first.saturating_add(500).min(count))
            .map(|i| sample(run, i))
            .collect();
        inserted += store.insert_batch(&batch)?.len();
    }
    writeln!(
        io::stdout(),
        "inserted={inserted} elapsed_ms={:.3}",
        start.elapsed().as_secs_f64() * 1000.0
    )?;

    let reader = store.reader()?;
    for query in ["剪贴板", "中文"] {
        let start = Instant::now();
        let result = reader.search(&Query::parse(query)?, 20)?;
        let elapsed = start.elapsed();
        let hits = result.hits.len();
        let passed = hits > 0 && elapsed < Duration::from_millis(15);
        writeln!(
            io::stdout(),
            "query={query} plan={} returned={hits} elapsed_ms={:.3} <15ms={}",
            result.plan,
            elapsed.as_secs_f64() * 1000.0,
            if passed { "PASS" } else { "FAIL" }
        )?;
        if hits == 0 {
            return Err(format!("benchmark query {query:?} returned no results").into());
        }
    }
    Ok(())
}

fn sample(run: u128, i: usize) -> ClipItem {
    let (app, text) = match i % 4 {
        0 => ("Code.exe", "剪贴板中文检索测试"),
        1 => ("msedge.exe", "SQLite 全文搜索文档"),
        2 => ("EXCEL.EXE", "季度报表与项目预算"),
        _ => ("WindowsTerminal.exe", "cargo build --release"),
    };
    let mut item = ClipItem::text(&format!("{text} #{i} · {run}"));
    item.source_app = Some(app.into());
    item.is_sticky = i.is_multiple_of(101);
    if i.is_multiple_of(5) {
        item.file_paths.push(format!(r"C:\项目\src\模块{i}.rs"));
    }
    if i.is_multiple_of(7) {
        item.ocr_text = format!("截图识别 编译报错 {i}");
    }
    if i.is_multiple_of(11) {
        item.note = "待复核".into();
        item.quick_paste_key = Some(format!("bench-{run}-{i}"));
    }
    item
}

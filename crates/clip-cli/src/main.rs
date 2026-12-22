#![forbid(unsafe_code)]

#[cfg(windows)]
mod host;

use std::{
    error::Error,
    num::NonZeroUsize,
    path::PathBuf,
    process::ExitCode,
    time::{Duration, Instant, SystemTime},
};

use clap::{Parser, Subcommand};
use clip_core::{model::ClipItem, query::Query};
use clip_migrate::{Progress, import_ditto};
use clip_store::{Reader, Store};

#[derive(Parser)]
#[command(version, about = "DittoRS history tools")]
struct Cli {
    #[arg(long, global = true, default_value = ".dittors")]
    data_dir: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Probe the Windows listener, hotkey, tray, session notifications and DPI.
    Doctor {
        #[cfg(windows)]
        #[command(flatten)]
        settings: host::Options,
    },
    /// Watch new clipboard updates. Only metadata is printed, nothing is persisted.
    #[cfg(windows)]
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
    /// Import a read-only Ditto database, newest clips first.
    ImportDitto {
        path: PathBuf,
        /// Destination directory, overriding --data-dir.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Sample at most this many clips, excluding group rows.
        #[arg(long)]
        limit: Option<usize>,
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
        /// Report the number returned up to --limit without printing previews.
        #[arg(long)]
        count_only: bool,
    },
    /// Show history and blob statistics.
    Stats,
    /// Reclaim unreferenced blobs.
    Gc,
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<(), Box<dyn Error>> {
    match cli.command {
        Command::Doctor {
            #[cfg(windows)]
            settings,
        } => {
            #[cfg(windows)]
            host::doctor(settings.load(&cli.data_dir)?)?;
            #[cfg(not(windows))]
            println!(
                "host={} win32=unavailable run the MSVC executable on Windows",
                std::env::consts::OS
            );
        }
        #[cfg(windows)]
        Command::WatchStdout {
            settings,
            on_hotkey,
            seconds,
        } => {
            host::watch(settings.load(&cli.data_dir)?, on_hotkey, seconds)?;
        }
        Command::ImportDitto { path, out, limit } => {
            let start = Instant::now();
            let dir = out.as_deref().unwrap_or(&cli.data_dir);
            let report = import_ditto(&path, dir, limit, |p| {
                eprintln!("progress {}", import_stats(p, start.elapsed()));
            })?;
            println!("complete {}", import_stats(&report, start.elapsed()));
        }
        Command::Bench { count } => bench(&mut Store::open(&cli.data_dir)?, count.get())?,
        Command::Search {
            query,
            limit,
            count_only,
        } => {
            let reader = Store::open(&cli.data_dir)?.reader()?;
            let (result, elapsed) = search(&reader, &query, limit.get())?;
            println!(
                "plan={} returned={} elapsed_ms={:.3}",
                result.plan,
                result.hits.len(),
                elapsed.as_secs_f64() * 1000.0
            );
            if !count_only {
                for hit in result.hits {
                    println!("{}\t{}", hit.id, hit.preview_text);
                }
            }
        }
        Command::Stats => {
            let s = Store::open(&cli.data_dir)?.reader()?.stats()?;
            println!(
                "clips={} blobs={} references={} raw_bytes={} stored_bytes={}",
                s.clips, s.blobs, s.references, s.raw_bytes, s.stored_bytes
            );
        }
        Command::Gc => println!("removed={}", Store::open(&cli.data_dir)?.gc()?),
    }
    Ok(())
}

fn import_stats(p: &Progress, elapsed: Duration) -> String {
    fn saved(before: u64, after: u64) -> f64 {
        if before == 0 {
            0.0
        } else {
            (1.0 - after as f64 / before as f64) * 100.0
        }
    }
    format!(
        "batches={} scanned={} imported={} skipped={} existing={} groups={} formats={} \
         skipped_groups={} raw_bytes={} unique_bytes={} stored_bytes={} zstd_bytes={} webp_bytes={} \
         dedup_saved={:.2}% compression_saved={:.2}% total_saved={:.2}% elapsed_ms={:.3}",
        p.batches,
        p.scanned,
        p.imported,
        p.skipped,
        p.existing,
        p.groups,
        p.formats,
        p.skipped_groups,
        p.raw_bytes,
        p.unique_bytes,
        p.stored_bytes,
        p.stored_bytes - p.webp_bytes,
        p.webp_bytes,
        saved(p.raw_bytes, p.unique_bytes),
        saved(p.unique_bytes, p.stored_bytes),
        saved(p.raw_bytes, p.stored_bytes),
        elapsed.as_secs_f64() * 1000.0,
    )
}

fn search(
    reader: &Reader,
    query: &str,
    limit: usize,
) -> Result<(clip_store::SearchResult, Duration), Box<dyn Error>> {
    let start = Instant::now();
    let result = reader.search(&Query::parse(query)?, limit)?;
    Ok((result, start.elapsed()))
}

fn bench(store: &mut Store, count: usize) -> Result<(), Box<dyn Error>> {
    let run = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)?
        .as_nanos();
    let start = Instant::now();
    let mut inserted = 0;
    for first in (0..count).step_by(500) {
        let batch: Vec<_> = (first..first.saturating_add(500).min(count))
            .map(|i| sample(run, i))
            .collect();
        inserted += store.insert_batch(&batch)?.len();
    }
    println!(
        "inserted={inserted} elapsed_ms={:.3}",
        start.elapsed().as_secs_f64() * 1000.0
    );

    let reader = store.reader()?;
    for query in ["剪贴板", "中文"] {
        let (result, elapsed) = search(&reader, query, 20)?;
        let hits = result.hits.len();
        let passed = hits > 0 && elapsed < Duration::from_millis(15);
        println!(
            "query={query} plan={} returned={hits} elapsed_ms={:.3} <15ms={}",
            result.plan,
            elapsed.as_secs_f64() * 1000.0,
            if passed { "PASS" } else { "FAIL" }
        );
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

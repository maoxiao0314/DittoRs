#![forbid(unsafe_code)]

use std::{
    error::Error,
    num::NonZeroUsize,
    path::PathBuf,
    process::ExitCode,
    time::{Duration, Instant, SystemTime},
};

use clap::{Parser, Subcommand};
use clip_core::{model::ClipItem, query::Query};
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
    let mut store = Store::open(&cli.data_dir)?;
    match cli.command {
        Command::Bench { count } => bench(&mut store, count.get())?,
        Command::Search { query, limit } => {
            let (result, elapsed) = search(&store.reader()?, &query, limit.get())?;
            println!(
                "plan={} returned={} elapsed_ms={:.3}",
                result.plan,
                result.hits.len(),
                elapsed.as_secs_f64() * 1000.0
            );
            for hit in result.hits {
                println!("{}\t{}", hit.id, hit.preview_text);
            }
        }
        Command::Stats => {
            let s = store.reader()?.stats()?;
            println!(
                "clips={} blobs={} references={} raw_bytes={} stored_bytes={}",
                s.clips, s.blobs, s.references, s.raw_bytes, s.stored_bytes
            );
        }
        Command::Gc => println!("removed={}", store.gc()?),
    }
    Ok(())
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

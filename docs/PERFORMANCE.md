# Measuring DittoRS

Use synthetic data on a local disk. Compare the same workload on the same host. Keep query time, process startup, peak resident memory and UI frame time separate.

## Reproduce the search comparison

Build two Linux release CLIs in separate checkouts. Run these commands from the candidate checkout with Python 3 and GNU `/usr/bin/time` installed. Replace the baseline path with your checkout.

```bash
baseline=../dittors-baseline
(cd "$baseline" && cargo build --locked --release -p clip-cli)
cargo build --locked --release -p clip-cli
python3 scripts/compare-search.py "$baseline/target/release/dittors-cli" target/release/dittors-cli
```

The [script](../scripts/compare-search.py) creates a fresh temporary profile, inserts 100,000 synthetic clips with the baseline CLI and runs 14 searches against both binaries. It checks the entire output except the elapsed time, including hit order and previews. Each pair alternates execution order. The first pair warms the cache. The table reports medians of the next nine runs. Use `--count 10000` for a quick check.

On WSL2 with Rust 1.100.1, the December 2026 comparison against v0.1.0 (`e5159a7`) gave the following results. Each cell shows baseline → candidate. Wall time includes process creation, profile opening, output and the measurement wrapper. RSS is peak resident memory of a single CLI process in KiB.

| Query | Limit | Query time (ms) | Wall time (ms) | RSS (KiB) |
| --- | ---: | ---: | ---: | ---: |
| `剪贴板` | 20 | 16.121 → 2.408 | 19.62 → 4.84 | 23,160 → 6,880 |
| `剪贴板` count only | 20 | 14.783 → 0.123 | 17.98 → 2.25 | 23,232 → 6,612 |
| `app:code 中文` count only | 20 | 17.042 → 0.214 | 20.46 → 2.36 | 23,200 → 6,608 |
| All clips, count only | 100,000 | 37.135 → 3.525 | 42.11 → 6.27 | 32,672 → 10,268 |
| `中文` | 20 | 0.207 → 0.190 | 2.28 → 2.27 | 6,664 → 6,604 |
| `9999` | 20 | 0.225 → 0.261 | 2.41 → 2.34 | 6,448 → 6,592 |
| `type:text pin:true app:code` | 20 | 3.886 → 4.082 | 6.60 → 6.75 | 7,036 → 6,988 |
| `file:模块1 type:img` | 20 | 1.609 → 1.537 | 3.88 → 3.94 | 8,780 → 8,728 |

Counting a bounded page skips preview decoding and sorting. The default limit is 20. The probe for frequent matches adds work to rare queries such as `9999`, and some filtered queries were slightly slower.

A separate test reversed the timestamps of 100,000 synthetic rows so that the 1,024 highest IDs were the oldest clips. For a term found only in those clips, the median query time across 11 warm runs was 0.245 ms on v0.1.0, 4.013 ms when the planner assumed the highest IDs were recent, and 0.642 ms using the actual display order. The [regression test](../crates/clip-store/src/search.rs) checks scan steps and pagination with a pinned result.

## Import and text preview

- **Writing a fresh history.** An earlier comparison against `8ed0df1` used five paired runs of `bench --count 10000` on the same WSL2 ext4 volume after one warm-up pair. Median insertion time was 1,484 ms → 1,492 ms. The two searches immediately after insertion took 1.997 → 0.476 ms for FTS5 and 0.152 → 0.183 ms for the short query. Whole-process peak RSS was 18,740 → 16,928 KiB. The write path was effectively unchanged in this test.
- **Offline import.** Generate a [test database](TESTING.md#test-a-ditto-import) without an index on `Data.lParentID`. The comparison used 10,000 text clips with one 1,024-byte UTF-16LE payload each and a distinct alias. With a fresh output directory per binary, a single full import took 27.522 s on v0.1.0 and 1.648 s on the candidate. Peak RSS increased from 28,504 to 28,868 KiB. Both imported 10,000 clips and 10,000 formats. IDs, previews, aliases and content hashes matched. The source SHA-256 was unchanged and the second import added zero clips. Existing indexed sources take a different path.
- **Text preview.** A standalone Linux measurement of the [row index](../crates/clip-app/src/preview.rs) used 128 MiB of newlines. The 134,217,729 rows needed 1,073,741,832 bytes of offsets before and 8,388,616 bytes after, excluding spare capacity. Peak process RSS fell from 1,181,976 to 141,508 KiB. This deliberately stresses the index. Ordinary paragraphs have far fewer rows per byte.

## What still needs a desktop

For a release, use the [Windows checklist](TESTING.md) with fixed monitor DPI, theme and profile. Measure time to first usable popup, frame times while scrolling, and private bytes after repeatedly opening and closing large previews. The CLI and row-index measurements cannot predict those numbers. Virtual list tests cover interaction and rendering behavior without measuring perceived smoothness.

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

On WSL2 with Rust 1.100.1, the December 2026 comparison against `8ed0df1` gave the following results. Each cell shows baseline → candidate. Wall time includes process creation, profile opening, output and the measurement wrapper. RSS is peak resident memory of a single CLI process in KiB.

| Query | Limit | Query time (ms) | Wall time (ms) | RSS (KiB) |
| --- | ---: | ---: | ---: | ---: |
| `剪贴板` | 20 | 15.890 → 2.683 | 18.77 → 4.66 | 22,544 → 6,416 |
| `剪贴板` count only | 20 | 15.924 → 0.135 | 18.93 → 2.18 | 22,600 → 6,036 |
| `app:code 中文` count only | 20 | 17.344 → 0.219 | 20.37 → 2.20 | 22,648 → 6,240 |
| All clips, count only | 100,000 | 34.652 → 3.383 | 39.35 → 5.69 | 31,972 → 9,696 |
| `中文` | 20 | 0.181 → 0.185 | 2.01 → 1.95 | 5,824 → 5,888 |
| `9999` | 20 | 0.232 → 0.307 | 2.19 → 2.50 | 6,036 → 6,108 |
| `type:text pin:true app:code` | 20 | 3.844 → 3.880 | 5.72 → 5.73 | 6,428 → 6,580 |
| `file:模块1 type:img` | 20 | 1.542 → 1.490 | 3.51 → 3.46 | 8,004 → 8,080 |

The largest gain here comes from counting a bounded page without fetching previews or sorting. The default limit is 20. It does not measure counting an entire history. The density probe adds work for rare terms. In particular, the `9999` search was slower in this run. Recheck sparse and filtered cases before tuning the query plan.

## Import and text preview

- **Writing a fresh history.** In five paired runs of `bench --count 10000` on the same WSL2 ext4 volume after one warm-up pair, median insertion time was 1,484 ms → 1,492 ms. The two searches immediately after insertion took 1.997 → 0.476 ms for FTS5 and 0.152 → 0.183 ms for the short query. Whole-process peak RSS was 18,740 → 16,928 KiB. The write path was effectively unchanged in this test.
- **Offline import.** Generate a [test database](TESTING.md#test-a-ditto-import) without an index on `Data.lParentID`. The comparison used 10,000 text clips with one 1,024-byte UTF-16LE payload each and a distinct alias. With a fresh output directory per binary, a single full import fell from 29.386 s to 1.499 s. Peak RSS increased from 27,724 to 28,236 KiB. Both imported 10,000 clips and 10,000 formats. The source hash was unchanged and the second import added zero clips. Existing indexed sources take a different path.
- **Text preview.** A standalone Linux measurement of the [row index](../crates/clip-app/src/preview.rs) used 128 MiB of newlines. The 134,217,729 rows needed 1,073,741,832 bytes of offsets before and 8,388,616 bytes after, excluding spare capacity. Peak process RSS fell from 1,181,976 to 141,508 KiB. This deliberately stresses the index. Ordinary paragraphs have far fewer rows per byte.

## What still needs a desktop

For a release, use the [Windows checklist](TESTING.md) with fixed monitor DPI, theme and profile. Measure time to first usable popup, frame times while scrolling, and private bytes after repeatedly opening and closing large previews. The CLI and row-index measurements cannot predict those numbers. Virtual list tests cover interaction and rendering behavior without measuring perceived smoothness.

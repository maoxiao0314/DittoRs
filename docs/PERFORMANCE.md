# Measuring DittoRs

See [v0.11.0 measurements](benchmarks/v0.11.0.md) for import and search results, including the million-row test. The [initial review](VNEXT_PRINCIPAL_OVERHAUL.md) documents the earlier candidate. Measurements below retain their original versions and workloads.

See the [startup, storage and installation breakdown](FOOTPRINT.md), the [paired efficiency review](EFFICIENCY.md) and the [integration measurements](INTERACTION_RESULTS.zh-CN.md#集成复验) for results and limitations.

## Current release

Use the [v0.11.0 reproduction steps](benchmarks/v0.11.0.md#reproduce) for search, import and recovery. The [v0.9.0 to v0.10.0 comparison](PRINCIPAL_REVIEW.md) covers memory after UI unload. Run [compare-search.py](../scripts/compare-search.py) and [compare-storage.py](../scripts/compare-storage.py) against trusted binaries on the same idle machine. Include the database, WAL, short index and payload files when reporting logical size. Report filesystem block use separately.

## Native CLI baseline

For Linux x86_64 or macOS 13+ on Apple Silicon or Intel, build from the same commit on each machine. Use a new directory for each run.

```sh
cargo build --release --locked -p clip-cli
trial=$(mktemp -d)
./target/release/dittors-cli --data-dir "$trial" bench --count 10000
./target/release/dittors-cli --data-dir "$trial" stats
du -sk "$trial"
```

Record the OS version, architecture, filesystem and storage device. Compare the same workload on the same host. CLI timings do not measure popup latency. Record the Linux display protocol or macOS display scale when testing the desktop.

## Compare two Windows builds

Use a local disk and synthetic data. Build the baseline and candidate in separate checkouts with the same Rust toolchain. Save the two release CLIs under distinct paths. In PowerShell, run the following from the candidate checkout with Python 3.11 or newer.

```powershell
cargo build --locked --release -p clip-cli
python scripts/compare-search.py ..\baseline\target\release\dittors-cli.exe .\target\release\dittors-cli.exe --count 100000
```

The [comparison script](../scripts/compare-search.py) creates a temporary profile with the baseline CLI and copies its closed, checkpointed metadata database for the candidate. This keeps newly installed indexes out of the baseline. The script compares the complete output of 33 searches and counts, excluding elapsed time. These include ordered pages and full counts for code, link, short Chinese, OCR and alias filters. The fixture assigns an alias to every eleventh clip. Compare `alias:be`, `alias:无` and `中文 alias:be` to separate index-only counts, misses and checks that also need the body. The synthetic data has commands and no matching links, so both positive and negative classification paths run. It exercises metadata only and never opens the synthetic attachments. It alternates execution order, discards the first pair and reports medians of nine more pairs. Query time covers parsing and the database read. Wall time includes process startup, opening the profile and writing the results.

Report both measurements with the Git revisions, Windows build, CPU, disk and power mode. Cover these cases.

- A frequent phrase such as `剪贴板`, a sparse one such as `9999` and a short query such as `中文`.
- Ordered pages and `--count-only` separately. Counting skips ranking and preview decoding. Its default limit is 20.
- Histories imported newest first. High IDs can represent old clips. The [ranking regression test](../crates/clip-store/src/search.rs) checks the number of scan steps and pagination across pinned results.

## Windows 11 reference measurements

These observations were recorded with the v0.1.0 build. Use them to understand the workload when comparing new versions.

| Workload | Measurement |
| --- | --- |
| Offline Ditto snapshot on a network share, destination on local NTFS | 25,434,718,208 bytes, 38,088 clips and 90,234 formats in 27 min 2.85 s, including network reads |
| Stored payloads | 25,331,370,893 input bytes to 1,783,083,195 stored bytes, 92.96% saved before SQLite and filesystem overhead |
| Hidden popup, sample profile | 12.47 MiB median working set, 13.10 MiB peak and 97.78 MiB median private bytes |
| Handles during the same session | 641–649 process handles, 54 GDI objects and 42–44 USER objects |

The [idle test](TESTING.md#focus-and-idle-resources) sampled a ten-minute session every five seconds. It used 11 synthetic clips with OCR disabled and capture budgets set to zero. The last 107 samples covered 532 uninterrupted seconds with the popup hidden. The app trims its working set after hiding. A busy clipboard or an open preview will have different memory use.

## Import and desktop checks

Use a fresh destination per build. Follow the [synthetic import procedure](TESTING.md#test-a-ditto-import) with and without an index on `Data.lParentID`. Compare the imported count, source hash, payload bytes and repeat import. Record where the source and destination live. Keep private databases out of the repository.

Measure popup latency, scrolling and the memory retained after opening and closing large previews separately. Hold display scaling, theme and test profile constant. The CLI does not measure frame times.

## Quick Paste interaction costs

Measured on Windows 11 build 26300, Core i7-14700HX, 150% scaling, with 10,000 synthetic text rows. The hidden GPUI window measured about 1265 × 737 logical pixels. Temporary counters in test builds recorded CPU time spent in `window.draw(cx).clear(cx)`, excluding display presentation. Disk and power settings were not recorded. Each timing below is the median of three runs per build.

| Workload | `45b342d` debug | `37054f6` debug | `37054f6` release |
| --- | ---: | ---: | ---: |
| Single-notch drawing, P50 / P95 | 6.814 / 7.339 ms | 2.310 / 5.134 ms | 0.367 / 0.588 ms |
| Footer text measurements in 90 draws | 990 | 0 | 0 |
| Page requests / stale replies for eight edits | 8 / 7 | 1 / 0 | 1 / 0 |
| Empty list samples between edits | 8 | 0 | 0 |
| Decodes / cache hits for 12 previews | 12 / 0 | 2 / 10 | 2 / 10 |
| Preview loop | 1,359 ms | 299.8 ms | 26.3 ms |

Warm up with six draws. Alternate six three-line wheel events and sample 15 draws per event at 8 ms intervals. For search, send successive prefixes of `Item 999` at a requested 6 ms interval, sampling the row count after each edit. Hold replies until the end to expose stale delivery. Both builds returned 16 results. The preview test alternates two 1280 × 800 PNGs at a 720 px maximum edge. The two reduced images occupied 2,592,000 bytes of the 24 MiB budget.

### Rapid scrolling

Dispatch three events before each of 100 draws at a target interval of 8.33 ms. Compare the requested distance with the list offset immediately after each draw. In a debug reproduction before the wheel fix, the list had moved only 4,328 of 20,700 px on release. The P95 position error was 15,759 px and the animation took another 117 ms to finish.

The fixed build reached 20,700 px for line input and 18,000 px for pixel input at release in every run. Both had zero measured position error at P95, no further travel and no missing first visible row. Release P95 CPU time for three events plus a draw was 0.763 ms for lines and 1.342 ms for pixels. Pixel input ran second with warm pages. These timings exclude OS input delivery, GPU presentation and physical device latency.

The [window regression](../crates/clip-app/src/quick_paste/window_test.rs) checks bursts, reversal, boundaries, reduced motion and switching to pixel input. The [cache tests](../crates/clip-app/src/media/thumbnails/tests.rs) check decoded byte limits, eviction, stale responses and sensitive image exclusions. Recheck on an unlocked Windows desktop using the [interaction checklist](TESTING.md).

On a separate debug run, closing a 960 × 640 pin five times left 583 process handles after each close. Dedicated GPU allocations returned from about 55.3 MiB while pinned to 39.6 MiB after closing. A longer soak is needed to assess slow growth.

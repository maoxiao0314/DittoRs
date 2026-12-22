# Measuring DittoRS

## Compare two Windows builds

Use a local disk and synthetic data. Build the baseline and candidate in separate checkouts with the same Rust toolchain. Save the two release CLIs under distinct paths. In PowerShell, run the following from the candidate checkout with Python 3.11 or newer.

```powershell
cargo build --locked --release -p clip-cli
python scripts/compare-search.py ..\baseline\target\release\dittors-cli.exe .\target\release\dittors-cli.exe --count 100000
```

The [comparison script](../scripts/compare-search.py) creates a temporary profile with the baseline CLI, runs 14 queries and compares the complete output except elapsed time. It alternates execution order, discards the first pair and reports medians of nine more pairs. Query time covers parsing and the database read. Wall time includes process startup, opening the profile and writing the results.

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

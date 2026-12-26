# DittoRs v0.10.0 compared with v0.9.0

For the development build against v0.10.0, see [paired search, import and binary measurements](VNEXT_PRINCIPAL_OVERHAUL.md). Measurements below retain their original versions and workloads.

The main gains are smaller executables, fewer individual attachment files and faster lookups for rare short Chinese terms. Common searches can cost more, and the new index takes space. The default app still starts with a hidden popup ready to use.

## What changed

| Area | v0.9.0 | v0.10.0 |
| --- | --- | --- |
| Capture and paste | Separate desktop event paths | One shared engine decides when to read, retry, revoke or paste. Backends own the OS calls. |
| Interface | General component library | Local GPUI controls for text, selection, scrolling, menus and shortcuts. The editor and search field share composition and undo handling. |
| Hidden popup | Renderer stays resident | Same default. An optional native owner can stop the hidden UI worker and recreate it on demand. |
| Attachment storage | One file per external object | Existing loose objects stay readable. New objects share append-only packs with a 64 MiB target and a 53-byte record header. |
| Short terms | Scan with SQLite LIKE | Keyed postings for eligible one- and two-character terms. Sparse matches narrow the candidate set. Dense pages and unsupported queries retain SQL paths. |
| Import | Serialized preparation | Bounded parallel preparation followed by ordered commits. The source stays read-only. |
| Vault | Key handling in the desktop process | A broker holds one unlock session. Version 2 entries also authenticate expiry and identity. |

Before opening an older profile, [save a backup](MIGRATION.md#upgrading-dittors). The [storage contract](ARCHITECTURE.md#storage-and-search) covers schema version 2, index invalidation and legacy objects. Reducing the number of files does not encrypt ordinary history.

## Measurements

Local measurements on 25 December 2026 used the x86-64 Linux environment and its Windows 11 x64 host, Rust 1.100.1 and the release builds of both versions. The baseline was `8388f3d`, the distribution update for v0.9.0. These are local executable sizes in bytes, before compression. The release workflow builds separately on hosted runners.

| Binary | v0.9.0 | v0.10.0 | Reduction |
| --- | ---: | ---: | ---: |
| Windows x64 GUI | 23,724,032 | 11,067,392 | 53.3% |
| Windows x64 CLI | 6,337,024 | 4,456,448 | 29.7% |
| Linux x64 GUI | 31,532,448 | 18,894,640 | 40.1% |
| Linux x64 CLI | 8,252,816 | 5,553,056 | 32.7% |

The GUI uses GPUI Kit's base layer. Slimmer codec, parsing and time dependencies, a smaller bundled SQLite feature set and abort-on-panic release builds also affect the CLI. Linux release builds use the repository's GNU linker script. The Windows builds retain static CRT linkage.

### Search

The Linux CLI generated 20,000 synthetic rows per comparison. Each build opened a separate copy of the same closed database. The test alternated execution order and compared the complete search output after dropping only the timing field. All 33 cases agreed across three runs. Each timing is the median of three run medians, each with one warm-up and nine measured processes.

| Query | Operation | v0.9.0 ms | v0.10.0 ms |
| --- | --- | ---: | ---: |
| `无` | No match, limit 20 | 9.138 | 0.309 |
| `file:模块1 ocr:无` | First 20 | 2.066 | 0.255 |
| `中文` | Full count | 5.275 | 0.120 |
| `无` | Full count | 5.878 | 0.124 |
| `中文` | First 20 | 0.273 | 0.353 |
| `剪贴板` | First 20 | 0.973 | 1.172 |
| `app:code 中文` | First 20 | 1.906 | 2.599 |
| `type:link` | First 20 | 6.628 | 7.211 |
| `ocr:编译` | Full count | 2.940 | 2.986 |

[All 33 comparisons](benchmarks/v0.10.0-search.tsv) include elapsed wall time with process startup. Nine median query times improved. The biggest difference was avoiding a full scan for a missing or rare term. Most differences for other queries were fractions of a millisecond. Do not extrapolate those timings to a specific desktop or history.

A separate gate uses a new 20,000-row import for each trial. It measures a first and repeated capped count for one rare character and a frequent two-character term. Three trials per term yielded these medians. The OS page cache stays warm.

| Platform | First single ms | Repeat single ms | First double ms | Repeat double ms |
| --- | ---: | ---: | ---: | ---: |
| Windows x64 | 0.542 | 0.558 | 0.504 | 0.480 |
| Linux x64 | 0.113 | 0.100 | 0.157 | 0.098 |

### Import, disk use and restore

A synthetic Ditto database contained 9,000 bilingual texts and 1,000 unique 64 × 64 PNGs. Both CLIs read exactly the same source into fresh directories three times, alternating order. The SHA-256 of the source stayed unchanged. We counted the logical lengths of all regular files after each importer exited. This includes source metadata, a different workload from the older [Sandbox comparison](BENCHMARKS.md#v061-measurements).

| Metric | v0.9.0 | v0.10.0 |
| --- | ---: | ---: |
| Import wall time, three runs (s) | 0.470 / 0.422 / 0.423 | 0.446 / 0.421 / 0.467 |
| External payload files | 1,000 | 1 |
| Payload file bytes | 323,431 | 376,431 |
| SQLite bytes | 10,473,472 | 10,764,288 |
| WAL bytes | 0 | 0 |
| Short index file bytes | 0 | 28,804 |
| Total profile bytes | 10,796,903 | 11,169,523 |
| Snapshot archive bytes | 11,502,080 | 11,146,752 |

The median import took 0.423 s on v0.9.0 and 0.446 s on v0.10.0. Individual file count fell by 999. The headers, database and sidecar added **372,620 bytes (3.45%)** in total. Block allocation varies by filesystem. The new CLI restored both archives to separate empty profiles and returned 9,000 matching texts and 1,000 images in each.

### Optional background mode

In an empty, capture-disabled profile, each desktop test hid and unloaded a UI worker, woke a replacement and checked process cleanup. All five post-unload samples on each platform gave the same figures. Windows reported 19,943,424 bytes of working set and 4,415,488 private bytes for the owner. Linux reported 15,868 KiB RSS and 13,376 KiB private. These counters have different definitions. They cover only the remaining owner, without a renderer, active Vault session or populated history. Reopening requires starting a new worker. Leave the default at zero for the quickest first interaction.

### Windows capture and paste

In six runs on Windows 11, Edge wrote ten distinct synthetic texts per run with a requested interval of 20 ms. Five runs captured all ten in order, including the last four. One captured nine. The application now reopens the clipboard if enumeration loses its handle and rechecks privacy markers before reading. A newer write can still replace content before a listener reads it. The test does not establish lossless capture at any fixed interval.

Both the WinForms and Notepad checks restored focus and pasted the exact synthetic text. The [desktop checks](TESTING.md) use separate profiles.

## Reproduce the comparison

Use trusted builds, separate output directories and an idle machine. Run the following from the repository root. The two comparison scripts create private temporary datasets and remove them on exit.

```sh
bash scripts/build-linux-release.sh
python3 scripts/check-footprint.py linux target/release
python3 scripts/compare-search.py "$BASELINE/dittors-cli" target/release/dittors-cli --count 20000
python3 scripts/compare-storage.py "$BASELINE/dittors-cli" target/release/dittors-cli
```

See [desktop checks](TESTING.md#optional-desktop-process-and-search-checks) for Windows and Linux. Previous [engineering notes](https://github.com/maoxiao0314/DittoRs/blob/5346da04f35ee81c162cf6f9a5e6efac2504a369/docs/PRINCIPAL_REVIEW.md) and [intermediate search runs](phase5-8-search.tsv) cover earlier branch builds. Their baselines differ from this comparison.

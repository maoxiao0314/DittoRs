# Windows x64 startup, storage and footprint

See [v0.11.0 measurements](benchmarks/v0.11.0.md) for import and search results, including the million-row test. The [initial review](VNEXT_PRINCIPAL_OVERHAUL.md) documents the earlier candidate. Measurements below retain their original versions and workloads.

The development build below is the initial footprint work captured in
`6bbd4ca`. See the [integration measurements](INTERACTION_RESULTS.zh-CN.md#集成复验)
for the later search, import and clipboard changes.

## Paired results, December 23, 2026

Three runs per build, each in its own clean x64 Windows Sandbox, alternating
the published ZIP and the development ZIP. Entries are medians across runs,
including the median of the three per-run search medians. A run always used
the same 10,000 synthetic items. See the [measurement procedure](#startup-method)
and [startup trace](#where-launch-time-went) for the different timing endpoints.

| Metric | v0.6.0 x64 | v0.6.1-dev x64 |
| --- | ---: | ---: |
| ZIP / extracted (MiB) | 16.70 / 43.81 | 11.49 / 28.20 |
| MSI (MiB) | 16.74 | 11.53 |
| Imported profile (MiB) | 10.30 | 3.61 |
| First Windows input idle (ms) | 2247.190 | 442.440 |
| Populated restart to input idle (ms) | 1593.760 | 35.930 |
| First hotkey, clean profile (ms) | 25.103 | 24.321 |
| First hotkey, 10,000 items (ms) | 21.664 | 20.952 |
| Reopen after cooling (ms) | 9.614 | 6.951 |
| Idle WS (MiB) | 60.734 | 1.129 |
| Idle private (MiB) | 51.352 | 49.406 |
| After search and hide, WS (MiB) | 70.676 | 1.605 |
| After search and hide, private (MiB) | 52.402 | 51.871 |
| Cooled WS (MiB) | 70.645 | 3.812 |
| Cooled private (MiB) | 52.340 | 51.734 |
| FTS5 search (ms) | 0.510 | 0.555 |
| Short LIKE search (ms) | 0.110 | 0.117 |
| Independent SQLite scan (ms) | 0.427 | 0.472 |

| Run | Cold ms | Hidden ready ms | Clean key ms | Populated key ms | Reopen ms | FTS5 ms | LIKE ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| official1 | 1868.560 | — | 28.187 | 21.664 | 5.349 | 0.453 | 0.111 |
| official2 | 2321.990 | — | 25.103 | 20.048 | 9.614 | 0.510 | 0.110 |
| official3 | 2247.190 | — | 22.460 | 24.758 | 11.152 | 0.529 | 0.106 |
| dev1 | 442.440 | 1011.888 | 28.294 | 23.933 | 6.951 | 0.492 | 0.105 |
| dev2 | 408.950 | 997.322 | 23.737 | 20.365 | 7.290 | 0.555 | 0.117 |
| dev3 | 677.380 | 1384.445 | 24.321 | 20.952 | 6.167 | 0.716 | 0.138 |

The candidate is a local worktree based on `c64aa73`, still marked 0.6.0.
The measured ZIP SHA-256 is
`a14f216d77af210d6f6444c463730446f8a5ca03b4ad671c26e7c0ec7d26b78a`.
The MSI was built separately with WiX 3.14.1 using the same executables.
Neither development artifact is a release.

**Limits.** Profile bytes fell 64.91% and the installed payload fell
35.63%. Median input idle and the first hotkey met 600 ms and 25 ms, but
one cold start and one clean hotkey exceeded those limits. Median time
from launch to the hidden, prepared view was 1,011.89 ms. Private memory
remained 4.41 MiB above the 45 MiB target. Both CLI search paths remained
below 1 ms in each run's median and were slightly slower than the baseline.

**Shortcut during startup.** In a separate diagnostic pair the foreground
test form was already running when DittoRs started. The first shortcut
was sent as soon as Windows reported input idle, without the usual seven
seconds of settling. The published build took 2,011.18 ms to signal idle
and 88.13 ms more to show its panel. The candidate signaled idle at 368.41 ms,
then took **487.10 ms** to show. Its prebuilt hidden frame was ready at
849.01 ms from launch. The shortcut arrived while the graphics backend was
starting. The 25 ms target does not hold for this case. No shortcut is
required to start the renderer. A second development run using the checked-in
`-AtInputIdle` switch reproduced the gap (383.71 ms to input idle, 536.46 ms
from shortcut to visible, 908.54 ms to hidden ready). These diagnostic runs
are separate from the six measurements above. One additional development-only
check of the final script in normal mode took 361.59 ms to input idle and
973.33 ms to hidden ready. Its clean and populated shortcuts took 33.14 and
40.81 ms, respectively. Do not treat the paired median as a latency bound.

The third pair also recorded the 5-second sample before working-set trimming.
Idle WS / private were 61.29 / 51.85 MiB in the release and 58.53 / 50.98 MiB
in the candidate. Five seconds after hiding they were 70.68 / 52.40 and
31.84 / 51.87 MiB respectively. The much smaller 10-second working sets in
the table reflect [Windows trimming](#size-and-memory-tradeoffs). They do
not represent equivalent reductions in private commit.

## Published v0.6.0 portable build

The [v0.6.0 x64 ZIP](https://github.com/maoxiao0314/DittoRs/releases/download/v0.6.0/dittors-v0.6.0-x86_64-pc-windows-msvc.zip)
is 17,506,196 bytes (SHA-256 `1af1d79d2a5b7d3f71376f3614f5a9bba851064f2999e006f65d7e061be098fc`).
The [sandbox benchmark](BENCHMARKS.md) counts file lengths after extraction,
excluding filesystem allocation overhead and user data.

| File under `DittoRs/` | Bytes |
| --- | ---: |
| dittors.exe | 37,684,224 |
| dittors-cli.exe | 7,273,472 |
| LICENSE | 35,149 |
| README.md | 16,591 |
| README_zh.md | 15,378 |
| CHANGELOG.md | 16,296 |
| docs/windows-config.example.toml | 4,870 |
| assets/screenshots/demo.gif | 489,513 |
| assets/screenshots/quick-paste-dark.png | 99,022 |
| assets/screenshots/quick-paste-light.png | 98,981 |
| assets/screenshots/quick-paste-en-dark.png | 104,898 |
| assets/screenshots/quick-paste-en-light.png | 104,758 |
| portable.flag | 0 |
| **Total** | **45,943,152 (43.81 MiB)** |

The five web images account for 897,172 bytes. The two executables alone
occupy 42.88 MiB. The development build links images to the release tag in
the packaged READMEs and keeps the configuration example available offline.

### PE sections

`llvm-readobj --sections` reports the following on-disk `RawDataSize` values
in bytes. Both COFF symbol tables have zero entries.

| Section | GUI | CLI |
| --- | ---: | ---: |
| Headers and alignment | 1,024 | 1,024 |
| .text | 26,625,024 | 5,325,312 |
| .rdata | 9,618,432 | 1,680,896 |
| .data | 293,888 | 26,112 |
| .pdata | 984,064 | 204,288 |
| .fptable | 512 | 512 |
| .rsrc | 32,256 | 0 |
| .reloc | 129,024 | 35,328 |

## GUI linker map

The published build has no map. This attribution uses a separate x64 MSVC
cross-build of the same source and lockfile (`c64aa73` differs from tag
`d59b71b` only in the Scoop manifest). Its GUI is 37,958,656 bytes.
The compiler and linker environment can change code generation and layout.

```sh
cargo xwin rustc --locked --release -p clip-app --target x86_64-pc-windows-msvc -- -C link-arg=/MAP:original.map
```

For each of sections 0001 and 0002, take the first symbol at each offset,
sort by offset and charge each interval up to the next symbol to the first
symbol's object file. Group by crate, dropping Rust object hashes and codegen
suffixes. This estimates 26,943,376 bytes of code and 9,643,312 bytes of
read-only data. Padding, anonymous data, inlining and shared functions limit
attribution accuracy. Removing a dependency can change the layout of others.

| Top 15 by combined bytes | .text | .rdata | Combined |
| --- | ---: | ---: | ---: |
| gpui_component | 4,400,608 | 1,108,832 | 5,509,440 |
| gpui_base | 3,128,032 | 723,388 | 3,851,420 |
| gpui | 2,794,878 | 527,652 | 3,322,530 |
| dittors (clip-app) | 2,466,496 | 586,360 | 3,052,856 |
| gpui_platform_windows | 1,569,328 | 358,756 | 1,928,084 |
| libsqlite3_sys | 1,589,936 | 111,168 | 1,701,104 |
| clip_store | 1,213,126 | 241,020 | 1,454,146 |
| tree_sitter_rust | 38,864 | 1,105,636 | 1,144,500 |
| usvg | 817,168 | 154,284 | 971,452 |
| image | 723,168 | 96,380 | 819,548 |
| regex_syntax | 280,512 | 504,668 | 785,180 |
| zstd_sys | 729,992 | 25,204 | 755,196 |
| skrifa | 575,920 | 64,472 | 640,392 |
| clip_win32 | 496,746 | 92,228 | 588,974 |
| harfrust | 452,031 | 132,664 | 584,695 |

### What contributes to the size

- **Syntax highlighting.** Grammar read-only data spans 1,105,636 bytes for
  Rust, 445,852 for Python, 392,176 for JavaScript and 5,520 for JSON.
  The four grammars and tree-sitter runtime together account for about
  2.13 MiB including code. SQL is already absent.
- **UI and fonts.** GPUI Kit 1.1.0 enables `gpui-pre`, `component`, `assets`,
  `x11` and `web-threads` by default. The Windows backend dominates platform
  code here. The app requests installed font families. A scan of the published
  GUI found no valid uncompressed sfnt or TTC font headers or WOFF signatures.
  All 107 default Kit SVGs occur byte-for-byte in the GUI, totaling just 47,317
  source bytes. Font shaping and SVG rendering still require executable code.
- **Image codecs.** The workspace requests BMP, GIF, JPEG, PNG and WebP.
  GPUI 0.3.0 also requests codecs including EXR and TIFF, so narrowing the
  workspace feature list alone cannot remove them. Separate map estimates
  include EXR (479,317 bytes), image_webp (123,829), zune_jpeg (104,508),
  PNG (62,812), TIFF (58,392) and GIF (47,456).
- **Other tables.** The time-zone database contributes 469,660 bytes of
  read-only data and web_atoms contributes 349,188. These costs are separate
  from the screenshots and native application icon.

## History layout

The same [corpus generator](../scripts/sandbox/Corpus.py) produced 9,000 short
Chinese/English text items and 1,000 distinct 64 × 64 PNGs. Both versions used
the CopyQ-to-JSONL conversion and the CLI JSONL import from the sandbox suite.
The file totals below are logical lengths measured in the guest. To attribute
SQLite pages, the same imports were repeated on Linux. Both database lengths
and CAS totals matched the guest. Use a SQLite build with DBSTAT on the
closed, checkpointed synthetic database.

```sql
SELECT name, sum(pgsize) AS bytes FROM dbstat GROUP BY name ORDER BY bytes DESC;
PRAGMA page_size;
PRAGMA freelist_count;
```

| Profile or SQLite object | v0.6.0 bytes | Development bytes |
| --- | ---: | ---: |
| **Whole profile** | **10,799,475** | **3,789,421** |
| history.db | 9,871,360 | 3,428,352 |
| history.db-wal | 0 | 0 |
| history.db-shm | 32,768 | 32,768 |
| config.toml | 4,870 | 4,870 |
| CAS files | 890,477 (10,000) | 323,431 (1,000) |
| **Pages inside history.db** | | |
| clips | 1,466,368 | 1,134,592 |
| import_map | 1,003,520 | 184,320 |
| idx_import_clip | 954,368 | 131,072 |
| import_sources and unique index | 0 | 8,192 |
| clip_formats | 958,464 | 90,112 |
| idx_clip_formats_blob | 819,200 | 86,016 |
| idx_clip_formats_clip | 118,784 | 16,384 |
| blobs | 917,504 | 98,304 |
| sqlite_autoindex_blobs_1 | 819,200 | 86,016 |
| idx_clips_hash | 835,584 | 86,016 |
| idx_clips_order | 331,776 | 4,096 |
| idx_clips_recent | 372,736 | 372,736 |
| idx_clips_created | 331,776 | 331,776 |
| clips_fts_data | 712,704 | 712,704 |
| clips_fts_idx and clips_fts_config | 8,192 | 8,192 |
| clips_fts_docsize | 147,456 | 0 |
| search_body (virtual) | 0 | 0 |
| Other tables, indexes and schema | 73,728 | 73,728 |
| Free pages | 0 | 4,096 |

Version 0.6.0 already used external-content FTS5 with a virtual
`coalesce(index_text,preview_text)` body. The postings stay intact. Fresh
indexes skip the token-count table. Most savings came from interning source
names, partial indexes, and avoiding a CAS object plus format and index rows
for each reconstructible text item.

The inline path accepts a single imported CF_UNICODETEXT up to 4,096 bytes.
The preview must hold the complete text within 2,000 characters. The name,
format ID, priority, UTF-16 bytes and terminator must all round-trip. A binary
BLAKE3 digest and length verify reconstruction before read or archive. Existing
CAS rows, live captures, noncanonical and multi-format items retain their
payloads. The build measured here also stored streamed Ditto records in CAS.
The [subsequent comparison](EFFICIENCY.md) covers new Ditto imports that
qualify for inline storage. Of the 1,000 PNG files, 976 use Zstd (315,459 bytes)
and 24 keep the smaller original bytes (7,972 bytes). These proportions are
specific to small generated images.

Opening an unversioned v0.6.0 database for writing migrates its source map
and indexes in a transaction and sets `user_version=1`. Existing FTS tables and
blobs remain readable in place. A repeat import of the old populated profile
reported 10,000 existing, zero imported and zero skipped. The JSONL re-exports of
the migrated and newly imported profiles matched byte for byte, including
all 10,000 asset files. Separate backup and restore cycles on each schema
returned the same JSONL and assets. Both
restores passed `doctor` with zero orphan blobs. The fresh-profile
footprint does not predict an in-place upgrade. There is no automatic VACUUM.
A nonblocking TRUNCATE checkpoint runs after import and during idle maintenance.
Active readers can keep a WAL until a later checkpoint. The baseline WAL was
already empty here.

## Startup method

Use a separate fresh Windows Sandbox for each ZIP. On the same host as the
[December benchmark](BENCHMARKS.md), the guest reported Windows build 26100
and 28 logical processors. The profile switch runs only DittoRs with networking
and clipboard redirection disabled. Provide a new output path for each run.

```powershell
cargo build --locked --release --workspace --target x86_64-pc-windows-msvc
python scripts/package.py --zip-only --bin-dir target/x86_64-pc-windows-msvc/release --dist target/candidate
.\scripts\Run-SandboxBench.ps1 -ProfileDittoRs -PortableZip .\baseline\dittors-v0.6.0-x86_64-pc-windows-msvc.zip -Report .\before.json
.\scripts\Run-SandboxBench.ps1 -ProfileDittoRs -PortableZip .\target\candidate\dittors-v0.6.1-x86_64-pc-windows-msvc.zip -Report .\after.json
```

- `blank.cold_ms` measures process launch to Windows [WaitForInputIdle](https://learn.microsoft.com/windows/win32/api/winuser/nf-winuser-waitforinputidle).
  Any GUI thread can satisfy the wait. The app now starts its Win32 listener
  concurrently with GPUI, so this value alone cannot establish UI readiness.
- `DITTORS_STARTUP_TRACE` optionally names a new file. On completion the app
  writes only fixed labels and microseconds from process entry on a worker.
  The guest uses the entry wall clock and the external launch timestamp to
  estimate time before main. All other stage intervals use a monotonic clock.
  `hidden_ready_ms` includes that initial delay, window creation, hidden layout,
  text shaping and connecting the event bridge. GPU presentation happens when
  the window is shown.
- The first global shortcut is sent after the original seven-second clean-launch
  check, with a blank WinForms target in front. Another first shortcut is
  measured in a separate process on the populated profile. Elapsed time runs
  from the backtick key-down with Ctrl held until a visible, uncloaked panel
  intersects a monitor. These measurements exclude the hotkey interval during
  initialization and physical scanout.
- For the separate startup race, replace `-ProfileDittoRs` with `-AtInputIdle`
  and use a different report path. This starts the foreground test form before
  the program and records `blank.immediate_hotkey_ms`. A timed-out key fails
  the sample. Do not mix this condition into the settled shortcut medians.
- Memory is the sum over the process tree, sampled after 5 seconds settling
  and 5 seconds measuring CPU. The automation types `09999`, sends Esc and
  repeats that same sampling window. A final reading and an additional open
  follow 10 seconds later. Working set is resident memory. Private Bytes is
  committed process-private memory. The two figures cannot be added together.
- The CLI times FTS5 with `09999` and LIKE with `剪贴`. Each path discards
  a warm-up, then takes the median of nine measured searches, excluding process
  startup and printing. The independent SQLite scan verifies the item count,
  PNG count and exact match.

### Where launch time went

The earlier published-ZIP sample took 2,113.09 ms to reach input idle. It
had no stage markers. The following traces are two additional single launches
on the same class of fresh guest. The baseline is a local instrumented build
of the old logic. The development build is the same ZIP used for the paired
runs. Values inside the application are cumulative milliseconds since main.
The two startup paths overlap in the new build, so do not sum stages.

| Marker | Instrumented v0.6.0 | Development |
| --- | ---: | ---: |
| Launcher to main, separate estimate | 501.44 | 444.57 |
| Profile paths and instance lock | 0.25 | 0.32 |
| GPUI platform object | 9.54 | 12.13 |
| Assets registered | 9.55 | 12.14 |
| Settings loaded | 1,456.80 | 13.15 |
| Vault worker started | 1,456.89 | 13.26 |
| Listener, hotkeys and tray ready | 1,465.35 | 23.57 |
| Config watcher ready | 1,465.68 | 24.11 |
| SQLite open including migration | 1,472.64 | 30.73 |
| History workers ready | 1,473.77 | 32.48 |
| GPUI graphics callback entered | 405.79 | 485.27 |
| GPUI Kit initialized | 1,456.26 | 488.03 |
| Font names enumerated | included below | 489.80 |
| Installed font stacks and theme applied | 1,475.49 | 489.88 |
| Window created | 1,497.12 | 526.73 |
| Root and content created | 1,521.88 | 560.07 |
| First hidden draw complete | 1,524.08 | 567.23 |
| Dispatch ready | 1,524.13 | 567.32 |
| Launcher to hidden ready, estimate | 2,025.57 | 1,011.89 |
| Launcher to Windows input idle | 1,940.42 | 442.44 |

The Kit initialization interval fell from 1,050.47 to 2.76 ms. A separate
Windows host probe timed three lookups of the deliberately absent font used
by the default monospace fallback check. Each cost roughly half a second.
The app supplies an explicit Segoe UI bootstrap theme, registers Kit, then
applies the installed UI and monospace stacks and both syntax palettes before
creating a window. The profile lock still precedes all writers. Background
setup overlaps graphics initialization. The hotkey pump queues events until
the view is ready. The first retention sweep is scheduled two seconds later.
Settings forms and the OCR engine initialize on demand.

### Size and memory tradeoffs

The development x64 GUI is 23,305,728 bytes, including 17,009,152 bytes of
code and 5,332,992 bytes of read-only data. The CLI is 6,179,840 bytes, of
which 4,666,880 are code and 1,327,104 are read-only data. The ZIP also
contains the license, two READMEs, changelog, example and portable marker
(88,894 bytes total). Both executables still use static MSVC CRT linkage.

Full LTO, one codegen unit and size optimization are the defaults. A trial
using size optimization everywhere yielded a 19,683,840-byte GUI and a
5,351,936-byte CLI. The measured candidate spends more space on GPUI, SQLite,
storage and image kernels, and favors speed more in the application itself.
Panic unwinding remains enabled. The app no longer selects X11, web threads
or the Rust, Python and JavaScript grammars. A worker applies a bounded lexical
highlighter to JSON, SQL, Rust, Python and JavaScript previews. It processes
inputs up to 1 MiB and emits at most 32,768 styled ranges. This is token
coloring, with limitations such as a single color for an entire template
string. Copy and paste continue to use the source bytes.

Cold-start memory sampling in an additional guest found 8.3 MiB private
around 30 ms after main, 14.0 MiB at 180 ms, 39.8 MiB at 212 ms, 51.5 MiB
at 496 ms, and 62.0 MiB at 512 ms. The graphics callback ran at 504 ms.
Private memory fell to 51.8 MiB by 991 ms. These samples locate the growth
in time. They cannot assign each allocation to a driver, font or allocator.
Resizing the hidden window to 128 × 128 left the same 51,818,496 private bytes
and took 33.18 ms to open with history. Separately disabling DirectComposition
still left 49.44 MiB private. Neither experiment is enabled.

After a burst, search and preview workers return unused SQLite pages. OCR
drops its engine after 30 seconds. When only the hidden popup remains, the
writer reclaims pages after four seconds. At eight seconds a background
task asks Windows to [decommit unused heap memory](https://learn.microsoft.com/windows/win32/api/heapapi/nf-heapapi-heapsetinformation)
and [trim the working set](https://learn.microsoft.com/windows/win32/api/psapi/nf-psapi-emptyworkingset).
The latter can cause page faults on reuse. A small resident set does not mean
that the same amount of private memory was freed.

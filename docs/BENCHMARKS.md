# Clipboard benchmarks

See [v0.11.0 measurements](benchmarks/v0.11.0.md) for import and search results, including the million-row test. The [initial review](VNEXT_PRINCIPAL_OVERHAUL.md) documents the earlier candidate. The older comparisons below retain their original versions and workloads.

## Initial candidate and v0.10.0

With 100,000 synthetic clips the Linux CLI returned identical output across [33 comparisons](benchmarks/vnext-search.tsv). Fourteen of twenty first-page queries improved. The largest first-page median fell from 58.097 to 1.592 ms. The [mixed import](benchmarks/vnext-storage.tsv) took 0.812 s instead of 0.673 s and used 9.33 MiB instead of 10.63 MiB. [Short text batch writes](benchmarks/vnext-batch.tsv) are a separate workload.

## v0.10.0 and v0.9.0

The [paired comparison](PRINCIPAL_REVIEW.md) reports Windows and Linux x64 binary sizes, short-term search, archive compatibility and background-mode memory samples. On Linux the [33 query cases](benchmarks/v0.10.0-search.tsv) returned identical results. Nine median query times improved. Counting all occurrences of `中文` took 0.120 ms instead of 5.275 ms. Returning the first 20 rows for the same term took 0.353 ms instead of 0.273 ms.

Importing 9,000 bilingual texts and 1,000 PNGs from a synthetic Ditto database produced one external payload file, down from 1,000. Including the database and index, logical profile size increased from 10.30 to 10.65 MiB. This trial preserves Ditto source metadata. Compare like-for-like imports only.

## Historical Windows comparisons

The measurements below cover Windows builds only. Use the [native CLI procedure](PERFORMANCE.md#native-cli-baseline) for a local baseline on Linux or macOS. Keep results from different operating systems and machines separate.

For a single-product comparison, use the [paired startup, storage and memory procedure](FOOTPRINT.md#startup-method) with the published ZIP and a local build.

## v0.6.1 measurements

Windows 11 x64, Core i7-14700HX, 32 GiB of RAM, host build 26300 and guest build 26100. Each tool loaded the same 9,000 bilingual text clips and 1,000 PNGs. The DittoRs row gives the median of three complete runs on December 24, 2026 using the [candidate code](https://github.com/maoxiao0314/DittoRs/commit/d886ab17c9bf5c6b33ff9653c5ee0d07fcd96a52) before the version bump. The other rows come from the [December 23 run](#december-23-2026). Host load varied. The extracted size describes the test build and can differ from the published packages.

| Tool | Extracted MiB | Profile MiB | Idle private MiB | Private after use MiB | Cold ms | Restart ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| DittoRs v0.6.1 candidate | 28.58 | 3.28 | 49.30 | 51.86 | 496 | 40 |
| Ditto 3.25.113.0 | 12.95 | 4.43 | 3.39 | 6.52 | 108 | 18 |
| CopyQ v17.0.0 | 64.10 | 0.78 | 23.84 | 35.39 | 2,123 | 1,084 |
| EcoPaste v2.1.0 | 26.23 | 4.76 | 103.71 | 123.96 | 677 | 383 |
| ClipboardX v0.8.24 | 42.47 | 7.11 | 90.73 | 96.22 | 614 | 44 |

Both launch timers end at Windows input idle. DittoRs prepared its hidden window in 1,220 ms. The first shortcut on a settled, populated profile took 29.1 ms to show the panel. Two of five runs failed the foreground check, including one shortcut timeout. The [individual samples](INTERACTION_RESULTS.zh-CN.md#集成复验) include both failures. Windows working-set trimming reduced resident pages from about 57.1 to 1.1 MiB at idle. Private commit remained around 49.3 MiB.

On this profile, median DittoRs CLI query time was **0.539 ms** for FTS5 (`09999`) and **0.138 ms** for short `LIKE` (`剪贴`). Each run discarded a warm-up and took the median of nine queries. These timings exclude process startup and drawing.

### Filtered searches and OCR counts

The [paired CLI test](PERFORMANCE.md#compare-two-windows-builds) used a separate 100,000-clip synthetic profile, Linux release binaries on WSL2 and the same CPU. Each query discarded one pair and alternated order across nine measured pairs. All 20 result pages and 13 counts matched. Three filtered operations improved by **4–24×** relative to the early optimization snapshot.

| Request | `6bbd4ca` ms | `d886ab1` ms |
| --- | ---: | ---: |
| `app:code 中文`, first 20 | 39.313 | 9.623 |
| `type:text 剪贴板`, first 20 | 33.422 | 5.656 |
| `alias:be`, full count | 33.572 | 1.375 |
| `剪贴板`, first 20 | 4.650 | 4.664 |
| `ocr:编译`, full count | 28.976 | 33.936 |
| `ocr:编译`, repeated comparison | 42.440 | 31.486 |

The initial 17% OCR slowdown did not repeat. Both builds counted 14,286 matches. For this two-character term, SQLite 3.54.1 reported the same `EXPLAIN QUERY PLAN` in both cases, a coroutine with `SCAN c` followed by a scan of the limited subquery. The term is too short for a trigram. The candidate checks `ocr_text <> ''` before `LIKE`, trading one comparison per row for 85,714 fewer pattern matches. Both paths still visit all rows. The measurements give no consistent reason to change the query or add another index.

## One offline Windows Sandbox

Use Windows 11 x64 with the [Windows Sandbox CLI](https://learn.microsoft.com/windows/security/application-security/application-isolation/windows-sandbox/windows-sandbox-cli), PowerShell 7 and a local x64 DittoRs release ZIP. Run from the checkout and keep the guest desktop connected until the script exits.

```powershell
.\scripts\Run-SandboxBench.ps1 -PortableZip .\dittors-v0.6.1-x86_64-pc-windows-msvc.zip -Report .\run-1.json
```

The [host script](../scripts/Run-SandboxBench.ps1) resolves stable GitHub releases, verifies SHA-256 before starting a guest, and never launches foreign executables on the host. It maps a read-only kit and an empty output folder. Networking, clipboard sharing, microphone and printer redirection are off. A new sandbox is discarded after each run. To replay a pinned set, pass `-PackageCache` with the four release API responses named `Ditto-latest.json`, `CopyQ-latest.json`, `EcoPaste-latest.json`, `ClipboardX-latest.json`, their packages and the pinned embedded Python ZIP. The same file checks apply.

### December 23, 2026

One x64 run on a Core i7-14700HX, 32 GiB host, Windows 11 build 26300, Sandbox 0.8.114.0. The guest reported build 26100 and 28 logical processors. The DittoRs ZIP came from a local MSVC-target release build with Rust 1.100.1. Its packaged docs and compiler paths can differ from GitHub's build. [Raw samples and input hashes](benchmarks/windows-v0.6.0.json)

**Clean start.** Before extracting Python or any other product, the guest launched DittoRs, displayed its popup and ran `dittors-cli doctor` successfully. The system directory contained the two CLR-specific libraries ending in `_clr0400.dll`. Neither `vcruntime140.dll` nor `vcruntime140_1.dll` was present. The app loaded no VCRUNTIME module. The CLI reported SQLite, WAL and CAS healthy, along with an active listener and tray. This is one x64 guest image.

**Corpus.** [The generator](../scripts/sandbox/Corpus.py) produces 9,000 UTF-8 text samples such as `Clipboard 剪贴板 sample 09999` and 1,000 distinct 64 × 64 RGB PNGs. The same content is represented in each tool's format. Product order and initialization paths follow the table. Import speed is outside this comparison.

| Tool | Load path | Download MiB | Extracted MiB | Profile MiB | First start ms | Restart ms | SQLite scan ms |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| [DittoRs v0.6.0](https://github.com/maoxiao0314/DittoRs/releases/tag/v0.6.0) | JSONL import via the CLI | 16.89 | 44.32 | 10.30 | 1866.8 | 1451.3 | 0.484 |
| [Ditto 3.25.113.0](https://github.com/sabrogden/Ditto/releases/tag/3.25.113.0) | Portable ZIP, SQLite `Main` and `Data` | 4.88 | 12.95 | 4.43 | 108.1 | 18.2 | 0.729 |
| [CopyQ v17.0.0](https://github.com/hluk/CopyQ/releases/tag/v17.0.0) | Portable ZIP, CPQ v4 via `importData` | 23.97 | 64.10 | 0.78 | 2123.3 | 1084.1 | — |
| [EcoPaste v2.1.0](https://github.com/ayangweb/EcoPaste/releases/tag/v2.1.0) | Extracted setup payload, SQLite and PNG assets | 14.05 | 26.23 | 4.76 | 677.1 | 382.5 | 1.476 |
| [ClipboardX v0.8.24](https://github.com/GXSZone/ClipboardX/releases/tag/v0.8.24) | Portable ZIP, SQLite and blob files | 15.97 | 42.47 | 7.11 | 613.8 | 44.3 | 1.726 |

| Process tree | Processes | Working set MiB | Private MiB | Handles | CPU % |
| --- | ---: | ---: | ---: | ---: | ---: |
| DittoRs · idle | 1 | 60.75 | 51.48 | 507 | 0.0000 |
| DittoRs · hidden again | 1 | 70.80 | 52.50 | 576 | 0.0000 |
| Ditto · idle | 1 | 15.49 | 3.39 | 205 | 0.0000 |
| Ditto · hidden again | 1 | 26.90 | 6.52 | 307 | 0.0000 |
| CopyQ · idle | 2 | 74.01 | 23.84 | 670 | 0.0000 |
| CopyQ · hidden again | 2 | 89.77 | 35.39 | 731 | 0.0000 |
| EcoPaste · idle | 1 | 76.49 | 103.71 | 613 | 0.0000 |
| EcoPaste · hidden again | 1 | 106.78 | 123.96 | 824 | 0.0111 |
| ClipboardX · idle | 1 | 37.20 | 90.73 | 540 | 0.0334 |
| ClipboardX · hidden again | 1 | 44.30 | 96.22 | 573 | 0.0111 |

CopyQ's `Benchmark` tab retained 10,000 items after restart. Its [ItemSelection](https://copyq.readthedocs.io/en/latest/scripting-api.html#ItemSelection) search for `09999` took **5 ms** (median of nine, one warm-up, millisecond clock). DittoRs' `dittors-cli search 09999` reported **0.490 ms** internally after opening the profile. The APIs and timers differ. Neither measures keystroke-to-frame latency.

For CopyQ the test raises the item cap to 15,000 and acknowledges the remote desktop capture warning in the guest profile. The three SQLite adapters populate a fresh, empty database created by each application, then relaunch the original executable. This exercises history browsing and skips live clipboard capture. EcoPaste's setup contains a ZIP, so installer registration is excluded. Only the processes actually observed by the guest contribute to the resource totals.

**Startup and storage.** First start uses a fresh profile. Restart uses the populated history. Both timers run from process creation to the first [GUI input idle signal](https://learn.microsoft.com/dotnet/api/system.diagnostics.process.waitforinputidle), which can precede a usable first frame. OS file caches remain intact. Disk figures are sums of file lengths, including assets and indexes, in MiB (1,048,576 bytes). Portable profiles under a program folder use the increase over the unpacked files. Runtime libraries already provided by Windows are excluded.

**Resource sampling.** [The guest](../scripts/sandbox/Guest.ps1) runs one product at a time. It settles for five seconds and then samples five seconds of CPU time, both on restart and after sending `09999` to the foreground panel and hiding it. [PID traversal](../scripts/sandbox/Desktop.cs) sums the parent and all live descendants, including renderers. Shared pages can count more than once in working set. Private bytes measure committed memory. CPU is the process-time delta divided by elapsed wall time and logical processor count. A zero means no measurable change in this interval. Short-lived processes between snapshots, GPU allocations and out-of-tree system services are outside these totals.

**Search.** For SQLite stores the same Python 3.13.12 reader opens each database read-only after exit. It checks for 10,000 rows and 1,000 images and times a parameterized `instr` scan of the text column for `09999`, verifying the only row against the expected text. The median excludes one warm-up and uses nine samples. This isolates a storage operation. It bypasses application search indexes, debounce and rendering. CopyQ uses a different storage engine and has its own measurement. Keep the command and GUI measurements separate.

## Local text-only trials

Use the same Windows 11 x64 machine, account, power plan, DPI, local disk and idle interval for all runs. Record each program's version and whether it is installed or portable. Close other clipboard managers and leave the clipboard untouched during a run. Use generated data only. Never point a test at an existing history folder.

### Automated run

Extract the portable ZIP to a new directory or build both executables. In PowerShell 7, from the repository root, run one of these commands. Each report name must be new.

```powershell
cargo build --locked --release --workspace
.\scripts\Bench-Compare.ps1 -Count 10000 -IdleSeconds 5 -Report run-1.json
.\scripts\Bench-Compare.ps1 -BinDir .\portable\DittoRs -Count 10000 -Report run-2.json
```

The [benchmark](../scripts/Bench-Compare.ps1) copies only the two DittoRs executables to a temporary folder. It generates JSONL containing 10,000 unique text lines, checks the actual import and history counts, and starts the GUI with a dedicated data directory. OCR and clipboard payload capture are disabled. The script waits for GUI input idle and a hidden popup belonging to that process. It closes that instance and removes the test profile. The normal run does not start other clipboard managers or write to the system clipboard.

| Field | Definition |
| --- | --- |
| `install_bytes` | File lengths in a dedicated installation. For DittoRs, the sum of the available distribution files listed by the packager. Use the extracted ZIP for the complete payload. Build directories usually contain only the two EXEs. |
| `startup_ms` | Elapsed time from process start through [WaitForInputIdle](https://learn.microsoft.com/dotnet/api/system.diagnostics.process.waitforinputidle). This measures a new process, with the OS file cache left intact. |
| `popup_created_ms` | Time to find the hidden DittoRs popup by PID. Presentation and input responsiveness need separate observations. |
| `working_set`, `private_bytes` | Resident and privately committed bytes of the main process only. Child processes and GPU allocations can make this an incomplete measure. |
| `data_bytes` | Total file lengths under the isolated profile after exit, including settings, database, indexes and payloads. |
| `cli_ms` | Median of nine DittoRs query samples after one warm-up, searching for the unique suffix `09999`. Each fresh CLI times parsing and reading after opening the profile. The script verifies one result. |
| `search_ms` | Assisted desktop measurement from the input frame to the first correct result frame. Includes rendering and debounce. Keep it separate from `cli_ms`. |

Repeat at least three times, alternating product order. Report the individual JSON files with medians and ranges. Record any dropped captures, failed trials and launchers that exit before their GUI becomes idle. A null metric is unmeasured. A missing application is never scored as zero.

## Compare two DittoRs builds

For a regression check use two trusted, schema-compatible builds. Supply only the program directories. Both builds must understand the current test configuration, targeted history shortcut and `--data-dir`. Run on an unlocked desktop with no other clipboard activity.

```powershell
.\scripts\Bench-Compare.ps1 -BinDir .\candidate\DittoRs -BaselineBinDir .\baseline\DittoRs -PopupPairs 5 -Report paired.json
```

After the ordinary run, the script alternates launch order for each pair using the same temporary database and settings. It sends a history shortcut message directly to the listener belonging to each test process. A 1.6-second warm-up follows popup creation. In `popup_trials`, `first_ms` and `reopen_ms` stop when Windows reports visibility. These times exclude physical keyboard handling and do not measure the first rendered frame. Memory is sampled after hiding for `-IdleSeconds`. The first open and the reopen have separate timings. Keep the raw observations to show scheduler variance.

## Assisted live capture tests

The [discovery helper](../scripts/Compare-ClipboardTools.ps1) checks PATH, App Paths and common installation directories for Ditto, CopyQ, EcoPaste and ClipboardX. Set e.g. `$env:DITTORS_BENCH_COPYQ_EXE` to a trusted binary. Use `DITTO`, `ECOPASTE` or `CLIPBOARDX` in place of `COPYQ` for the other tools. A `not installed` result means these locations did not yield an executable. A portable or shared directory can contain personal data, so the normal run only counts dedicated program directories under Program Files or LocalAppData\Programs.

For desktop trials use a fresh [Windows Sandbox](https://learn.microsoft.com/windows/security/application-security/application-isolation/windows-sandbox/windows-sandbox-configure-using-wsb-file) with clipboard redirection disabled. A minimal configuration is shown below. Stage only trusted installers, binaries and scripts through a read-only mapped folder. Install PowerShell 7 and the tool to be tested inside the sandbox. No private profile or clipboard should be accessible there.

```xml
<Configuration>
  <ClipboardRedirection>Disable</ClipboardRedirection>
  <Networking>Disable</Networking>
</Configuration>
```

1. Check that clipboard isolation is active, history is empty, the app starts hidden and retention is at least 10,000. Run DittoRs in the same sandbox. Run `.\scripts\Bench-Compare.ps1 -BinDir .\portable\DittoRs -DisposableSandbox -Report sandbox.json` as WDAGUtilityAccount. Explicitly confirm each tool with `START`.
2. The script writes `DittoRs sample 00000` through `DittoRs sample 09999` every 200 ms, about 34 minutes per product. Verify the retained count in the app and quit it. Only a matching count enables a measured relaunch. If any writes were lost, repeat in a fresh sandbox with a longer `-SpacingMs` for all products.
3. Record each desktop search at the same fixed frame rate. Enter three space-separated integers for the frame showing the complete query, the first frame showing only the matching result and the FPS. Leave the response blank if a frame or the retained count cannot be confirmed. The formula is `1000 × (result − input) / FPS`.
4. Quit the application and provide its isolated profile directory under AppData, or leave it blank. Keep failed and partial rows. Discard the sandbox after saving the report.

Use [the search comparison](PERFORMANCE.md) for repeated SQL workloads. The two test populations differ. The CLI's `bench` mixes applications, notes, pins and file paths, while this script uses identical plain text across products.

## Size and memory investigation

For a native MSVC build, run `.\scripts\Test-ReleaseBinaries.ps1` and inspect `dumpbin /headers` for each EXE. To estimate code contributions, create a separate linker map using `cargo rustc --locked --release -p clip-app -- -C link-arg=/MAP:popup.map`. Group adjacent public-symbol offsets by section and object. These are estimates because inlining, shared code, padding and linker folding affect ownership. Use the normal release build for the actual PE and package sizes.

The following local measurements compare revision `4cb5bda` with the development build on Windows 11 build 26300, Core i7-14700HX, 144 DPI, Rust 1.100.1 and the x64 MSVC ABI. WiX 3.14.1 produced both local installers. No package was published.

| Bytes | Baseline | Static CRT only | With migration and preview changes |
| --- | ---: | ---: | ---: |
| GUI | 50,768,896 | 51,024,384 | 37,952,000 |
| CLI | 7,282,688 | 7,410,176 | 7,535,616 |
| ZIP | 18,881,565 | — | 18,364,274 |
| MSI | 18,251,776 | — | 17,752,064 |

- Baseline GUI `.text` occupied 26,571,878 bytes. The map attributed about 4.40 MB to GPUI Component, 3.13 MB to GPUI Base, 2.80 MB to GPUI, 2.44 MB to the app, 1.59 MB to SQLite, 1.57 MB to the Windows backend, 1.21 MB to the store and 0.73 MB to Zstd. The candidate's code section is 26,937,750 bytes.
- The read-only section fell from 22,847,624 to 9,642,380 bytes. SQL parser tables accounted for approximately 13,330,336 bytes. Rust, Python, JavaScript and JSON grammars accounted for about 1,105,552, 445,852, 392,176 and 5,520 bytes respectively. SQL preview now highlights up to 32,768 lexical spans, including quoted names and comments, without parsing dialect-specific grammar. The underlying text is unchanged.
- Embedded Windows resources occupy 31,848 bytes in each GUI build. The PE symbol count is zero. This earlier build retained ThinLTO, symbol stripping and unwinding. Switching to abort would remove recovery from panics and stack cleanup. Only the CLI and migration adapters optimized for size in that build. The large repeated SQL tables compressed well, so download savings are smaller than the uncompressed change.

### Paired launch measurements

Five alternating pairs used the same 10,000 plain-text clips, 660 × 540 logical window and five-second idle interval. The values are medians with observed ranges. The OS file cache stayed warm.

| Main process | Baseline | Candidate |
| --- | ---: | ---: |
| New process to hidden popup, ms | 837.25 (811.48–1,034.84) | 821.10 (793.68–862.18) |
| First shortcut to visible, ms | 9.54 (6.90–24.58) | 9.35 (6.82–9.77) |
| Reopen to visible, ms | 9.96 (3.89–11.13) | 9.51 (8.37–10.40) |
| Private bytes before first open, MiB | 86.62 (86.18–86.94) | 86.97 (86.76–86.99) |
| Private bytes after hiding, MiB | 79.09 (78.41–79.37) | 77.46 (77.36–77.57) |
| Working set after hiding, MiB | 73.92 (73.71–74.11) | 72.29 (72.19–72.62) |

The candidate's 12 distribution files totaled 46,468,499 bytes and the isolated profile used 10,176,803 bytes. Its nine CLI searches returned one record each in 0.451 ms at the median (0.435–0.643 ms). No GUI search frames were recorded. Discovery reported `not installed` for Ditto, CopyQ, EcoPaste and ClipboardX.

### Interpreting idle samples

A separate experiment used the CLI's mixed `bench --count 10000` workload. Each binary received a restore of the same synthetic snapshot. The 660 × 540 logical popup was opened once, hidden and sampled after five seconds. Values below are medians of three process launches, except for the 95-second samples which are individual observations.

Time to the hidden popup was 826.31 ms before and 826.99 ms after. First visibility took 10.87 ms before and 16.66 ms after in these three launches. The two workloads show no consistent change in first-open speed. Neither measures frame time during scrolling.

| Main process, MiB | Baseline | Candidate |
| --- | ---: | ---: |
| Private bytes before first open | 87.54 | 87.46 |
| Visible private bytes | 91.92 | 91.33 |
| Private bytes after hiding for 5 s | 81.37 | 78.10 |
| Working set after hiding for 5 s | 76.02 | 73.11 |
| Private bytes after a one-letter search and hiding for 6 s | 82.36 | 77.36 |
| Private bytes after hiding for 95 s | 80.11 | 77.06 |
| Working set after hiding for 95 s | 1.77 | 1.80 |

Changing only the logical size from 520 × 360 to 1,000 × 740 on an 11-clip baseline increased hidden private memory by about 7.1 MiB. The renderer keeps three swap-chain buffers and creates glyph and image atlases on demand. Graphics allocations and process-private bytes are accounted differently. The window-size experiment measures their combined effect with layout and allocator state. It does not isolate the GPU, DirectWrite or driver heaps. Shrinking the hidden window after use did not lower private bytes consistently, so the popup keeps its configured size.

The writer and three read connections each have a 16,000 KiB SQLite cache target, populated on demand. The search worker returns unused pages after four seconds of inactivity. The writer releases pages after import and during hidden idle. The view evicts distant result pages on hide and ignores late replies for them. The first page stays ready. The existing 24 MiB thumbnail budget is a ceiling, and thumbnails are cleared on hide. This earlier build trimmed its working set after 90 seconds. The v0.6.1 [idle test](TESTING.md#focus-and-idle-resources) uses the shorter delay. These figures should not be added to obtain a process total.

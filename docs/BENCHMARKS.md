# Windows clipboard benchmarks

Use the same Windows 11 x64 machine, account, power plan, DPI, local disk and idle interval for all runs. Record each program's version and whether it is installed or portable. Close other clipboard managers and leave the clipboard untouched during a run. Use generated data only. Never point a test at an existing history folder.

## Automated run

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

## Other managers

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
- Embedded Windows resources occupy 31,848 bytes in each GUI build. The PE symbol count is zero. Release retains ThinLTO, symbol stripping and unwinding. Switching to abort would remove recovery from panics and stack cleanup. Only the CLI and migration adapters optimize for size. The large repeated SQL tables compressed well, so download savings are smaller than the uncompressed change.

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

The writer and three read connections each have a 16,000 KiB SQLite cache target, populated on demand. The search worker returns unused pages after four seconds of inactivity. The writer releases pages after import and during hidden idle. The view evicts distant result pages on hide and ignores late replies for them. The first page stays ready. The existing 24 MiB thumbnail budget is a ceiling, and thumbnails are cleared on hide. After 90 seconds the existing working-set trim can evict resident pages without freeing the same amount of committed memory. These figures should not be added to obtain a process total.

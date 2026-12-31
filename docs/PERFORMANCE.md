# Measuring DittoRs

Use [Windows Sandbox measurements](BENCHMARKS.md) to compare clipboard managers. Use the [paired release measurements](benchmarks/v0.11.0.md) to compare DittoRs versions on the same inputs. A 10,000-item clipboard sample, a 10,000-row Ditto import and a CLI-generated search profile have different formats, metadata and index sizes.

## Quick check

Build the [release CLI](../README.md#build-on-linux) or extract the official archive. Use an empty, private directory on a local disk. This example works on Linux and macOS with the CLI on the search path.

```sh
trial=$(mktemp -d)
dittors-cli --data-dir "$trial" bench --count 10000
dittors-cli --data-dir "$trial" stats
dittors-cli --data-dir "$trial" search 'app:code 中文' --limit 20
dittors-cli --data-dir "$trial" search 'ocr:编译' --count-only --limit 10000
```

A page defaults to 20 matches. `--count-only` honors the limit and offset. For a total, set the limit to at least the number of rows in the fixture. Check the returned count before using the timer. Record query time and end-to-end process time separately. Short CJK queries can use a field-specific posting list even when CLI output says `plan=LIKE`.

## Lossless recompression

Use a fixed CLI to generate the source JSONL. Pass the same `--seed-cli` to each build. The [compression check](../scripts/bench-compression.py) uses temporary profiles, compares every exported format to its source bytes, runs `doctor`, then restores the backup with the seed CLI.

```bash
python3 scripts/bench-compression.py "$candidate" --seed-cli "$baseline"
python3 scripts/bench-compression.py "$candidate" --seed-cli "$baseline" --rich
python3 scripts/bench-compression.py "$candidate" --seed-cli "$baseline" --fragmented
```

Repeat with `"$baseline"` in place of the first argument. Check `manifest_sha256` before comparing results. The default workload includes text, matched PNG and DIB images, and incompressible data. The rich workload uses HTML and RTF tables. The fragmented workload deletes two of eight random binary clips and runs regular GC before measuring the six survivors. Compare `stored_bytes` for live payloads, `pack_bytes` for pack compaction and `profile_bytes` for the whole test directory. File lengths do not measure filesystem allocation.

## Offline recognition

For current source builds, compare the same saved screenshots with `dittors-cli ocr --model builtin image.png` and `dittors-cli ocr --model /path/to/model.onnx image.png`. Keep reference text case-sensitive. Report character edits after removing whitespace and exact matches with internal whitespace preserved. Include process startup and model loading when reporting CLI latency. Measure automatic indexing separately. See [integration tests](TESTING.md) and the [model contract](ARCHITECTURE.md#local-ocr-models).

## Offline OCR quality on Windows

The following test measures the historical WinRT baseline. Current builds use the shared recognizer by default.

Use the same Windows image, fonts and installed Chinese and English recognizers for both runs. This opt-in test renders synthetic text in memory. It does not access the desktop or clipboard.

```powershell
cargo test --locked -p clip-win32 synthetic_screenshot_quality -- --ignored --nocapture
```

The test reports exact matches including spacing and case-sensitive character edit distance excluding whitespace. The 36 samples include small type, dim text, code, numbers and sparse canvases with wide margins. Separate regression tests place words across a long page and on both sides of a wide image. Results vary by language pack and font rasterization. Inspect real documents separately before drawing conclusions about their accuracy.

## Compare two builds

For Linux, use the same C compiler for both builds. With no user-supplied C flags, `scripts/build-linux-release.sh` probes the compiler and linker for `-Oz` and single-partition LTO. Supported GCC versions can then optimize the bundled C libraries across source files. Older toolchains keep their default C build settings. The x64 size checks apply to the resulting executable files.

In separate checkouts build both binaries with identical release settings. Run from the newer checkout. On Windows, use PowerShell and Python 3.11 or later.

For Windows x64 size comparisons, match the [CI build](../.github/workflows/ci.yml). It compiles bundled C code with `clang-cl /clang:-Oz`, shortens the checkout, profile and registry source paths, and keeps the MSVC target and static CRT. A default local build with `cl.exe` can produce different sizes.

```powershell
python scripts/compare-storage.py .\before\dittors-cli.exe .\after\dittors-cli.exe --count 100000
python scripts/compare-search.py .\before\dittors-cli.exe .\after\dittors-cli.exe --count 100000
python scripts/check-footprint.py windows .\after
```

- [Import and restore](../scripts/compare-storage.py) checks the source digest and the restored IDs, formats and payload bytes. Include the database, WAL, short-term index, loose blobs and packs when reporting file lengths. Allocated blocks vary by filesystem.
- [Search](../scripts/compare-search.py) uses separate copies of one closed synthetic database. It compares ordered output and counts before reporting medians. Include hits, misses and regressions. See [million-row and cancellation tests](benchmarks/v0.11.0.md#reproduce).
- [Footprint](../scripts/check-footprint.py) checks uncompressed x64 executables and first and repeated short searches after import. Its size limits are regression thresholds. Archive size and installed size need separate measurements.
- The CLI contains the Rust inference runtime and a single 4.28 MiB copy of PP-OCRv6 Tiny. The x64 CLI budgets are 11.8 MiB for Windows and 13.2 MiB for Linux. GUI limits remain 10.7 and 19.5 MiB. Count the optional 20.3 MiB Small download or a separate Tesseract installation only if used.

## Desktop checks

For full process trees, use the [offline sandbox](BENCHMARKS.md). For a focused Windows A/B check, run the following **inside a disposable desktop** with no personal clipboard or active clipboard managers.

```powershell
.\scripts\Bench-Compare.ps1 -BinDir .\after -BaselineBinDir .\before -PopupPairs 4 -Report .\popup.json
```

This smaller test alternates two builds on synthetic plain text. It records the main process, time to create the hidden popup, first open and reopen. The portable layout includes both executables and the shipped files. A build directory counts just the executables. The optional `-DisposableSandbox` mode writes to the clipboard and requires manual capture verification. Keep that separate from the seeded comparison.

Measure both the default preloaded window and [idle unloading](../README.md#unload-the-popup-while-idle). Include the owner and any UI worker, and record the first open after unloading. On Windows, working-set trimming can sharply lower resident memory while private allocations remain. Record both.

### Rapid scrolling

The [window tests](../crates/clip-app/src/quick_paste/window_test.rs) cover bursts, reversals, boundaries, reduced motion and pixel input. [Thumbnail tests](../crates/clip-app/src/media/thumbnails/tests.rs) cover eviction, stale replies and sensitive items. For a desktop run record display scale, theme, input device, frame rate and sample count. Compare requested and rendered offsets at release. Use frame capture for visual latency. A visible window or a completed database read alone cannot measure it.

## Reporting

Record date, platform, CPU, architecture, display backend, power mode if known, artifact hashes and whether the OS cache was flushed. Separate first launch, populated restart, popup visibility, first rendered result and post-hide memory. Publish raw synthetic measurements and note failed or unobservable cases. Exclude personal paths, real clipboard contents and diagnostic logs from shared artifacts.

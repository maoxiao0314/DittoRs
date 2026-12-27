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

## Compare two builds

In separate checkouts build both binaries with identical release settings. Run from the newer checkout. On Windows, use PowerShell and Python 3.11 or later.

For Windows x64 size comparisons, match the [CI build](../.github/workflows/ci.yml). It compiles bundled C code with `clang-cl /clang:-Oz`, remaps the checkout and profile paths, and keeps the MSVC target and static CRT. A default local build with `cl.exe` can produce different sizes.

```powershell
python scripts/compare-storage.py .\before\dittors-cli.exe .\after\dittors-cli.exe --count 100000
python scripts/compare-search.py .\before\dittors-cli.exe .\after\dittors-cli.exe --count 100000
python scripts/check-footprint.py windows .\after
```

- [Import and restore](../scripts/compare-storage.py) checks the source digest and the restored IDs, formats and payload bytes. Include the database, WAL, short-term index, loose blobs and packs when reporting file lengths. Allocated blocks vary by filesystem.
- [Search](../scripts/compare-search.py) uses separate copies of one closed synthetic database. It compares ordered output and counts before reporting medians. Include hits, misses and regressions. See [million-row and cancellation tests](benchmarks/v0.11.0.md#reproduce).
- [Footprint](../scripts/check-footprint.py) checks uncompressed x64 executables and first and repeated short searches after import. Its size limits are regression thresholds. Archive size and installed size need separate measurements.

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

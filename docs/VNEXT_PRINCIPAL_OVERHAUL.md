# DittoRs integration review

26 December 2026 · Interim comparison after [v0.10.0](PRINCIPAL_REVIEW.md)

**Follow-up** · [v0.11.0 measurements](benchmarks/v0.11.0.md) cover the subsequent batch indexing and OCR changes. The figures below describe the earlier revision.

**Initial recommendation** · Keep the nine crates, SQLite WAL, FTS5 and the optional background owner. Put the next round of engineering time into import throughput, dense OCR counts and native Mac validation. The measurements support targeted indexes and bounded work. They do not establish a case for replacing the search engine or splitting the executables.

**结论** · 保留现有架构。10 万条历史中，20 组首屏查询有 14 组更快，最慢一组的中位数由 58.097 ms 降至 1.592 ms。万条普通写入的目录占用减少 52.1%，混合迁移减少 12.3%，但迁移中位耗时增加 20.7%。优先拆解导入写入成本和 OCR 全量计数，补做 Mac 原生验收。独立守护程序和整套新索引先做可回退实验。

The baseline is `c1c1788`. The incoming branch ended at `2ea063d` with ten commits across 98 files. The corrected code and comparison harness are at `dacc5b3`. The original proposal remains available through `git show 2ea063d:docs/VNEXT_PRINCIPAL_OVERHAUL.md`. This review supersedes its estimates. The [backup procedure](MIGRATION.md#upgrading-dittors) applies before the first writable open.

## What changed

| Area | v0.10.0 | Reviewed build |
| --- | --- | --- |
| History | Trigram FTS, short-term postings and SQL filters | Derived code/link flags, partial indexes, display-order scans with an exact fallback and bounded alias intersections |
| Short text | Eligible Ditto imports can already use inline Unicode | Extend that representation to eligible live captures, edits and batch writes. One hash index covers inline and external data |
| Attachments | Loose objects and shared packs | Preserve both readers. Order pack finalization, GC leases and write transactions consistently. Close stale Windows handles |
| Migration | Ordered import batches and retry mappings | Compact source metadata while keeping original titles and notes. Check raw formats before repair. Handle more CopyQ and ClipboardX edge cases |
| Desktop | Optional profile owner starts and reaps the popup | Queue native events and UI frames directly. Reject a mismatched paste target. Invalidate image work when privacy rules change |
| Dependencies | Older direct portal API and optional codec features | Typed portal calls on the already resolved ashpd 0.14.3, smaller optional tables and no pre-1.0 Zstandard decoder |

The code under `crates/` grew by 2,868 lines across 99 files through `dacc5b3` (4,052 added and 1,184 removed, including tests and manifests). Shared shortcuts, tray descriptions, theme names and text handling removed duplication. The added indexes, fallback paths and tests more than offset that reduction. A 50% source reduction was not achieved.

## Findings fixed during integration

Priorities describe user impact. The references point to the implementation or the regression that exercises it.

| Priority | Trigger and impact | Resolution and evidence |
| --- | --- | --- |
| P1 | A short Bearer header or a real password following a code example could enter normal history | Check subsequent matches and restrict prose exemptions. [Paired credential cases](../crates/clip-core/src/policy.rs#L646) and [HTML envelope handling](../crates/clip-core/src/formats.rs#L93) |
| P1 | Changed privacy rules could admit a stale decoded image. More than 4,096 protected IDs could lose protection on UI restart | [Invalidate both decoders](../crates/clip-app/src/media/thumbnails/tests.rs#L78) and [remember protected IDs](../crates/clip-app/src/daemon_mode/service.rs#L915) until the owner exits. The set uses memory proportional to protected IDs |
| P1 | The requested foreground identity differs from the new snapshot | [Reject the paste token](../crates/clip-app/src/daemon_mode/proxy.rs#L541). Bound incoming events to 16, preserving backpressure. Large frames can still consume substantial memory |
| P1 | A partial index upgrade or two first opens could expose stale filter results | [Serialize installation and rebuild invalid flags](../crates/clip-store/src/tests.rs#L685). Older writers invalidate flags through a trigger |
| P1 | A term spans short-index segments, or the fast path disagrees with SQLite on folding or NULs | [Intersect across segments](../crates/clip-store/src/cjk_index/tests.rs#L501) and [test pages and counts](../crates/clip-store/src/search.rs#L1291). Fall back when the optimized path cannot prove equivalence |
| P1 | Compacted Ditto metadata discarded a group note or a title longer than the preview | Preserve original fields separately from the [2,000-character summary](../crates/clip-migrate/tests/import.rs#L640) |
| P1 | Asset repair saw an empty error case after staging had consumed its bytes. Repeated names or timestamp zero were lost | [Check representations before staging](../crates/clip-migrate/tests/exchange.rs#L393) and [round-trip repeated names and epoch values](../crates/clip-migrate/tests/exchange.rs#L417) |
| P1 | An editor and a full sweep could hold the writer and blob lease in reverse order | [Reacquire the writer first](../crates/clip-store/src/maintenance.rs#L293). A busy lease defers collection. [Import](../crates/clip-store/src/import.rs) retains rollback and pack cleanup boundaries |
| P1 | The macOS worker channel inferred a concrete closure and a file URL borrowed temporary data | Use a typed task queue and retain the bytes through URL conversion. [Worker](../crates/clip-macos/src/daemon.rs#L279) and [pasteboard](../crates/clip-macos/src/pasteboard.rs) passed Rust target checks. Native linking remains open |
| P2 | Every new capture missing the dedup table could scan 10,000 imported rows under a write lock | Probe both digest forms in the same index. [The capture regression](../crates/clip-store/src/tests/capture_tests.rs#L304) requires fewer than 500 SQLite VM steps. It is separate from the insert benchmark |
| P2 | Repeated filter terms could expand multiple copies of large posting lists | [Deduplicate and bound this optimization](../crates/clip-store/src/search.rs#L1325) to 16 terms and 4 MiB of decoded row IDs. SQL handles larger inputs |
| P2 | A failed Windows hotkey rollback could dispatch a placeholder item. Clipboard retries could outlive their sequence | [Reserve failed IDs without dispatch](../crates/clip-win32/src/hotkeys.rs#L240), scope retries to the current snapshot, test input recovery and taskbar transitions |
| P2 | Linux clipboard publication raced with revocation. A hand-written portal client added cancellation paths | Share the publication permit, handle key layout changes and disconnects, and [test portal cancellation and URI conversion](../crates/clip-linux/src/desktop.rs#L248) |

The branch also hardened backup snapshots, vault transactions, image bounds, CopyQ decompression, file URLs, Wayland disconnects and X11 retries. The [architecture](ARCHITECTURE.md), [migration guide](MIGRATION.md) and [privacy policy](../PRIVACY.md) describe remaining constraints. JSONL is still **v1**. A newer explicit version stops import.

## Paired measurements

Intel Core i7-14700HX, x86-64 Linux 6.18.64.2 under WSL2, Windows 11 build 26300, Rust 1.100.1. Release binaries used the same platform-specific build commands. All input was synthetic. The primary measurements ran after release builds completed on a shared host. They are local observations, with no fixed CPU frequency or claim about other machines.

### Search

One baseline-generated 100,000-row history, two independent databases, ten alternating A/B passes per query. The first pair warms each path. Medians use the other nine. [All 33 cases](benchmarks/vnext-search.tsv) matched after stripping the CLI timing field. Twenty request a first page, three request a capped count and ten request a full count. Fourteen page queries and five counts improved. Small changes can fall within run-to-run variability.

| Query | Requested result | v0.10.0 ms | Reviewed ms | Reviewed process wall ms |
| --- | --- | ---: | ---: | ---: |
| `type:link` | First 20 | 58.097 | 0.088 | 4.350 |
| `type:img 剪贴板` | First 20 | 28.475 | 0.278 | 3.775 |
| `app:code 中文` | First 20 | 8.664 | 1.155 | 5.286 |
| `type:text pin:true app:code` | First 20 | 10.946 | 1.592 | 7.127 |
| `中文` | First 20 | 0.466 | 0.476 | 5.010 |
| `无` | First 20 | 1.078 | 1.250 | 7.228 |
| `中文 alias:be` | Full count | 27.498 | 3.724 | 9.743 |
| `type:code` | Full count | 54.249 | 1.219 | 6.216 |
| `中文` | Full count | 0.541 | 0.745 | 5.649 |
| `ocr:编译` | Full count | 26.155 | 22.903 | 32.447 |

The largest first-page median across the 20 cases fell from 58.097 to 1.592 ms. The slowest query changed. This statistic is neither a tail percentile nor keyboard-to-paint latency. The median across the 20 page medians fell from 1.616 to 0.456 ms. The corresponding process wall medians were 5.761 and 4.823 ms. The OCR count took less query time but slightly more wall time (31.909 → 32.447 ms).

The [first run during compilation](benchmarks/vnext-search-busy.tsv) also had 14 faster first-page cases, with worst medians of 106.191 and 2.366 ms. Keep the runs separate. The CLI excludes profile opening from its query timer. These cases do not cover all languages, offsets or distributions. In a separate debug [delivery probe](../crates/clip-app/src/history/search.rs#L325), Linux and Windows agreed on the signatures of seven result sets, including the empty page and quoted phrase.

### Storage and restore

| Workload | v0.10.0 | Reviewed | Change |
| --- | ---: | ---: | ---: |
| [10,000 batch inserts](benchmarks/vnext-batch.tsv), median | 1,395.621 ms | 1,089.388 ms | −21.9% |
| Same workload, logical profile | 10,887,738 B | 5,216,199 B | −52.1% |
| External objects for that history | 10,000 | 0 | Canonical Unicode fits inline |
| [Ditto import](benchmarks/vnext-storage.tsv), 9,000 texts and 1,000 PNGs | 0.673 s | 0.812 s | +20.7% |
| Mixed profile, logical bytes | 11,148,623 B | 9,780,559 B | −12.3% |
| Mixed database | 10,743,808 B | 9,375,744 B | −1,368,064 B |
| Backup of first mixed profile | 11,126,272 B | 9,758,208 B | −12.3% |

The batch and import measurements each use three fresh profiles per build in AB, BA, AB order. Byte counts sum logical file lengths. Timestamps and page allocation can vary. External object count is a CAS statistic, not a count of loose files. Batch writes do not model every step of a live clipboard capture.

Both mixed profiles had one 376,431-byte pack, a 28,384-byte short index and zero remaining WAL bytes. The mixed storage reduction was in SQLite. The original importer already inlined eligible text. During compilation mixed imports also slowed (1.444 → 1.563 s) while logical profile size fell 11.6%. Additional indexes impose write work. The individual costs of index maintenance, classifier evaluation and metadata preparation have yet to be isolated.

Both the old and new backups were restored by the reviewed build. For each, the test checked counts, mapped every exported row back to its original Ditto ID and compared all 10,000 format names and raw payloads. The source checksum stayed unchanged. Separate tests cover multiple formats, missing assets, long titles and group notes. This does not certify every third-party archive or a downgrade. Keep a pre-upgrade backup.

### Installed executables and owner memory

| x64 release | v0.10.0 bytes | Reviewed bytes | Delta |
| --- | ---: | ---: | ---: |
| Windows GUI | 11,067,392 | 11,054,080 | −13,312 |
| Windows CLI | 4,456,448 | 4,422,656 | −33,792 |
| Linux GUI | 18,894,640 | 18,882,480 | −12,160 |
| Linux CLI | 5,553,056 | 5,532,704 | −20,352 |

Both Windows executables retained static CRT linkage. The import tables had 26 and 11 system DLL entries and no dynamic VC++ runtime. The Linux GUI still resolves two ashpd and two zbus versions through the desktop stack. Standard DittoRs Zstandard frames remain readable. Pre-1.0 Zstandard frames from unrelated tools were outside the test.

Five samples of the optional owner with the renderer unloaded reported 4,612,096 private bytes on Windows and 13,288 KiB on Linux. These are different OS counters, measured on empty synthetic profiles. Neither sample represents the memory of a visible app. The Windows debug hidden-window probe trimmed working set from 77,176,832 to 4,026,368 bytes while private bytes stayed near 96 MB. Working-set eviction alone does not show that memory was freed.

## Verification scope

| Surface | Evidence from the review |
| --- | --- |
| Portable Rust | 293 tests passed across core, store, migrate and CLI. This is a subset of the Linux run |
| Linux x64 | 524 default tests passed. All nine opt-in tests also ran separately, covering Xvfb, private D-Bus, Sway, renderer restart, short-index reuse and staged results |
| Windows x64 | 569 default tests passed. All four opt-in tests also passed, covering staged results, first searches, hidden resources and renderer restart |
| Desktop | The X11 test exercised focus, synthetic paste, hotkeys and selection replay. Sway used `ext-data-control-v1`. Windows Edge delivered ten distinct writes in order at a requested 20 ms interval. Staged formats merged and the privacy marker was honored. One run cannot establish a lossless rate for every browser |
| Windows interaction | The single-instance test verified pause preservation across an alias and a second profile. Both WinForms and Notepad received the exact synthetic value and regained focus in the completed test. Overlapping desktop activity invalidated earlier runs. Both 90-frame recordings used real popups and a blank test target |
| macOS | Default-feature Clippy and production lint passed on the Rust backend for both Darwin targets with Clang. The Apple Silicon dependency build used the Darwin C headers shipped by Zig. No native macOS session was available |

The [updated English](../assets/screenshots/demo.gif) and [Chinese recordings](../assets/screenshots/demo-zh.gif) show the same synthetic history. The [corner crops](../assets/screenshots/corners-150.png) compare the released and development windows at 150%. Settings screens that reproduced byte-for-byte retain their existing files.

## Decisions on the proposed redesign

The following are proposed experiment gates, not commitments or measured improvements.

1. **Do first — isolate the regressions.** Measure the same 10k import with timings for metadata decode, flag classification, indexing, pack flush and commit. Repeat at 100k. Compare warm and cold count-only results, especially `中文` and `ocr:编译`. Require byte parity, bounded cancellation and recovery after an interrupted batch. Track first-page latency alongside total counts.
2. **Try a narrow settings pilot.** Use two scalar retention settings to share bounds, defaults and labels. Keep `toml_edit` patching, the runtime snapshot and the editable draft separate. Test comment preservation, both locales, failed writes, external edits and hotkey conflict rollback. Expand only if the pilot reduces duplicated validation without making changes harder to trace.
3. **Measure the process boundary before splitting binaries.** Existing owner and UI processes already have distinct lifetimes. Mapping executable code does not imply private allocation. Record process-tree private memory, wakeups, first and repeated hotkey-to-visible P50/P95, shutdown and crash recovery. Consider a separate owner binary only if it cuts steady-state private memory materially (proposed threshold 20%) without a P95 regression. The 250 ms housekeeping interval and 10 ms Mac menu pump are not IPC latency measurements.
4. **Keep SQLite and test a narrow search accelerator in shadow mode.** Start with column-specific candidates for dense OCR counts. A trigram intersection can match `abc … bcd` while the phrase `abcd` is absent. Candidates still need verification, ordering, offsets and revision checks. Compare pages and counts against the current implementation at 100k and 1M rows, including mixed scripts, updates, deletes, crash recovery, index rebuild time, peak memory and bytes written. Reject any mismatch. Defer a global bitmap/FST replacement.
5. **Keep loose-object reads and opt-in compaction.** A forced conversion can double temporary space and break recovery from older archives. A future converter must be resumable, verify every digest and leave originals intact until an atomic publication succeeds. Keep thumbnails ephemeral because a persistent copy would change the privacy model.
6. **Treat dependency work as a separate measurement.** Trace both portal stacks with `cargo tree --locked -d`. Propose upstream feature changes only with a linked-size comparison and real portal cancellation tests. A missing direct dependency cannot prove any particular binary saving.

## Reproduction

Use separate clean checkouts at `c1c1788` and `dacc5b3`. In each, build with `bash scripts/build-linux-release.sh` or the corresponding Windows release command in [testing](TESTING.md). Keep both binaries outside the other checkout. From the reviewed tree run the following commands with the two local CLI paths set.

```bash
python3 scripts/compare-search.py "$BASE_CLI" "$NEW_CLI" --count 100000
python3 scripts/compare-storage.py "$BASE_CLI" "$NEW_CLI"
python3 scripts/check-footprint.py linux target/release
for cli in "$BASE_CLI" "$NEW_CLI" "$NEW_CLI" "$BASE_CLI" "$BASE_CLI" "$NEW_CLI"; do
  profile=$(mktemp -d)
  "$cli" --data-dir "$profile" bench --count 10000
  "$cli" --data-dir "$profile" stats
  find "$profile" -type f -printf '%s\n' | awk '{ bytes += $1 } END { print bytes }'
done
```

Run the [isolated desktop tests](TESTING.md#isolated-linux-desktop-tests) separately. The review covered Xvfb, headless Sway, Windows x64 and the two Darwin Rust targets. The Linux checks do not cover a real GNOME/KDE session. Cross-target Clippy does not compile the Objective-C bridge on Linux. Native macOS compilation, sleep/lock transitions, menu handling, Vision and real cross-app pasting remain release gates.

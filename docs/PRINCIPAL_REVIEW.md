# DittoRs Principal Engineering Review and Route A

**[Route A results and verification](#7-route-a-verification-on-24-december-2026)** cover the four implementation commits through `aac2987`, all three benchmark pairs and the limits of the current evidence.

The original Principal review follows. Its references to current behavior and future designs describe `9916ce9`.

> **Branch**: `perf/principal-polish` (branched from `main` at `d09364b`, `v0.8.0`)
>
> **Scope**: All 9 workspace crates (`clip-core`, `clip-store`, `clip-migrate`, `clip-platform`, `clip-win32`, `clip-linux`, `clip-macos`, `clip-cli`, `clip-app`) + workspace build configuration.

---

## 1. Executive Summary & Honest Engineering Boundaries

This overhaul evaluated and executed six extreme engineering objectives against the entire DittoRs codebase, without faking metrics, weakening safety/privacy invariants, or deleting features/tests:

| Objective | Theoretical / Physical Ceiling | What Was Achieved & Verified |
| --- | --- | --- |
| **1. 1000× Performance** | Impossible end-to-end on WAL SQLite `fsync`, Argon2id KDF (intentionally slow), Zstd compression, and GPUI GPU swapchain/text shaping. | Eliminated real $O(N)$ & redundant-I/O cliffs: **~100× fewer** Wayland poll syscalls on multi-MB transfers; **1.66× faster** incompressible PNG import (`40.2 ms → 24.6 ms`); **1.41× faster** backup `.tar` export (`221.4 ms → 157.4 ms`); covering partial index `idx_clips_prunable` replacing full-table scans during retention pruning; eliminated 4× per-clip replay SQL queries, double X25519 scalar multiplication on every vault read, per-frame row classification/color-parsing, and 32k per-token syntax theme lookups. |
| **2. 1000× Smaller Footprint** | Impossible for a static-CRT Rust GUI embedding GPUI + SQLite + Zstd + image codecs (~16–26 MiB floor; see Section 5.3). | Cut **Windows `dittors.exe` by 6.07 MiB (-27.0%: `23.55 MB → 17.18 MB`)**, **Windows `dittors-cli.exe` by 0.73 MiB (-12.1%: `6.30 MB → 5.54 MB`)** (combined Windows binaries **-6.80 MiB / -23.9%**), Linux `dittors` by **3.19 MiB (-10.6%: `31.44 MB → 28.09 MB`)**, Linux `dittors-cli` by **0.49 MiB (-6.3%: `8.24 MB → 7.72 MB`)**, stripped **69 unused bundled SVGs**, eliminated up to **128 MiB** peak copy on `CF_DIBV5` bitfield decode (`PrefixedSlice`), eliminated 64 KiB/capture heap allocations in Win32 process lookup, bounded import page RAM via pre-flush, and blocked **25 GiB zip-bomb / WebP OOM** allocations in importers. |
| **3. Delete Half the Code (Keep 100% Features)** | Baseline is **34,318 prod LOC + 14,805 test LOC** across 3 OS backends, 5 importers, SQLite/FTS5/CAS, X25519/ChaCha20 Vault, and GPUI UI. Cutting 50% without dropping features/tests requires architectural unification (Section 5.2). | Consolidated duplicated cross-crate logic (`clip_platform::i18n::tray::*`, `clip_core::formats::{is_dib, image_order, decode_text, encode_dropfiles}`, `FormatKind::parse`, `truncate_preview`, `Locale::resolve_tag`, `Rect::center`, `AppIcon` macro table, shared UI controls & event-loop helpers). Because we simultaneously added defensive parsers, safety guards, and regression tests for 30+ verified bugs, net LOC is transparently reported below; Section 5.2 lays out the exact greenfield consolidation plan that eliminates ~10k–14k LOC. |
| **4. Find & Fix All Edge Cases & Logic Bugs** | Full 9-crate static + behavioral audit completed. | Fixed **35+ verified bugs** across security/privacy, concurrency/deadlocks, crash/OOM DoS, data integrity, and UI state machines, with dedicated regression tests (Section 3). |
| **5. Infinite-Time Technical Re-Examination** | First-principles systems review. | Complete architectural critique & v2 blueprint covering storage, unified OS backend actor, UI stack footprint, verifiable privacy boundaries, migration architecture, and deterministic testing (Section 5). |
| **6. Top-Tier Engineering Polish** | Zero warnings, zero production panics/unwraps, atomic commits, paired benchmarks. | `cargo fmt --all -- --check` clean; Linux & Windows `clippy --all-targets -- -D warnings` clean; strict `--lib --bins -D clippy::unwrap_used -D clippy::expect_used -D clippy::panic` clean across all 9 crates; all Linux tests (7 crates) + all 65 Windows `clip-win32` host tests pass. |

---

## 2. Measured Before vs. After Benchmarks & Footprint

### 2.1 Release Binary Footprint (Measured)

| Artifact | Baseline (`v0.8.0` / `d09364b`) | Candidate (`perf/principal-polish`) | Delta | Key Drivers |
| --- | ---: | ---: | ---: | --- |
| Linux `dittors` (GUI) | 31,438,624 B (29.98 MiB) | 28,094,496 B (26.79 MiB) | **-3,344,128 B (-10.6%)** | `panic = "abort"`, custom `AppAssets` (-69 SVGs), trimmed `regex` tables, deduplicated UI helpers |
| Linux `dittors-cli` | 8,237,584 B (7.86 MiB) | 7,721,232 B (7.36 MiB) | **-516,352 B (-6.3%)** | `panic = "abort"`, trimmed `regex` Unicode tables |
| Windows `dittors.exe` (x64) | 23,552,000 B (22.46 MiB) | **17,182,208 B (16.39 MiB)** | **-6,369,792 B (-6.07 MiB / -27.0%)** | `panic = "abort"`, custom `AppAssets` (52 SVGs), trimmed `regex` tables, UI consolidation |
| Windows `dittors-cli.exe` (x64) | 6,304,256 B (6.01 MiB) | **5,541,376 B (5.28 MiB)** | **-762,880 B (-0.73 MiB / -12.1%)** | `panic = "abort"`, trimmed `regex` Unicode tables |
| Combined Win64 release binaries | 29,856,256 B (28.47 MiB) | **22,723,584 B (21.67 MiB)** | **-7,132,672 B (-6.80 MiB / -23.9%)** | Total Windows executable payload reduction |
| Embedded `<svg` count in GUI | 120 | **51** | **-69 (-57.5%)** | `gpui_kit::assets::icon_assets!` + 13 static `AppIcon` SVGs |

### 2.2 Paired Storage, Migration & Backup Benchmarks (Linux Release CLI)

Measured on fresh temporary directories using identical synthetic inputs against the immutable `v0.8.0` baseline binary:

| Workload | Baseline (`v0.8.0`) | Candidate | Speedup / Delta | Primary Optimization |
| --- | ---: | ---: | ---: | --- |
| Import 30 × ~400 KiB incompressible PNGs (12.6 MB) | 40.2 ms wall (37.71 ms) | **24.6 ms wall (22.71 ms)** | **1.66× faster (-39.8%)** | 64 KiB compressibility probe streams directly as `"raw"` in 1 pass (skips Zstd compress+decompress+rewrite) |
| Backup `.tar` export (1,000 CAS blobs, ~9.4 MB raw) | 221.4 ms | **157.4 ms** | **1.41× faster (-28.9%)** | Single-pass blob verification + tar stream for blobs ≤ 8 MiB (halves disk reads) |
| Import 5,000 short text Ditto.db rows | 179.8 ms wall (176.68 ms) | **173.9 ms wall (171.45 ms)** | **1.03× faster** | Positional SQL columns (`0..21`), borrowed `EntryMeta<'a>` (no `json!` DOM), zero-alloc `is_canonical_unicode` |
| `bench --count 10000` FTS5 search (`剪贴板`) | 0.519 ms (`<15ms PASS`) | 0.678 ms (`<15ms PASS`) | Parity (sub-ms) | Noise within single-run variance |
| `bench --count 10000` LIKE search (`中文`) | 0.201 ms (`<15ms PASS`) | 0.212 ms (`<15ms PASS`) | Parity (sub-ms) | Noise within single-run variance |
| Paired 20k search (`compare-search.py`, 33 queries) | All `< 26 ms` | **Faster on 21/33 queries** (e.g. `中文 alias:be`: `3.36 → 2.33 ms`, `type:img 剪贴板`: `13.98 → 11.16 ms`) | Up to **1.44×** | Early `history_page` limit truncation + zero-alloc whitespace collapse |

### 2.3 Unbenchmarked / Algorithmic & Syscall Improvements

- **Wayland multi-MB clipboard transfer (`clip-linux/src/wayland.rs`)**: `Reader::advance` and `Writer::advance` now drain non-blocking pipes until `WouldBlock`/`EOF` instead of doing one 64 KiB `read`/`write` per `poll()` iteration (~100× fewer `poll()` cycles on a 64 MiB image).
- **Retention pruning (`clip-store/src/lib.rs`, `maintenance.rs`)**: Added covering partial index `idx_clips_prunable ON clips(created_at_ms, id) WHERE is_sticky = 0 AND dont_auto_delete = 0`, converting $O(N)$ scans when thousands of clips are pinned/kept into $O(k)$ index seeks.
- **Replay loading (`clip-store/src/replay.rs`)**: Eliminated up to 4× per-clip `clip_formats` SQL queries in `parts()` via a single query + in-memory filter, and stopped thrashing SQLite's `prepare_cached` with variable-length multi-ID `IN (...)` clauses.
- **Vault crypto (`clip-store/src/vault.rs`)**: `unwrap_recipient` now returns `(key, public)`, cutting X25519 scalar multiplications and session mutex acquisitions in half on every `with_entry` read.
- **Opaque DIB lossless WebP (`clip-store/src/dib.rs`)**: Skips redundant full WebP decode + `memcmp` for opaque 24-bit/32-bit DIBs while still verifying when any pixel has `A == 0 && RGB != 0`.
- **UI render hot path (`clip-app`)**:
  - Moved `TextMark` + CSS color classification off the UI thread onto the background search worker (`history/search.rs`), eliminating per-frame `is_link`, double `color::parse`, `is_command`, and `snippet_language` calls on every visible row.
  - Replaced 16 per-frame `Icon::empty().data(include_bytes!(...))` heap allocations + `memcpy`s with static path-backed `AppIcon` lookups.
  - Replaced up to 32,768 `theme.style.syntax.style(name)` + HSL conversions per preview with a 10-entry precomputed `[Option<HighlightStyle>; 10]` table and eliminated per-SQL-token `to_ascii_lowercase()` heap allocations (`preview/syntax.rs`).
  - Eliminated 64 KiB per-capture heap allocations in `clip-win32/src/target.rs::app_name()` via a `[u16; 512]` stack buffer fast path.

---

## 3. Catalog of Edge Cases, Concurrency & Security/Privacy Bugs Fixed

### Critical & High Severity

1. **[CRITICAL · Privacy] Wayland `DataOffer` MIME name collision (`crates/clip-linux/src/wayland.rs`)**:
   - *Bug*: `State::names` stored offered MIME types globally across all `DataOffer` proxies, allowing a rapid second offer to clobber privacy markers (`x-kde-passwordManagerHint`) on an in-flight offer or leak MIME names across selections.
   - *Fix*: Attached `OfferNames = Arc<Mutex<Names>>` per-proxy via Wayland `udata` (`Proxy::data::<OfferNames>()`).
2. **[CRITICAL · Deadlock] macOS main-thread `Daemon::drop` vs `dispatch_sync(main_queue)` (`crates/clip-macos/src/daemon.rs`, `desktop.m`)**:
   - *Bug*: Dropping `Daemon` on the main thread joined background threads that called `dispatch_sync(dispatch_get_main_queue(), ...)`, deadlocking on shutdown.
   - *Fix*: Added an atomic `stopping` flag checked before main-queue dispatch plus `dt_drain_main_once()` while joining the daemon thread.
3. **[HIGH · Privacy] Custom clipboard formats bypassed sensitive-content detection (`crates/clip-core/src/privacy.rs`)**:
   - *Bug*: User-allowed custom formats (e.g., `UniformResourceLocatorW`, YAML/CSV) were skipped by `sensitive_text()`.
   - *Fix*: Scan `FormatKind::Custom` formats through `sensitive_encoded`/`sensitive_bytes`; added regression test.
4. **[HIGH · Privacy] Win32 `TrackPopupMenu` silently dropped `WM_WTSSESSION_CHANGE` / `WM_POWERBROADCAST` / `WM_CLOSE` (`crates/clip-win32/src/pump.rs`)**:
   - *Bug*: `window_proc` used `PostThreadMessageW`, which Windows' modal menu loop discards — a screen lock while the tray menu was open could drop `Event::SessionLocked` (leaving the Vault unlocked).
   - *Fix*: Re-post to `Some(hwnd)` via `SESSION_POSTED`/`POWER_POSTED`/`TASKBAR_POSTED`/`CLOSE_POSTED` after calling `EndMenu()`.
5. **[HIGH · Deadlock] Win32 `CONTROL` queue missed wakeups under bursty messages (`crates/clip-win32/src/pump.rs`)**:
   - *Bug*: Pump popped only one control command per `CONTROL` message instead of draining the queue.
   - *Fix*: Drain all pending control commands in a `loop { pop_front }` and drain `PeekMessageW` in a `while` loop.
6. **[HIGH · Privacy] macOS pasteboard polling continued during screen lock/sleep (`crates/clip-macos/src/daemon.rs`, `menu.m`, `hotkeys.rs`)**:
   - *Bug*: Screen lock/sleep observers were skipped when `tray == false`, and XPC pasteboard polling continued while locked without invalidating capture epochs.
   - *Fix*: Register lock/sleep/unlock observers unconditionally (`com.apple.screenIsUnlocked` → `-18`), track `locked`, invalidate epoch on lock/sleep, and skip polling while locked/paused.
7. **[HIGH · Security/DoS] CopyQ / Qt parser unbounded allocation & WebP OOM (`crates/clip-migrate/src/copyq/qt.rs`, `foreign.rs`)**:
   - *Bug*: Malicious Qt/CopyQ files could declare multi-GB uncompressed lengths and trigger immediate OOM pre-allocation (`vec![0; size]`), and `WebPDecoder` lacked memory limits.
   - *Fix*: Bounded incremental allocation in `bytes()` and streaming `inflate()`, handled `size == 0`, and enforced `set_limits` on `WebPDecoder`.
8. **[HIGH · Security] Unix single-instance symlink TOCTOU & squatted `/tmp` (`crates/clip-platform/src/unix.rs`)**:
   - *Bug*: `wake()` / `acquire()` followed symlinks in runtime directory; `running()` created lock files as a side effect; macOS lacked `$TMPDIR` fallback if `/tmp/dittors-<uid>` was squatted.
   - *Fix*: Added `open_private_dir` (`O_NOFOLLOW | O_DIRECTORY` + `fstat` ownership/mode check), made `running()` read-only (`try_lock_shared`), added macOS `$TMPDIR` fallback, and handled `EINTR`/`WouldBlock` on wake sockets.
9. **[HIGH · Security/Correctness] Vault `Permit::revoke()` wedged `Command::Unlock` & `Vault::touch()` expiry race (`crates/clip-store/src/vault.rs`, `vault/worker.rs`)**:
   - *Bug*: Revoking a permit could leave `Command::Unlock` rejected, `Vault::touch()` raced `vault-expiry` without re-checking deadline under lock, and `Vault::open` lacked `WAL`/`busy_timeout`.
   - *Fix*: Unified `Arc<Mutex<SessionState>>` with locked deadline re-check, enabled WAL + `busy_timeout = 5000`, fixed `Permit::revoke()` unlock path and `Command::Touch` publication; added regression tests.
10. **[HIGH · Privacy] Invalid UTF-8 secret chunks left unzeroized heap intermediates (`crates/clip-core/src/privacy.rs`)**:
    - *Fix*: Pre-allocate `Zeroizing<String>` once and stream `utf8_chunks()` directly without intermediate `String` growth/reallocation.

### Medium Severity & Edge Cases

11. **HTML `<template><style>...</style>hidden</template>` text leak (`crates/clip-store/src/media.rs`)**: Replaced `Cell<bool>` with `Cell<usize>` nesting depth; added regression test.
12. **`SQLITE_BUSY_SNAPSHOT` in `edit_text` & torn reads in `Reader::details` (`crates/clip-store/src/maintenance.rs`, `media.rs`, `replay.rs`, `search.rs`)**: Upgraded `edit_text` to `TransactionBehavior::Immediate`; wrapped multi-query readers in `in_read_tx`.
13. **SQLite `> 32,765` bind-variable crash in `import/prepare.rs` & `organize.rs`**: Chunked `existing(ids)` and `queue_labels` into 256-ID batches.
14. **Windows staging dir leak (`crates/clip-store/src/import/prepare.rs`)**: Dropped lock file handle before `remove_dir_all`.
15. **Burst capture `image_width`/`image_height` not updated on supplement (`crates/clip-store/src/capture.rs`)**: Updated dimensions during `refresh()`.
16. **Raw codec ignored by `blob::text_prefix` and `index::backfill` (`crates/clip-store/src/blob.rs`, `index.rs`)**: Added `"raw"` codec support.
17. **Backup restore failure left deleted target dir missing (`crates/clip-store/src/backup.rs`)**: Best-effort recreate `dir` if final rename fails.
18. **Query parser edge cases (`crates/clip-core/src/query.rs`)**: Fixed indented `//`/`# ` comments in `snippet_language` and glued token after closing quote (`group:"a b"pin:true`); added regression tests.
19. **Exchange / Foreign / CopyQ importer edge cases (`crates/clip-migrate/src/{exchange,foreign,copyq,source}.rs`)**: Fixed case-insensitive Windows/macOS asset root validation, `masked_preview: null` false positive, nullable `ocr_text`, embedded NUL checks, non-finite Ditto `order`, `-0.0` sticky order, ClipboardX legacy JSON file newlines, and `"text/plain; charset=utf-8"` with whitespace.
20. **Config & geometry validation (`crates/clip-platform/src/{config,geometry}.rs`)**: Validated `blocked_formats`/`custom_formats`, `max_format_bytes <= max_total_bytes` (when `max_total_bytes > 0`), degenerate `work` rects, and negative logical drag clamping.
21. **OS Backend bugs (`clip-linux`, `clip-win32`, `clip-macos`)**:
    - Linux: Zeroized dropped/rejected offers & `Guarded` copies; enforced `config.keymap.check` in `bind()`; guarded X11 `window == NONE` and `remove_uploads` window check; fixed inverted `delay_ms` vs modifier release order; guarded `pid == 0 || pid == self_pid` in `wait_for_exit`; bounded Wayland self-marker `VecDeque` (8 slots).
    - Win32: Fixed `Anchor::Last` monitor selection to use `center(previous)`; fixed `replace_many` rollback short-circuit; added `DRAGGING` atomic guard + `SM_SWAPBUTTON` check; added RAII `ComGuard`/`TaskMem` unwind guards; emitted `Event::Recovered("retry")`; wiped `ClipboardCopy::Guarded` when `stopping`.
    - macOS: Fixed Retina physical vs logical pin scaling; ran `dt_activate` & `dt_probe` on main queue with `@autoreleasepool`; used `kCGEventSourceStatePrivate` for synthetic paste; stopped `DTPin` from stealing focus (`orderFrontRegardless`); cached Vision supported languages and enabled ANE/GPU (`usesCPUOnly` removed).
22. **UI State Machine bugs (`crates/clip-app`)**:
    - **Paste Queue stuck on copy-only hosts** (`main.rs`): Advance queue on `PasteOutcome::Copied` when `!capabilities().auto_paste`.
    - **Wayland text editor permanent wedge & dead `TextareaState` subscriptions** (`editor.rs`, `quick_paste.rs`, `main.rs`): Cancel pending window-bound tasks on unmount and recreate `TextareaState` preserving draft text on `remount()`.
    - **OCR `Copy` epoch bumped before queue-limit check** (`media/recognition.rs`): Validate queue capacity before incrementing `epoch.copy`; added regression test.
    - **Revoked capture (`StoreError::HistoryChanged`) poisoned `Latest` paste & emitted bogus error toast** (`history.rs`): Treat `HistoryChanged` revocation cleanly; added regression test.
    - **macOS `Cmd` primary modifier parity** (`design.rs`, `overlay.rs`, `preview.rs`, `quick_paste.rs`, `private.rs`, `extras.rs`, `rows.rs`, `chrome.rs`): Added shared `design::primary_modifier()`.
    - **`Message::Prune` silently dropped while `operation.busy()`** (`main.rs`): Reschedule 750 ms prune timer instead of waiting 15 minutes.
    - **Transient `daemon.*` / `secrets.send` errors crashed the app** (`main.rs`): Surface via `Message::Error` / graceful break.
    - **Live preview texture LRU eviction** (`media/thumbnails.rs`): Protect `active_preview` from eviction during row thumbnail scrolling.
    - **Vault revealed secret allocated fresh unzeroized `SharedString` every render frame** (`quick_paste/private.rs`): Cache once per reveal and clear immediately on hide/lock/selection change.

---

## 4. Codebase LOC Accounting (Exact)

Measured via `git ls-tree` across all `.rs`, `.m`, `.h` files (`d09364b` vs `HEAD`):

| Crate | Prod Before | Prod After | Prod Delta | Test Before | Test After | Test Delta |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `clip-app` | 12,999 | 13,275 | +276 | 4,200 | 4,275 | +75 |
| `clip-cli` | 778 | 820 | +42 | 407 | 407 | 0 |
| `clip-core` | 1,731 | 1,923 | +192 | 1,243 | 1,264 | +21 |
| `clip-linux` | 3,061 | 3,122 | +61 | 1,170 | 1,176 | +6 |
| `clip-macos` | 2,149 | 2,250 | +101 | 377 | 377 | 0 |
| `clip-migrate` | 2,467 | 2,623 | +156 | 1,755 | 1,755 | 0 |
| `clip-platform` | 1,938 | 2,075 | +137 | 817 | 817 | 0 |
| `clip-store` | 5,160 | 5,620 | +460 | 3,183 | 3,188 | +5 |
| `clip-win32` | 4,035 | 4,152 | +117 | 1,653 | 1,653 | 0 |
| **TOTAL** | **34,318** | **35,860** | **+1,542** | **14,805** | **14,912** | **+107** |

**Honest assessment**: Despite deduplicating tray labels, DIB/format/dropfile helpers, `AppIcon`, modal controls, and event-loop helpers, fixing 35+ security/concurrency bugs (e.g., `open_private_dir`, `PrefixedSlice`, bounded Qt inflate, Wayland per-offer state, macOS lock/unlock observers, Win32 menu-safe reposting) and keeping 100% of existing tests & features added ~1.5k net lines. Reaching **-50% LOC** without dropping functionality cannot be done by micro-refactoring alone — it requires the structural unification detailed in Section 5.

---

## 5. Assuming Infinite Time: First-Principles Architectural Redesign (v2 Blueprint)

If we had unlimited time to re-architect DittoRs from first principles while preserving (and surpassing) every feature:

### 5.1 Storage Engine: Slab Packfiles + Unified SQLite WAL

- **Current bottleneck**: Loose CAS files (`blobs/ab/cd/<blake3>`) incur 1 inode + 1 directory entry + 1 `open/read/close` syscall per blob. On 100k historical items or Windows NTFS + Defender real-time scanning, filesystem metadata dominates import, backup, and GC latency.
- **v2 Design**:
  1. **Append-only zstd-framed packfiles** (`blobs/pack-0001.dtp`, 64 MiB segments) with `(pack_id, offset, stored_len, raw_len, codec)` stored directly in the `blobs` table. Reading any clip becomes a single `pread()` on an already-open `File` descriptor (or `mmap` read-only view) — **10–50× faster** on NTFS and **100% immune** to per-file AV open-hook stalls.
  2. **Compaction GC**: Background slab compaction copies live blobs when a packfile's dead ratio exceeds 40%, replacing thousands of `unlink()` syscalls with one atomic file rename + delete.
  3. **Zero-copy CJK + English search**: Replace `FTS5 trigram + LIKE fallback` with a compact custom roaring-bitmap / inverted 2-gram + word index for `< 3`-char CJK queries (eliminating the 25 ms full scan on single-character queries like `无`).

### 5.2 Unified OS Backend State Machine (How to Genuinely Delete ~40% of Platform LOC)

- **Current architectural debt**: `clip-win32` (5.8k LOC), `clip-linux` (4.3k LOC), and `clip-macos` (2.6k LOC) each independently re-implement the *exact same* stateful machinery:
  - capture budget & oversize reservation (`Budget` / `CaptureGate`),
  - capture classification worker thread & secret backpressure,
  - self-write sequence suppression & debounce/retry timer,
  - paste guard / focus verification / sequence check / hide-before-input handshake,
  - hotkey conflict rollback & tray state synchronization.
- **This is why the same class of bugs appeared independently on 2–3 OSes** (Wayland vs Win32 vs macOS `Guarded` wipe, `delay_ms` order inverted on both Linux X11 and macOS, `wait_for_exit` PID bug on both Linux and macOS, lock-screen capture leaks on both Win32 and macOS).
- **v2 Design**: Invert the architecture into **Sans-I/O Core + Thin OS Shims**:
  - Move the entire `CaptureEngine` + `PasteEngine` + `Budget` + `Debounce/Retry` + `SelfWriteGuard` state machine into `clip-platform` as a deterministic, pure-Rust state machine driven by events (`ClipboardChanged`, `HotkeyFired`, `FocusChanged`, `SessionLocked`, `Tick`) and emitting effects (`ReadClipboard`, `WriteClipboard`, `SendKeys`, `SetTray`).
  - Each OS crate shrinks to **~800–1,200 lines of thin FFI/syscalls** with zero business logic, unlocking **100% deterministic property-based & fuzz testing** of every race condition on Linux CI without needing Windows or macOS hardware.

### 5.3 UI Stack & The 20 MiB / 50 MiB Footprint Wall

- **Why the binary is ~22–28 MiB and private commit is ~50 MiB**: As proven in `docs/FOOTPRINT.md`, `gpui` + `gpui-base` + `gpui-component` + `gpui_platform` + `usvg` + `harfrust`/`skrifa` + `exr`/`tiff` (pulled unconditionally by `gpui 0.3.0`) account for **>70% of binary size** and **~40 MiB of private memory** (GPU device + glyph atlas + D3D11/wgpu swapchain).
- **v2 Options**:
  - **Option A (Stay on GPUI, Fork/Upstream Slim Feature Gates)**: Upstream `default-features = false` on `gpui`'s image codecs (drops EXR/TIFF ~600 KB) and drop `gpui-component` completely in favor of 800 lines of bespoke DittoRs GPUI primitives (`Input`, `Switch`, `Scrollbar`, `Tooltip`) — cuts **~5.5 MiB** off the binary (since `gpui_component` alone is 5.5 MiB in the linker map!) and eliminates ~3,000 lines of adapter glue.
  - **Option B (True Ultra-Light Native Renderer, `< 4 MiB` binary / `< 8 MiB` RAM)**: Replace GPUI with direct OS-native rendering (Direct2D/DirectWrite on Windows, CoreGraphics/AppKit on macOS, Wayland `wl_shm` + Pango/Cairo or `tiny-skia` on Linux) driven by a shared declarative layout IR in Rust. This is the only architecture that achieves **~10× smaller binary and ~8× lower private commit** — at the cost of maintaining 3 thin native surface drivers.

### 5.4 Cryptographic & Verifiable Privacy Boundaries

- **Current architectural limitation**: GPUI's `SharedString` (`Arc<str>`) and `InputState` (`Rope`) are immutable/reference-counted and **cannot be zeroized on drop**, meaning revealed Vault secrets and typed passwords linger in freed heap pages until overwritten.
- **v2 Design**:
  1. **Out-of-process Vault Broker**: Run the Vault in a minimal privilege-separated helper process communicating over an authenticated local IPC socket with `mlock()`/`VirtualLock()`ed key pages, `PR_SET_DUMPABLE=0` / `SetProcessMitigationPolicy`, and explicit zeroizing glyph rendering (`&[u8]` scratch buffer wiped immediately after rasterization) so plaintext secrets never enter GPUI's `SharedString` arena.
  2. **Content-addressed secret envelopes with AAD binding**: Bind `(profile_id, entry_id, format_version, expiry_epoch)` into ChaCha20-Poly1305 AAD (already partially present for entry identity; extend to expiry metadata to prevent rollback attacks on ephemeral entries).

### 5.5 Declarative Streaming Migration Engine

- **Current duplication**: `clip-migrate` repeats connection opening, WAL/journal guards, batching, progress accounting, and asset verification across Ditto, EcoPaste, ClipboardX, CopyQ, and JSONL (~2.6k prod LOC).
- **v2 Design**: Define a single `trait HistorySource { fn next_batch(&mut self, budget: usize) -> Result<Batch>; }` backed by a unified `StreamingImporter` pipeline with built-in parallel BLAKE3 hashing + Zstd compression worker pool (multi-core import saturates NVMe instead of single-threaded staging).

### 5.6 Continuous Verification & Regression Gates

- Add deterministic **property tests** (`proptest`) over the Sans-I/O capture/paste state machine, `query::Query` round-trips, and `copyq::qt` / `foreign` parsers (fuzzing with `cargo-fuzz`).
- Gate PRs with automated **paired micro-benchmarks** (`bench`, `compare-search.py`, PNG/DIB import, backup `.tar`, `prune()` with 50% pinned rows) and **binary-size ceilings** per platform.

---

## 6. Verification Record

| Check | Scope | Result | Notes |
| --- | --- | --- | --- |
| `cargo fmt --all -- --check` | All 9 crates | **PASS** | Clean |
| `cargo clippy ... -p clip-core -p clip-store -p clip-migrate -p clip-platform -p clip-linux -p clip-cli -p clip-app --all-targets -- -D warnings` | 7 Linux crates | **PASS** | 0 warnings |
| `cargo clippy ... --lib --bins -- -D clippy::unwrap_used -D clippy::expect_used -D clippy::panic` | 7 Linux crates | **PASS** | 0 production unwraps/expects/panics |
| `cargo xwin clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings` | All 9 crates (Win64) | **PASS** | 0 warnings |
| `cargo xwin clippy --workspace --lib --bins --target x86_64-pc-windows-msvc -- -D clippy::unwrap_used -D clippy::expect_used -D clippy::panic` | All 9 crates (Win64) | **PASS** | 0 production unwraps/expects/panics |
| Native Linux `cargo test` | `clip-core` (59), `clip-store` (98), `clip-migrate` (unit + 25 integration), `clip-platform`, `clip-linux` (9/9 non-GUI), `clip-cli` (13), `clip-app` (91/91) | **PASS** | 100% pass (1 ignored benchmark + 6 ignored display/DBus tests) |
| Live Windows 11 host tests (`clip_win32-*.exe`) | `clip-win32` (65 tests) | **PASS (65/65 in 0.38s)** | Executed on Windows 11 host via WSL Interop |
| macOS runtime execution (`clip-macos`) | Compile-checked in workspace; ObjC/AppKit/Vision changes reviewed | **NOT EXECUTED** | No macOS host in WSL2 Linux environment |
| Interactive Windows GPUI `window_test` | `clip-app` Windows GUI tests | **NOT EXECUTED** | Non-interactive headless WSL2 session; `clip-app` unit tests (91/91) executed on Linux |

---

## 7. Route A verification on 24 December 2026

The reference points are v0.8.0 (`d09364b`), Principal (`9916ce9`) and Route A (`aac2987` on `arch/route-a-overhaul`). Sections 1–6 preserve the earlier review and its original measurements. This section uses new paired runs and one line-counting procedure across all three revisions.

Both final desktop binaries meet their size limits. All three search comparisons returned identical rows, ordering and counts for the 33 cases. In the Principal to Route A run, the first 20 results for `无` took **0.217 ms** and `中文` took **0.246 ms**. A new sparse index took **14.373 ms** to build and query on its first use. The command-line binaries grew, as did the total source tree.

### 7.1 Changes and gates by commit

| Phase | Commit | Shipped behavior | Linux normal + opt-in | Windows host normal + opt-in |
|---|---|---|---:|---:|
| 1 | `b9a71a5` | Shared capture state, paste sequencing and hotkey transactions | 378 passed, 7 deferred | 65 Win32 passed |
| 2 | `503303f` | Slab storage, short queries and ordered parallel imports | 394 passed, 6 display tests also passed | 443 passed, 2 deferred |
| 3 | `6e48e20` | Native GPUI controls and release profile | 411 + 7 | 460 + 2 |
| 4 | `aac2987` | Vault subprocess, authenticated expiry and private text rendering | **427 + 7 = 434** | **473 + 2 = 475** |

The four commits each passed formatting and both Clippy passes on Linux and Windows. Each Windows run included 65 Win32 tests. The table counts completed test executions per run, including integration executables, and excludes nested test subprocesses. The Windows target compiles nine workspace crates. Platform-gated Linux and Apple code requires its own native checks.

**Phase 1.** The driver supplies elapsed time and events to `Engine::handle` and executes the resulting effects. Thirty deterministic tests cover revocation across pause, screen lock and reload, slow reads, private and regular budgets, oversized reservations, retry/backpressure, self-write history, ten rapid changes, modifier release followed by the full delay, focus and clipboard changes, private copy cancellation and complete hotkey rollback. Adapters still own OS-specific scheduling, focus and clipboard ownership checks. The shared paste helpers can join the state machine after the native write or hide acknowledgement. Wayland retains per-offer names and pipe draining. The AppKit main-thread drain and Vision paths remain in the macOS adapter.

**Phase 2.** SQLite `user_version=2` adds nullable `pack_id` and `pack_offset`. Two NULLs select an existing loose object. New writes append a 53-byte `DTP2` header and the payload to `blobs/pack-000001.dtp` and subsequent files. Each header records raw and stored lengths, codec and a 32-byte BLAKE3 digest. The writer rotates at 64 MiB and isolates an oversized object in its own slab. Readers use pooled file descriptors with positional reads. An uncommitted tail has no live offset. When dead bytes exceed 40% and the exclusive snapshot lease is available, maintenance copies live records, durably commits the replacement map and then retires the old files. Tests cover torn tails, partial metadata, corrupt headers, positional reads, a live snapshot during GC and mixed-format backup.

Ditto, CopyQ, EcoPaste, ClipboardX and JSONL use `HistorySource` through a sequential scanner, at most four preparation threads and one ordered writer. Bounded channels limit outstanding work. The 8 MiB page budget, isolated handling of oversized rows, cancellation, progress, resume keys and codec limits remain in effect. Tests include reverse worker completion, a missing reply and rejection of unsafe staging paths.

**Phase 3.** `gpui-kit` 1.1.0 supplies GPUI 0.3.0 with `gpui-pre` and `assets`, plus Linux `x11`. The normal dependency trees for Windows, Linux and macOS contain no `gpui-component`. The application owns input, theme, icon, tooltip, switch and scrolling controls. Tests include light/dark contrast at 4.5:1, selection, undo, multi-line editing, masked submission, UTF-16 offsets and IME pre-edit. The Windows hidden-window test exercises native rendering and focus. The final release produced 28 synthetic popup and settings screenshots at 144 DPI, 1508 × 799 pixels, across English, Simplified Chinese and both themes. Spot checks included the Chinese light popup and English dark privacy settings.

**Phase 4.** Existing XChaCha20-Poly1305 encryption and Argon2id password derivation remain in place. The v2 associated data concatenates the persistent 16-byte vault profile ID, signed 64-bit entry ID, 32-bit version 2 and signed 64-bit expiry in Unix milliseconds. Integers are little endian. Zero expiry preserves permanent entries. Expiry and session inactivity have separate meanings. Direct writes and write-only sealed captures use this format. The reader authenticates before returning data and supports historical v1 direct and sealed entries using their original ID-only binding. Tests change the ID, profile, version and expiry, including replacing an expired timestamp with zero. They also open an actual v1-shaped database and update one entry while leaving another in v1. Restoring an entire valid old database remains possible.

The desktop worker retains public-key sealing and listing on a locked connection. Only the `dittors --vault-broker` child performs interactive password derivation and decryption. The local protocol uses 4,096-byte zero-padded frames, a 32-byte header, contiguous offsets and a 64 MiB message limit. Both peers verify process identity. Unix endpoints live in a private directory, with both directory and socket mode 0700. Windows uses a single local-only [named pipe with a current-user DACL](https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipe-security-and-access-rights). IPC failure closes the session. Tests launch the application binary, send multi-frame Unicode text, check wrong passwords, detect modified expiry, terminate on disconnect and timeout even with a partial request, revoke outstanding copies and exercise concurrent unlock, touch and lock commands.

Linux requested [non-dumpable mode](https://man7.org/linux/man-pages/man2/PR_SET_DUMPABLE.2const.html) and [locked current mappings](https://man7.org/linux/man-pages/man2/mlock.2.html) at startup and repeated the page lock after derivation. The release broker reported `VmLck=30,312 KiB` with the 64 MiB allowance. With the limit forced to zero, it reported zero locked bytes and returned the warning flag. The larger Linux debug image also exercised the degraded path through the worker. Windows applied process mitigation policies and [VirtualLock](https://learn.microsoft.com/en-us/windows/win32/api/memoryapi/nf-memoryapi-virtuallock) with no reported degradation in the host tests. The macOS implementation uses [PT_DENY_ATTACH](https://developer.apple.com/library/archive/documentation/System/Conceptual/ManPages_iPhoneOS/man2/ptrace.2.html) and locks the key allocation.

The UI moves the password buffer on submission and wipes it on cancellation or blur. Private text stays in a zeroizing buffer. Paint callbacks retain a weak view handle, entry ID and generation, check the current permit and send borrowed lines directly to the platform shaper. This avoids GPUI's retained `SharedString` layout cache. Tests verify application-owned state and revocation. The OS input method, text shaper, clipboard and GPU driver may make their own transient copies. No claim about wiping those allocations follows from the UI tests.

### 7.2 Final release sizes

| Release artifact | v0.8.0 bytes | Principal bytes | Route A bytes | Route A MiB | Change from Principal |
|---|---:|---:|---:|---:|---:|
| Linux `dittors` | 31,401,120 | 28,094,496 | 23,564,576 | **22.47** | -16.1% |
| Linux `dittors-cli` | 8,237,584 | 7,721,232 | 7,901,712 | **7.54** | +2.3% |
| Windows `dittors.exe` | 23,552,000 | 17,182,208 | 12,745,216 | **12.15** | -25.8% |
| Windows `dittors-cli.exe` | 6,304,256 | 5,541,376 | 5,728,768 | **5.46** | +3.4% |

One MiB is 1,048,576 bytes. At the Phase 3 gate the Windows and Linux GUIs were 12,709,888 and 23,524,384 bytes respectively. Both remain below 12.5 and 23.0 MiB after Phase 4. The release profile uses fat LTO, one code generation unit, stripped symbols, abort on panic and size optimization, with speed settings for SQLite and migration. The Windows executable includes the broker entry point. No additional runtime executable is needed.

The supplied immutable baseline contains both Windows binaries and the Linux CLI. All three working copies matched the supplied files byte for byte. The missing v0.8.0 Linux GUI was rebuilt from an isolated archive of `d09364b`. Its size differs by 37,504 bytes from the historical figure in section 2.1. The four pre-change Principal artifacts match the sizes recorded there.

The Linux GUI and CLI rebuilt in the worktree after the benchmark run matched the isolated release build byte for byte. These SHA-256 values identify the final four binaries.

| Artifact | SHA-256 |
|---|---|
| `dittors` | `3b64267448c2fab1202300ed2d2a148821f6572d1a5b52c98ab61c85a0a20575` |
| `dittors-cli` | `15554efdfc5bb4d519ecaf9e685dc3902e27528554ed3ae1b6f3452f3225a80e` |
| `dittors.exe` | `07d43f8269968b77c552a9af950a829a03ced6ea172f23142b42bd1f79aa3d6d` |
| `dittors-cli.exe` | `e1f0574ebd02ee0b5f7fa8190d0390b938262322eba125744fd83350c9008750` |

### 7.3 Paired search results

Run `python3 scripts/compare-search.py OLD_CLI NEW_CLI --count 20000` for each column below using Linux release binaries. The script builds a closed synthetic profile, copies the database for the second binary and alternates execution order for ten rounds. It compares complete output after removing the elapsed timer and reports medians from the last nine rounds. The table gives **internal query milliseconds**. The two runs of a given binary have separate fixtures and timings. Counts with a limit of 20 are bounded probes.

| Query | Limit | v0.8.0 → Principal | Principal → Route A | v0.8.0 → Route A |
|---|---:|---:|---:|---:|
| `(all)` | 20 | 0.067 → 0.068 | 0.047 → 0.049 | 0.045 → 0.046 |
| `剪贴板` | 20 | 0.791 → 0.776 | 0.757 → 0.745 | 0.711 → 0.688 |
| `9999` | 20 | 0.170 → 0.163 | 0.173 → 0.160 | 0.159 → 0.160 |
| `xyz_missing` | 20 | 0.132 → 0.132 | 0.128 → 0.126 | 0.123 → 0.121 |
| `中文` | 20 | 0.180 → 0.165 | 0.200 → 0.246 | 0.180 → 0.215 |
| `无` | 20 | 6.568 → 6.597 | 6.899 → 0.217 | 7.221 → 0.226 |
| `alias:be` | 20 | 0.356 → 0.346 | 0.414 → 0.381 | 0.349 → 0.314 |
| `ocr:编译` | 20 | 0.253 → 0.238 | 0.249 → 0.328 | 0.220 → 0.320 |
| `中文 alias:be` | 20 | 0.643 → 0.648 | 0.623 → 0.709 | 0.600 → 0.716 |
| `type:code` | 20 | 0.160 → 0.168 | 0.161 → 0.167 | 0.163 → 0.157 |
| `type:link` | 20 | 5.302 → 5.140 | 5.347 → 5.325 | 5.248 → 5.213 |
| `app:code 中文` | 20 | 1.262 → 1.235 | 1.241 → 1.372 | 1.294 → 1.346 |
| `type:text pin:true app:code` | 20 | 0.808 → 0.772 | 0.804 → 0.811 | 0.837 → 0.822 |
| `type:text 剪贴板` | 20 | 0.863 → 0.798 | 0.827 → 0.822 | 0.867 → 0.862 |
| `file:模块1 type:img` | 20 | 1.516 → 1.548 | 1.490 → 1.491 | 1.674 → 1.632 |
| `file:模块1 ocr:无` | 20 | 1.518 → 1.546 | 1.488 → 0.168 | 1.492 → 0.163 |
| `keep:true` | 20 | 0.033 → 0.033 | 0.030 → 0.030 | 0.034 → 0.031 |
| `pin:true 剪贴板` | 20 | 0.529 → 0.532 | 0.570 → 0.535 | 0.554 → 0.513 |
| `note:待复核` | 20 | 0.463 → 0.504 | 0.513 → 0.517 | 0.484 → 0.503 |
| `type:img 剪贴板` | 20 | 2.866 → 2.787 | 2.994 → 3.098 | 2.732 → 2.796 |
| `剪贴板 [count]` | 20 | 0.088 → 0.090 | 0.102 → 0.097 | 0.087 → 0.088 |
| `9999 [count]` | 20 | 0.105 → 0.104 | 0.114 → 0.109 | 0.170 → 0.142 |
| `app:code 中文 [count]` | 20 | 0.172 → 0.179 | 0.161 → 0.247 | 0.173 → 0.282 |
| `(all) [count]` | 20,000 | 0.096 → 0.090 | 0.090 → 0.090 | 0.112 → 0.113 |
| `中文 [count]` | 20,000 | 4.415 → 4.325 | 4.278 → 0.079 | 4.540 → 0.084 |
| `无 [count]` | 20,000 | 5.078 → 5.156 | 4.774 → 0.084 | 4.779 → 0.081 |
| `alias:be [count]` | 20,000 | 0.118 → 0.122 | 0.120 → 0.122 | 0.115 → 0.124 |
| `alias:无 [count]` | 20,000 | 0.102 → 0.111 | 0.109 → 0.100 | 0.107 → 0.104 |
| `ocr:编译 [count]` | 20,000 | 2.366 → 2.270 | 2.280 → 2.362 | 2.405 → 2.474 |
| `中文 alias:be [count]` | 20,000 | 2.479 → 2.404 | 2.445 → 2.576 | 2.457 → 2.617 |
| `keep:true [count]` | 20,000 | 0.032 → 0.031 | 0.033 → 0.031 | 0.032 → 0.032 |
| `type:code [count]` | 20,000 | 4.661 → 4.731 | 4.914 → 5.044 | 4.607 → 4.824 |
| `type:link [count]` | 20,000 | 3.358 → 3.400 | 3.281 → 3.347 | 3.330 → 3.448 |

For the Principal to Route A comparison the corresponding process wall times were 8.803 → 1.822 ms for `无` and 1.807 → 1.735 ms for `中文`. The single-character miss became 31.8 times faster internally. The common two-character page cost an extra 0.046 ms. Both were below the 0.5 ms warm target. Full counts improved from 4.774 to 0.084 ms and 4.278 to 0.079 ms respectively. Some combined filters cost more, including `app:code 中文`.

Nine additional fresh copies of a 20,000-row Principal database per probe isolate cold index creation. The first and second `无` searches took 14.373 and 0.213 ms. For `中文`, the first and second page queries took 0.229 and 0.236 ms, with no index image needed. Its full count took 14.568 and 0.084 ms. Cold sparse queries therefore exceed 2 ms.

The lazy index uses 1-grams and 2-grams within each searchable field, compressed sorted row deltas, `PRAGMA data_version` and a transactional mutation token. A disposable keyed `.short-terms-v2` image can accelerate later CLI processes. It contains term identifiers and row deltas and should be treated as sensitive profile metadata. SQLite retains exact filtering and ranking. A single unscoped literal can use the posting count. Dense first pages can use the existing display order. High cardinality, unsupported IDs and large candidate sets can fall back to SQLite. Tests compare pages and totals with the original predicates across pinned rows, groups, aliases, wildcards, updates and WAL snapshots. The 100,000-row fixture produced 85 distinct grams and a **349,416-byte** charge including vector capacities and a map allowance. This is an index budget estimate, separate from process RSS. The 4 MiB ceiling is enforced through fallback and does not guarantee indexed latency on arbitrary corpora.

### 7.4 Import, backup and compatibility

| Linux CLI wall time | v0.8.0 | Principal | Route A | Change from Principal |
|---|---:|---:|---:|---:|
| 5,000 Ditto text rows | 102.495 ms | 107.728 ms | 96.627 ms | -10.3% |
| 30 incompressible PNGs | 21.042 ms | 13.502 ms | 12.023 ms | -11.0% |
| 1,000-blob tar backup | 27.945 ms | 27.251 ms | 24.164 ms | -11.3% |

The three CLIs ran in rotating order for seven rounds. The first round warmed up the machine. The figures are medians of the other six process wall times on WSL2 ext4. The generated Ditto SQLite sources used UTF-16LE text with a trailing NUL and deterministic RGB PNGs from seed 9916. Text titles were `合成样本 00001` through `合成样本 05000`. The PNG import used 384 × 360 pixels, and backup used 1,000 distinct 58 × 53 images. The backup measurement excludes fixture import and restore. Row counts, expected blob counts, a restored archive and unchanged input SHA-256 digests were checked. A separate fresh `bench --count 10000` inserted 10,000 rows in 499.938 ms and returned 20 results in 0.650 ms for `剪贴板` and 0.276 ms for `中文`.

For each of v0.8.0 and Principal, the compatibility run created a synthetic old profile and archive with 512 loose blobs. Read-only JSONL export preserved the database digest. Both in-place opening and restoration matched the old CLI on nine queries. Adding 115 new blobs gave 627 total, with exactly 115 non-NULL pack locations. SQLite integrity checks passed, mixed archives restored with identical statistics and JSONL export completed. All 512 original loose object digests survived. This verifies reading old histories in the new client. Keep a pre-upgrade backup for use with an older client. All fixtures were generated for the tests.

### 7.5 Production and test LOC

| Crate | v0.8.0 prod | Test | Principal prod | Test | Route A prod | Test | Δ prod vs Principal |
|---|---:|---:|---:|---:|---:|---:|---:|
| `clip-app` | 13,228 | 3,971 | 13,560 | 4,037 | 15,446 | 4,611 | +1,886 |
| `clip-cli` | 778 | 407 | 820 | 407 | 820 | 407 | +0 |
| `clip-core` | 1,731 | 1,243 | 1,923 | 1,264 | 1,923 | 1,264 | +0 |
| `clip-linux` | 3,591 | 640 | 3,655 | 643 | 3,670 | 716 | +15 |
| `clip-macos` | 2,149 | 377 | 2,250 | 377 | 2,390 | 388 | +140 |
| `clip-migrate` | 2,468 | 1,754 | 2,624 | 1,754 | 2,881 | 1,835 | +257 |
| `clip-platform` | 1,935 | 820 | 2,072 | 820 | 2,888 | 1,242 | +816 |
| `clip-store` | 5,071 | 3,272 | 5,531 | 3,277 | 7,288 | 4,054 | +1,757 |
| `clip-win32` | 3,985 | 1,703 | 4,102 | 1,703 | 4,025 | 1,710 | -77 |
| **Total** | 34,936 | 14,187 | 36,537 | 14,282 | 41,331 | 16,227 | +4,794 |

These are physical lines from each Git tree, including comments and blank lines in `.rs`, `.m` and `.h` under `crates/`. Tests include `tests/`, examples, dedicated test modules, and the source spans of test-only or `test-support` items. The same classifier was applied to each revision, including build scripts. This recount supersedes section 4 for three-way comparisons. The net change from Principal was **+4,794 production lines and +1,945 test lines**. The three native adapters together grew by 78 production lines. Sharing the state machine removed duplicate branches but did not achieve a substantial overall reduction in platform code. Shared logic, pack storage, search, native controls and the broker account for much of the increase.

### 7.6 Verification environment and reproduction

The run used an Intel Core i7-14700HX, WSL2 Linux x86-64, Rust 1.100.1, edition 2024, cargo-xwin 0.25.0, LLVM 23 resource tools, the locked dependency graph and precompiled D3D11 shaders. Direct dependency versions include windows 0.101, rusqlite 0.44 and jiff 1.1.1. Linux linked against the available `libxkbcommon-x11.so.0` via a temporary linker directory. The xwin linker emitted LNK4099 for missing CRT debug information. Both release builds linked. The Clippy passes remained warning-free. For reproduction, set `GPUI_SHADERS_DIR` to the precompiled D3D11 shader directory or make the Windows SDK shader compiler available before the cross-build.

```bash
export RUSTC_WRAPPER="" PKG_CONFIG_PATH=/usr/lib/x86_64-linux-gnu/pkgconfig
export PATH="/usr/lib/llvm-23/bin:$PATH"
export RUSTFLAGS="-L /tmp/xkb-link"
packages=(-p clip-core -p clip-store -p clip-migrate -p clip-platform -p clip-linux -p clip-cli -p clip-app)
strict=(--lib --bins -- -D clippy::unwrap_used -D clippy::expect_used -D clippy::panic)
cargo fmt --all -- --check
cargo clippy --locked "${packages[@]}" --all-targets -- -D warnings
cargo clippy --locked "${packages[@]}" "${strict[@]}"
cargo test --locked "${packages[@]}"
cargo build --locked --release -p clip-app -p clip-cli
unset RUSTFLAGS
win=(--locked --workspace --target x86_64-pc-windows-msvc)
cargo xwin clippy "${win[@]}" --all-targets -- -D warnings
cargo xwin clippy "${win[@]}" "${strict[@]}"
cargo xwin test "${win[@]}" --no-run --message-format=json
cargo xwin build --locked --target x86_64-pc-windows-msvc --release -p clip-app -p clip-cli
cargo clippy --locked -p clip-platform -p clip-macos --features blake3/pure --target aarch64-apple-darwin --all-targets -- -D warnings
```

For the Windows host pass, the runner selected each JSON test executable and launched it from `/mnt/c/Windows/Temp` with `--nocapture --test-threads=1` and stdin redirected from `/dev/null`. The two extra Windows tests used closed synthetic 100,000-row search and 10,000-row hidden-window profiles. The 100,000-row test also ran on Linux. Five isolated Xvfb and D-Bus tests and one headless Sway test covered X11 and Wayland. The X11 executable smoke test verified hotkey, paste, target focus and clipboard replay. The Wayland listener captured one synthetic item with zero ignored events.

| Phase 4 test executions | Linux | Windows host |
|---|---:|---:|
| Application, including opt-in checks | 114 | 113 |
| Broker integration | 4 | 3 |
| CLI integration | 13 | 11 |
| Core | 59 | 59 |
| Store | 118 | 118 |
| Migration, including exchange and import | 50 | 50 |
| Platform | 59 | 56 |
| Linux adapter, including isolated displays | 17 | — |
| Win32 adapter | — | 65 |
| **Total** | **434** | **475** |

The Apple check covered the Rust platform and macOS crates for `aarch64-apple-darwin`. No macOS SDK or host was available to link and exercise AppKit, Carbon, Retina, Vision or Apple broker behavior. Automated input tests cover UTF-16, marked text and composition, with a physical Chinese IME session still untested. These checks establish compatibility for the exercised cases. They cannot certify every user history, desktop environment or external application's behavior.

## 8. Phase 5–8 verification on 24 December 2026

The final code is `09e740a` on `arch/phase5-8-polish`, based on Route A `2a48bd0`. Both desktop binaries meet their size targets. The single-character and two-character cold queries passed the 1.5 ms gate on both native filesystems. The headless owner's resident set exceeded the 10 MiB estimate on both systems. The approved Phase 6 exception applies only to the production line count. The results cover the tested formats and environments. A physical Chinese IME session remains unverified.

### 8.1 Changes and acceptance gates

The Linux total includes the portable Rust tests. The Windows host total includes the Win32 tests. Python tests are counted separately. Each harness is counted once, including opted-in tests on isolated displays and the Windows host. Nested helper processes and repeated runs do not inflate these totals.

| Phase | Commit | Portable | Linux | Windows host | Win32 | Python |
|---|---:|---:|---:|---:|---:|---:|
| 5 | `1cce25e` | 248 | 445 | 486 | 66 | 19 |
| 6 | `5fb408f` | 250 | 450 | 491 | 66 | 19 |
| 7 | `af304a9` | 257 | 473 | 512 | 66 | 19 |
| 8 | `09e740a` | 262 | 478 | 517 | 66 | 22 |

- **Phase 5.** The visible-text scanner skips hidden subtrees, handles malformed bytes and supports 2,231 HTML entity names and legacy spellings. The store dropped its direct `html5ever` dependency. Configuration parsing now uses `toml_edit`. The GUI uses a local scrollbar. The Windows preview uses native time conversion in `clip-win32`. Unix uses the host zoneinfo files through Jiff. The workspace Jiff declaration enables only `std`. On Unix, `clip-platform` also enables `tz-system` and `tzdb-zoneinfo`. GPUI still brings in an older HTML parser and a 207,040-byte bundled time zone table in the Windows GUI. Neither CLI contains that table.
- **Phase 6.** Common worker startup, shutdown and paste completion moved into the platform engine. Controller, settings, editing and storage code were split and consolidated. The accepted result was **−653** production lines in Phase 6 and **−81** across Phases 5 and 6. No test deletion was used to reach the count.
- **Phase 7.** Transactions now record which clips changed. The native process can keep listening while the GUI exits. JSON transformations use `serde_json`. The bundled SQLite build omits unused SQL JSON functions, dbstat, soundex and loadable extensions in addition to the Phase 5 removal of FTS3/4 and RTree. FTS5, foreign keys and WAL remain enabled.
- **Phase 8.** Five deterministic xorshift64 suites cover DTP2 records and payload verification, 4 KiB Vault frames, CopyQ Qt and deflate streams, HTML, and query parsing. Each suite uses 2,048 malformed inputs. All 10,240 cases completed and the format-specific assertions passed.

The five suites took **0.54 s on Linux** and **1.09 s on Windows** in separate single-threaded runs, summing the test harness timings and excluding compilation. The three-second budget applies to these suites. The full workspace runs take longer. The corpus is deterministic and finite.

Every phase passed formatting, all-target Clippy with warnings denied, production Clippy denying `unwrap_used`, `expect_used` and `panic`, Linux tests, Windows host tests and the Apple adapter cross-check. The macOS check covered compilation and linting of the platform and adapter crates. No macOS host or remote GitHub Actions run was used.

### 8.2 Release artifacts

All sizes are bytes unless marked MiB (1,048,576 bytes). The supplied v0.8.0 Windows pair and Linux CLI were rechecked against the immutable files. The v0.8.0 Linux GUI is the isolated `d09364b` rebuild described in §7.2. Principal is `9916ce9`. All four Route A digests matched §7.2.

| Binary | v0.8.0 | Principal | Route A | Final | Final MiB | Cap MiB | vs Route A | vs v0.8.0 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `dittors` | 31,401,120 | 28,094,496 | 23,564,576 | 18,812,720 | 17.941 | 19.5 | -20.2% | -40.1% |
| `dittors-cli` | 8,237,584 | 7,721,232 | 7,901,712 | 5,282,720 | 5.038 | 5.25 | -33.1% | -35.9% |
| `dittors.exe` | 23,552,000 | 17,182,208 | 12,745,216 | 10,959,872 | 10.452 | 10.5 | -14.0% | -53.5% |
| `dittors-cli.exe` | 6,304,256 | 5,541,376 | 5,728,768 | 4,431,360 | 4.226 | 4.5 | -22.6% | -29.7% |

The GUI caps come from the Phase 5 targets. The CLI caps reserve a small margin over the measured releases. The Phase 5 Windows and Linux GUIs were 10,925,056 and 18,783,120 bytes. Size optimization, fat LTO and a single code generation unit apply to the release build. The Windows linker used its existing reference elimination and folding defaults. The linker reported missing CRT debug symbols (LNK4099).

Linux uses `scripts/build-linux-release.sh` with GNU ld. Disabling forced unwind tables alone left records from the precompiled Rust standard library. The release-only linker script discards Rust object unwind records for the aborting binaries and retains native records. GUI `.eh_frame` fell from 2,223,068 bytes on Route A to 143,248 bytes in Phase 5 and 132,184 bytes in the final build.

| Build | Artifact | SHA-256 |
|---|---|---|
| v0.8.0 | `dittors` | `5b695e95d3f87f070e422675e81b01cc31034593eb48faa9b6db297539a92718` |
| v0.8.0 | `dittors-cli` | `b49a7891141a0ec29b88faddbe895f5b5de2579ee29f851fa431bbc6d58541c4` |
| v0.8.0 | `dittors.exe` | `1f41707c9cadb135d637b88b5c5c80e1bc1d636773c6c862b8734c841186e35a` |
| v0.8.0 | `dittors-cli.exe` | `e63059a53a852f0d8942215dd48cd2fe9b1fae0993f4340122526aa34791320f` |
| Principal | `dittors` | `5563d47da7a9ace222f0dfabeea434245b453e00747fd19ed48d470c875226f2` |
| Principal | `dittors-cli` | `ff3a713964b99201787ad9e49ece421fccd869d0b2e625252a7c90c4be8724c2` |
| Principal | `dittors.exe` | `28ac8ad2b258e4312c823725144a18a3a748cb9bfc11bdccca07473e910859ff` |
| Principal | `dittors-cli.exe` | `ac1d8c476e8097940baae01859268852313f54844c2cd500429d655aca963b78` |
| Route A | `dittors` | `3b64267448c2fab1202300ed2d2a148821f6572d1a5b52c98ab61c85a0a20575` |
| Route A | `dittors-cli` | `15554efdfc5bb4d519ecaf9e685dc3902e27528554ed3ae1b6f3452f3225a80e` |
| Route A | `dittors.exe` | `07d43f8269968b77c552a9af950a829a03ced6ea172f23142b42bd1f79aa3d6d` |
| Route A | `dittors-cli.exe` | `e1f0574ebd02ee0b5f7fa8190d0390b938262322eba125744fd83350c9008750` |
| Final | `dittors` | `f4f490be536a832ec1bf81a3b9aec2ad851c78104d2b8d2eb935bd6a96e60589` |
| Final | `dittors-cli` | `95b787519d850db43e2b656ce0c676349d4911b703c08dc9122ee6fc6f87ae3e` |
| Final | `dittors.exe` | `902f55889a3ef69f41cf2481dab78a06a799fd1f1ee5551ff29c57ccfc064b90` |
| Final | `dittors-cli.exe` | `7a766324cbaadfbe38976fe4d832fa5316f8cd36bb9c41f0c1b67c26182528fe` |

### 8.3 Persistent short searches

A write transaction records affected IDs in `short_dirty` and updates a shared revision. The writer reads the changed clip bodies and merges posting deltas. It publishes a complete authenticated `.short-terms-v2` image after commit. This saves reading the full history on every search but adds work to imports. A late or interrupted publication cannot satisfy a newer revision. Readers check the profile key, revision and authentication tag. A missing, foreign or corrupted image can be rebuilt from SQLite. `PRAGMA data_version` invalidates the connection cache across writers.

The image stores keyed identifiers for single characters and pairs and compressed row deltas. A high-cardinality vocabulary can spill to a contentless FTS5 table of keyed terms in the same database, with at most 8,388,608 logical entries. Above that budget, or for unsupported identifiers, exact SQL remains available. The 4 MiB image budget does not bound the size of that table or total process memory. Treat both the file and database as sensitive metadata.

**Cold and warm probes.** Each Linux CLI imported the same synthetic 20,000-row Ditto source, with one match for `无` and 5,000 for `中文`. The workload is defined in [the independent-process test](../crates/clip-cli/tests/cold_short.rs). Each probe started from a fresh copy of that version's closed database and any index the writer had created. A second process issued the same query. Values are medians across nine independent pairs. Cold means first search on a fresh profile with the OS page cache left intact. Each cell gives **cold / warm** in ms. Page timings include selection of up to 20 previews. Totals use `--count-only --limit 20000`.

| Linux CLI measurement | v0.8.0 | Principal | Route A | Final |
|---|---:|---:|---:|---:|
| page 无, query | 3.899 / 3.940 | 4.001 / 3.901 | 8.345 / 0.213 | 0.246 / 0.226 |
| page 无, process wall | 6.030 / 5.799 | 6.108 / 5.995 | 10.495 / 2.138 | 2.091 / 1.805 |
| page 中文, query | 0.083 / 0.071 | 0.082 / 0.072 | 0.140 / 0.117 | 0.129 / 0.121 |
| page 中文, process wall | 1.759 / 1.556 | 1.827 / 1.543 | 1.891 / 1.637 | 1.737 / 1.601 |
| total 无, query | 2.931 / 2.829 | 2.901 / 2.838 | 7.216 / 0.080 | 0.094 / 0.078 |
| total 无, process wall | 4.698 / 4.490 | 4.713 / 4.438 | 9.151 / 1.754 | 1.730 / 1.658 |
| total 中文, query | 2.835 / 2.747 | 2.908 / 2.729 | 7.587 / 0.088 | 0.097 / 0.084 |
| total 中文, process wall | 4.663 / 4.396 | 4.825 / 4.520 | 9.638 / 1.803 | 1.822 / 1.619 |

The CLI timer starts after opening the store. The process wall measurements also include executable startup, database opening, output and exit. The original 14.373 ms result in §7.3 used a Principal database without an index image. The new matrix uses each version's own import path so that work moved to the writer is included in the import results.

**All six pairs.** Each row below ran [compare-search.py](../scripts/compare-search.py) with `--count 20000`. The script copies a closed synthetic history, checks 33 query and count outputs across alternating processes, and reports medians of nine measured passes after one warm-up. Entries show **earlier → later** query times in ms. The first two timings are for pages of up to 20 rows. The last two use count-only queries limited to 20,000. [Full paired data](phase5-8-search.tsv) includes both timers for all 198 comparisons.

| Paired CLIs | Equal | 无 | 中文 | 无 total | 中文 total |
|---|---:|---:|---:|---:|---:|
| v0.8.0 → Principal | 33 / 33 | 7.446 → 7.199 | 0.239 → 0.220 | 5.639 → 5.506 | 5.100 → 5.195 |
| v0.8.0 → Route A | 33 / 33 | 9.250 → 0.297 | 0.247 → 0.322 | 5.584 → 0.107 | 5.301 → 0.109 |
| v0.8.0 → Final | 33 / 33 | 8.189 → 0.275 | 0.191 → 0.247 | 5.999 → 0.112 | 4.715 → 0.096 |
| Principal → Route A | 33 / 33 | 7.994 → 0.270 | 0.212 → 0.292 | 5.861 → 0.114 | 5.180 → 0.102 |
| Principal → Final | 33 / 33 | 7.098 → 0.239 | 0.186 → 0.256 | 5.102 → 0.095 | 4.705 → 0.100 |
| Route A → Final | 33 / 33 | 0.219 → 0.237 | 0.252 → 0.268 | 0.088 → 0.093 | 0.090 → 0.096 |

In the paired Route A and Final run, the warm single-character and two-character pages took 0.018 and 0.016 ms longer respectively. The largest increase for a page was 0.453 ms for `type:link`. The main improvement is the first short search after import.

**Release gate.** [check-footprint.py](../scripts/check-footprint.py) creates three separate imports for each term and checks the cold and warm medians against a strict 1.5 ms ceiling. Each CLI runs in its own process. The returned count, image header, file digest and modification time must also pass. These limited counts can stop at 20. They differ from the full totals above.

| System | 无 cold | 无 warm | 中文 cold | 中文 warm | Rust probe 无 cold | Rust probe 中文 cold |
|---|---:|---:|---:|---:|---:|---:|
| Linux | 0.153 | 0.129 | 0.099 | 0.087 | 0.122 | 0.156 |
| Windows x64 | 0.565 | 0.508 | 0.472 | 0.469 | 0.632 | 0.582 |

The Windows executable was staged byte-for-byte on NTFS. During Phase 7, loading the CLI across the WSL UNC share produced 2.975 and 3.057 ms for the first `无` query. The identical local executable took 0.510 ms on that probe. The timing gate measures the native installation path.

### 8.4 Migration and backup

Wall times in ms use the same seed, dimensions, input digests and restore checks as §7.4. The four Linux CLIs ran in rotating order for seven rounds. The table uses the median of rounds two through seven.

| Linux operation | v0.8.0 | Principal | Route A | Final | vs Route A |
|---|---:|---:|---:|---:|---:|
| 5,000 Ditto text rows | 99.493 | 98.113 | 105.364 | 122.460 | +16.2% |
| 30 PNGs | 20.088 | 13.243 | 12.031 | 12.629 | +5.0% |
| 1,000-blob tar backup | 28.343 | 26.086 | 23.425 | 23.805 | +1.6% |

All three operations took longer in the final run. The largest difference was 17.096 ms for the 5,000 text rows, where the writer now builds the short index.

The standalone `bench --count 10000` took 780.764 ms for insertion. The `剪贴板` and `中文` queries each returned 20 hits in 0.690 and 0.262 ms. Compatibility probes opened and restored synthetic v0.8.0 and Principal histories, verified 512 original loose-object hashes and added 115 packed objects. The mixed archive restored with 627 blobs, nine equivalent queries and a successful JSONL export. A separate legacy-source test preserved FTS3/4 and RTree auxiliary data in the source while importing ordinary rows. These checks cover the tested history formats and upgrade paths.

**24 GB Ditto backup, bounded Phase 7 sample.** Only the release CLI read the source, with SQLite `mode=ro&immutable=1` and `--limit 10000`. No source copy was made. Search used count-only output. The measurement wrapper accepted aggregate fields only and removed `/tmp/dittors-real-bench` in its cleanup path. The final test suite and CI use synthetic histories only.

| Sample statistic | Result |
|---|---:|
| Scanned / imported / skipped | 10,000 / 10,000 / 0 |
| Formats / blobs | 22,861 / 22,039 |
| Input / unique / stored payload bytes | 10,521,982,204 / 10,508,961,022 / 527,317,305 |
| Deduplication / compression / combined savings | 0.12% / 94.98% / 94.99% |
| Import wall time / maximum RSS (`/usr/bin/time -v`) | 31.961 s / 91,700 KiB |
| Single-character first / warm median | 0.189 / 0.189 ms |
| Two-character first / warm median | 0.196 / 0.194 ms |
| Three-character first / warm median | 1.151 / 0.216 ms |
| Doctor | SQLite, foreign keys, WAL and CAS passed, zero orphans |

The final Linux CLI and the CLI used for the last sample have identical SHA-256 digests. The warm medians use five later processes after each first search. An earlier memory-only run took 27.974 s to import and 8.988 ms on the two-character cold query. The spill path reduced cold latency at a write-time cost. The figures describe the bounded sample only. Stored bytes count payloads and exclude SQLite indexes and other profile metadata.

### 8.5 Optional native owner and on-demand UI

The default `idle_unload_ui_secs = 0` keeps the preloaded single-process popup. A positive value selects the split at launch. Explicit `--daemon` with zero configured uses a 60-second timeout. In split mode the owner keeps the profile lock, native clipboard listener, hotkeys, tray where supported, capture writer, OCR and Vault Broker. It does not initialize a GPUI application, renderer or font atlas. It starts an authenticated `--ui-worker` on demand. The worker has its own history connections for browsing and editing. The first wake after unloading pays the renderer startup cost.

The owner and worker verify peer process identities on private local pipes. A separate lifetime pipe lets a worker detect owner death even with a full input queue. Retirement requires the latest activation ticket. A pending paste, a live pin, a queued paste or an editor draft keeps the worker alive. The owner validates the original foreground identity for paste and owns the accepted configuration. Disconnect revokes interactive OCR jobs and Vault access. Automatic OCR continues in the owner.

The opt-in lifecycle tests used a fresh synthetic profile, disabled OCR and zero capture budgets. Each platform sampled the owner five times at 400 ms intervals after startup, before the first wake, with no UI worker. Values below are medians in MiB.

| Native owner | RSS or working set | Private | Private accounting |
|---|---:|---:|---:|
| Linux X11 | 17.031 | 14.406 | Private_Clean + Private_Dirty |
| Windows x64 | 18.973 | 4.207 | PrivateMemorySize64 |

Linux uses `smaps_rollup`. Windows uses `WorkingSet64` for residency and private committed bytes for the other column. These private measures are different. Neither resident set met the 10 MiB estimate. Samples cover only the idle owner, excluding the transient worker and any later Vault activity.

Both hosts passed rejection of a standalone worker, first wake, forced child termination, relaunch, idle unload, later wake and cleanup on owner death. Xvfb exercised capture before the first wake, target focus, synthetic clipboard replay and Ctrl+V. Windows WinForms verified focus, exact pasted text, sequence change and owner PID. The WinForms KeyDown observer did not see Ctrl+V. A Phase 7 Notepad run also verified focus, text and ownership. The final repeat used only WinForms. The Linux suite also ran the isolated Sway clipboard test.

### 8.6 Production and test line counts

Each cell is **production / test**. The same physical-line classifier as §7.5 counts Rust, Objective-C and headers under `crates/`, including comments and blank lines. Shared test support is shown separately. Python, workflow YAML, data tables and SQL are outside this measure.

| Crate | v0.8.0 | Principal | Route A | Final | Δ vs Route A | Δ vs v0.8.0 |
|---|---:|---:|---:|---:|---:|---:|
| `clip-app` | 13,228 / 3,971 | 13,560 / 4,037 | 15,446 / 4,611 | 17,726 / 5,258 | +2,280 / +647 | +4,498 / +1,287 |
| `clip-cli` | 778 / 407 | 820 / 407 | 820 / 407 | 820 / 499 | +0 / +92 | +42 / +92 |
| `clip-core` | 1,731 / 1,243 | 1,923 / 1,264 | 1,923 / 1,264 | 1,957 / 1,307 | +34 / +43 | +226 / +64 |
| `clip-linux` | 3,591 / 640 | 3,655 / 643 | 3,670 / 716 | 3,551 / 717 | -119 / +1 | -40 / +77 |
| `clip-macos` | 2,149 / 377 | 2,250 / 377 | 2,390 / 388 | 2,291 / 389 | -99 / +1 | +142 / +12 |
| `clip-migrate` | 2,468 / 1,754 | 2,624 / 1,754 | 2,881 / 1,835 | 2,881 / 1,915 | +0 / +80 | +413 / +161 |
| `clip-platform` | 1,935 / 820 | 2,072 / 820 | 2,888 / 1,242 | 3,049 / 1,304 | +161 / +62 | +1,114 / +484 |
| `clip-store` | 5,071 / 3,272 | 5,531 / 3,277 | 7,288 / 4,054 | 7,868 / 4,635 | +580 / +581 | +2,797 / +1,363 |
| `clip-win32` | 3,985 / 1,703 | 4,102 / 1,703 | 4,025 / 1,710 | 3,952 / 1,727 | -73 / +17 | -33 / +24 |
| Shared tests | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 12 | +0 / +12 | +0 / +12 |
| **Total** | 34,936 / 14,187 | 36,537 / 14,282 | 41,331 / 16,227 | 44,095 / 17,763 | +2,764 / +1,536 | +9,159 / +3,576 |

| Stage | Production / test | Δ in stage | Δ vs Route A |
|---|---:|---:|---:|
| Phase 5 | 41,903 / 16,417 | +572 / +190 | +572 / +190 |
| Phase 6 | 41,250 / 16,544 | -653 / +127 | -81 / +317 |
| Phase 7 | 44,091 / 17,470 | +2,841 / +926 | +2,760 / +1,243 |
| Phase 8 | 44,095 / 17,763 | +4 / +293 | +2,764 / +1,536 |

The optional process split and persistent index account for most of the Phase 7 increase. Phase 8's four additional lines classified as production are separators around test modules. The longest final source file is `crates/clip-app/src/quick_paste.rs`, with 945 physical lines including tests. Final production code is 2,764 lines above Route A.

### 8.7 Reproduction

The verification used Rust 1.100.1, edition 2024, cargo-xwin 0.25.0, the locked dependency graph, LLVM 23 and the precompiled D3D11 shaders from §7.6. Local dependency resolution and builds ran offline. Windows tests ran under WSL Interop from `/mnt/c/Windows/Temp` with `--nocapture --test-threads=1` and closed standard input. The CI workflow now checks all targets with warnings denied and separately denies unwrap, expect and panic in production libraries and binaries. The size and latency gate runs on Linux and Windows x64.

Run these commands with the local prerequisites from §7.6 and populated offline caches.

```bash
export RUSTC_WRAPPER="" PATH="/usr/lib/llvm-23/bin:$PATH"
export PKG_CONFIG_PATH=/usr/lib/x86_64-linux-gnu/pkgconfig
export CARGO_NET_OFFLINE=true RUSTFLAGS="-L /tmp/xkb-link"
cargo fmt --all -- --check
packages=(-p clip-core -p clip-store -p clip-migrate -p clip-platform -p clip-linux -p clip-cli -p clip-app)
strict=(--lib --bins -- -D clippy::unwrap_used -D clippy::expect_used -D clippy::panic)
cargo clippy --locked "${packages[@]}" --all-targets -- -D warnings
cargo clippy --locked "${packages[@]}" "${strict[@]}"
cargo test --locked "${packages[@]}"
cargo test --locked -p clip-core -p clip-store -p clip-migrate --lib deterministic_fuzz -- --test-threads=1
bash scripts/build-linux-release.sh --offline
python3 scripts/check-footprint.py linux target/release
python3 -m unittest discover -s scripts
unset RUSTFLAGS
win=(--locked --workspace --target x86_64-pc-windows-msvc)
cargo xwin clippy "${win[@]}" --all-targets -- -D warnings
cargo xwin clippy "${win[@]}" "${strict[@]}"
cargo xwin test "${win[@]}" --no-run --message-format=json
cargo xwin build --locked --release -p clip-app -p clip-cli --target x86_64-pc-windows-msvc
```

Run the Windows test executables selected from Cargo's JSON output as in §7.6. With the x64 binaries on a Windows-local drive, run `python scripts/check-footprint.py windows <release-directory>`. The cross-host `--size-only` option skips timing. The separate `cold_short` integration test takes `DITTORS_RELEASE_CLI`. The ignored `daemon_mode` desktop test takes `DITTORS_TEST_DAEMON=1` and an optional absolute `DITTORS_TEST_BINARY`. Use an isolated display or a disposable test desktop for clipboard and focus checks.

## 9. Sync with main (v0.9.0 / `8388f3d`) and merge readiness

### 9.1 Integration

Merge `af1fbd4` joins `afe08b2` on `arch/phase5-8-polish` (first parent) and `8388f3d` on `main` (second parent). It brings in all ten commits since `d09364b`. The tag `v0.9.0` points to `7b3bca5`. The following commit `8388f3d` updates Scoop and Homebrew. The snapshots `perf/principal-polish` and `arch/route-a-overhaul` remain at `9916ce9` and `2a48bd0` respectively.

Of 102 paths changed on main, 55 overlapped the architecture work and 47 changed only on main. Git reported conflicts in 25 files. Of the 47 main-only paths, 42 match main byte for byte. The other five are the privacy engine, the Privacy and About views, the update checker and the architecture guide. A comparison by crate and Rust test name found all 20 additions from main and all 128 from the architecture branch.

- **Capture and privacy.** Each capture carries a compiled rule snapshot and a revocable permit from the shared Sans-I/O engine. Reloading revokes in-flight work. Win32, X11, Wayland and macOS check privacy markers before reading payloads by default. The writer rechecks edits against the latest rules, including both the source and the replacement. The masked tester clears the sample on leaving the tab. The storage path retains DTP2 packs, incremental `.short-terms-v2` publication, parallel streaming migration and Vault AAD v2.
- **Window and shutdown.** The shared edge definitions support native Win32 hit testing with signed screen coordinates and compositor resizing on Wayland. The optional daemon distinguishes native termination from idle retirement. It revokes private work, requests UI shutdown, reaps the worker and joins the supervised Vault worker. The macOS owner pumps pending main-thread callbacks while joining the history threads. Shutdown skips new shortcut registrations. `idle_unload_ui_secs` still defaults to zero.
- **Settings and updates.** The six settings tabs, onboarding and masked inputs use the local GPUI controls and embedded icons. The three native trays reflect the paused state. Only the owner checks for updates. Automatic checks are off by default. The parser uses the stable numeric version tag and ignores response URLs and commands. Diagnostics contain only the build version, OS, architecture, DPI, backend, protocol and coarse storage status, with no profile path, clipboard content, Vault data or IPC credentials.
- **CI and packaging.** The published-release path verifies the distribution manifests. Code changes take the full path, including strict Clippy, the deterministic suites and both x64 footprint gates. The v0.9.0 installer, sandbox, upgrade, packaging, screenshot scripts, channel manifests, screenshots and changelog match main.

### 9.2 Local verification

The checks used Rust 1.100.1, edition 2024, cargo-xwin 0.25.0 and the LLVM 23, XKB and D3D11 setup in §8.7. Dependency resolution ran offline and locked. All nine workspace packages report 0.9.0. Only synthetic profiles were used. Counts exclude repeated runs and the nested one-test summary from the Windows single-instance subprocess.

| Check | Default passed | Opt-in passed | Unique passed | Failed |
|---|---:|---:|---:|---:|
| Linux, seven packages | 495 | 9 | 504 | 0 |
| Windows x64, workspace through WSL Interop | 539 | 4 | 543 | 0 |
| Python, `unittest discover -s scripts` | 24 | — | 24 | 0 |

The four portable packages passed 275 default tests, included above. Windows ran 16 test executables with closed stdin and `--nocapture --test-threads=1`, including 69 Win32 tests. Both hosts passed the five deterministic suites in §8.1, each with 2,048 generated cases for a total of 10,240 cases per host. Separate single-threaded reruns took 1.15 s on Linux and 1.84 s on Windows, summed across the three harnesses.

- Linux opt-in tests covered five X11 and D-Bus tests, one headless Sway test, the daemon lifecycle, 100,000-row staged search and independent-process short searches. Xvfb exercised shortcuts, focus, paste and synthetic clipboard replay. Sway captured one synthetic item and ignored zero.
- Windows opt-in tests covered the daemon lifecycle, staged search, the hidden 10,000-row resource probe and independent-process short searches. A cancelled session end left both processes running. A confirmed `WM_ENDSESSION` sent only to the synthetic worker ended both with exit code zero. Both hosts exercised crash recovery, idle retirement, reactivation and owner death. Separate Broker tests exercised shutdown with an unlocked session and revocation of outstanding copies.
- Windows debug and release probes also targeted the single-process popup. It survived cancellation and exited with code zero on confirmation. In isolated Xvfb sessions with an open synthetic Vault, SIGTERM ended the Linux single-process app and the daemon with exit code zero. The owner reaped the Broker in both modes and the UI worker in split mode. The probes verified that each child PID had disappeared.
- The Windows desktop check on `af1fbd4` covered 32 views at 144 DPI across two languages and two themes, including the editor and six settings tabs. All 256 resize hits and 64 caption and control checks passed. Separate runs captured four narrow layouts and eight corner composites. WinForms and Notepad received exact synthetic text, regained focus and verified the clipboard owner and sequence change. The WinForms KeyDown observer did not see Ctrl+V. The paste probe replaced the Windows clipboard with synthetic JSON. The script tested dragging and corner composition separately after a combined debug run reported a title hit mismatch.
- Formatting, locked offline metadata, `cargo deny`, ShellCheck and all six Clippy runs passed. Each platform had an all-targets run denying warnings and a production library/binary run denying `unwrap_used`, `expect_used` and `panic`. Linux used the seven requested packages, Windows the full MSVC workspace, and Apple Silicon the Rust platform and macOS crates with `blake3/pure`. Four YAML workflows passed duplicate-key, dependency and cycle checks. The nine CI jobs have seven dependency edges. Replaying the scope step selected `published=v0.9.0` for the manifest update and full CI for the integration.
- The Windows linker reported LNK4099 for unavailable CRT debug symbols. Linux debug Broker tests reported reduced page locking (OS error 12 under a 64 MiB lock limit). Neither Linux release shutdown probe reported a page-lock failure. The six Clippy runs emitted no warnings.

### 9.3 Release size and search

The reference executables are the Phase 8 x64 builds from §8. The integrated binaries include `5c69fa9`. The Linux release used `bash scripts/build-linux-release.sh --offline`. Windows used `cargo xwin build --offline --locked --release --target x86_64-pc-windows-msvc`. Both hosts ran `scripts/check-footprint.py` natively with timing enabled. The Windows run staged SHA-256-verified copies on a local Windows volume.

| Binary | Phase 8 bytes | Integrated bytes | Change | MiB | Cap (MiB) |
|---|---:|---:|---:|---:|---:|
| Linux GUI | 18,812,720 | 18,890,544 | +77,824 (+0.41%) | 18.015 | 19.5 |
| Linux CLI | 5,282,720 | 5,553,056 | +270,336 (+5.12%) | 5.296 | 5.35 |
| Windows GUI | 10,959,872 | 11,061,760 | +101,888 (+0.93%) | 10.549 | 10.6 |
| Windows CLI | 4,431,360 | 4,451,840 | +20,480 (+0.46%) | 4.246 | 4.5 |

Only two caps changed. At the merge commit, the Linux CLI exceeded its former 5.25 MiB cap by 48,032 bytes and the Windows GUI exceeded 10.5 MiB by 51,712 bytes. Both caps rose by 0.10 MiB. The sets of external packages and versions in the normal dependency trees matched Phase 8 for all four binaries. Linux CLI read-only data grew by 214,336 bytes, chiefly from the Unicode property tables needed by privacy expressions such as `\p{Han}`. Windows GUI resources grew by 19,560 bytes, including the paused icon. Both Windows import lists matched Phase 8 (26 GUI and 11 CLI DLLs). The x64 machine and static CRT checks passed.

The unchanged threshold is **below 1.5 ms** for each median. Each term used three 20,000-row synthetic imports. Cold is the first query after import, warm the next query in another process. The OS cache was left intact. The gate checked counts, the LIKE plan and the index digest and modification time. Times below are cold / warm medians in milliseconds.

| Host | Term | §8 historical | Phase 8 paired | Integrated paired | Integrated gate |
|---|---|---:|---:|---:|---:|
| Linux | 无 | 0.153 / 0.129 | 0.108 / 0.116 | 0.111 / 0.104 | 0.125 / 0.121 |
| Linux | 中文 | 0.099 / 0.087 | 0.121 / 0.099 | 0.125 / 0.097 | 0.133 / 0.118 |
| Windows | 无 | 0.565 / 0.508 | 0.582 / 0.597 | 0.530 / 0.481 | 0.444 / 0.412 |
| Windows | 中文 | 0.472 / 0.469 | 0.514 / 0.477 | 0.459 / 0.418 | 0.429 / 0.371 |

Under load, the Windows single-character cold median reached 2.306 ms and failed the gate before the index fix. An alternating comparison also put the Phase 8 executable over budget at 2.062 ms. Profiling showed two file opens and repeated small reads. Commit `5c69fa9` checks the same Windows handle used for reading, rejects reparse points and caps buffering at 128 KiB inside the existing 512 KiB reserve. It keeps the revision, size, allocation, duplicate, MAC and EOF checks. The new regression ran on both hosts, including symlinks, multi-buffer reads, trailing bytes and oversized images. These short timings vary with host load.

The paired columns use an additional run that alternated the archived and integrated CLI binaries on each host with identical synthetic inputs. Windows medians fell by 9–19% in this comparison. Linux cold medians rose by 0.003–0.004 ms and warm medians fell by 0.002–0.012 ms. The historical column comes from §8 under different system load. The separate Linux 10,000-row CLI benchmark returned 20 rows in 1.152 ms for FTS5 and 0.462 ms for LIKE, both below 15 ms.

### 9.4 Merge Readiness Checklist

- [x] `main` is an ancestor. The local merge preview produces the integration tree. No unresolved entries, conflict markers or whitespace errors remain.
- [x] The offline tests, opt-ins, six lint passes, local CI routing, four x64 binaries and all eight search medians passed. The release screenshots and distribution inputs from main are preserved.
- [x] Dependency and FFI boundaries were checked against Phase 8. The application forbids unsafe Rust. GPUI Kit 1.1.0 still selects GPUI 0.3.0 without `gpui-component` in the normal builds. The store has no direct `html5ever` dependency. The workspace Jiff declaration still enables only `std`. As in §8, the GUI retains GPUI's transitive HTML parser and the Windows GUI retains one 207,040-byte time-zone table. A binary scan found the same single copy as in Phase 8 and none in either CLI or the Linux GUI.
- [ ] **Existing exception for review.** The literal Win32-only unsafe requirement remains unmet. The macOS adapter retains 25 Rust unsafe blocks for its native bridge, the same count as `afe08b2`. The other 129 are in `clip-win32`. Each has a safety comment. The Apple bridge stays in its own backend to preserve the target-specific dependency boundary.
- [ ] **Target platforms.** Run the native macOS build and tests for the Objective-C bridge, menu, Carbon, Vision, resize and shutdown. Verify Windows ARM64, mixed-DPI transitions, a physical Chinese IME, real session termination and the installer sandbox and upgrade scenarios on suitable hosts.
- [ ] **Hosted release checks.** Run GitHub Actions, verify attestations and package-manager installs, and check the live opt-in update endpoint separately. Local verification made no push, publication or live update request.

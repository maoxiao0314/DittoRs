# Efficiency review · 23 December 2026

The comparison starts at `6bbd4ca`, a snapshot including the pending startup, dependency and footprint work. The code under test ends at `8663e13`. Both builds used Rust 1.100.1 and the same release settings on a Core i7-14700HX. Search, storage and memory measurements used WSL2 on ext4. Windows binaries targeted x86-64 MSVC. Every profile and source database was synthetic.

The largest gain is in loading a few assigned hotkeys from a large history. Storage savings depend on how many records have a single, exactly reproducible Unicode payload. The measurements do not establish a 1,000-fold improvement for the application as a whole.

## Migration and storage

Use the [offline Ditto generator](TESTING.md#test-a-ditto-import) with `range(10000)` and no parent index. Run `import-ditto` with limits of 1,000 and 10,000 against a fresh destination for each trial. Alternate the build order, discard the first pair and take the median of the next three pairs. Wall time covers the Linux CLI process and its GNU time wrapper. Peak RSS comes from `/usr/bin/time -f %M`. Sum the lengths and allocated blocks (`st_blocks * 512`) of regular files after exit. Directory overhead is excluded.

| Measurement | Snapshot | Candidate |
| --- | ---: | ---: |
| First 1,000 clips, wall time | 197.39 ms | 47.01 ms |
| All 10,000 clips, wall time | 1,992.04 ms | 385.84 ms |
| Peak RSS at 10,000 | 24,828 KiB | 19,160 KiB |
| Logical file sizes | 14,611,712 B | 9,293,824 B |
| Allocated file blocks | 55,283,712 B | 9,293,824 B |
| Regular files | 10,001 | 1 |

A separate Windows 11 x64 run used the same source in the local Windows temporary directory and fresh destinations. The CLI's own `elapsed_ms` for the first 1,000 entries fell from 2,302.022 ms to 64.635 ms (35.6×). This excludes process startup. The file count fell from 1,001 to one, and logical file lengths from 1,577,288 to 1,060,864 bytes. Both builds recognized all 1,000 entries on retry and preserved the source hash.

On Linux, each repeat import recognized every existing clip. Both source hash and modification time stayed unchanged. Both restored profiles passed `doctor`, exported two groups and 10,000 formats, and produced byte-identical JSONL manifests and 10,000 identical assets. The manifest SHA-256 was `23755e239bd817ee8f79a56b0343dc044f6f9193f30860b8ddc0fd21168bef8f`.

A different title, extra terminator, nonstandard format metadata, a second representation or a truncated body keeps the original bytes in the content-addressed store. Existing histories remain in place. Savings for images, rich text and long documents depend on compression and deduplication.

## Search and maintenance

Run the [paired search command](PERFORMANCE.md#compare-two-windows-builds) on a 100,000-row history. All 20 outputs matched after excluding the timer. A further 192 comparisons covered 16 filter combinations, six offset and limit pairs, and both ranked and count-only output. They included pages ending at 512 and 513 and offsets past the last row.

| Query, 20 rows unless specified | Snapshot query ms | Candidate query ms | Snapshot wall ms | Candidate wall ms |
| --- | ---: | ---: | ---: | ---: |
| `app:code 中文` | 27.093 | 6.585 | 30.803 | 9.052 |
| `type:text 剪贴板` | 22.935 | 4.247 | 26.517 | 6.699 |
| `keep:true`, no protected clips | 28.065 | 0.045 | 31.300 | 2.079 |
| All rows, count up to 100,000 | 4.400 | 2.188 | 6.699 | 4.531 |
| `剪贴板` | 4.415 | 4.433 | 6.924 | 7.086 |
| `中文` | 0.349 | 0.336 | 2.934 | 2.975 |
| `file:模块1 ocr:无` | 2.166 | 2.325 | 4.276 | 4.540 |
| `type:img 剪贴板` | 19.140 | 19.423 | 22.479 | 22.869 |

The filtered shortcut pays for a short selectivity probe and sometimes falls back to a full match scan. The two empty combinations above were slower. The probe cannot remove a result. [Ranking tests](../crates/clip-store/src/search.rs) cover pinned items, reversed import order and a partial first page.

For the in-process measurements, open separate copies of the generated history with `Store::open`. Assign three hotkeys at IDs 1, 50,000 and 99,999. Warm up each operation once, then time 21 calls with `Instant` and assert three returned bindings or zero deletions. Repeat in three paired runs with alternating order. The table reports the median of the three medians. These measurements exclude opening the store, installing indexes, registering shortcuts in Windows and updating the UI.

| Store operation | Snapshot | Candidate |
| --- | ---: | ---: |
| `hotkeys()` | 9,048.307 µs | 1.712 µs |
| `prune(0, 30, 0)` | 20,611.278 µs | 37.792 µs |
| `prune(100000, 0, 0)` | 33,646.722 µs | 33.837 µs |
| `prune(100000, 30, 0)` | 59,017.368 µs | 64.194 µs |

The partial index on assigned hotkeys made this lookup about 5,285 times faster. Creation-time seeks excel when nothing has expired. A large population of old pins can make that walk more expensive. The first open builds the missing indexes and subsequent writes maintain them.

## Privacy checks and preview

A release test cycled each of `普通中文测试`, `ordinary 普通文字 `, `ordinary words ` and `words\0` to 4,000,000 UTF-16 units, then encoded them little endian. Within each process, time four calls to `sensitive_wide(&data, false)`, assert that each returns `None`, drop the first timing and take the median. This includes decoding, detection and clearing temporary storage. Input construction is excluded.

| Input | Snapshot | Candidate |
| --- | ---: | ---: |
| Chinese | 9,150.11 ms | 117.16 ms |
| Mixed | 4,222.23 ms | 98.93 ms |
| ASCII | 163.95 ms | 75.00 ms |

Short NUL-separated segments showed no consistent improvement. The Chinese sample used roughly the same peak memory in both runs. These timings cover a single detector on a large buffer. They do not measure clipboard latency.

Preview keeps the original JSON if indentation exceeds 1 MiB. The regression input expanded from 16,161 to 1,317,121 bytes before the fix. Explicit paste transformations retain their existing output. Closing or replacing a preview invalidates queued requests. A decode already in progress can finish before its result is discarded.

## Build size and architecture

| Windows x64 release artifact | Snapshot bytes | Candidate bytes |
| --- | ---: | ---: |
| Desktop | 23,283,200 | 23,260,672 |
| CLI | 6,173,696 | 6,179,328 |
| Portable ZIP | 12,041,091 | 12,036,193 |

The six-crate split keeps the storage engine and policy testable on Linux and isolates Win32 handles from GPUI. The measurements support keeping a single transactional writer, short reader snapshots and SQLite FTS5. A second search service would add a second index lifecycle and a synchronization problem. Storing every payload in SQLite would increase WAL traffic for large images. Verifying exact reconstruction in the store lets small imports omit redundant files while retaining streaming for large items.

Text preference, built-in application rules and import accounting now have one implementation each. The 95 tracked Rust files under `crates` went from 34,524 lines to 34,915, including tests, comments and blanks. The half-size target was missed. The new regression cases and integrity checks remain in the tree.

### Checks on this revision

The native Linux suite passed 187 tests. The Windows x64 suite passed 332, including the same portable suites and the hidden GPUI window. A Win32 subprocess also printed its own nested result. The counts include that case once. The following commands were run in WSL2.

```bash
cargo fmt --all -- --check
cargo test -p clip-core -p clip-store -p clip-migrate -p clip-cli
cargo clippy --locked -p clip-core -p clip-store -p clip-migrate -p clip-cli --all-targets -- -D warnings
cargo xwin clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings
cargo xwin clippy --workspace --target x86_64-pc-windows-msvc -- -D clippy::unwrap_used -D clippy::expect_used -D clippy::panic
cargo xwin test --workspace --target x86_64-pc-windows-msvc
cargo xwin build --release --workspace --target x86_64-pc-windows-msvc
cargo deny --locked check
python3 -m unittest discover -s scripts
```

The WSL cross-build used LLVM 23, the Windows SDK 10.0.26100.0 shader compiler and the 16 compiled shaders for the locked GPUI renderer via `GPUI_SHADERS_DIR`. Windows tests used WSL Interop. The linker reported LNK4099 for missing debug symbols in the static MSVC runtime. Both release binaries passed x64 PE header and runtime import checks. Eleven Python tests passed and the local ZIP passed both checksum and archive validation.

The automated checks cover the Windows 11 x64 hidden popup, readers and writers, imports, backups and scripted packaging. They do not establish long-run GUI memory use, actual clipboard and foreground focus behavior, all display scales, ARM64 or Windows 10 behavior. The 25 GB personal database was excluded. Profiles already using version 1 keep their previously indexed bodies. A future rebuild of those bodies would need an explicit migration cost and recovery plan.

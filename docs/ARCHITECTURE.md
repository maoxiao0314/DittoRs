# Architecture

See the [interaction design](INTERACTION_ARCHITECTURE.zh-CN.md) and [implementation results](INTERACTION_RESULTS.zh-CN.md) for latency, memory costs and remaining desktop checks. Both reports are in Chinese.

DittoRs has two entry points. The Windows app keeps a hidden GPUI Kit window ready for the next shortcut. The CLI can import, query, verify and back up profiles without a desktop. Live capture, paste, hotkey and OCR operations belong to Windows.

| Crate | Responsibility |
| --- | --- |
| [clip-core](../crates/clip-core/src/lib.rs) | Clip and group models, capture policy, credential detection, queries, transforms and FIFO semantics |
| [clip-store](../crates/clip-store/src/lib.rs) | SQLite, content-addressed blobs, search, vault, backup and profile selection |
| [clip-migrate](../crates/clip-migrate/src/lib.rs) | Read-only history adapters, JSONL exchange and batch coordination |
| [clip-win32](../crates/clip-win32/src/lib.rs) | Window messages, clipboard handles, foreground tracking, DPI, global shortcuts, tray, startup and WinRT OCR |
| [clip-app](../crates/clip-app/src/main.rs) | `dittors.exe`, search UI, previews, desktop pins, settings and background jobs |
| [clip-cli](../crates/clip-cli/src/main.rs) | `dittors-cli.exe`, scripted history operations and host diagnostics |

Keep dependencies directed toward the domain model. The store and Windows bridge depend on core. The importer writes through the store. The app and CLI coordinate these services. Only the Windows bridge contains unsafe Rust.

The [app build script](../crates/clip-app/build.rs) embeds the [icon](../assets/dittors.svg) and takes the executable version from Cargo. GPUI supplies the single application manifest with PerMonitorV2 enabled. The Windows release check extracts it from the packaged executable and validates the DPI declaration and file metadata.

## Interface language

[Locale](../crates/clip-core/src/i18n.rs) preserves the user's preference. The Windows bridge resolves `auto` from the user's UI language. The app applies the resolved language to GPUI components and the tray, then refreshes open windows. The `messages!` macro requires both translations and checks named arguments at compile time. Keep user text, format names and query syntax intact. Represent generated clip labels by type and dimensions until rendering.

## Settings and shortcuts

The Windows [configuration schema](../crates/clip-win32/src/config.rs) owns defaults, process normalization, validation and TOML field names. The [shortcut table](../crates/clip-win32/src/keymap.rs) defines each action once, including its default binding and both labels. The popup resolves commands through this table. The Windows listener owns global registrations and checks per-clip bindings before changing them.

The [watcher](../crates/clip-app/src/config.rs) serializes disk events and UI requests. It keeps the exact accepted file text separate from the active configuration. The [TOML editor](../crates/clip-app/src/preferences.rs) stages a comment-preserving edit, validates the candidate and checks registrations before publication. If the source changed or publication fails, it restores the previous runtime configuration. A reload invalidates open [form drafts](../crates/clip-app/src/quick_paste/settings.rs). [Profile operations](../crates/clip-app/src/settings.rs) own startup, export and restore.

## From capture to paste

Before opening a profile or registering listeners and shortcuts, the app claims a session-local named mutex keyed by the BLAKE3 hash of the lowercase canonical data directory. A second launch signals the owner's auto-reset event and exits. The event exists before the mutex so a wake during startup survives until the pump starts. Waking never changes the capture gate.

1. The message thread schedules work on clipboard updates. The reader checks the owner, sequence and privacy markers under the lock before taking a bounded snapshot. The [worker](../crates/clip-win32/src/worker.rs) classifies accepted snapshots in order. Count and byte limits apply across handoffs. At capacity, the reader reports gaps through a coalesced notice and keeps serving control commands. See [Windows edge cases](WINDOWS_PITFALLS.md).
2. Sensitive text takes the configured private path. Private overflow cannot fall back to ordinary history. The [capture stage](../crates/clip-store/src/capture.rs) prepares regular content before the one [writer](../crates/clip-app/src/history.rs) resolves duplicates and commits in order. A separate [search reader](../crates/clip-app/src/history/search.rs) sends the first page before a potentially expensive count. Each reply carries a request version.
3. The popup owns selection and command routing across [six rendering regions](../DESIGN.md#render-and-resource-ownership). Rows carry summaries, precomputed match spans and content identities. Preview and [OCR](../crates/clip-app/src/media/recognition.rs) share a decode limit. Paste, preview and OCR each open their own read connection on demand and close it after an idle interval. Search keeps its connection so version comparisons stay valid. The OCR worker transfers ownership of the frame to [WinRT preparation](../crates/clip-win32/src/ocr.rs), which releases RGBA storage before creating the native grayscale copies. Before publishing OCR text the app rechecks policy and the writer verifies the format actually decoded and the previous OCR value. SQLite triggers update search.
4. An [operation](../crates/clip-app/src/operation.rs) owns loading, writing and cancellation. The [loader](../crates/clip-app/src/history/replay.rs) waits for relevant pending edits, reads selected content through a dedicated connection and verifies [replay identities](../crates/clip-store/src/replay.rs) in order. Requests for the latest clip first pass through capture ordering. The Windows bridge checks the target, clipboard sequence and cancellation before replacing contents. Copy ends after writing. Paste also coordinates hiding and restoring focus. FIFO advances only on success.

## Storage and search

The [schema](../crates/clip-store/src/schema.sql) and [connection settings](../crates/clip-store/src/pragmas.sql) define the on-disk contract. `history.db` uses WAL. A clip can have many named formats. Replaying a custom format resolves its registered name on the current machine. A file-drop payload stores file paths, so backing up a clip does not back up the files it refers to.

Live captures use a separate BLAKE3 fingerprint over normalized UTF-16, decoded RGBA with dimensions and any nonempty text caption, or a sorted file list. Unrecognized data falls back to exact identity. Only consecutive matches from the same application within two seconds of the first write can add formats. A missing owner shortens that window to 500 ms. The latest snapshot takes priority, and earlier formats share the remaining uncompressed byte budget. An intervening clip or a later copy starts a fresh format set on the same row. The writer can adopt an exact match from older history without fingerprinting the whole database. Imported entries keep their own identities.

BLAKE3 over the original bytes identifies a blob. An object lives under `blobs/aa/bb/` using the first four hex digits of its digest. PNG files keep their original bytes when Zstd would not reduce their size. Other formats use Zstd by default. Eligible bitmaps use WebP only when it saves space and an exact round trip succeeds. Formats, thumbnails and oversized import fields share reference counts. `doctor` verifies references, sizes and decoded hashes. `gc` reclaims unreferenced objects and orphan files.

The [schema upgrade](../crates/clip-store/src/index.rs) runs once inside an immediate transaction. Version 1 assigns a compact integer ID to each import source and keeps the original source name and row IDs for resume. Existing attachments stay in place. A successful import or idle writer attempts a nonblocking WAL checkpoint. An active snapshot can defer truncation.

For imports with exactly one canonical CF_UNICODETEXT payload of up to 4 KiB, the complete summary can stand in for the bytes. The importer verifies the entire round trip, including terminator, format ID and priority. The BLAKE3 digest in `content_hash` is binary for these inline rows and hexadecimal for CAS rows. Reads and backup checks verify the reconstructed length and digest. A different title, extra NUL, nonstandard format or truncated body keeps the original payload in CAS.

The list summary is capped at 2,000 characters. The [text index](../crates/clip-store/src/index.rs) covers the first 131,072 Unicode characters of ordinary text. A short body already present in the summary needs no second copy. A distinct title remains searchable alongside the body. Upgrades from versions without extended bodies read bounded text prefixes from CAS and rebuild FTS5. A missing or unreadable text object suppresses that row’s search body during the upgrade. `doctor` still checks the original object. Version 1 profiles keep existing indexed text. New profiles use the external content table without document sizes because search orders by history metadata. Existing external indexes remain valid. Private captures and vault contents stay outside this index.

FTS5 also indexes OCR text, file paths, notes, aliases and source applications. [Search](../crates/clip-store/src/search.rs) routes individual terms of at least three characters to the trigram index. Shorter terms use escaped `LIKE` predicates, including within mixed queries. Group, type, retention and pin filters narrow results. Link and code filters use the shared Rust classifiers as deterministic SQLite functions before counting or paginating. Pinned weight, last use and ID give rows a stable order.

[Text edits and retention](../crates/clip-store/src/maintenance.rs) run on the history writer. An in-place edit replaces the paste formats and indexed text in one transaction. The editor rejects detected secrets on both read and save. Count and age limits use creation time, with ID as the tie-breaker. The application checks at startup, after import, after changes and every 15 minutes. Pins and protected clips do not count toward the limit. A fast count of all rows lets the writer skip sorting when the total already fits. Age checks seek the creation-time index. On opening a profile, SQLite creates any missing indexes for creation time, assigned shortcuts and protected entries. Readers and backups hold shared file locks while they need blob contents. Collection defers deletion when an exclusive lock is unavailable.

## Design decisions and limits

The six crates separate Windows handle ownership, rendering, data access and portable policy. The CLI and desktop use the same store, so a synthetic profile can exercise search and migration without a desktop. This also keeps SQL and format preferences out of GPUI and preserves the existing database format.

| Decision | Reason and trade-off |
| --- | --- |
| Short WAL reads | Probe 97 rows to deliver 96. A short result gives an exact count immediately. Otherwise a separate interruptible count uses the same connection and checks `data_version`. After two invalidations, fetch the first page and count together in one snapshot. Stale ranges cannot initiate paste. Replay holds a shared file lease through blob consumption and releases the read transaction before decompressing external objects. |
| Bounded UI work | New searches interrupt stale reads. The popup keeps five 96-row pages, including the first and the selected page, and limits speculative page requests. Controls can still request selected rows directly. |
| Choose the query by workload | For FTS pages ending at or before row 512, probe for at least 1,024 matches. With additional predicates, sample up to 16 matches at that point to estimate selectivity. Scope, group, pin and retention filters use the regular plan. The shortcut requires enough qualifying entries among the first 2,048 rows in display order to fill the entire requested page including its offset. Otherwise use the complete match set. The sample only affects plan selection. Counts skip ranking and preview decoding. See [measurements](PERFORMANCE.md). |
| Decode on demand | Plain text prefers Unicode, ANSI, then OEM. Full-format fallback preserves images, files and clips without plain text. Multi-paste consumes one source at a time. The payload and transform checks enforce a 512 MiB limit and reject excessive expansion before clipboard replacement. This limit does not cover the entire process. |
| Sparse text previews | The preview stores one byte position per 128 visual rows. Locating the first visible row may walk 127 preceding rows. Subsequent visible rows share an iterator. The complete text remains available and still costs memory. |

## Import, exchange and profile restore

- **Ditto import** merges history. The [source reader](../crates/clip-migrate/src/source.rs) rejects output aliases and a nonempty WAL before opening an offline snapshot with read-only, immutable SQLite flags. It discovers historical columns, restores groups and reads the newest clips first. A [preparation worker](../crates/clip-store/src/import/prepare.rs) checks existing mappings before fetching formats. It prepares the next batch while the single writer commits the current one. Each regular batch holds up to 500 entries or 8 MiB of pending data. A larger item travels alone. The reader chooses an unshadowed SQLite row ID alias for incremental blob access. A single complete Unicode representation can use the store’s verified inline path. Large fields and additional representations stream into the store. A damaged clip can be skipped as a unit. A destination failure rolls back the current batch. Source path, length and modification time identify the snapshot for retries. A retry still reports progress for pages with no work. It only opens a write transaction for pending records or unresolved group links. The group check starts from groups to avoid scanning imported clips. Retries can repair missing or truncated objects only when source bytes match the stored digest. Run `doctor` to detect same-size corruption. The app services foreground jobs while awaiting a batch and between commits.
- **[Other imports](MIGRATION.md)** use the same writer. CopyQ streams records from archives or ordered export files. EcoPaste and ClipboardX use the same immutable SQLite opener as Ditto. The [batch writer](../crates/clip-migrate/src/intake.rs) checkpoints after 500 records or about 8 MiB of pending data. A single larger clip stays intact. Item failures are counted separately from schema errors.
- **JSONL export** uses one read transaction on ordinary history and holds a GC lease while reading formats. The manifest is published last. The writer excludes the vault, filters detected credentials and shares each original payload by digest.

- **DittoRs restore** reconstructs a separate profile. The [archive writer](../crates/clip-store/src/backup.rs) takes online SQLite snapshots and includes configuration, referenced blobs and any encrypted vault. Restore accepts a restricted set of paths, checks the archive digest and audits the staged store. A checksum detects corruption but cannot establish who created an archive. The app validates configuration, waits for the previous process to exit and atomically publishes a `.active-profile` pointer to a `restored-*` directory. The old profile stays on disk. The CLI restores directly to a new or empty directory.

If a Ditto snapshot lacks an index starting with `Data.lParentID`, the first new clip triggers one scan to build a temporary mapping of parent IDs to row IDs. SQLite may spill it to disk. A small sample can still require a full pass over that table. The source stays read-only. A pending rollback journal also blocks import until the source application can finish recovery.

Export prunes zero-reference blob rows from the temporary snapshot with foreign keys enabled. This leaves the live database and pending garbage collection alone. Omitting unreferenced payload files is separate from securely erasing old SQLite pages or the original profile.

## Private data

`skip` drops detected credentials. `ephemeral` retains them in memory until expiry. `vault` writes sealed entries to `vault.db` after initialization. Argon2id derives a key from the passphrase. The vault uses XChaCha20-Poly1305 and a public key for capture while locked. Locking clears session keys. It cannot recall data already copied to Windows or another application.

Classification can miss secrets. Imported clips, existing history and captured image bytes remain outside the vault. OCR runs after image storage, so rejecting a sensitive OCR result does not protect the original screenshot. Pause capture before handling private screens.

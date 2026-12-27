# Architecture

DittoRs has two entry points. `dittors` builds a native window with GPUI Kit and its own [input and scrolling controls](../crates/clip-app/src/ui/mod.rs). `dittors-cli` can import, query, verify and back up profiles without a desktop. Both use the same history format. The [benchmarks](BENCHMARKS.md) distinguish desktop measurements from [storage and query tests](benchmarks/v0.11.0.md).

| Crate | Direct workspace dependencies | Responsibility |
| --- | --- | --- |
| [clip-core](../crates/clip-core/src/lib.rs) | None | Clip and group models, capture policy, credential detection, queries, transforms and FIFO semantics |
| [clip-store](../crates/clip-store/src/lib.rs) | clip-core | SQLite, content-addressed blobs, search, vault, backup and profile selection |
| [clip-migrate](../crates/clip-migrate/src/lib.rs) | clip-core, clip-store | Read-only history adapters, JSONL exchange and batch coordination |
| [clip-platform](../crates/clip-platform/src/lib.rs) | clip-core | Configuration, shortcuts, host events, paste guards, geometry, Unix profile IPC and desktop contracts |
| [clip-win32](../crates/clip-win32/src/lib.rs) | clip-core, clip-platform | Windows handles, messages, clipboard, hotkeys, tray, focus, DPI, file dialogs, startup and WinRT OCR |
| [clip-linux](../crates/clip-linux/src/lib.rs) | clip-core, clip-platform | X11 and Wayland selections, X11 input, D-Bus tray and desktop services |
| [clip-macos](../crates/clip-macos/src/lib.rs) | clip-core, clip-platform | AppKit pasteboards and windows, Carbon shortcuts, menu bar, accessibility checks, LaunchAgents and Vision |
| [clip-app](../crates/clip-app/src/main.rs) | clip-core, clip-store, clip-migrate, clip-platform, plus the selected backend | `dittors`, GPUI views, settings and background jobs |
| [clip-cli](../crates/clip-cli/src/main.rs) | clip-core, clip-store, clip-migrate, clip-platform, plus the selected backend where available | `dittors-cli`, history operations and host diagnostics |

## Desktop boundary

By default one process owns the profile lock, native services and GPUI. A nonzero `idle_unload_ui_secs` or the `--daemon` flag separates their lifetimes without installing a system service.

- The [profile owner](../crates/clip-app/src/daemon_mode/service.rs) keeps capture, global shortcuts, the tray, configuration and OCR available without a popup. A [supervisor](../crates/clip-app/src/daemon_mode/supervisor.rs) starts a renderer on demand. Each peer verifies the other's identity on a private local channel. A lifetime pipe tells the renderer when the owner dies.
- The [renderer](../crates/clip-app/src/daemon_mode/proxy.rs) can request retirement after the configured interval, or after 60 seconds for `--daemon` with a zero interval. Active operations, pending opens, pins and retained sessions defer retirement. Only the owner can accept a request, and a concurrent wake invalidates it. On orderly shutdown the owner asks the worker to exit and waits before forcing termination.
- A separate [vault broker](../crates/clip-app/src/vault_broker.rs) handles one unlocked session. Its lifetime follows the private session. See [Private data](#private-data).

Native events and renderer requests wake the [owner loop](../crates/clip-app/src/daemon_mode/service.rs) through a bounded channel of 16 events. A blocked reader applies backpressure. That limit applies to the frame count. Memory use also depends on frame size. While a worker is connected, the owner also checks session state, pending writes and the clipboard sequence within 250 ms. Rebinding retries use the same interval. The macOS menu pump still wakes within 10 ms. Measure end-to-end paste latency separately.

A foreground token must match the active target before the renderer can ask for automatic paste. The owner checks the session again before a private copy is acknowledged. When a full UI channel delays a terminal paste event, the owner retains that result until the next delivery opportunity. Locking and unlocking invalidates previously queued writes. Resume never revives a queued keystroke.

Each executable selects its `Host` in `main.rs`. The alias resolves to `clip_win32::Windows` on Windows, `clip_linux::Linux` on Linux and `clip_macos::MacOS` on macOS. [Platform](../crates/clip-platform/src/host.rs) covers profile ownership or wake-up, monitoring and diagnostics. `Desktop` associates concrete foreground, popup, capture permit and OCR types with that host. [Clipboard and Controls](../crates/clip-platform/src/clipboard.rs) carry events, registration changes and guarded writes across the existing worker channels. The compiler resolves these calls statically. Win32 handles and calls stay in `clip-win32`. The Linux backend uses safe protocol bindings. Only `clip-macos` links Apple frameworks. Its Rust pasteboard code shares GPUI’s objc2 versions. Its ARC bridge owns native UI objects on the main queue.

The app passes a portable window handle to the backend. [Geometry](../crates/clip-platform/src/geometry.rs) uses physical monitor coordinates and logical preferences. The backend measures window frames, obtains work areas and applies the calculated bounds. Capture sequence checks, cancellation and private write permission must still pass immediately before publication.

`Platform::capabilities()` reports the selected backend’s features and accounts for session services on Linux and Accessibility authorization on macOS. The UI filters unavailable bindings, startup controls, app rules, pins and OCR actions. A host without input simulation falls back to copying. The CLI skips unavailable desktop probes. Runtime failures such as a hotkey collision or missing OCR languages still have separate diagnostics.

On other targets the [unsupported host](../crates/clip-platform/src/unsupported.rs) advertises no desktop features. Ownership, monitoring and registration probes return `Error::Unsupported`. The CLI keeps its storage commands and reports unavailable desktop checks. The GUI requires a real desktop implementation.

On Windows the [app build script](../crates/clip-app/build.rs) embeds the [application icon](../assets/dittors.ico) and [paused tray icon](../assets/paused.ico). Cargo supplies the executable version. Native Windows builds use winresource and cross builds use LLVM RC with the same [resource template](../crates/clip-app/dittors.rc). GPUI supplies the single application manifest with PerMonitorV2 enabled. The Windows release check extracts it from the packaged executable and validates the DPI declaration and file metadata.

The [Windows frame](../crates/clip-win32/src/popup/frame.rs) handles nonclient hit tests for four edges and four corners. It delegates sizing to the OS and leaves interior mouse events to GPUI. DWM clips the full-bleed surface on Windows 11. Windows 10 keeps square corners. Linux delegates interactive resize to the window manager or Wayland compositor. macOS uses native window bounds. Store the resulting logical size once, after the drag settles.

## macOS backend

Sleep, screen lock and fast user switching have separate pause conditions. A wake notification cannot resume monitoring while another condition still holds.

The macOS CI build targets macOS 13 or newer on Apple Silicon and Intel (`MACOSX_DEPLOYMENT_TARGET=13.0`). The [macOS configuration](macos-config.example.toml) keeps Control + backtick for history. Command is the primary modifier for copy-only, settings, editing and numbered paste. Option maps to Alt. Use `dittors-cli doctor` to inspect Accessibility, hotkey registration, Vision languages, the profile lock and login startup.

| Capability | macOS behavior |
| --- | --- |
| Profiles and IPC | `--data-dir`, `DITTORS_DATA_DIR`, portable marker, then `~/Library/Application Support/DittoRs`. The shared Unix profile lock precedes registration. A private short socket path avoids Darwin’s path limit. `--show` and `--toggle` preserve pause state. |
| Clipboard | A serial worker checks `NSPasteboard.changeCount` every 180 ms. It reads UTF-8, HTML, PNG, TIFF converted to PNG and local file URLs. Changes between polls may coalesce. Writes record their own generation. |
| Privacy | By default, any item marked Concealed, Transient, AutoGenerated or by 1Password excludes the entire selection before payload reads. Vault writes declare Concealed and Transient on the item before publishing it. |
| Shortcuts and menu | Carbon registers individual combinations without monitoring keyboard input. A conflicting edit keeps the old registrations. Left click toggles the popup and right click opens the menu. |
| Automatic paste | `NSWorkspace` identifies the frontmost app by bundle ID or process name. Authorized paste rechecks focus, process identity, modifiers and clipboard generation before posting CGEvents. Without Accessibility access, paste copies and shows a manual paste hint. |
| Display and files | `NSScreen.visibleFrame` bounds popups and pins. The caret anchor falls back to the pointer. AppKit handles open and save panels. File drop into history is supported. Dragging out is unavailable. |
| OCR and login | Apple Vision recognizes supported Chinese and English text on the OCR worker. Login startup manages `~/Library/LaunchAgents/io.github.maoxiao0314.dittors.plist`. |

The macOS CI job uses unique, disposable pasteboards, a temporary profile and LaunchAgent, and a synthetic PNG. The isolated runner also registers Carbon hotkeys and tests rollback on conflict. It runs native tests on Apple Silicon and verifies both release architectures with `lipo`. Human checks still include menu interaction, TCC permission changes and paste into a separate foreground application.

## Linux desktop preview

[Session selection](../crates/clip-linux/src/lib.rs) uses `XDG_SESSION_TYPE`, then the presence of `WAYLAND_DISPLAY`. Set `DITTORS_LINUX_BACKEND=x11` or `DITTORS_LINUX_BACKEND=wayland` to exercise one backend explicitly. Run `dittors-cli doctor` in the same session and profile to check the protocol, tray watcher, shortcuts, startup entry, instance lock and database health.

| Capability | X11 | Wayland |
| --- | --- | --- |
| Clipboard | XFixes tracks `CLIPBOARD`. A selection owner serves requests including incremental transfers (`INCR`). | Prefer `ext-data-control-v1`, then `zwlr-data-control-v1`. Without either, history remains browsable but capture and clipboard writes are unavailable. |
| Global shortcuts | XGrabKey handles Caps Lock and Num Lock combinations. Conflicts roll back the binding. | Bind `dittors --toggle` in the compositor. |
| Paste | Restore the target and send keys with XTest. Without XTest, copy for manual paste. | Copy for manual paste when data control is available. |
| App rules | Use the active window and PID or WM_CLASS for paste. Common terminals default to Ctrl+Shift+V. | No foreground app detection or per-app paste rules. |
| Window | RandR and `_NET_WORKAREA` constrain placement. Desktop image pins are available. | The compositor places the window. Reopening recreates the surface and retains the view. Desktop pins are unavailable. |
| Offline OCR and drag out | Unavailable | Unavailable |

The [Linux configuration](linux-config.example.toml) shows the default shortcut and process rules. Both backends exchange UTF-8 text, HTML, PNG and file URIs. By default they check `x-kde-passwordManagerHint` before requesting content, skip selections marked `secret` and attach the same hint to private writes. Other applications can ignore this hint. The D-Bus tray requires a StatusNotifierWatcher. Without one, use `dittors --show` to access history. File pickers use the desktop portal, and `xdg-open` opens the logs directory. The autostart entry lives in `$XDG_CONFIG_HOME/autostart/dittors.desktop` (default base `~/.config`).

[Profile selection](../crates/clip-store/src/profile.rs) prefers `--data-dir`, then `DITTORS_DATA_DIR`, then a `portable.flag` beside the executable pointing to its sibling `data/`. The default is `$XDG_DATA_HOME/dittors` or `~/.local/share/dittors`. Before starting listeners, the [instance owner](../crates/clip-platform/src/unix.rs) locks `.dittors.lock` in the canonical directory. Symlink aliases share a lock. Directory names retain Linux case semantics. A BLAKE3 digest of the canonical path names a Unix datagram socket in a private, writable `$XDG_RUNTIME_DIR` or a profile-local `.ipc/` directory with mode `0700`. A second launch shows the owner’s window by default. `--toggle` switches visibility. Neither command changes the paused state.

## Interface language

[Locale](../crates/clip-core/src/i18n.rs) preserves the user's preference. Windows resolves `auto` from the user's UI language. Linux checks `LC_ALL`, `LC_MESSAGES` and `LANG` in order. macOS reads the first preferred language in `NSLocale`. The app applies the resolved language to GPUI components and the tray, then refreshes open windows. The `messages!` macro requires both translations and checks named arguments at compile time. Keep user text, format names and query syntax intact. Represent generated clip labels by type and dimensions until rendering.

## Settings and shortcuts

The shared [configuration schema](../crates/clip-platform/src/config.rs) owns defaults, process normalization, validation and TOML field names. The [shortcut table](../crates/clip-platform/src/keymap.rs) defines each action once, including its default binding and both labels. The popup resolves commands through this table. The primary modifier maps to Ctrl on Windows and Linux and Command on macOS. Existing Windows configurations keep the same Ctrl, Alt, Shift and Win spellings and defaults. The Windows listener owns global registrations and checks per-clip bindings before changing them.

The [watcher](../crates/clip-app/src/config.rs) serializes disk events and UI requests. It keeps the exact accepted file text separate from the active configuration. The [TOML editor](../crates/clip-app/src/preferences.rs) stages a comment-preserving edit, validates the candidate and checks registrations before publication. If the source changed or publication fails, it restores the previous runtime configuration. A reload invalidates open [form drafts](../crates/clip-app/src/quick_paste/settings.rs). [Profile operations](../crates/clip-app/src/settings.rs) own startup, export and restore.

## Updates and diagnostics

**Settings → About → Check for updates** and the tray action start the [update worker](../crates/clip-app/src/updates.rs). It uses system curl to query the GitHub Releases API and compares a stable three-part version tag. The app supplies the release link and package-manager command locally. It never installs an update. Automatic checks default to off. With `check_for_updates = true`, a profile timestamp limits automatic checks to once a day.

**Copy diagnostics** reduces a local inspection to version, platform, display scale, backend and health indicators. It checks the clipboard sequence before copying the report. The copied summary excludes clipboard contents, process names, paths and logs. Full CLI `doctor` output includes the data directory. Review it before sharing.

## From capture to paste

On Windows, before opening a profile or registering listeners and shortcuts, the app claims a session-local named mutex keyed by the BLAKE3 hash of the lowercase canonical data directory. A second launch signals the owner's auto-reset event and exits. The event exists before the mutex so a wake during startup survives until the pump starts. Waking never changes the capture gate.

The [shared engine](../crates/clip-platform/src/engine/mod.rs) takes native events and elapsed time and returns effects for the backend to execute. The [runtime](../crates/clip-platform/src/engine/runtime.rs) coordinates worker shutdown and Unix signal handling. Each backend checks native ownership before it publishes data.

1. On Windows the message thread schedules work on clipboard updates. The reader checks the owner, sequence and enabled privacy markers under the lock before taking a bounded snapshot. The [worker](../crates/clip-win32/src/worker.rs) delivers accepted snapshots in order through the [shared classifier](../crates/clip-platform/src/clipboard.rs). Count and byte limits apply across handoffs. At capacity, the reader reports gaps through a coalesced notice and keeps serving control commands. See [Windows edge cases](WINDOWS_PITFALLS.md).
2. The active [privacy rules](../crates/clip-core/src/policy/rules.rs) are compiled when configuration changes. The in-memory tester uses the same matching semantics. A text exception applies to that text alone. Other formats, source filters and enabled system privacy markers retain their own checks. Sensitive text takes the configured private path. Private overflow cannot fall back to ordinary history. The [capture stage](../crates/clip-store/src/capture.rs) prepares regular content before the one [writer](../crates/clip-app/src/history.rs) resolves duplicates and commits in order. A separate [search reader](../crates/clip-app/src/history/search.rs) sends the first page before a potentially expensive count. Each reply carries a request version.
3. The popup owns selection and command routing across [six rendering regions](../DESIGN.md#render-and-resource-ownership). Rows carry summaries, precomputed match spans and content identities. Preview and [OCR](../crates/clip-app/src/media/recognition.rs) share a decode limit. Paste, preview and OCR each open their own read connection on demand and close it after an idle interval. Search keeps its connection so version comparisons stay valid. On Windows the OCR worker transfers ownership of the frame to [WinRT preparation](../crates/clip-win32/src/ocr.rs), which releases RGBA storage before creating the native grayscale copies. Before publishing OCR text the app rechecks policy and the writer verifies the format actually decoded and the previous OCR value. SQLite triggers update search.
4. An [operation](../crates/clip-app/src/operation.rs) owns loading, writing and cancellation. The [loader](../crates/clip-app/src/history/replay.rs) waits for relevant pending edits, reads selected content through a dedicated connection and verifies [replay identities](../crates/clip-store/src/replay.rs) in order. Requests for the latest clip wait for accepted snapshots. A pending read or failed capture blocks replay of the previous clip. The Windows bridge checks the target, clipboard sequence and cancellation before replacing contents. Copy ends after writing. Paste also coordinates hiding and restoring focus.

The queue counts successful pastes only. A transient failure releases the reservation for retry. A stale replay key removes only entries with that exact revision and reports the change. The next entry requires a new keypress.

### From typing to a stable selection

1. The [popup](../crates/clip-app/src/quick_paste/search.rs) delays typed queries by 30 ms, or 45 ms for consecutive edits less than 100 ms apart. Clearing the query is immediate. On a change, the last page can stay visible while the popup revokes its actions and pending reads.
2. The [search worker](../crates/clip-app/src/history/search.rs) probes 97 rows to return 96. A short first page or a nonempty last page proves the total. Otherwise the first page can carry a lower bound and receive an exact total later. A visible page or range request can interrupt a background count. An empty page past the end cannot prove the total on its own.
3. The query generation rejects obsolete results. Range requests also carry a ticket. The worker checks SQLite `data_version` on the same connection across short read transactions. After two invalidations it fetches the first page and count in one snapshot.
4. The popup keeps five pages including the first and selected pages. A delayed total updates navigation without retargeting an action. While navigation waits for identities, paste and enqueue share one pending action. Hover cannot redirect it. An edit requires a new command after the destination is known.

## Storage and search

The [schema](../crates/clip-store/src/schema.sql) and [connection settings](../crates/clip-store/src/pragmas.sql) define the on-disk contract. `history.db` uses WAL. A clip can have many named formats. Replaying a custom format resolves its registered name on the current machine. A file-drop payload stores file paths, so backing up a clip does not back up the files it refers to.

Live captures use a separate BLAKE3 fingerprint over normalized UTF-16, decoded RGBA with dimensions and any nonempty text caption, or a sorted file list. Unrecognized data falls back to exact identity. Only consecutive matches from the same application within two seconds of the first write can add formats. A missing owner shortens that window to 500 ms. The latest snapshot takes priority, and earlier formats share the remaining uncompressed byte budget. An intervening clip or a later copy starts a fresh format set on the same row. The writer can adopt an exact match from older history without fingerprinting the whole database. Imported entries keep their own identities.

BLAKE3 over the original bytes identifies a blob. The writer appends new objects to [DTP2 packfiles](../crates/clip-store/src/pack.rs) such as `blobs/pack-000001.dtp`. Each record has a 53-byte header. Writers start another pack when an append would cross the 64 MiB target. SQLite records each object's pack ID and offset. Existing loose objects under `blobs/aa/bb/` remain readable alongside packed objects. PNG files keep their original bytes when Zstd would not reduce their size. Other formats use Zstd by default. For eligible DIBs, keep Zstd when it saves at least 98%. Otherwise compare the reversible WebP representation with Zstd and the original bytes, keeping the smallest. Formats, thumbnails and oversized import fields share reference counts. `doctor` verifies references, sizes and decoded hashes. `gc` reclaims unreferenced objects and orphan files.

The [store](../crates/clip-store/src/lib.rs) serializes schema changes in an immediate transaction. Version 1 assigns a compact integer ID to each import source and keeps the original source name and row IDs for resume. Version 2 adds pack locations and installs the short-term index without moving existing attachments. A successful import or idle writer attempts a nonblocking WAL checkpoint. An active snapshot can defer truncation.

A batch of inserts or a Ditto import updates FTS5 once per transaction. On first use, [the writer](../crates/clip-store/src/index.rs) recognizes the built-in insert trigger and adds a guard. Only the active writer sees the temporary row in `fts_batch`. It inserts the new range of auto-assigned IDs into FTS5 in order, then removes the marker before commit. Readers see the old snapshot or the complete batch. Rollback also undoes the marker. Individual captures and older writers still use the row trigger. A custom trigger keeps its original behavior.

For a capture, edit or import with exactly one canonical `CF_UNICODETEXT` payload of up to 4 KiB, the complete summary can stand in for the bytes. The writer verifies the entire round trip, including terminator, format ID and priority. The BLAKE3 digest in `content_hash` is binary for these inline rows and hexadecimal for CAS rows. Reads and backup checks verify the reconstructed length and digest. A different title, extra NUL, nonstandard format or truncated body keeps the original payload in CAS.

The [writable opener](../crates/clip-store/src/lib.rs) adds indexes and a derived `clips.flags` column to schema v2 under an immediate transaction. A single `content_hash` index supports exact lookup of both binary and hexadecimal digests. The capture path probes both encodings before adopting a match. This avoids a full scan during the write lock. Link and code filters use bits 0 and 1. A writer toggles bit 2 to distinguish a recomputed result from an older client changing the text. A trigger marks stale flags with −1. Search evaluates those rows directly until the next writable backfill. No attachment rewrite is required.

The list summary is capped at 2,000 characters. The [text index](../crates/clip-store/src/index.rs) covers the first 131,072 Unicode characters of ordinary text. A short body already present in the summary needs no second copy. A distinct title remains searchable alongside the body. Upgrades from versions without extended bodies read bounded text prefixes from CAS and rebuild FTS5. A missing or unreadable text object suppresses that row’s search body during the upgrade. `doctor` still checks the original object. Version 1 profiles keep existing indexed text. New profiles use the external content table without document sizes because search orders by history metadata. Existing external indexes remain valid. Private captures and vault contents stay outside this index.

FTS5 also indexes OCR text, file paths, notes, aliases and source applications. [Search](../crates/clip-store/src/search.rs) routes individual terms of at least three characters to the trigram index. For one- and two-character terms containing non-ASCII text, the [short-term index](../crates/clip-store/src/cjk_index.rs) can answer simple counts and narrow sparse result sets. The CLI retains the `LIKE` plan label for short searches. Field checks and fallback queries use `LIKE` on each field independently. Only patterns containing `%` or `_` require an escape character. An explicit non-null condition lets SQLite count short alias matches through the existing partial index. Group, type, retention and pin filters narrow results. Link and code filters use partial indexes on valid flags. Rows with stale flags fall back to the shared Rust classifiers registered as deterministic SQLite functions. Pinned weight, last use and ID give rows a stable order.

Triggers record changed clip IDs in `short_dirty`. The writer updates keyed postings and publishes an authenticated `.short-terms-v2` image after commit. Readers check its profile, format and revision. Image format 3 adds separate keyed postings for OCR so a short `ocr:` count cannot include hits from other columns. A missing, older or damaged file is rebuilt from SQLite. The filename stays the same. The disk fallback keeps the union of fields and verifies OCR hits against the column. Large vocabularies can [spill to a contentless FTS5 table](../crates/clip-store/src/cjk_index/disk.rs). Queries can fall back to SQL when the index exceeds its budget. Protect both the file and the database as sensitive metadata.

[Text edits and retention](../crates/clip-store/src/maintenance.rs) run on the history writer. An in-place edit replaces the paste formats and indexed text in one transaction. The editor rejects detected secrets on both read and save. Count and age limits use creation time, with ID as the tie-breaker. The application checks at startup, after import, after changes and every 15 minutes. Pins and protected clips do not count toward the limit. A fast count of all rows lets the writer skip sorting when the total already fits. Age checks seek the creation-time index. On opening a profile, SQLite creates any missing indexes for creation time, assigned shortcuts and protected entries. Readers and backups hold shared file locks while they need blob contents. Collection defers deletion when an exclusive lock is unavailable.

## Design decisions and limits

| Decision | Reason and trade-off |
| --- | --- |
| Read metadata independently | Pages, counts and selection identities read SQLite metadata during blob collection. Replay checks for stale identities, holds a shared file lease through blob consumption and releases the read transaction before decompressing external objects. |
| Choose the query by workload | For eligible pages ending within 512 rows, the [reader](../crates/clip-store/src/search.rs) probes for a 513th FTS match. Smaller result sets use the normal sorted query. With additional filters it may sample 16 candidates. A display-order scan visits at most 2,048 rows and returns early only for a full page or an exhausted scan. An inconclusive prefix falls back to the complete query. Counts skip preview decoding. |
| Bound candidate lists | A short non-ASCII term combined with a short alias can use a covering scan. Deduplicate terms and decode at most 4 MiB of posting IDs for at most 16 distinct terms on this path. Unsupported predicates, uncertain text folding and larger requests use the regular query. |
| Decode on demand | Plain text prefers Unicode, ANSI, then OEM. Full-format fallback preserves images, files and clips without plain text. Multi-paste consumes one source at a time. The payload and transform checks enforce a 512 MiB limit and reject excessive expansion before clipboard replacement. This limit does not cover the entire process. |
| Sparse text previews | The preview stores one byte position per 128 visual rows. Locating the first visible row may walk 127 preceding rows. Subsequent visible rows share an iterator. The complete text remains available and still costs memory. |

## Import, exchange and profile restore

### Merging history

Before the destination opens, [source checks](../crates/clip-migrate/src/source.rs) compare file identities against the profile, including packs and the short index. SQLite sources open immutable and read-only. A pending rollback journal or nonempty WAL blocks import. The [pipeline](../crates/clip-migrate/src/pipeline.rs) commits in source order. A regular batch holds up to 500 entries or about 8 MiB of pending data. Larger items travel alone. A damaged item may be skipped as a unit. A destination error rolls back the current batch.

- **Ditto** discovers historical columns, restores groups and reads the newest clips first. Group notes and full source titles survive preview truncation. Up to four workers prepare formats while one writer commits. The scanner fills the 8 MiB page budget and may dispatch one more page before the previous commit finishes. Owned formats of up to 1 MiB can be encoded in memory. Oversized entries drain the queue and run alone. The app can service foreground requests between batches. Incremental reads use an unshadowed SQLite row ID alias. Without an index starting with `Data.lParentID`, the first new clip triggers a full scan to build a temporary mapping. Even a small sample can spill that mapping to disk.
- **Retries** use the Ditto snapshot's path, length and modification time. The reader checks [existing mappings](../crates/clip-store/src/import/prepare.rs) before fetching formats. It only needs a write transaction for pending records or unresolved group links. Missing or truncated objects can be repaired when source bytes match the stored digest. Run `doctor` to detect same-size corruption.
- **Other sources** use the [shared batch writer](../crates/clip-migrate/src/intake.rs). CopyQ streams records from archives or ordered export files. EcoPaste and ClipboardX use the immutable SQLite opener. See the [source formats](MIGRATION.md#source-formats).
- **JSONL** exports a consistent ordinary-history snapshot and holds a file lease while reading assets. The manifest is published last. Import checks the original formats before staging or repair. The [exchange format](MIGRATION.md#jsonl-v1) excludes the vault, filters detected credentials and shares payloads by digest.

### Replacing a profile

The [backup writer](../crates/clip-store/src/backup.rs) takes online SQLite snapshots and includes configuration, referenced blobs and any encrypted vault. It prunes unreferenced blob rows from the snapshot only. This does not erase old SQLite pages or the original profile.

Restore accepts a restricted set of paths, checks the archive digest and audits the staged store. A checksum detects corruption but cannot establish who created an archive. The app validates configuration, waits for the previous process to exit and atomically publishes an `.active-profile` pointer to a `restored-*` directory. The old profile stays on disk. The CLI restores to a new or empty directory. Use a complete backup for [upgrade and rollback](MIGRATION.md#upgrading-dittors).

## Private data

`skip` drops detected credentials. `ephemeral` retains them in memory until expiry. `vault` writes sealed entries to `vault.db` after initialization. A separate [Vault broker](../crates/clip-app/src/vault_broker.rs) derives a key with Argon2id and handles one unlocked session. Its [local protocol](../crates/clip-store/src/vault/ipc.rs) uses fixed 4 KiB frames. The vault uses XChaCha20-Poly1305 and a public key for capture while locked. [Version 2 entries](../crates/clip-store/src/vault.rs) authenticate the profile ID, entry ID, format version and expiry as associated data. Locking clears session keys. It cannot recall data already copied to the system clipboard or another application.

Changing a detector affects future checks. It does not migrate previously stored items into the vault. Classification can miss secrets. Imported clips, existing history and captured image bytes remain outside the vault. OCR runs after image storage, so rejecting a sensitive OCR result does not protect the original screenshot. Pause capture before handling private screens.

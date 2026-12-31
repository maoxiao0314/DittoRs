# Moving clipboard history

To merge clips into ordinary history, use **Settings → Data → Migrate history** or one of the import commands below. To replace a profile, use [backup and restore](#upgrading-dittors). Close the source application first. Preserve its directory layout, including external payloads. Work from a trusted offline copy and try a new destination first. Imported hotkeys, paths and custom clipboard formats may become active in the destination.

The examples use Windows PowerShell. On Linux or macOS, run `dittors-cli` with native paths and the same flags. The macOS disk image includes the CLI at `/Applications/DittoRs.app/Contents/MacOS/dittors-cli` after installation. Paths inside a clip still refer to the original filesystem.

```powershell
.\dittors-cli.exe import-ditto .\Ditto.db --out .\trial --limit 100
.\dittors-cli.exe import-copyq .\tabs.cpq --out .\trial
.\dittors-cli.exe import-ecopaste .\EcoPaste\db\clipboard.db --out .\trial
.\dittors-cli.exe import-clipboardx .\ClipboardX\history.db --out .\trial
.\dittors-cli.exe --data-dir .\trial export-jsonl .\history.jsonl
.\dittors-cli.exe import-jsonl .\history.jsonl --out .\roundtrip
.\dittors-cli.exe --data-dir .\roundtrip stats
```

All imports support `--limit N` and `--out DIR`. The limit counts inspected clips, including skipped ones. Groups are tracked separately. `--out` takes precedence over `--data-dir`. Without either option the CLI uses its active profile. Rerun against the **same unchanged input** to resume committed batches. Moving or editing an input can create a new source identity. Keep every input file unchanged during the run. Check `imported`, `existing`, `skipped` and `skipped_groups` separately. A damaged item may be skipped. A fatal source or destination error leaves earlier committed batches in place.

**Privacy filtering.** CopyQ, EcoPaste, ClipboardX and JSONL imports use the destination profile's privacy rules at the start of the import. JSONL export uses the source profile's rules. The CLI reads the active profile's `config.toml` or uses built-in defaults if absent. Pass `--config .\rules.toml` on those commands to override the file for one run. An unreadable or invalid configuration stops the operation. Rules include custom keywords, regular expressions and allowlists. Matched items are skipped even if live capture normally uses the vault or temporary storage. Privacy markers cannot be overridden. A rule change does not remove previous imports.

Ditto import preserves the entire history, including potentially sensitive items, in ordinary unencrypted storage. It does not accept `--config`. Inspect the source before merging it. Custom titles remain searchable, but link and code filters use the underlying plain text when available.

## Upgrading DittoRs

Before opening a profile with a newer build, use **Settings → Data → Backup and restore → Export backup** in the previous app or its CLI to back up the profile. Keep a copy outside the profile. Use a separate empty destination for a trial restore.

```sh
# Use the old CLI for backup. Replace the paths with your profile and archive locations.
dittors-cli --data-dir ./old-profile backup ./before-upgrade.tar
# Use the new CLI in a separate directory.
dittors-cli --data-dir ./trial-profile restore ./before-upgrade.tar
dittors-cli --data-dir ./trial-profile doctor
dittors-cli --data-dir ./trial-profile stats
```

v0.11 keeps schema version 2 and adds derived search flags and indexes on the first writable open. On profiles from v0.11.0, v0.11.1 also recalculates link and code flags for imported text once, without changing the titles or original formats. An older `.short-terms-v2` can be rebuilt once to index short OCR terms separately. The first batch insert updates the built-in full-text trigger in the same transaction as its data. Allow time and disk space for this step on a large profile. Two writers serialize this work. Existing attachments are read in place. Existing loose blobs remain usable. New payloads can share files under `blobs/pack-*.dtp`. Let the app maintain these packs and `.short-terms-v2`. Copying only `history.db` loses attachments.

**Restore backup** in the app switches to a separate restored profile on restart. The original remains on disk. The CLI restores into a new or empty directory. For a downgrade, restore the pre-upgrade backup with the previous version into another empty profile. Never alternate older and newer writers on the same database.

When testing an upgrade from v0.10.0, compare the restored history with the source by clip ID, format and bytes. Matching item counts alone cannot detect two swapped attachments. The [paired check](benchmarks/v0.11.0.md#reproduce) does this with disposable archives.

The importer rejects a source that aliases a destination database, its journals, the short index or an existing pack. Keep a CopyQ directory and its files separate from the target profile, including when using hard links.

## Recompressing history

Import reports calculate deduplication and compression over standalone payloads. Short Unicode clips share the preview text. Their UTF-16 source and UTF-8 database sizes appear separately. The overall byte change (`total_saved`) includes both and can be negative for short CJK text even if every compressed payload shrank.

Use **Settings → Data → Recompress history** or run `dittors-cli --data-dir <profile> recompress` against an existing profile. Keep a backup before a large maintenance run. You can search, copy and paste during the scan. Run imports, restores and backups separately. Leave room for one replacement pack (normally up to 64 MiB), scratch space for large objects and the SQLite journal. A single object can exceed the pack target.

**History on disk** under **Settings → Data → Lossless recompression** sums file lengths in the active profile. This includes SQLite, its journals and shared memory, the search index, pack files and loose objects. It excludes the vault, backups and settings. Run `dittors-cli --data-dir <profile> stats --disk` for `history_bytes`. This is a live reading. Journal checkpoints can change it independently of the file savings shown by the recompression job.

Each batch tries a stronger Zstd encoding and, for eligible bitmaps, reversible WebP. It keeps the smaller representation only after checking the original content hash. Shared objects count once. Inline text, the encrypted vault and the original Ditto database are outside the scan. A deferred batch can be retried after concurrent activity ends. **Stop** discards the in-flight batch and retains the completed ones. Running again rechecks the profile.

The CLI reports `saved_bytes` for smaller encoded payloads and `reclaimed_bytes` for the net reduction in pack and loose file lengths. Settings displays the latter. This includes gaps left by deletions and subtracts new record headers. A pass can recover space even when `improved=0`. SQLite, filesystem allocation units and the search index are outside both counters. A deferred count represents objects awaiting a retry or one item per deferred compaction-only pack. Use `gc` for unreferenced loose files and orphan packs.

Manual recompression tries an extra Zstd pass on compressible objects up to 4 MiB. For highly repetitive data that already shrinks to 10% or less of the original size, the limit increases to 12 MiB. This trades CPU time for space on HTML tables and uncompressed screenshot bitmaps. Capture and import keep the fast path. PNG and JPEG files can have little remaining redundancy. DittoRs keeps their original bytes, including metadata.

## Source formats

On a large Ditto import, compare `raw_bytes` with `stored_bytes` for payload savings. The profile also contains the database, indexes and pack headers. Screenshots with repeated colors often compress well. Photos and compressed attachments may save little. Resuming an import reuses existing objects and leaves history in place. It does not repack previously imported clips.

- [Ditto](../README.md#import-from-ditto) keeps its dedicated streaming path, including historical columns, group notes, long titles and original representations. A list preview stops at 2,000 characters. That limit does not truncate the source title kept for migration. The other importers map public data to ordinary clips. They do not copy an application's configuration or run its scripts.
- [CopyQ](IMPORT_COPYQ.md) accepts unencrypted v1–v4 exports, exported tab directories and common text or JSON archives. Export encrypted tabs as unencrypted data in a controlled location first.
- [EcoPaste](https://github.com/EcoPasteHub/EcoPaste/blob/ee2ab3d1c99c43f84fb6eae6873c2c1f8f65b0f3/internal/database/schema.sql) expects the 1.1/2.x `clipboard_items` layout. Select the SQLite file and keep [original PNGs](https://github.com/EcoPasteHub/EcoPaste/blob/ee2ab3d1c99c43f84fb6eae6873c2c1f8f65b0f3/internal/storage/images.go) under `resources/clipboard-images/origin/xx/<digest>.png` beside the database or its `db` directory. Favorites map to protection from cleanup. Pins retain their pinned state.
- [ClipboardX](https://github.com/GXSZone/ClipboardX/blob/8b349e303b0f433ae91538aa3c75f9184e0a9f0a/crates/cbx-storage/src/migrations.rs) accepts `history.db` schema versions 1–4. Keep `blobs/xx/<digest>.blob` beside it. The reader verifies raw and CXPZ payloads and prefers canonical formats. It maps favorites to protection and pin slots to sticky ordering.

SQLite inputs open read-only and immutable. A pending WAL or rollback journal blocks import. Let the owning app close cleanly, without deleting sidecars. The EcoPaste and ClipboardX readers skip unavailable, damaged, masked or unsupported rows and limit the resulting formats to 25 MiB per item. They never fetch remote assets or substitute thumbnails for missing originals. Unknown schemas return an error. Check the reported counts before retiring an old profile.

## JSONL v1

A UTF-8 file contains one object per line. If present, `version` must be the integer `1`. Any other value, including `null` or `"1"`, stops the import and reports the physical line number. Unknown fields on a v1 record can cause that row to be skipped. Inspect the reported totals. Scripts can start with plain text. Put groups before clips. A group's positive ID is local to the manifest, and `parent_id` can refer forward to another group. Clip IDs are ignored, including zero and negative values. Retries identify clips by physical line number.

```jsonl
{"version":1,"id":1,"group":{"name":"Recipes"}}
{"text":"plain text"}
{"text":"line one\nline two","item":{"group_id":1,"note":"sample","quick_paste_key":"example","is_sticky":true,"dont_auto_delete":true}}
```

For a full round trip, keep both `history.jsonl` and `history.jsonl.assets/`. Export creates both paths and refuses to overwrite existing files. The binary assets are ordinary **unencrypted** bytes, shared by BLAKE3 digest. A format entry has `name`, optional `win_format_id`, integer `priority` and `asset` (64 hexadecimal digits). Paths, links, missing files and mismatched hashes are rejected. Import reports `missing_assets`, `corrupt_assets` and `privacy_skipped` as separate counts of skipped clips. A clip with multiple bad assets counts once, under the first failure. If any asset fails validation and no new clips are imported, the CLI exits with status 1. Restore the matching files and retry. Mixed archives can still import intact rows. A failed import with no usable clips leaves no new group tree, including when a retry uses a different manifest name. Archives containing only groups remain valid. No external files are read from file-drop paths.

The [item fields](../crates/clip-core/src/model.rs) include timestamps in Unix milliseconds, preview, OCR, source, tags such as alias and note, and pin metadata. Formats carry the original bytes. Keep all entries even when names repeat. Preserve explicit Windows format IDs and timestamps, including the Unix epoch. A retry checks the supplied representations before attempting a missing-asset repair. With formats present the optional `text` field is a convenience copy capped at 1 MiB. Edit the assets and their hashes to change that content. Without formats, `text` generates CF_UNICODETEXT. For both text shorthand and explicit `formats`, omitted `item.created_at_ms` defaults to import time and omitted `item.last_used_at_ms` defaults to that clip’s creation time. An explicit `0` in either field is preserved independently. The reader permits up to 16 MiB per line, 500,000 structural JSON tokens, 1,024 formats and 128 MiB of assets per clip. Export fails if a record cannot fit. Invalid rows count as skipped on import. An unsupported version fails the import.

JSONL import and export filter privacy markers and detected credentials in recognized text and metadata. If a group matches a privacy rule, both directions omit the group and all its descendants, regardless of their order in the manifest. Each omitted group counts once in `skipped_groups`. Ordinary clips in that subtree keep their content with no group assigned. They do not increase the `skipped` clip count. On a resumed import, the current rules apply to new clips. Existing records stay unchanged.

Export reads a consistent ordinary-history snapshot while holding a blob lease. It never opens the vault or reads a master password. Ephemeral items, configuration and source-specific import bookkeeping are excluded. Arbitrary binary formats can still carry private data. Review the archive before sharing it. Use [profile backup](../README.md#privacy-and-recovery) for full disaster recovery.

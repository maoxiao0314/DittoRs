# Moving clipboard history

Use **Settings → Data → Migrate history**, or run one of the commands below in PowerShell. Close the source application first. Preserve its directory layout, including external payloads. Work from a trusted offline copy and try a new destination first. Imported hotkeys, paths and custom clipboard formats may become active in the destination.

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

All imports support `--limit N` and `--out DIR`. The limit counts inspected clips, including skipped ones. Without an output override the current profile is updated. Rerun against the **same unchanged input** to resume committed batches. Moving or editing an input can create a new source identity. Keep every input file unchanged during the run. A parse error stops the current import and preserves completed batches.

## Upgrading DittoRs

Before opening a profile with a newer build, use the previous app's **Settings → Data** or its CLI to back up the profile. Keep a copy outside the profile. Use a separate empty destination for a trial restore.

```sh
# Use the old CLI for backup. Replace the paths with your profile and archive locations.
dittors-cli --data-dir ./old-profile backup ./before-upgrade.tar
# Use the new CLI in a separate directory.
dittors-cli --data-dir ./trial-profile restore ./before-upgrade.tar
dittors-cli --data-dir ./trial-profile doctor
dittors-cli --data-dir ./trial-profile stats
```

v0.10.0 introduced schema version 2. v0.11.0 adds derived search flags and indexes to v2 on the first writable open. Short searches may rebuild the disposable index once. The first batch insert updates the built-in full-text trigger in the same transaction as its data. Allow time and disk space for this step on a large profile. Two writers serialize this work. Existing attachments are read in place. Existing loose blobs remain usable. New payloads can share files under `blobs/pack-*.dtp`. Let the app maintain these packs and `.short-terms-v2`. Copying only `history.db` loses attachments. For a downgrade, restore the pre-upgrade backup with the previous version into another empty profile. Never alternate older and newer writers on the same database.

When testing an upgrade from v0.10.0, compare the restored history with the source by clip ID, format and bytes. Matching item counts alone cannot detect two swapped attachments. The [paired check](benchmarks/v0.11.0.md#reproduce) does this with disposable archives.

The importer rejects a source that aliases a destination database, its journals, the short index or an existing pack. Keep a CopyQ directory and its files separate from the target profile, including when using hard links.

## Source formats

- [Ditto](../README.md#import-from-ditto) keeps its dedicated streaming path, including historical columns, group notes, long titles and original representations. A list preview stops at 2,000 characters. That limit does not truncate the source title kept for migration. The other importers map public data to ordinary clips. They do not copy an application's configuration or run its scripts.
- [CopyQ](IMPORT_COPYQ.md) accepts unencrypted v1–v4 exports, exported tab directories and common text or JSON archives. Export encrypted tabs as unencrypted data in a controlled location first.
- [EcoPaste](https://github.com/EcoPasteHub/EcoPaste/blob/ee2ab3d1c99c43f84fb6eae6873c2c1f8f65b0f3/internal/database/schema.sql) expects the 1.1/2.x `clipboard_items` layout. Select the SQLite file and keep [original PNGs](https://github.com/EcoPasteHub/EcoPaste/blob/ee2ab3d1c99c43f84fb6eae6873c2c1f8f65b0f3/internal/storage/images.go) under `resources/clipboard-images/origin/xx/<digest>.png` beside the database or its `db` directory. Favorites map to protection from cleanup. Pins retain their pinned state.
- [ClipboardX](https://github.com/GXSZone/ClipboardX/blob/8b349e303b0f433ae91538aa3c75f9184e0a9f0a/crates/cbx-storage/src/migrations.rs) accepts `history.db` schema versions 1–4. Keep `blobs/xx/<digest>.blob` beside it. The reader verifies raw and CXPZ payloads and prefers canonical formats. It maps favorites to protection and pin slots to sticky ordering.

SQLite inputs open read-only and immutable. A pending WAL or rollback journal blocks import. Let the owning app close cleanly, without deleting sidecars. The two new SQLite readers skip unavailable, damaged, masked or unsupported rows and limit the resulting formats to 25 MiB per item. They never fetch remote assets or substitute thumbnails for missing originals. Unknown schemas return an error. Check the reported counts before retiring an old profile.

## JSONL v1

A UTF-8 file contains one object per line. An explicit version other than 1 stops the import. Unknown fields on a v1 record can cause that row to be skipped. Inspect the reported totals. Scripts can start with plain text. Put groups before clips. A group's positive ID is local to the manifest, and `parent_id` can refer forward to another group. Clip IDs are informational. Retries identify clips by physical line number.

```jsonl
{"version":1,"id":1,"group":{"name":"Recipes"}}
{"text":"plain text"}
{"text":"line one\nline two","item":{"group_id":1,"note":"sample","quick_paste_key":"example","is_sticky":true,"dont_auto_delete":true}}
```

For a full round trip, keep both `history.jsonl` and `history.jsonl.assets/`. Export creates both paths and refuses to overwrite existing files. The binary assets are ordinary **unencrypted** bytes, shared by BLAKE3 digest. A format entry has `name`, optional `win_format_id`, integer `priority` and `asset` (64 hexadecimal digits). Paths, links, missing files and mismatched hashes are rejected. No external files are read from file-drop paths.

The [item fields](../crates/clip-core/src/model.rs) include timestamps in Unix milliseconds, preview, OCR, source, tags such as alias and note, and pin metadata. Formats carry the original bytes. Keep all entries even when names repeat. Preserve explicit Windows format IDs and timestamps, including the Unix epoch. A retry checks the supplied representations before attempting a missing-asset repair. With formats present the optional `text` field is a convenience copy capped at 1 MiB. Edit the assets and their hashes to change that content. Without formats, `text` generates CF_UNICODETEXT. The reader permits up to 16 MiB per line, 500,000 structural JSON tokens, 1,024 formats and 128 MiB of assets per clip. Export fails if a record cannot fit. Invalid rows count as skipped on import. An unsupported version fails the import.

Export reads a consistent ordinary-history snapshot while holding a blob lease. It never opens the vault or reads a master password. Ephemeral items, configuration and source-specific import bookkeeping are excluded. The exchange path filters privacy markers and detected credentials in recognized text and metadata. Arbitrary binary formats can still carry private data. Review the archive before sharing it. Use [profile backup](../README.md#privacy-and-recovery) for full disaster recovery.

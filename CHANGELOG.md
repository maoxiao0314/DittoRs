# Changelog

## Unreleased

- Added search by note, alias and retention, CLI pagination, and keyboard navigation by page or to either end of history.
- Reduced work for frequent searches, plain-text paste, large text previews and offline imports without a parent index. Added a [repeatable comparison](docs/PERFORMANCE.md).
- Cancel stale range selections after a history change. Fixed a hover crash in the empty history and vault views. Backups now omit unreferenced payload files awaiting garbage collection.
- Added Linux CI for the portable crates and [private reporting guidance](SECURITY.md).

- Updated the light and dark themes, added removable search filters and contextual shortcut hints, and improved image zoom and preview loading.
- Added grouped settings with live updates and a read-only import prompt for empty profiles. Background refreshes preserve open menus and multi-selection. Desktop notifications leave the target window focused.
- Standardized the Windows application and command-line names as `dittors.exe` and `dittors-cli.exe`. Update scripts and shortcuts. If sign-in startup is enabled, turn it off in the old app before switching and enable it in the new app.
- Added a multi-resolution application icon, executable version information and a release check for the embedded PerMonitorV2 manifest.
- Added English and Chinese guides, contribution instructions and native Windows CI.

## 1.0.0

- Search clipboard history by text, application, format, group, pin state, file path or offline OCR text.
- Import offline Ditto databases in batches, preserving original formats, groups, aliases and sticky order.
- Organize clips into nested groups, transform text, bind shortcuts, paste multiple selections or advance through a queue.
- Preview text, colors and images, pin images to the desktop and customize the light and dark themes.
- Filter sensitive live captures, keep temporary entries in memory or save encrypted entries in a separate vault.
- Export and restore profiles, inspect storage integrity and configure per-user startup.

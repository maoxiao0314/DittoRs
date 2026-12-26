# DittoRs privacy policy

DittoRs works offline by default on Windows, Linux and macOS. It collects no telemetry. Capture, search and supported OCR run locally.

## History and protection rules

Ordinary history, images and file paths are stored unencrypted in your data directory. Backups include ordinary history and configuration in plain text. Vault entries stay encrypted. JSONL exports omit the vault but can contain private data in ordinary history or binary attachments.

Deleting an entry removes it from history. A shared pack can still contain unused bytes until collection and compaction. Deletion does not securely erase old pages, backups or copies outside DittoRs.

Short-search indexes in the profile database and `.short-terms-v2` contain keyed term identifiers and row references. Protect these files along with ordinary history. In the optional split mode the desktop and background processes exchange local requests through private pipes on this device.

In **Settings → Privacy**, system flags are checked before reading clipboard content. Turning this protection off can save passwords copied from password managers. Text exceptions cannot bypass these flags or an ignored source. Copies that match enabled text rules are skipped by default. You can choose temporary memory storage or initialize an encrypted vault instead.

Built-in detectors cover private keys and certificates, known API key prefixes, password assignments and connection strings, Bearer tokens and JWTs, and high-entropy strings. Categories can overlap. The same text checks guard OCR results and prevent saving sensitive text edits. Detection is imperfect. Changing rules does not reclassify existing history or encrypt imports. OCR runs after image capture, so a protected result cannot remove the original screenshot.

An explicit authorization header can contain a short Bearer token. The detector also checks later matches on the same input when the first occurrence looks like prose or code. A credential-shaped value can still be legitimate text. Use the in-memory tester to check your own examples.

Changing text rules invalidates cached thumbnails and pending preview work. In background mode the profile owner remembers IDs of images flagged by OCR across popup restarts for the lifetime of that owner. This costs memory as the set grows. This guard does not erase saved images, re-scan old history or persist a new classification across app restarts.

Custom keywords are literal, case-sensitive substrings. Regular expressions use Rust regex syntax. An exception allows the **whole matching text**, including any secrets it contains. Other clipboard representations are still checked independently. Prefer narrow exceptions such as `^project-0$`. Protection and exception lists each accept up to 32 entries of at most 256 bytes each. Invalid, excessively complex or empty-matching patterns are rejected.

Rules are saved in `config.toml` in plain text. Use synthetic examples in the rule tester. The tester evaluates the text in memory and does not save it to history, configuration or logs. Copying a sample in another application can still trigger normal capture before it reaches the tester. Optional skip notices show only a category. Locking the vault cannot recall content already copied elsewhere.

## Vault sessions and hidden windows

The default popup stays in memory while hidden. In optional background mode, a native process still monitors the clipboard when the renderer exits. Hiding or unloading the UI does not pause monitoring. Use Pause to stop new captures.

Unlocking starts a local Vault broker for that session. It handles key derivation and decryption. Locking revokes pending private copies and ends that session. Previously copied text can remain in another application or the system clipboard. Windows text checks include native UTF-16 URL and filename formats even without a byte-order mark.

## Optional update checks

A manual check or an explicitly enabled periodic check uses system curl to request the [latest release metadata](https://api.github.com/repos/maoxiao0314/DittoRs/releases/latest) over HTTPS with the fixed user agent `DittoRs`. GitHub receives ordinary connection metadata such as your IP address. DittoRs sends no device identifiers, clipboard history, settings or diagnostic reports. Version comparison happens locally. Automatic checks run at most once per 24 hours per profile. Checking never installs an update.

[Data directory and recovery options](README.md#privacy-and-recovery) · [Report a security issue](SECURITY.md)

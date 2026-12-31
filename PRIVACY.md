# DittoRs privacy policy

DittoRs works offline by default on Windows, Linux and macOS. It collects no telemetry. Capture, search and image recognition run locally. Disable automatic OCR in Settings → Privacy to recognize images only on request.

Source builds after v0.11.10 include PP-OCRv6 Tiny in the companion `dittors-cli` executable. DittoRs pipes grayscale image tiles to that local process for Tiny, Small and compatible ONNX or RTen models. Only a selected `.traineddata` file uses an installed Tesseract executable. DittoRs writes no temporary OCR input images. Use trusted models and executables. The subprocess timeout does not limit peak memory or sandbox untrusted models.

The configuration and its backups include the absolute path of an external model. Keep a separate copy of the model and any dictionary. Diagnostics report the load status without printing the path.

## What stays on disk

**Ordinary history is unencrypted.** Treat the entire profile as private. It can include clipboard text, screenshots, file paths, source application names, OCR results, notes, aliases and your configuration. Some short text lives directly in SQLite. Other payloads use shared packs or individual files. Keep database sidecars and the `.short-terms-v2` search index private too.

A [profile backup](docs/MIGRATION.md#upgrading-dittors) includes ordinary history and configuration without encryption. Vault entries remain encrypted. JSONL exports omit the vault, but their text and attachment directories may contain private information. Review both before sharing.

Deleting an item removes it from history. A shared pack can retain unused bytes until collection and compaction. Deletion does not securely erase old database pages, backups or copies outside DittoRs. The Windows installer preserves your profile when you uninstall the app.

Dragging an ordinary screenshot on Windows can create an unencrypted PNG in the user’s temporary directory for apps that accept only files. DittoRs checks the text formats and available OCR before staging. A cancelled drop releases the file. After a successful drop the receiving app has up to ten minutes to open it. DittoRs retains at most 16 such files and releases them on session lock or normal exit. A crash, a file in use or an app that made its own copy can leave data behind.

## History and protection rules

In **Settings → Privacy**, choose how to handle new copies. By default, DittoRs checks supported privacy markers before reading the clipboard payload. These include Windows history exclusions, the Linux password-manager hint and macOS concealed or transient pasteboard types. Disabling this protection can save passwords copied from other apps.

You can exclude recognized source apps. On Wayland the source app is unknown, so setting `ignore_unknown_source = true` can stop normal capture. Text exceptions never override an ignored source or an enabled system marker.

App names are hints. Windows checks the clipboard owner for the current change. On X11, a selection owner may identify its client. On macOS, an app may declare a source bundle identifier. These declarations are not authenticated. Neither a declared source nor a screenshot's contents can override a blocked foreground app on macOS. DittoRs does not reconstruct missing names from OCR or from the window visible in a screenshot.

The built-in text rules recognize private keys and certificates, known API key prefixes, password assignments and connection strings, Bearer tokens and JWTs, and high-entropy strings. Password fields include compound labels such as `Wi-Fi密码` and `login_password`, followed by `=`, `＝`, `:` or `：`. The rules inspect multiple representations, including supported Windows UTF-16 URL and filename formats. A short Bearer token in an authorization header can trigger protection.

| When a text rule matches | What happens |
| --- | --- |
| `skip` (default) | Drop the copy without adding it to history. |
| `ephemeral` | Keep matching text in memory until expiry, 60 seconds by default. |
| `vault` | Save matching text in the separate encrypted vault. Create the vault with a master password first. It can accept new entries while locked. |

Windows skips the entire capture when the Unicode text exceeds the configured limit. A burst warning counts large jumps in the clipboard sequence number, which can include format changes. It cannot reconstruct overwritten copies or say how many were lost. Use [file import](docs/MIGRATION.md) for bulk transfers.

### Custom rules and exceptions

Keywords are literal, case-sensitive substrings. Regular expressions use Rust regex syntax. Protection and exception lists each accept up to 32 entries of at most 256 bytes each. Invalid, excessively complex or empty-matching expressions are rejected.

An exception allows the **whole matching text**, including any secrets it contains. Other clipboard representations are checked separately. Prefer narrow exceptions such as `^project-0$`. Rules are saved in plain text in `config.toml`. Never use an actual password as a rule.

Use **Test saved rules** with invented text. The tester runs in memory and does not save its input to history, configuration or logs. It checks text only. Copying a sample from another app can trigger capture before it reaches the tester. Optional skip notices show only a rule category.

### Limits of detection

Detection can miss secrets or flag ordinary text. The rules also check text edits and OCR results, but changing them does not encrypt earlier history or imports. OCR runs after image capture. Rejecting sensitive OCR text does not remove the underlying screenshot. Pause monitoring before copying private images.

Changing rules invalidates cached thumbnails and pending preview work. In background mode the profile owner remembers the IDs of images flagged by OCR across popup restarts. This protection lasts until the owner exits. It does not re-scan old history.

## Vault sessions and hidden windows

The Windows vault disconnects the input method context while a passphrase field has focus and restores it on blur. Passphrase fields reject composition updates on all platforms. On X11, an external input method can see keystrokes before the application receives them. Switch to a trusted direct keyboard layout before entering a passphrase.

The default popup stays in memory when hidden. With `--daemon` or a positive `idle_unload_ui_secs`, a background process owns the profile and can continue monitoring after the UI worker exits. The two processes exchange requests over local pipes. Hiding the popup does not pause capture. Choose **Pause Monitoring** from the tray or menu bar where available.

A separate local Vault broker derives the decryption key and handles one unlocked session. The vault locks after 300 seconds of inactivity by default. Locking revokes pending private copies and ends the session. It cannot recall text already on the system clipboard or in another application.

## Optional OCR model download

**Settings → Privacy → Text recognition → Download & use** requests PP-OCRv6 Small from ModelScope over HTTPS using system curl. ModelScope and its download service can see the requested model and ordinary connection metadata such as your IP address. DittoRs sends no screenshots, recognized text or profile data. It checks the byte count and SHA-256 and runs a local test before enabling the model. A valid cached copy in the profile’s `models/` folder avoids a new download. **Use built-in** restores Tiny and leaves the cached file on disk.

## Optional update checks

Use **Settings → About → Check for updates** to request the [latest release metadata](https://api.github.com/repos/maoxiao0314/DittoRs/releases/latest) from GitHub. **Check once a day** is off by default. When enabled, the profile owner records the automatic attempt in `.last-update-check` and waits at least 24 hours before another automatic check. Manual checks remain available.

The request uses system curl over HTTPS with the fixed user agent `DittoRs`. GitHub receives ordinary connection metadata such as your IP address. DittoRs sends no device identifiers, clipboard history, settings or diagnostic reports. The same response supplies the release notes. DittoRs displays them as plain text without fetching embedded resources. The installed version’s notes are bundled with the app. Version comparison happens locally. Checking never installs an update.

Choosing **Update and restart** on a registered Quick setup or MSI installation requests the release metadata again and downloads the matching installer from GitHub over HTTPS. DittoRs checks its size and SHA-256 against the release metadata before closing and handing off to the corresponding installer. This verifies the download against GitHub’s metadata. The app does not independently verify a publisher signature. GitHub and its download service can see the request and the requested architecture.

**Resume browsing history** is off by default. It keeps ordinary search text, the group and row identities in memory across hides. Searches flagged by the active privacy policy are excluded. Session lock, exit or turning off the option clears the bookmark. Online recompression reads local history objects and writes temporary files in the profile. It sends no data to a server.

[Data directory and recovery options](README.md#privacy-and-recovery) · [Report a security issue](SECURITY.md)

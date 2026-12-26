# Import from CopyQ

Export the tabs you want from CopyQ to an **unencrypted** file. Omit settings and commands. The file can contain private content, so keep it in a local folder you control. Import into a separate profile first.

The examples use Windows PowerShell. On Linux or macOS, run `dittors-cli` with native paths and the same flags. The macOS disk image includes the CLI at `/Applications/DittoRs.app/Contents/MacOS/dittors-cli` after installation. Paths inside a clip still refer to the original filesystem.

```powershell
dittors-cli.exe import-copyq .\tabs.cpq --out .\preview --limit 100
dittors-cli.exe import-copyq .\tabs.cpq --out .\preview
```

- The reader accepts unencrypted CopyQ v1–v4 archives, including compressed items. It flattens tabs into ordinary history, maps UTF-8 text, HTML, RTF, PNG, notes and owner titles, and keeps other public MIME payloads under their format names. It never runs imported commands or applies preferences.
- For a folder, select a directory containing **only exports**. The reader visits regular files in name order without recursion, including plain `*_tab_*.dat` streams, `.cpq`, `.json`, `.jsonl` and `.txt`. Use a tab export for a live profile, encrypted data or tabs that keep attachments in separate files.
- UTF-8 text uses one clip per line. JSON accepts a string, an object like `{"text":"example","note":"sample"}`, a list of these, or an object with an `items` list. MIME keys such as `text/plain` can also hold strings. JSONL uses one string or item object per line. These are script-friendly inputs, separate from CopyQ's binary format.
- The limit is 25 MiB per decoded binary item, text line, JSONL row or entire JSON document. Hidden and secret items, external `FILE:` references and damaged payloads are skipped. Corrupt framing can prevent recovery of the rest of a tab. Unknown container types and encrypted v5 exports are rejected.

A truncated array or an impossible Qt length cannot turn an end-of-file marker into an allocation request. An empty compressed value is distinct from a damaged stream. The [decoder tests](../crates/clip-migrate/src/copyq/tests.rs) also cover invalid QVariant values and private records.

The reader follows CopyQ's [archive layout](https://github.com/hluk/CopyQ/blob/d2f24b4082aa52955a8ee9cbe9b3ca0ef04d59ae/src/gui/mainwindow.cpp#L2295-L2392), [item stream](https://github.com/hluk/CopyQ/blob/d2f24b4082aa52955a8ee9cbe9b3ca0ef04d59ae/src/item/serialize.cpp#L527-L600) and [MIME names](https://github.com/hluk/CopyQ/blob/d2f24b4082aa52955a8ee9cbe9b3ca0ef04d59ae/src/common/mimetypes.cpp).

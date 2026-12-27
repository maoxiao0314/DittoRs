"""Extract the tagged section without interpreting headings in fenced code."""

import re
import sys
from pathlib import Path

from package import markdown_prose


def extract(changelog: str, tag: str) -> str:
    start = None
    end = len(changelog)
    for heading in re.finditer(r"^##[ \t]+(\S+).*", markdown_prose(changelog), re.M):
        if start is not None:
            end = heading.start()
            break
        if heading[1] == tag:
            start = heading.end()
    notes = changelog[start:end].strip() if start is not None else ""
    return notes or (
        f"DittoRs {tag} for Windows, Linux and macOS.\n\n"
        "Check your download against `SHA256SUMS.txt` and verify its GitHub build provenance."
    )


if __name__ == "__main__":
    tag, output = sys.argv[1:]
    text = Path("CHANGELOG.md").read_text(encoding="utf-8")
    Path(output).write_text(extract(text, tag) + "\n", encoding="utf-8")

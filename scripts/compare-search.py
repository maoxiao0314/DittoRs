"""Compare two Linux release CLIs on the same disposable history. Requires GNU time."""

import argparse
import re
import subprocess
import tempfile
import time
from pathlib import Path
from statistics import median


def compare(binaries, profile, query, limit, count_only):
    rss = profile.parent / "peak-kib"
    args = ["--data-dir", profile, "search", query, "--limit", str(limit)]
    if count_only:
        args.append("--count-only")
    samples = [[], []]
    expected = None
    for run in range(10):
        for side in (run % 2, 1 - run % 2):
            cmd = ["/usr/bin/time", "-o", rss, "-f", "%M", binaries[side], *args]
            start = time.perf_counter()
            output = subprocess.check_output(cmd, text=True)
            wall = round((time.perf_counter() - start) * 1000, 3)
            timer = re.search(r"elapsed_ms=([0-9.]+)", output)
            if not timer:
                raise ValueError("Expected elapsed_ms in the search header")
            result = output[: timer.start()] + output[timer.end() :]
            if expected is None:
                expected = result
            elif expected != result:
                raise ValueError(
                    f"Results differ for {query!r}, count_only={count_only}"
                )
            if run:
                samples[side].append((float(timer[1]), wall, int(rss.read_text())))
    label = f"{query or '(all)'}{' [count]' if count_only else ''}"
    print(
        label,
        limit,
        *(median(column) for part in samples for column in zip(*part)),
        sep="\t",
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--count", type=int, default=100_000)
    args = parser.parse_args()
    binaries = [path.resolve(strict=True) for path in (args.baseline, args.candidate)]
    with tempfile.TemporaryDirectory(prefix="dittors-comparison-") as tmp:
        profile = Path(tmp) / "synthetic"
        subprocess.run(
            [binaries[0], "--data-dir", profile, "bench", "--count", str(args.count)],
            check=True,
            stdout=subprocess.DEVNULL,
        )
        print(
            "query\tlimit\tbase_ms\tbase_wall_ms\tbase_KiB\tnew_ms\tnew_wall_ms\tnew_KiB"
        )
        for query in (
            "",
            "剪贴板",
            "9999",
            "xyz_missing",
            "中文",
            "app:code 中文",
            "type:text pin:true app:code",
            "file:模块1 type:img",
            "file:模块1 ocr:无",
        ):
            compare(binaries, profile, query, 20, False)
        for query in ("剪贴板", "9999", "app:code 中文", "", "中文"):
            compare(
                binaries,
                profile,
                query,
                args.count if query in ("", "中文") else 20,
                True,
            )


if __name__ == "__main__":
    main()

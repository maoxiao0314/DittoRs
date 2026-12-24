"""Compare two release CLIs on independent copies of one disposable history."""

import argparse
import re
import shutil
import subprocess
import tempfile
import time
from pathlib import Path
from statistics import median


def compare(binaries, profiles, query, limit, count_only):
    args = ["search", query, "--limit", str(limit)]
    if count_only:
        args.append("--count-only")
    samples = [[], []]
    expected = None
    for run in range(10):
        for side in (run % 2, 1 - run % 2):
            cmd = [binaries[side], "--data-dir", profiles[side], *args]
            start = time.perf_counter()
            output = subprocess.check_output(cmd, encoding="utf-8")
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
                samples[side].append((float(timer[1]), wall))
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
    if args.count < 1:
        parser.error("--count must be positive")
    binaries = [path.resolve(strict=True) for path in (args.baseline, args.candidate)]
    with tempfile.TemporaryDirectory(prefix="dittors-comparison-") as tmp:
        profiles = [Path(tmp) / name for name in ("baseline", "candidate")]
        subprocess.run(
            [binaries[0], "--data-dir", profiles[0], "bench", "--count", str(args.count)],
            check=True,
            stdout=subprocess.DEVNULL,
        )
        # A new build may install indexes on open. Never let those affect
        # the baseline. Search only needs metadata from this closed fixture.
        wal = profiles[0] / "history.db-wal"
        if wal.exists() and wal.stat().st_size:
            raise RuntimeError("Synthetic history still has an uncheckpointed WAL")
        profiles[1].mkdir()
        shutil.copyfile(profiles[0] / "history.db", profiles[1] / "history.db")
        print("query\tlimit\tbase_ms\tbase_wall_ms\tnew_ms\tnew_wall_ms")
        for query in (
            "",
            "剪贴板",
            "9999",
            "xyz_missing",
            "中文",
            "无",
            "alias:be",
            "ocr:编译",
            "中文 alias:be",
            "type:code",
            "type:link",
            "app:code 中文",
            "type:text pin:true app:code",
            "type:text 剪贴板",
            "file:模块1 type:img",
            "file:模块1 ocr:无",
            "keep:true",
            "pin:true 剪贴板",
            "note:待复核",
            "type:img 剪贴板",
        ):
            compare(binaries, profiles, query, 20, False)
        full_counts = (
            "",
            "中文",
            "无",
            "alias:be",
            "alias:无",
            "ocr:编译",
            "中文 alias:be",
            "keep:true",
            "type:code",
            "type:link",
        )
        for query in ("剪贴板", "9999", "app:code 中文", *full_counts):
            compare(
                binaries,
                profiles,
                query,
                args.count if query in full_counts else 20,
                True,
            )


if __name__ == "__main__":
    main()

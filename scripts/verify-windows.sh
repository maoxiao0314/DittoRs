#!/usr/bin/env bash
# Run in a WSL2 terminal on an unlocked Windows desktop.
set -euo pipefail
cd "$(dirname "$0")/.."
case "$#" in
    0) mode=tests ;;
    1) mode=$1 ;;
    *) mode=invalid ;;
esac
case "$mode" in
    tests|--with-paste|--paste-only) ;;
    *) echo "usage: bash $0 [--with-paste | --paste-only]" >&2; exit 2 ;;
esac

umask 077
base="$PWD/target/verification/phase-c"
mkdir -p "$base"
run=$(mktemp -d "$base/host-$(date +%Y%m%d-%H%M%S)-XXXXXX")
printf '%s\n' "$run" > "$base/host-latest.txt"
exec > >(tee "$run/run.log") 2>&1
trap 'rc=$?; echo "overall_exit=$rc" | tee -a "$run/status.txt"; echo "Logs: $run"' EXIT
echo "Logs: $run"
echo "mode=$mode commit=$(git rev-parse --short HEAD) started=$(date -Is)"

# Reuse a checkout-local xwin cache if this checkout has one.
if [[ -d target/m5-cargo/registry && -d target/m5-msvc ]]; then
    export CARGO_HOME="$PWD/target/m5-cargo" XWIN_CACHE_DIR="$PWD/target/m5-msvc"
    export XDG_CACHE_HOME="$PWD/target/m5-cache" RUSTC_WRAPPER="" CARGO_NET_OFFLINE=true
fi
export RUST_BACKTRACE=1 RUST_TEST_NOCAPTURE=1 CARGO_TERM_COLOR=never
export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUNNER=/usr/bin/env

failed=0
check() {
    local name=$1 rc=0
    shift
    echo "[$(date -Is)] $name"
    "$@" 2>&1 | tee "$run/$name.log" || rc=$?
    echo "$name=$rc" | tee -a "$run/status.txt"
    if (( rc )); then failed=1; fi
}

if [[ $mode != --paste-only ]]; then
    check workspace cargo xwin test --workspace --target x86_64-pc-windows-msvc
    if grep -q 'test failed, to rerun pass .*clip-app' "$run/workspace.log"; then
        check nonwindow cargo xwin test -p clip-app --target x86_64-pc-windows-msvc -- --skip quick_paste::window_test
    fi
fi
if [[ $mode != tests ]]; then
    echo "This replaces the Windows clipboard with synthetic JSON. Leave the two blank test windows focused."
    release="$PWD/target/x86_64-pc-windows-msvc/release"
    sha256sum "$release"/{dittors,dittors-cli}.exe
    python3 - "$run" <<'PY'
import pathlib, sqlite3, sys
folder = pathlib.Path(sys.argv[1])
text = '{"window": "Quick paste", "theme": "system", "preview": true, "shortcuts": ["Ctrl+G", "F3"]}'
(folder / "sample.json").write_text(text, encoding="ascii")
with sqlite3.connect(folder / "sample.db") as db:
    db.executescript("""
        CREATE TABLE Main(lID INTEGER PRIMARY KEY, mText TEXT, lDate INTEGER);
        CREATE TABLE Data(lID INTEGER PRIMARY KEY, lParentID INTEGER, strClipBoardFormat TEXT, ooData BLOB);
    """)
    db.execute("INSERT INTO Main VALUES(1, ?, 1700000000)", (text,))
    db.execute("INSERT INTO Data VALUES(1,1,'CF_UNICODETEXT',?)", ((text + "\0").encode("utf-16le"),))
PY
    export DITTORS_TEST_ROOT="$PWD" DITTORS_TEST_RUN="$run"
    export WSLENV="DITTORS_TEST_ROOT/p:DITTORS_TEST_RUN/p${WSLENV:+:$WSLENV}"
    # shellcheck disable=SC2016  # PowerShell expands the variables on Windows.
    check paste powershell.exe -NoProfile -NonInteractive -STA -Command '
        $ErrorActionPreference = "Stop"
        [Console]::OutputEncoding = [Text.Encoding]::UTF8
        $root = $env:DITTORS_TEST_ROOT
        $logs = $env:DITTORS_TEST_RUN
        if (!$root -or !$logs) { throw "Missing WSL test paths" }
        $tmp = Join-Path $env:TEMP ("DittoRS-Test-" + [guid]::NewGuid().ToString("N"))
        $null = New-Item -ItemType Directory -Path $tmp
        try {
            Copy-Item -LiteralPath "$root\scripts\Test-QuickPaste.ps1" -Destination $tmp
            & "$tmp\Test-QuickPaste.ps1" -Root $root -Logs $logs
        } finally {
            Remove-Item -LiteralPath "$tmp\Test-QuickPaste.ps1" -ErrorAction SilentlyContinue
            if (!(Get-ChildItem -LiteralPath $tmp -Force)) { Remove-Item -LiteralPath $tmp }
        }
    '
fi
exit "$failed"

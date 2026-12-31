#!/usr/bin/env bash
# Build the x86-64 glibc release. Keep the linker script away from unwinding
# test harnesses, proc macros and build scripts, including cargo test --release.
set -euo pipefail
cd "$(dirname "$0")/.."
# Keep repeated source locations independent of the builder's home directory.
# Preserve argument boundaries for workspaces and toolchains with spaces.
if [[ -v CARGO_ENCODED_RUSTFLAGS ]]; then
    IFS=$'\x1f' read -r -a flags <<< "$CARGO_ENCODED_RUSTFLAGS"
else
    read -r -a flags <<< "${RUSTFLAGS:-}"
fi
sysroot=$(rustc --print sysroot)
flags+=(-Cforce-unwind-tables=no "--remap-path-prefix=$PWD=." "--remap-path-prefix=$sysroot=rust")
# Populate the registry even on a clean runner. Drop the mirror name and hash
# from embedded source locations, keeping the crate, version and source file.
fetch=(--locked --target x86_64-unknown-linux-gnu)
for arg in "$@"; do
    case "$arg" in --offline|--frozen) fetch+=("$arg") ;; esac
done
cargo fetch "${fetch[@]}"
for registry in "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*; do
    if [[ -d $registry ]]; then flags+=("--remap-path-prefix=$registry=deps"); fi
done
CARGO_ENCODED_RUSTFLAGS=$(IFS=$'\x1f'; printf '%s' "${flags[*]}")
export CARGO_ENCODED_RUSTFLAGS

# cc-rs falls back to -Os on GCC. Match Rust's size profile for bundled C
# libraries when the compiler and its linker support a single LTO partition.
cc=${CC_x86_64_unknown_linux_gnu:-${CC:-cc}}
link=()
if [[ -z ${CFLAGS:-}${TARGET_CFLAGS:-}${CFLAGS_x86_64_unknown_linux_gnu:-} ]] &&
    "$cc" -x c - -Oz -flto=auto -ffat-lto-objects -flto-partition=one -o /dev/null \
        <<<'int main(void) { return 0; }' 2>/dev/null; then
    export CFLAGS_x86_64_unknown_linux_gnu='-Oz -flto -ffat-lto-objects'
    link=(-C "linker=$cc" -C link-arg=-flto=auto -C link-arg=-flto-partition=one -C link-arg=-Oz)
fi
for package in clip-app clip-cli; do
    # GNU ld retains separate input records. lld combines .eh_frame before
    # matching the Rust-only input selector in the script.
    cargo rustc --release --locked -p "$package" "$@" -- \
        "${link[@]}" \
        -C panic=abort -C link-arg=-fuse-ld=bfd -C link-arg=-Wl,-T,.cargo/linux-abort.ld
done

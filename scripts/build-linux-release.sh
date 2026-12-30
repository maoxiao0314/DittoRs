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
flags+=(-Cforce-unwind-tables=no "--remap-path-prefix=$PWD=."
    "--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}/registry/src=deps"
    "--remap-path-prefix=$sysroot=rust")
CARGO_ENCODED_RUSTFLAGS=$(IFS=$'\x1f'; printf '%s' "${flags[*]}")
export CARGO_ENCODED_RUSTFLAGS
for package in clip-app clip-cli; do
    # GNU ld retains separate input records. lld combines .eh_frame before
    # matching the Rust-only input selector in the script.
    cargo rustc --release --locked -p "$package" "$@" -- \
        -C panic=abort -C link-arg=-fuse-ld=bfd -C link-arg=-Wl,-T,.cargo/linux-abort.ld
done

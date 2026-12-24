#!/usr/bin/env bash
# Build the x86-64 glibc release. Keep the linker script away from unwinding
# test harnesses, proc macros and build scripts, including cargo test --release.
set -euo pipefail
cd "$(dirname "$0")/.."
export RUSTFLAGS="${RUSTFLAGS:-} -C force-unwind-tables=no"
for package in clip-app clip-cli; do
    # GNU ld retains separate input records. lld combines .eh_frame before
    # matching the Rust-only input selector in the script.
    cargo rustc --release --locked -p "$package" "$@" -- \
        -C panic=abort -C link-arg=-fuse-ld=bfd -C link-arg=-Wl,-T,.cargo/linux-abort.ld
done

# Source in WSL2 before a release build. Keep local paths out of Rust panics and C assertions.
for root in "$HOME" "$PWD" "${CARGO_HOME:-$HOME/.cargo}"; do
    CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS+=" --remap-path-prefix=$root=."
    CL_FLAGS+=" -fmacro-prefix-map=$root=."
done
unset root
export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS CL_FLAGS

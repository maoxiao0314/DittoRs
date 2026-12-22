#!/usr/bin/env bash
# Match gpui_renderer_d3d11 0.3.0's Windows Release build using WSL Interop.
set -euo pipefail
cd "$(dirname "$0")/.."

fxc=${GPUI_FXC_PATH:-}
if [[ -z $fxc ]]; then
    shopt -s nullglob
    compilers=("/mnt/c/Program Files (x86)/Windows Kits/10/bin/"*/x64/fxc.exe)
    if (( ${#compilers[@]} )); then
        fxc=$(printf '%s\n' "${compilers[@]}" | sort -V | tail -1)
    fi
fi
if [[ ! -f $fxc ]]; then
    echo 'Set GPUI_FXC_PATH to the WSL path of the Windows SDK x64/fxc.exe.' >&2
    exit 1
fi

source_file=$(cargo metadata --locked --format-version 1 --filter-platform x86_64-pc-windows-msvc |
    python3 -c 'import json, pathlib, sys
renderer, = [p for p in json.load(sys.stdin)["packages"] if p["name"] == "gpui_renderer_d3d11"]
print(pathlib.Path(renderer["manifest_path"]).parent / "src" / "shaders.hlsl")')
out="$PWD/target/gpui-shaders"
mkdir -p "$out"
source_win=$(wslpath -w "$source_file")
out_win=$(wslpath -w "$out")
echo "fxc=$fxc"
echo "source=$source_file"
for module in quad opaque_quad shadow path_tile underline monochrome_sprite subpixel_sprite polychrome_sprite; do
    for stage in vs ps; do
        entry=vertex
        if [[ $stage == ps ]]; then entry=fragment; fi
        file="${module}_$stage.cso"
        "$fxc" /nologo /T "${stage}_4_1" /E "${module}_$entry" /Fo "$out_win\\$file" /O3 "$source_win"
        [[ $(head -c 4 "$out/$file") == DXBC ]]
    done
done
echo "Compiled 16 shaders in $out"

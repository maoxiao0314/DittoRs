# Match gpui_renderer_d3d11's release shaders for the Linux cargo-xwin build.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$fxc = $env:GPUI_FXC_PATH
if (-not $fxc) {
    $sdk = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    $fxc = Get-ChildItem "$sdk\*\x64\fxc.exe" -File |
        Sort-Object { [version]$_.Directory.Parent.Name } -Descending |
        Select-Object -First 1 -ExpandProperty FullName
}
if (-not $fxc -or -not (Test-Path -LiteralPath $fxc -PathType Leaf)) {
    throw 'Set GPUI_FXC_PATH to the Windows SDK x64 fxc.exe.'
}

$root = Split-Path -Parent $PSScriptRoot
$manifest = Join-Path $root 'Cargo.toml'
$metadata = cargo metadata --manifest-path $manifest --locked --format-version 1 --filter-platform x86_64-pc-windows-msvc
if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed' }
$renderer = @((ConvertFrom-Json -InputObject $metadata -AsHashtable).packages | Where-Object { $_.name -eq 'gpui_renderer_d3d11' })
if ($renderer.Count -ne 1) { throw 'Expected exactly one gpui_renderer_d3d11 package.' }
$source = Join-Path (Split-Path -Parent $renderer[0].manifest_path) 'src\shaders.hlsl'
$out = Join-Path $root 'target\gpui-shaders'
New-Item -ItemType Directory -Force -Path $out | Out-Null

Write-Host "fxc=$fxc"
Write-Host "source=$source"
$modules = 'quad', 'opaque_quad', 'shadow', 'path_tile', 'underline',
           'monochrome_sprite', 'subpixel_sprite', 'polychrome_sprite'
foreach ($module in $modules) {
    foreach ($stage in 'vs', 'ps') {
        $entry = if ($stage -eq 'vs') { 'vertex' } else { 'fragment' }
        $file = Join-Path $out "${module}_$stage.cso"
        & $fxc /nologo /T "${stage}_4_1" /E "${module}_$entry" /Fo $file /O3 $source
        if ($LASTEXITCODE -ne 0) { throw "fxc failed for $file" }
        $bytes = [IO.File]::ReadAllBytes($file)
        if ([Text.Encoding]::ASCII.GetString($bytes, 0, 4) -ne 'DXBC') {
            throw "Missing DXBC header in $file"
        }
    }
}
Write-Host "Compiled 16 shaders in $out"

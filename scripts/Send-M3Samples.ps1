# Run manually in Windows PowerShell -STA. Each sample replaces the current clipboard.
#Requires -Version 5.1
$ErrorActionPreference = 'Stop'
if ([Threading.Thread]::CurrentThread.GetApartmentState() -ne 'STA') {
    throw 'Start Windows PowerShell with -STA.'
}
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

function Show-DittoRSExpectedEvent([string]$Event) {
    Write-Output "Expect $Event"
    Start-Sleep -Milliseconds 800
}

[Windows.Forms.Clipboard]::SetText('DittoRS sample ' + [char]0x4E2D + [char]0x6587)
Show-DittoRSExpectedEvent 'kind=text'

$bitmap = [Drawing.Bitmap]::new(24, 24)
try {
    $bitmap.SetPixel(4, 5, [Drawing.Color]::Blue)
    [Windows.Forms.Clipboard]::SetImage($bitmap)
} finally {
    $bitmap.Dispose()
}
Show-DittoRSExpectedEvent 'kind=image'

$paths = [Collections.Specialized.StringCollection]::new()
[void]$paths.Add((Join-Path $env:WINDIR 'System32\notepad.exe'))
[Windows.Forms.Clipboard]::SetFileDropList($paths)
Show-DittoRSExpectedEvent 'kind=files files=1'

foreach ($name in 'ExcludeClipboardContentFromMonitorProcessing', 'Clipboard Viewer Ignore', 'CanIncludeInClipboardHistory') {
    $item = [Windows.Forms.DataObject]::new()
    $item.SetText('DittoRS synthetic marker test')
    $flag = [IO.MemoryStream]::new([BitConverter]::GetBytes([uint32]0))
    try {
        $item.SetData($name, $false, $flag)
        [Windows.Forms.Clipboard]::SetDataObject($item, $true, 10, 50)
    } finally {
        $flag.Dispose()
    }
    Show-DittoRSExpectedEvent "ignored ($name)"
}

[Windows.Forms.Clipboard]::SetText('DittoRS paste check')
Show-DittoRSExpectedEvent 'kind=text'

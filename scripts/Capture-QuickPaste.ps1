#Requires -Version 7.0
<#
Build with cargo build --locked --release --workspace and
cargo build --locked -p clip-store --example screenshot.
Run on an unlocked Windows desktop. Still captures never write the clipboard.
-RecordDemo -WithPaste requires ffmpeg and replaces the clipboard with a synthetic color.
#>
param(
    [switch]$IncludePanels,
    [switch]$NarrowData,
    [switch]$Compact,
    [switch]$RecordDemo,
    [ValidateSet('en','zh-CN')]
    [string]$DemoLanguage = 'en',
    [switch]$WithPaste,
    [switch]$CheckDrag,
    [switch]$CheckCorners,
    [string]$BinDir = "$PSScriptRoot\..\target\release",
    [string]$SampleExe = "$PSScriptRoot\..\target\debug\examples\screenshot.exe",
    [string]$OutputDir = "$PSScriptRoot\..\target\verification\screenshots-$([guid]::NewGuid())"
)

$ErrorActionPreference = 'Stop'
if (!$IsWindows) { throw 'Run on an unlocked Windows desktop.' }
if ($Compact -and ($RecordDemo -or $NarrowData)) { throw 'Choose one capture size.' }
if ($RecordDemo) {
    if (!$WithPaste -or $CheckCorners -or $CheckDrag -or $IncludePanels -or $NarrowData) { throw 'Record with -RecordDemo -WithPaste only.' }
    if (Get-Process -Name dittors -ErrorAction SilentlyContinue) { throw 'Exit DittoRs before recording.' }
    $null = Get-Command ffmpeg -CommandType Application
    Add-Type -AssemblyName System.Windows.Forms
}
$exe = (Get-Item -LiteralPath (Join-Path $BinDir 'dittors.exe')).FullName
$sample = (Get-Item -LiteralPath $SampleExe).FullName
$dest = [IO.Directory]::CreateDirectory($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDir)).FullName
if (Get-ChildItem -LiteralPath $dest -Force) { throw 'Choose an empty screenshot directory.' }

if ($CheckCorners) { Add-Type -AssemblyName System.Windows.Forms }
Add-Type -AssemblyName System.Drawing
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public static class DittoRsCapture {
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, [Out] int[] rect);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, [Out] int[] rect);
    [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr h, IntPtr dc, int flags);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out int id);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr h, int msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    static extern IntPtr FindWindowEx(IntPtr parent, IntPtr prev, string cls, string title);

    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern bool AllowSetForegroundWindow(int id);
    [DllImport("user32.dll")] public static extern IntPtr GetClipboardOwner();
    [DllImport("user32.dll")] public static extern uint GetClipboardSequenceNumber();
    public static bool Owns(IntPtr h, int id) {
        return GetWindowThreadProcessId(h, out int owner) != 0 && id == owner;
    }
    public static IntPtr Find(int id, string title, bool listener) {
        var parent = listener ? new IntPtr(-3) : IntPtr.Zero;
        var h = IntPtr.Zero;
        while ((h = FindWindowEx(parent, h, null, title)) != IntPtr.Zero)
            if (Owns(h, id)) return h;
        return IntPtr.Zero;
    }
    public static bool Post(IntPtr listener, int id, int msg, int w, int l) {
        return Owns(listener, id) && PostMessage(listener, msg, new IntPtr(w), new IntPtr(l));
    }
    [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr h, [In, Out] int[] p);
    [DllImport("user32.dll")] static extern IntPtr SendMessageTimeout(IntPtr h, int msg, IntPtr w, IntPtr l, int flags, int timeout, out IntPtr value);

    public static int HitTest(IntPtr h, int id, int x, int y) {
        var p = new int[] {x, y};
        if (!Owns(h,id) || !ClientToScreen(h,p)) throw new Exception("Lost test popup");
        int point = (p[0]&65535) | (p[1]<<16);
        if (SendMessageTimeout(h,0x84,IntPtr.Zero,new IntPtr(point),2,1500,out var hit)==IntPtr.Zero)
            throw new Exception("Hit testing timed out");
        return hit.ToInt32();
    }
    [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h, int a, [Out] int[] r, int size);
    [DllImport("dwmapi.dll")] public static extern int DwmFlush();
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int w, int height, int flags);
    [DllImport("user32.dll")] static extern IntPtr WindowFromPoint(long point);
    public static void VerifyTile(IntPtr popup, int pid, IntPtr mat, int x, int y) {
        if (!Owns(popup, pid)) throw new Exception("Lost synthetic popup");
        for (int j=y;j<y+48;j++) for (int i=x;i<x+48;i++) {
            var hit = WindowFromPoint(((long)j << 32) | (uint)i);
            if (hit != popup && hit != mat) throw new Exception("Corner obscured by another window");
        }
    }
    public static void Capture(IntPtr h, int id, IntPtr dc) {
        // PW_CLIENTONLY | PW_RENDERFULLCONTENT. Never fall back to copying the desktop.
        if (!Owns(h, id) || !IsWindowVisible(h) || !PrintWindow(h, dc, 3) || !Owns(h, id))
            throw new Exception("Unable to capture the synthetic popup");
    }
}
'@

function Save-TestWindow([IntPtr]$Popup, [int]$Owner, [string]$Name) {
    $rect = [int[]]::new(4)
    if (![DittoRsCapture]::GetClientRect($Popup, $rect)) { throw 'Missing client bounds.' }
    $bitmap = [Drawing.Bitmap]::new($rect[2], $rect[3], [Drawing.Imaging.PixelFormat]::Format24bppRgb)
    try {
        # The compositor can return a blank frame just after a window opens.
        for ($attempt = 0; $attempt -lt 5; $attempt++) {
            if ($attempt) { Start-Sleep -Milliseconds 150 }
            $g = [Drawing.Graphics]::FromImage($bitmap)
            try {
                $dc = $g.GetHdc()
                try { [DittoRsCapture]::Capture($Popup, $Owner, $dc) }
                finally { $g.ReleaseHdc($dc) }
            } finally { $g.Dispose() }
            $colors = [Collections.Generic.HashSet[int]]::new()
            for ($x = 5; $x -lt $rect[2]; $x += 13) {
                for ($y = 5; $y -lt $rect[3]; $y += 11) {
                    [void]$colors.Add($bitmap.GetPixel($x, $y).ToArgb())
                }
            }
            if ($colors.Count -ge 5) { break }
        }
        if ($colors.Count -lt 5) { throw 'PrintWindow returned a blank frame.' }
        $file = [IO.File]::Open((Join-Path $dest $Name), [IO.FileMode]::CreateNew)
        try { $bitmap.Save($file, [Drawing.Imaging.ImageFormat]::Png) }
        finally { $file.Dispose() }
        if ($RecordDemo) { return }
        Write-Host "$Name dpi=$([DittoRsCapture]::GetDpiForWindow($Popup)) size=$($rect[2])x$($rect[3])"
    } finally { $bitmap.Dispose() }
}

function Send-TestKey([int]$Key, [int]$ScanCode) {
    # Dispatch to the synthetic popup only. Never send global keyboard input.
    $flags = 1 -bor ($ScanCode -shl 16)
    if (![DittoRsCapture]::Post($popup, $app.Id, 0x100, $Key, $flags) -or
        ![DittoRsCapture]::Post($popup, $app.Id, 0x101, $Key, (0xC0000000 -bor $flags))) {
        throw 'Synthetic popup no longer available.'
    }
}

function Save-CompositedCorners([string]$Suffix) {
    $r = [int[]]::new(4)
    if ([DittoRsCapture]::DwmGetWindowAttribute($popup, 9, $r, 16)) { throw 'No composited bounds.' }
    $mat = [Windows.Forms.Form]::new()
    $image = [Drawing.Bitmap]::new(96, 96)
    $g = [Drawing.Graphics]::FromImage($image)
    try {
        $mat.FormBorderStyle = 'None'
        $mat.ShowInTaskbar = $false
        $mat.StartPosition = 'Manual'
        $mat.Bounds = [Drawing.Rectangle]::FromLTRB(($r[0]-32), ($r[1]-32), ($r[2]+32), ($r[3]+32))
        # Raise only our test windows. Verify every sampled pixel still belongs to the pair.
        if (![DittoRsCapture]::SetWindowPos($popup, [IntPtr](-1), 0, 0, 0, 0, 0x13)) { throw 'Cannot raise test popup.' }
        foreach ($background in 'F7F7F7', '191919') {
            $mat.BackColor = [Drawing.ColorTranslator]::FromHtml("#$background")
            # Show without activation and keep the solid mat just below the test popup.
            if (![DittoRsCapture]::SetWindowPos($mat.Handle, $popup, 0, 0, 0, 0, 0x53)) { throw 'No backdrop.' }
            $mat.Refresh()
            [Windows.Forms.Application]::DoEvents()
            Start-Sleep -Milliseconds 300
            if ([DittoRsCapture]::DwmFlush()) { throw 'DWM unavailable.' }
            for ($n=0; $n -lt 4; ++$n) {
                $x = if ($n % 2) { $r[2]-40 } else { $r[0]-8 }
                $y = if ($n -ge 2) { $r[3]-40 } else { $r[1]-8 }
                [DittoRsCapture]::VerifyTile($popup, $app.Id, $mat.Handle, $x, $y)
                $g.CopyFromScreen($x, $y, (($n%2)*48), (($n -shr 1)*48), [Drawing.Size]::new(48,48))
                [DittoRsCapture]::VerifyTile($popup, $app.Id, $mat.Handle, $x, $y)
            }
            $image.Save((Join-Path $dest "corners$Suffix-$background.png"), [Drawing.Imaging.ImageFormat]::Png)
        }
    } finally {
        [void][DittoRsCapture]::SetWindowPos($popup, [IntPtr](-2), 0, 0, 0, 0, 0x13)
        $g.Dispose(); $image.Dispose(); $mat.Dispose()
    }
}

function Test-Drag([string]$Name, [double]$X, [double]$Y, [bool]$Expected) {
    $scale = [DittoRsCapture]::GetDpiForWindow($popup) / 96.0
    $px = [int]($X * $scale)
    $py = [int]($Y * $scale)
    $desired = if ($Expected) { 2 } else { 1 }
    # GPUI hit-tests the last processed pointer event. Let the synthetic move
    # reach the next frame, even if the desktop just composited the test mat.
    for ($attempt = 0; $attempt -lt 6; ++$attempt) {
        # GPUI coalesces identical WM_MOUSEMOVE coordinates.
        $mx = $px + ($attempt % 2)
        if (![DittoRsCapture]::Post($popup, $app.Id, 0x200, 0, $mx -bor ($py -shl 16))) { throw 'Missing popup.' }
        Start-Sleep -Milliseconds 80
        $hit = [DittoRsCapture]::HitTest($popup, $app.Id, $mx, $py)
        if ($hit -eq $desired) { break }
    }
    Write-Host "hit_test=$Name value=$hit expected_drag=$Expected"
    if ($hit -ne $desired) { throw "Unexpected hit area for $Name" }
}

function Assert-TestSize([int]$Width, [int]$Height) {
    $rect = [int[]]::new(4)
    if (![DittoRsCapture]::GetWindowRect($popup, $rect) -or
        $rect[2] - $rect[0] -ne [Math]::Round($Width * $scale) -or
        $rect[3] - $rect[1] -ne [Math]::Round($Height * $scale)) {
        throw "Expected a $Width x $Height popup at scale $scale."
    }
}

function Test-ResizeEdges([string]$Name) {
    $r = [int[]]::new(4)
    if (![DittoRsCapture]::GetClientRect($popup, $r)) { throw 'No test popup.' }
    $dx = [int]([DittoRsCapture]::GetDpiForWindow($popup) / 32)
    $x = [int]($r[2]/2); $y = [int]($r[3]/2)
    $right = $r[2]-$dx; $bottom = $r[3]-$dx
    $hits = @( @($dx,$y), @($right,$y), @($x,$dx), @($dx,$dx),
               @($right,$dx), @($x,$bottom), @($dx,$bottom), @($right,$bottom) )
    for ($n=0; $n -lt 8; ++$n) {
        $code = [DittoRsCapture]::HitTest($popup, $app.Id, $hits[$n][0], $hits[$n][1])
        if ($code -ne (10+$n)) { throw "Resize hit in $Name direction $n returned $code" }
    }
    Write-Host "resize=$Name hits=8/8"
}

function Select-PinnedSample {
    1..8 | ForEach-Object { Send-TestKey 0x26 0x148 }
}

function Wait-Demo([scriptblock]$Ready) {
    $timeout = [Diagnostics.Stopwatch]::StartNew()
    do {
        [Windows.Forms.Application]::DoEvents()
        if (& $Ready) { return }
        Start-Sleep -Milliseconds 15
    } while ($timeout.ElapsedMilliseconds -lt 6000)
    throw "Demo timed out waiting for $Ready"
}

function New-PasteTarget {
    $form = [Windows.Forms.Form]::new()
    $form.Text = "DittoRs · Paste test $PID"
    $form.StartPosition = 'CenterScreen'
    $form.ClientSize = [Drawing.Size]::new(800, 400)
    $form.BackColor = [Drawing.ColorTranslator]::FromHtml('#1D1F23')
    $form.Padding = [Windows.Forms.Padding]::new(56)
    $heading = [Windows.Forms.Label]::new()
    $heading.Text = if ($DemoLanguage -eq 'zh-CN') { '设计规范   /   强调色' } else { 'Design tokens   /   Accent color' }
    $heading.Dock = 'Top'
    $heading.Height = 84
    $heading.ForeColor = [Drawing.ColorTranslator]::FromHtml('#B9C5D5')
    $heading.Font = [Drawing.Font]::new('Segoe UI', 16)
    $field = [Windows.Forms.TextBox]::new()
    $field.Name = 'sample'
    $field.Dock = 'Fill'
    $field.Multiline = $true
    $field.BorderStyle = 'None'
    $field.BackColor = $form.BackColor
    $field.ForeColor = [Drawing.ColorTranslator]::FromHtml('#9BBEFF')
    $field.Font = [Drawing.Font]::new('Consolas', 32)
    $form.Controls.AddRange(@($field, $heading))
    $form.Show()
    $form.Activate()
    [void]$field.Focus()
    [Windows.Forms.Application]::DoEvents()
    return $form
}

function Invoke-DemoClick([double]$X, [double]$Y) {
    $point = [int]($X * $scale) -bor ([int]($Y * $scale) -shl 16)
    foreach ($message in 0x200, 0x201, 0x202) {
        if (![DittoRsCapture]::Post($popup, $app.Id, $message, [int]($message -eq 0x201), $point)) {
            throw 'Lost the synthetic popup.'
        }
        Start-Sleep -Milliseconds 18
    }
}

function Write-Demo([string]$Output) {
    $dest = [IO.Directory]::CreateDirectory("$work\frames").FullName
    $rect = [int[]]::new(4)
    if (![DittoRsCapture]::GetClientRect($popup, $rect)) { throw 'No popup bounds.' }
    $scale = [DittoRsCapture]::GetDpiForWindow($popup) / 96.0
    $width = $rect[2] / $scale
    if ($width -lt 950) { throw 'Use a display wide enough for the preview pane.' }
    $form.ClientSize = [Drawing.Size]::new($rect[2], $rect[3])
    $sequence = [DittoRsCapture]::GetClipboardSequenceNumber()
    $clock = [Diagnostics.Stopwatch]::StartNew()
    for ($i = 0; $i -lt 90; $i++) {
        [Windows.Forms.Application]::DoEvents()
        $clock.Restart()
        if ($i -le 78 -and [DittoRsCapture]::GetForegroundWindow() -ne $popup) { throw "Popup lost focus at $i." }
        switch ($i) {
            10 { Send-TestKey 0x44 0x20 } # ditto
            12 { Send-TestKey 0x49 0x17 }
            14 { Send-TestKey 0x54 0x14 }
            16 { Send-TestKey 0x54 0x14 }
            18 { Send-TestKey 0x4F 0x18 }
            29 { 1..5 | ForEach-Object { Send-TestKey 8 14 } }
            34 { Invoke-DemoClick 277 76 } # Code
            45 { Invoke-DemoClick 30 76 }  # All
            49 { Send-TestKey 0x28 0x150 }
            51 { Send-TestKey 0x28 0x150 }
            61 { Send-TestKey 0x28 0x150 }
            69 {
                if ([DittoRsCapture]::GetClipboardSequenceNumber() -ne $sequence) { throw 'Clipboard changed.' }
                Invoke-DemoClick ($width - 42) 278 # Copy HEX
            }
            78 {
                if ([DittoRsCapture]::GetClipboardSequenceNumber() -eq $sequence -or
                    ![DittoRsCapture]::Owns([DittoRsCapture]::GetClipboardOwner(), $app.Id)) { throw 'HEX was not copied.' }
                if ($field.TextLength -or !$form.Visible) { throw 'Test target changed.' }
                Send-TestKey 13 28
                Wait-Demo { [DittoRsCapture]::GetForegroundWindow() -eq $form.Handle -and $field.Focused -and $field.Text -ceq '#D97757' }
                Write-Host 'copy_hex=True enter_paste=True exact_text=True focus_restored=True'
            }
        }
        $name = '{0:D3}.png' -f $i
        if ($i -lt 78) { Save-TestWindow $popup $app.Id $name }
        else {
            if ($field.Text -cne '#D97757') { throw 'Test field changed.' }
            Save-TestWindow $form.Handle $PID $name
        }
        if ($i -in 0,25,40,58,68,75,84) { Copy-Item "$dest\$name" -Destination $Output }
        $delay = 80 - $clock.ElapsedMilliseconds
        if ($delay -gt 0) { Start-Sleep -Milliseconds $delay }
    }
    $filter = 'scale=1280:-2:flags=lanczos,split[a][b];[a]palettegen=stats_mode=full[p];[b][p]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle'
    & ffmpeg -v error -framerate 25/2 -i "$dest\%03d.png" -filter_complex $filter -loop 0 "$dest\demo.gif"
    if ($LASTEXITCODE) { throw 'GIF encoding failed.' }
    $bytes = (Get-Item "$dest\demo.gif").Length
    if ($bytes -gt 3MB) { throw "GIF over budget: $bytes bytes" }
    Copy-Item "$dest\demo.gif" -Destination $Output
    Write-Host "demo.gif frames=90 duration_ms=7200 bytes=$bytes loop=0"
}

function Invoke-Capture([string]$Language, [string]$Theme) {
    $config = @"
language = "$Language"
theme = "$Theme"
preview = true
anchor = "center"
hide_on_blur = false
hotkey = "Ctrl+Shift+Alt+F22"
queue_hotkey = "Ctrl+Shift+Alt+F23"
ocr_enabled = false
max_format_bytes = 0
max_total_bytes = 0
[keymap]
settings = "F8"
"@
    if ($NarrowData -or $Compact) {
        $width, $height = if ($Compact) { 336, 256 } else { 520, 360 }
        $config = $config.Replace('preview = true', "preview = false`nwidth = $width`nheight = $height")
    }
    [IO.File]::WriteAllText("$data\config.toml", $config)
    $title = if ($Language -eq 'en') { 'DittoRs QuickPaste' } else { 'DittoRs 快速粘贴' }
    $suffix = if ($Language -eq 'en') { '-en' } else { '' }
    $listener = [IntPtr]::Zero
    $form = $null
    if ($RecordDemo) {
        Write-Host 'Recording synthetic samples. If needed, click inside the blank test field.'
        $form = New-PasteTarget
        $field = $form.Controls['sample']
        Write-Host "test_target_active=$([DittoRsCapture]::GetForegroundWindow() -eq $form.Handle) field_focused=$($field.Focused) desktop_foreground=$([DittoRsCapture]::GetForegroundWindow() -ne [IntPtr]::Zero)"
    }
    $app = [Diagnostics.Process]::Start($info)
    try {
        $timer = [Diagnostics.Stopwatch]::StartNew()
        do {
            if ($app.HasExited -or $timer.ElapsedMilliseconds -gt 20000) { throw 'No test popup.' }
            Start-Sleep -Milliseconds 80
            $listener = [DittoRsCapture]::Find($app.Id, 'DittoRs', $true)
            $popup = [DittoRsCapture]::Find($app.Id, $title, $false)
        } while ($listener -eq [IntPtr]::Zero -or $popup -eq [IntPtr]::Zero)
        Start-Sleep -Milliseconds 600
        if ($RecordDemo) {
            if ([DittoRsCapture]::GetForegroundWindow() -ne $form.Handle) {
                Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
                [Windows.Automation.AutomationElement]::FromHandle($field.Handle).SetFocus()
                $form.Activate()
                [void][DittoRsCapture]::SetForegroundWindow($form.Handle)
            }
            Wait-Demo { [DittoRsCapture]::GetForegroundWindow() -eq $form.Handle -and $field.Focused }
            [void][DittoRsCapture]::AllowSetForegroundWindow($app.Id)
        }
        # WM_HOTKEY for Ctrl+Shift+Alt+F22 goes only to this instance's message window.
        if (![DittoRsCapture]::Post($listener, $app.Id, 0x312, 1, 0x850007)) { throw 'Cannot open test popup.' }
        $timer.Restart()
        while (![DittoRsCapture]::IsWindowVisible($popup)) {
            if ($app.HasExited -or $timer.ElapsedMilliseconds -gt 10000) { throw 'Test popup did not open.' }
            Start-Sleep -Milliseconds 80
        }
        Start-Sleep -Milliseconds 1100
        if ($NarrowData -or $Compact) {
            $scale = [DittoRsCapture]::GetDpiForWindow($popup) / 96.0
            Assert-TestSize $width $height
        }
        if ($NarrowData) {
            Send-TestKey 0x77 0x42 # F8 opens General
            Start-Sleep -Milliseconds 350
            Send-TestKey 0x25 0x14B # General -> About -> Data
            Start-Sleep -Milliseconds 100
            Send-TestKey 0x25 0x14B
            Start-Sleep -Milliseconds 600
            Save-TestWindow $popup $app.Id "data$suffix-$Theme.png"
            Send-TestKey 0x1B 1 # Return to history, enable preview and resize both columns.
            Start-Sleep -Milliseconds 200
            Send-TestKey 0x72 0x3D
            Start-Sleep -Milliseconds 350
            if (![DittoRsCapture]::Owns($popup, $app.Id) -or
                ![DittoRsCapture]::SetWindowPos($popup, [IntPtr]::Zero, 0, 0,
                    [int](520 * $scale), [int](360 * $scale), 0x16)) { throw 'Cannot resize the test preview.' }
            Start-Sleep -Milliseconds 500
            Save-TestWindow $popup $app.Id "preview$suffix-$Theme.png"
            return
        }
        # Keep the synthetic pointer off list rows while the hotkey selection settles.
        if (![DittoRsCapture]::Post($popup, $app.Id, 0x200, 0, 112 -bor (24 -shl 16))) { throw 'Missing popup.' }
        Start-Sleep -Milliseconds 180
        # Move back to the pinned row even if the pointer crossed a result on startup.
        Select-PinnedSample
        Start-Sleep -Milliseconds 450
        if ($RecordDemo) {
            if ([DittoRsCapture]::GetForegroundWindow() -eq $form.Handle -and [DittoRsCapture]::Owns($popup, $app.Id)) {
                [void][DittoRsCapture]::SetForegroundWindow($popup)
            }
            Write-Demo $dest
            return
        }
        Save-TestWindow $popup $app.Id "quick-paste$suffix-$Theme.png"
        if ($CheckCorners) { Save-CompositedCorners "$suffix-$Theme" }
        if ($CheckDrag) {
            Test-ResizeEdges history
            # At minimum width the gap between search and tools is the drag area.
            $dragX = if ($Compact) { 195 } else { 16 }
            Test-Drag title $dragX 24 $true
            Test-Drag search 112 24 $false
            $rect = [int[]]::new(4)
            [void][DittoRsCapture]::GetClientRect($popup, $rect)
            $width = $rect[2] * 96.0 / [DittoRsCapture]::GetDpiForWindow($popup)
            Test-Drag settings-button ($width - 26) 24 $false
        }
        if ($Compact) {
            Send-TestKey 0x72 0x3D # F3 adds the inspector without changing the base width.
            Start-Sleep -Milliseconds 500
            Assert-TestSize ($width + 360) $height
            Save-TestWindow $popup $app.Id "preview$suffix-$Theme.png"
            Send-TestKey 0x28 0x150
            Send-TestKey 0x28 0x150
            Start-Sleep -Milliseconds 600
            Save-TestWindow $popup $app.Id "image$suffix-$Theme.png"
            Send-TestKey 0x72 0x3D
            Start-Sleep -Milliseconds 500
            Assert-TestSize $width $height
        }
        if ($IncludePanels) {
            # A hover during PrintWindow may have selected a non-editable image.
            Select-PinnedSample
            Send-TestKey 0x71 0x3C # F2
            Start-Sleep -Milliseconds 600
            Save-TestWindow $popup $app.Id "editor$suffix-$Theme.png"
            if ($CheckDrag) { Test-ResizeEdges editor; Test-Drag editor 72 24 $true }
            Send-TestKey 0x1B 1 # Escape
            Start-Sleep -Milliseconds 200
            Send-TestKey 0x77 0x42 # F8 in this profile
            foreach ($tab in 'general', 'shortcuts', 'paste', 'privacy', 'data', 'about') {
                if ($tab -ne 'general') { Send-TestKey 0x27 0x14D }
                Start-Sleep -Milliseconds 450
                Save-TestWindow $popup $app.Id "$tab$suffix-$Theme.png"
                if ($CheckDrag) {
                    Test-ResizeEdges $tab
                    $dragX = if ($Compact) { $width - 42 } else { 80 }
                    Test-Drag $tab $dragX 24 $true
                    Test-Drag tabs ($width/2) 24 $false
                }
            }
        }
    } finally {
        if (!$app.HasExited) {
            [void][DittoRsCapture]::Post($listener, $app.Id, 0x10, 0, 0)
            if (!$app.WaitForExit(5000)) { $app.Kill(); $app.WaitForExit() }
        }
        $app.Dispose()
        if ($form) { $form.Dispose() }
    }
}

$work = Join-Path $env:TEMP ("DittoRs-Capture-" + [guid]::NewGuid())
$data = Join-Path $work 'history'
$null = New-Item -ItemType Directory -Path $work
$prev = [DittoRsCapture]::SetThreadDpiAwarenessContext([IntPtr]::new(-4))
try {
    Write-Host "screenshots=$dest"
    & $sample $data
    if ($LASTEXITCODE -or !(Test-Path -LiteralPath "$data\history.db")) { throw 'Synthetic profile creation failed.' }
    Copy-Item -LiteralPath $exe -Destination "$work\dittors.exe"
    $info = [Diagnostics.ProcessStartInfo]::new("$work\dittors.exe")
    $info.UseShellExecute = $false
    $info.WorkingDirectory = $work
    $info.ArgumentList.Add('--data-dir')
    $info.ArgumentList.Add($data)
    $null = New-Item -ItemType Directory -Path "$work\local", "$work\roaming"
    $info.Environment['LOCALAPPDATA'] = "$work\local"
    $info.Environment['APPDATA'] = "$work\roaming"
    if ($RecordDemo) { Invoke-Capture $DemoLanguage 'dark'; return }
    foreach ($language in 'en', 'zh-CN') {
        foreach ($theme in 'light', 'dark') { Invoke-Capture $language $theme }
    }
} finally {
    if ($prev -ne [IntPtr]::Zero) { [void][DittoRsCapture]::SetThreadDpiAwarenessContext($prev) }
    Remove-Item -LiteralPath $work -Recurse -Force
}

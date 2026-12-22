# Invoked by verify-windows.sh in a fresh Windows temporary directory.
param([Parameter(Mandatory)][string]$Root, [Parameter(Mandatory)][string]$Logs)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms, System.Drawing, UIAutomationClient, UIAutomationTypes
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public static class QuickPasteTest {
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern uint GetClipboardSequenceNumber();
    [DllImport("user32.dll")] public static extern IntPtr GetClipboardOwner();
    [DllImport("user32.dll")] public static extern bool AllowSetForegroundWindow(int id);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, [Out] int[] rect);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr dc, int flags);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out int id);
    [DllImport("user32.dll")] static extern short GetAsyncKeyState(int key);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr h, int m, IntPtr w, IntPtr l);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    static extern IntPtr FindWindowEx(IntPtr parent, IntPtr prev, string cls, string title);

    public static bool Owns(IntPtr h, int id) {
        int owner;
        return GetWindowThreadProcessId(h, out owner) != 0 && id == owner;
    }
    public static IntPtr Find(int id, string kind) {
        IntPtr parent = kind == "listener" ? new IntPtr(-3) : IntPtr.Zero;
        string title = kind == "listener" ? "DittoRS" : kind == "popup" ? "DittoRS QuickPaste" : null;
        IntPtr h = IntPtr.Zero;
        while ((h=FindWindowEx(parent, h, null, title)) != IntPtr.Zero) {
            if (!Owns(h,id)) continue;
            if (kind != "hud") return h;
            int[] r=new int[4];
            if (IsWindowVisible(h) && GetWindowRect(h,r) && r[2]-r[0]>140 && r[2]-r[0]<1200 &&
                r[3]-r[1]>25 && r[3]-r[1]<300) return h;
        }
        return IntPtr.Zero;
    }
    public static void Post(IntPtr h, int id, int msg, int key, int data) {
        if (!Owns(h,id) || !PostMessage(h,msg,new IntPtr(key),new IntPtr(data)))
            throw new Exception("Wrong test window or message rejected");
    }
    public static void Confirm(IntPtr h, int id) {
        foreach(int key in new[]{16,17,18,91,92})
            if (GetAsyncKeyState(key)<0) throw new Exception("Release modifier keys before the test");
        if (GetForegroundWindow()!=h) throw new Exception("Popup lost focus");
        Post(h,id,0x100,13,0x001C0001);
        Post(h,id,0x101,13,unchecked((int)0xC01C0001));
    }
}
'@

function Wait-Condition([scriptblock]$Test, [int]$TimeoutMs = 3000) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        [Windows.Forms.Application]::DoEvents()
        if (& $Test) { return $true }
        Start-Sleep -Milliseconds 15
    } while ($timer.ElapsedMilliseconds -lt $TimeoutMs)
    return $false
}

function Save-TestNotice([string]$Name) {
    $hud = [QuickPasteTest]::Find($app.Id, 'hud')
    if ($hud -eq [IntPtr]::Zero) { return }
    $bounds = New-Object 'int[]' 4
    if (![QuickPasteTest]::GetWindowRect($hud, $bounds)) { return }
    $bitmap = [Drawing.Bitmap]::new(($bounds[2]-$bounds[0]), ($bounds[3]-$bounds[1]))
    try {
        $g = [Drawing.Graphics]::FromImage($bitmap)
        $dc = $g.GetHdc()
        try {
            if ([QuickPasteTest]::Owns($hud, $app.Id) -and [QuickPasteTest]::PrintWindow($hud, $dc, 2)) {
                $captured = $true
            }
        } finally { $g.ReleaseHdc($dc); $g.Dispose() }
        if ($captured) {
            $bitmap.Save("$Logs\$Name-hud.png", [Drawing.Imaging.ImageFormat]::Png)
            Write-Host "notice=$Name-hud.png"
        }
    } finally { $bitmap.Dispose() }
}

function Test-Paste([string]$Name, [IntPtr]$Window, [int]$Owner, [scriptblock]$GetText, [scriptblock]$Focused) {
    $before = $sequence
    if (![QuickPasteTest]::Owns($Window, $Owner) -or [QuickPasteTest]::GetForegroundWindow() -ne $Window -or
        !(& $Focused) -or (& $GetText).Length) { throw 'Expected a blank, focused test field' }
    if ($sequence -ne [QuickPasteTest]::GetClipboardSequenceNumber()) { throw 'Clipboard changed before the test' }
    # Send WM_HOTKEY only to the isolated listener, never inject a global hotkey.
    [QuickPasteTest]::Post($listener, $app.Id, 0x312, 1, 0x850007)
    if (!(Wait-Condition {
        $active = [QuickPasteTest]::GetForegroundWindow()
        if ($active -notin @([IntPtr]::Zero, $Window, $popup)) { throw 'Unrelated window activated before paste' }
        $active -eq $popup
    } 10000)) {
        throw "No paste attempted. Popup did not take focus. visible=$([QuickPasteTest]::IsWindowVisible($popup))"
    }
    [void](Wait-Condition { $false } 250)
    if ($Name -eq 'notepad') {
        $editor.Refresh()
        if (!$editor.MainWindowTitle.Contains($token)) { throw 'Test tab changed' }
    }
    if (![QuickPasteTest]::Owns($Window, $Owner) -or (& $GetText).Length) { throw 'Test target changed' }
    if ($sequence -ne [QuickPasteTest]::GetClipboardSequenceNumber()) { throw 'Clipboard changed while opening' }
    [QuickPasteTest]::Confirm($popup, $app.Id)
    $returned = Wait-Condition { [QuickPasteTest]::GetForegroundWindow() -eq $Window }
    [void](Wait-Condition { $false } 1200)
    $after = [QuickPasteTest]::GetClipboardSequenceNumber()
    $owned = [QuickPasteTest]::Owns([QuickPasteTest]::GetClipboardOwner(), $app.Id)
    if ($owned) { $script:sequence = $after }
    $active = $returned -and [QuickPasteTest]::GetForegroundWindow() -eq $Window -and (& $Focused)
    $exact = (& $GetText) -ceq $expected
    Write-Host "$Name focus=$active exact_text=$exact clipboard_changed=$($after -ne $before) owned_by_test=$owned"
    if (!$active -or !$exact -or !$owned -or $after -eq $before) {
        Save-TestNotice $Name
        throw 'Expected exact synthetic text, restored focus and test clipboard ownership'
    }
}

function Test-Notepad {
    if (Get-Process -Name Notepad -ErrorAction SilentlyContinue) { throw 'SKIP Notepad is already running' }
    $token = 'DittoRS-' + [guid]::NewGuid().ToString('N')
    $path = Join-Path $work "$token.txt"
    [IO.File]::WriteAllText($path, '')
    Start-Process "$env:WINDIR\System32\notepad.exe" -ArgumentList ('"' + $path + '"')
    Write-Host "If needed, click inside the new blank $token.txt window."
    $editor = $null
    try {
        $timer = [Diagnostics.Stopwatch]::StartNew()
        do {
            Start-Sleep -Milliseconds 200
            $editor = Get-Process -Name Notepad -ErrorAction SilentlyContinue |
                Where-Object { $_.MainWindowTitle.Contains($token) } | Select-Object -First 1
        } while (!$editor -and $timer.ElapsedMilliseconds -lt 10000)
        if (!$editor) { throw 'Could not identify the new Notepad window' }
        $window = $editor.MainWindowHandle
        if (!(Wait-Condition { [QuickPasteTest]::GetForegroundWindow() -eq $window } 20000)) {
            throw 'Notepad did not take focus'
        }
        Start-Sleep -Milliseconds 500
        $field = [Windows.Automation.AutomationElement]::FocusedElement
        if ($field.Current.ProcessId -ne $editor.Id -or !$field.Current.HasKeyboardFocus) { throw 'Wrong Notepad field' }
        $range = $field.GetCurrentPattern([Windows.Automation.TextPattern]::Pattern)
        $read = { $range.DocumentRange.GetText($expected.Length + 4).TrimEnd([char[]](13,10)) }
        Test-Paste 'notepad' $window $editor.Id $read { $field.Current.HasKeyboardFocus }
        $editor.Refresh()
        if ($editor.MainWindowTitle.Contains($token) -and [QuickPasteTest]::GetForegroundWindow() -eq $window -and
            $field.Current.HasKeyboardFocus -and (& $read) -ceq $expected) {
            $pattern = $null
            if ($field.TryGetCurrentPattern([Windows.Automation.ValuePattern]::Pattern, [ref]$pattern) -and !$pattern.Current.IsReadOnly) {
                $pattern.SetValue('')
            }
        }
    } finally {
        if ($editor -and !$editor.HasExited) {
            $editor.Refresh()
            if ($editor.MainWindowTitle.Contains($token) -and $editor.MainWindowTitle -notmatch '^\*' -and
                $range -and !(& $read).Length) { [void]$editor.CloseMainWindow() }
            else { Write-Host 'Close the synthetic Notepad tab without saving if it remains open.' }
        }
    }
}

$expected = [IO.File]::ReadAllText("$Logs\sample.json")
$sequence = [QuickPasteTest]::GetClipboardSequenceNumber()
$work = Join-Path $PSScriptRoot 'profile-test'
$profileDir = Join-Path $work 'data'
$release = Join-Path $Root 'target\x86_64-pc-windows-msvc\release'
$null = New-Item -ItemType Directory -Path $work
$app = $null
$form = $null
$listener = [IntPtr]::Zero
$failures = 0
try {
    $argus = @(Get-Process -Name Argus -ErrorAction SilentlyContinue).Count
    Write-Host "windows=$([Environment]::OSVersion.Version) argus_count=$argus"
    Copy-Item -LiteralPath "$release\dittors.exe" -Destination $work
    & "$release\dittors-cli.exe" import-ditto "$Logs\sample.db" --out $profileDir
    if ($LASTEXITCODE) { throw "Synthetic import exited with $LASTEXITCODE" }
    [IO.File]::WriteAllText("$profileDir\config.toml", @'
hotkey = "Ctrl+Shift+Alt+F22"
queue_hotkey = "Ctrl+Shift+Alt+F23"
max_format_bytes = 0
max_total_bytes = 0
anchor = "center"
ocr_enabled = false
'@)
    $form = [Windows.Forms.Form]::new()
    $form.Text = 'DittoRS - click the empty field, then wait'
    $form.Width = 520
    $field = [Windows.Forms.TextBox]::new()
    $field.Dock = 'Fill'
    $field.Multiline = $true
    $script:sawPaste = $false
    $field.Add_KeyDown({ param($s,$e) if ($e.Control -and $e.KeyCode -eq 'V') { $script:sawPaste = $true } })
    $form.Controls.Add($field)
    $form.Show()
    $form.Activate()
    [void]$field.Focus()
    $initial = [QuickPasteTest]::GetForegroundWindow()
    $app = Start-Process "$work\dittors.exe" -WorkingDirectory $work -PassThru -ArgumentList ('--data-dir "' + $profileDir + '"')
    if (!(Wait-Condition {
        $app.HasExited -or ([QuickPasteTest]::Find($app.Id, 'listener') -ne [IntPtr]::Zero -and
                            [QuickPasteTest]::Find($app.Id, 'popup') -ne [IntPtr]::Zero)
    } 20000) -or $app.HasExited) { throw 'Test app did not start' }
    $listener = [QuickPasteTest]::Find($app.Id, 'listener')
    $popup = [QuickPasteTest]::Find($app.Id, 'popup')
    [void](Wait-Condition { $false } 800)
    $hidden = ![QuickPasteTest]::IsWindowVisible($popup)
    $stole = [QuickPasteTest]::Owns([QuickPasteTest]::GetForegroundWindow(), $app.Id)
    Write-Host "startup_hidden=$hidden app_foreground=$stole foreground_unchanged=$($initial -eq [QuickPasteTest]::GetForegroundWindow())"
    if (!$hidden -or $stole) { $failures++ }
    try {
        Write-Host 'If needed, click inside the empty DittoRS test field.'
        if (!(Wait-Condition { [QuickPasteTest]::GetForegroundWindow() -eq $form.Handle -and $field.Focused } 20000)) {
            throw 'WinForms did not take focus'
        }
        [void][QuickPasteTest]::AllowSetForegroundWindow($app.Id)
        Test-Paste 'winforms' $form.Handle $PID { $field.Text } { $field.Focused }
    } catch { $failures++; Write-Host "winforms_error=$($_.Exception.Message) line=$($_.InvocationInfo.ScriptLineNumber)" }
    Write-Host "winforms_ctrl_v=$sawPaste"
    $form.Hide()
    if ([QuickPasteTest]::IsWindowVisible($popup)) { throw 'Test popup remained open. Stopping before Notepad.' }
    try { Test-Notepad }
    catch { $failures++; Write-Host "notepad_error=$($_.Exception.Message) line=$($_.InvocationInfo.ScriptLineNumber)" }
} finally {
    if ($app -and !$app.HasExited) {
        if ($listener -eq [IntPtr]::Zero) { $listener = [QuickPasteTest]::Find($app.Id, 'listener') }
        if ($listener -ne [IntPtr]::Zero) { [QuickPasteTest]::Post($listener, $app.Id, 0x10, 0, 0) }
        if (!$app.WaitForExit(8000)) { $failures++; Write-Host "Test instance still running. pid=$($app.Id)" }
    }
    if ($form) { $form.Dispose() }
    if (!$app -or $app.HasExited) { Remove-Item -LiteralPath $work -Recurse -Force }
}
if ($failures) { throw "$failures desktop checks failed or were skipped" }
Write-Host 'desktop_result=PASS'

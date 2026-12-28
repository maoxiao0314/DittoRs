# Windows PowerShell 5.1, inside the disposable sandbox only.
$ErrorActionPreference = 'Stop'
if ($env:USERNAME -ne 'WDAGUtilityAccount' -or $PSScriptRoot -ne 'C:\Kit') { throw 'Sandbox only.' }
function Log($message) { Add-Content C:\Report\test.log "$message" -Encoding UTF8 }
function Install($stage, $options) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $p = Start-Process msiexec.exe -PassThru -ArgumentList "$options /qn /norestart /l*v C:\$stage.log"
    if (!$p.WaitForExit(15000)) {
        Log "Slow stage $stage $((Get-Process msiexec).MainWindowTitle)"
        Copy-Item "C:\$stage.log" C:\Report\
        if (!$p.WaitForExit(360000)) { throw "$stage timed out" }
    }
    Log "$stage msiexec=$($p.ExitCode) total_ms=$($timer.ElapsedMilliseconds)"
    Copy-Item "C:\$stage.log" C:\Report\
    if ($p.ExitCode -ne 0) { throw "$stage failed" }
}
function Click-Control($control) {
    # MSI's legacy controls expose bounds but don't implement UI Automation's Invoke pattern.
    $bounds = $control.Current.BoundingRectangle
    if ($bounds.IsEmpty) { throw "Missing control bounds: $($control.Current.Name)" }
    [MsiInput]::SetCursorPos([int]($bounds.X + $bounds.Width/2), [int]($bounds.Y + $bounds.Height/2))
    [MsiInput]::mouse_event(2,0,0,0,0)
    [MsiInput]::mouse_event(4,0,0,0,0)
    Start-Sleep -Milliseconds 250
}
function Test-Wizard {
    Add-Type -TypeDefinition @'
using System.Runtime.InteropServices;
public static class MsiInput {
    [DllImport("user32.dll")] public static extern void SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern void mouse_event(int flags,int x,int y,int data,int extra);
}
'@
    Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes,System.Drawing
    $pageTime = [Diagnostics.Stopwatch]::StartNew()
    $wizard = Start-Process msiexec.exe -PassThru -ArgumentList '/i C:\new.msi /norestart /l*v C:\wizard.log'
    $root = [Windows.Automation.AutomationElement]::RootElement
    $matchProcess = New-Object Windows.Automation.PropertyCondition(
        [Windows.Automation.AutomationElement]::ProcessIdProperty, [int]$wizard.Id)
    foreach ($page in @('Welcome', 'License', 'Destination', 'Options', 'Ready')) {
        $button = switch ($page) { 'Ready' {'Install'} default {'Next'} }
        $marker = switch ($page) {
            'License' {'^I accept the terms'}
            'Destination' {'^Install DittoRs to'}
            'Options' {'^Create a desktop shortcut'}
            default {'^' + $button + '$'}
        }
        $deadline = [DateTime]::UtcNow.AddMinutes(5)
        do {
            if ($wizard.HasExited -or [DateTime]::UtcNow -gt $deadline) { throw "Wizard stopped on $page" }
            Start-Sleep -Milliseconds 500
            $dialog = $root.FindFirst([Windows.Automation.TreeScope]::Children, $matchProcess)
            if (!$dialog) { continue }
            $controls = $dialog.FindAll([Windows.Automation.TreeScope]::Descendants, [Windows.Automation.Condition]::TrueCondition)
            # Adjacent pages reuse Next while the installer validates the selected directory.
            if (!($controls | Where-Object { $_.Current.Name -match $marker })) { continue }
            $next = $controls | Where-Object { $_.Current.Name -eq $button } | Select-Object -First 1
        } until ($next)
        Log "Wizard $page wait_ms=$($pageTime.ElapsedMilliseconds)"
        $bounds = $dialog.Current.BoundingRectangle
        $image = New-Object Drawing.Bitmap([int]$bounds.Width, [int]$bounds.Height)
        $graphics = [Drawing.Graphics]::FromImage($image)
        try {
            $graphics.CopyFromScreen([int]$bounds.X, [int]$bounds.Y, 0, 0, $image.Size)
            $image.Save("C:\Report\$page.png", [Drawing.Imaging.ImageFormat]::Png)
        } finally {
            $graphics.Dispose()
            $image.Dispose()
        }
        $checks = @($controls | Where-Object { $_.Current.Name -match '^(I accept the terms|Create a desktop shortcut|Start DittoRs when|Launch DittoRs)' })
        Log "Wizard $page $($next.Current.Name) $($checks.ForEach({$_.Current.Name}) -join ', ')"
        $expected = switch ($page) { 'License' {1} 'Options' {3} default {0} }
        if ($checks.Count -ne $expected) { throw "Expected $expected checkboxes on $page" }
        foreach ($box in $checks) {
            Click-Control $box
        }
        $pageTime.Restart()
        Click-Control $next
        $next = $null
    }
    if (!$wizard.WaitForExit(300000)) { throw 'Wizard did not close automatically after Install' }
    Log "Wizard auto-close wait_ms=$($pageTime.ElapsedMilliseconds) exit=$($wizard.ExitCode)"
    if ($wizard.ExitCode -ne 0) { throw 'Wizard failed' }
    Start-Sleep 3
    if (!(Get-Process dittors -ErrorAction Ignore | Where-Object { $_.Path -eq "$app\dittors.exe" })) {
        throw 'Opt-in launch did not start the installed application'
    }
    Log 'Opt-in launch verified'
    & "$app\dittors-cli.exe" --data-dir $data bench --count 12 | Out-Null
    Assert-Installed
}
function Assert-Installed {
    if (!(Test-Path "$app\dittors.exe") -or !(Test-Path "$app\dittors-cli.exe")) { throw "No binaries in $app" }
    if (!(Test-Path $desktop) -or !(Test-Path "$menu\DittoRs.lnk") -or !(Test-Path "$menu\Uninstall DittoRs.lnk")) {
        throw 'Expected desktop, launch and uninstall shortcuts.'
    }
    $command = Get-ItemPropertyValue $run DittoRS
    if ($command -ne """$app\dittors.exe""") { throw "Unexpected Run entry $command" }
    $stats = & "$app\dittors-cli.exe" stats
    Log "$app desktop and menu shortcuts, Run=$command, $stats"
    if ($stats -notmatch '^clips=12 ') { throw 'History changed' }
}
function Start-App {
    $proc = Start-Process "$app\dittors.exe" -PassThru
    Start-Sleep 3
    if ($proc.HasExited) { throw "GUI launch failed: $($proc.ExitCode)" }
    Log "Running pid=$($proc.Id)"
    return $proc
}
function Assert-Removed {
    if ((Test-Path "$app\dittors.exe") -or (Test-Path $desktop) -or (Test-Path $menu) -or
        (Get-ItemProperty $run -Name DittoRS -ErrorAction Ignore)) { throw 'Leftover files, links or Run value' }
    Log 'Removed installed files, desktop and menu links and Run entry.'
    $stats = & C:\verify.exe --data-dir $data stats
    if ($stats -notmatch '^clips=12 ') { throw "History changed: $stats" }
    Log "After uninstall: $stats"
}
try {
    Log "Starting MSI checks on Windows $([Environment]::OSVersion.Version)"
    Set-Location C:\
    Copy-Item C:\Kit\*.msi C:\
    $app = "$env:LOCALAPPDATA\Programs\DittoRS"
    $data = "$env:LOCALAPPDATA\DittoRS"
    $desktop = Join-Path ([Environment]::GetFolderPath('DesktopDirectory')) 'DittoRs.lnk'
    $menu = Join-Path ([Environment]::GetFolderPath('Programs')) 'DittoRs'
    $run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
    $late = "$env:LOCALAPPDATA\Startup test"
    Install late "/i C:\new.msi INSTALLDIR=""$late"""
    if ((Test-Path $desktop) -or (Get-ItemProperty $run -Name DittoRS -ErrorAction Ignore)) {
        throw 'Unexpected desktop shortcut or startup before opting in'
    }
    if (!(Test-Path $run)) { New-Item -Path $run | Out-Null }
    Set-ItemProperty $run DittoRS ('"' + $late + '\dittors.exe"')
    Install lateRemove '/x C:\new.msi'
    if (Test-Path "$late\dittors.exe") { throw 'Custom installation left behind' }
    if (Get-ItemProperty $run -Name DittoRS -ErrorAction Ignore) { throw 'Startup enabled later left behind' }
    Log 'Late startup removed'
    Log 'Starting interactive wizard test'
    Test-Wizard
    Copy-Item "$app\dittors-cli.exe" C:\verify.exe
    Install wizardRemove '/x C:\new.msi'
    Assert-Removed
    Log 'Starting upgrade test'
    Install old '/i C:\old.msi'
    Log "Old: $(& "$app\dittors-cli.exe" stats)"
    & C:\Kit\Test-MsiRollback.ps1 -Candidate C:\new.msi -App $app -Work C:\ | ForEach-Object { Log $_ }
    if ((& "$app\dittors-cli.exe" stats) -notmatch '^clips=12 ') { throw 'Rollback lost history' }
    $proc = Start-App
    Install upgrade '/i C:\new.msi DESKTOPSHORTCUT=1 AUTOSTART=1'
    if (!$proc.WaitForExit(5000)) { throw 'Upgrade left app running' }
    Assert-Installed
    Install remove '/x C:\new.msi'
    Assert-Removed
    $app = "$env:LOCALAPPDATA\Custom Path\DittoRs"
    Install custom "/i C:\new.msi INSTALLDIR=""$app"" DESKTOPSHORTCUT=1 AUTOSTART=1"
    Assert-Installed
    $proc = Start-App
    Install repair '/i C:\new.msi REINSTALL=ALL REINSTALLMODE=amus'
    if (!$proc.WaitForExit(5000)) { throw 'Repair left app running' }
    Assert-Installed
    $proc = Start-App
    Install uninstall '/x C:\new.msi'
    if (!$proc.WaitForExit(5000)) { throw 'Uninstall left app running' }
    Assert-Removed
    if (Test-Path C:\Kit\portable.zip) {
        $timer = [Diagnostics.Stopwatch]::StartNew()
        Expand-Archive -LiteralPath C:\Kit\portable.zip -DestinationPath C:\Extract
        $zipApp = "$env:LOCALAPPDATA\Programs\DittoRs-ZIP"
        New-Item -ItemType Directory -Force -Path "$env:LOCALAPPDATA\Programs" | Out-Null
        Move-Item -LiteralPath C:\Extract\DittoRs -Destination $zipApp
        Rename-Item -LiteralPath "$zipApp\portable.flag" -NewName portable.flag.off
        $stats = & "$zipApp\dittors-cli.exe" stats
        if ($LASTEXITCODE -or $stats -notmatch '^clips=12 ' -or (Test-Path "$zipApp\data")) {
            throw "ZIP installation did not pick up the retained MSI profile"
        }
        Log "ZIP extract to retained profile stats_ms=$($timer.ElapsedMilliseconds) $stats"
    }
    $result = 'PASS'
} catch {
    Log "$_ $($_.ScriptStackTrace)"
    $result = 'FAIL'
} finally {
    foreach ($stage in 'late', 'lateRemove', 'old', 'upgrade', 'remove', 'custom', 'repair', 'uninstall', 'wizard', 'wizardRemove') {
        if (Test-Path "C:\$stage.log") { Copy-Item "C:\$stage.log" C:\Report\ }
    }
    Set-Content C:\Report\done $result
}

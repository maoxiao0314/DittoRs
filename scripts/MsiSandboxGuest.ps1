# Windows PowerShell 5.1, inside the disposable sandbox only.
$ErrorActionPreference = 'Stop'
if ($env:USERNAME -ne 'WDAGUtilityAccount' -or $PSScriptRoot -ne 'C:\Kit') { throw 'Sandbox only.' }
function Log($message) { Add-Content C:\Report\test.log "$message" }
function Install($stage, $options) {
    $p = Start-Process msiexec.exe -PassThru -ArgumentList "$options /qn /norestart /l*v C:\$stage.log"
    if (!$p.WaitForExit(15000)) {
        Log "Slow stage $stage $((Get-Process msiexec).MainWindowTitle)"
        Copy-Item "C:\$stage.log" C:\Report\
        if (!$p.WaitForExit(360000)) { throw "$stage timed out" }
    }
    Log "$stage msiexec=$($p.ExitCode)"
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
    Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
    $wizard = Start-Process msiexec.exe -PassThru -ArgumentList '/i C:\new.msi /norestart /l*v C:\wizard.log'
    $root = [Windows.Automation.AutomationElement]::RootElement
    $matchProcess = New-Object Windows.Automation.PropertyCondition(
        [Windows.Automation.AutomationElement]::ProcessIdProperty, [int]$wizard.Id)
    foreach ($page in @('Welcome', 'License', 'Destination', 'Options', 'Ready', 'Finish')) {
        $button = switch ($page) { 'Ready' {'Install'} 'Finish' {'Finish'} default {'Next'} }
        $deadline = [DateTime]::UtcNow.AddMinutes(5)
        do {
            if ($wizard.HasExited -or [DateTime]::UtcNow -gt $deadline) { throw "Wizard stopped on $page" }
            Start-Sleep -Milliseconds 500
            $dialog = $root.FindFirst([Windows.Automation.TreeScope]::Children, $matchProcess)
            if (!$dialog) { continue }
            $controls = $dialog.FindAll([Windows.Automation.TreeScope]::Descendants, [Windows.Automation.Condition]::TrueCondition)
            $next = $controls | Where-Object { $_.Current.Name -eq $button } | Select-Object -First 1
        } until ($next)
        $checks = @($controls | Where-Object { $_.Current.Name -match '^(I accept the terms|Create a desktop shortcut|Start DittoRs when|Launch DittoRs)' })
        Log "Wizard $page $($next.Current.Name) $($checks.ForEach({$_.Current.Name}) -join ', ')"
        $expected = switch ($page) { 'License' {1} 'Options' {2} 'Finish' {1} default {0} }
        if ($checks.Count -ne $expected) { throw "Expected $expected checkboxes on $page" }
        foreach ($box in $checks) {
            Click-Control $box
        }
        Click-Control $next
        $next = $null
    }
    if (!$wizard.WaitForExit(15000) -or $wizard.ExitCode -ne 0) { throw 'Wizard failed' }
    Start-Sleep 3
    if (!(Get-Process dittors -ErrorAction Ignore)) { throw 'No launch after Finish' }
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

# Fail a disposable MSI copy only after Windows Installer has removed the old version.
param(
    [Parameter(Mandatory)][string]$Candidate,
    [Parameter(Mandatory)][string]$App,
    [Parameter(Mandatory)][string]$Work
)
$ErrorActionPreference = 'Stop'
$guest = $env:USERNAME -eq 'WDAGUtilityAccount' -and $PSScriptRoot -eq 'C:\Kit'
if (!$guest -and !($env:GITHUB_ACTIONS -eq 'true' -and $env:RUNNER_ENVIRONMENT -eq 'github-hosted')) {
    throw 'MSI rollback tests require a disposable Windows Sandbox or hosted runner.'
}
$engine = New-Object -ComObject WindowsInstaller.Installer
$family = '{8E5F04E7-D3BC-4C80-8E3D-FD2B1792B5FE}'
$previous = @($engine.RelatedProducts($family))
if ($previous.Count -ne 1) { throw 'Expected exactly one installed product.' }
$before = Get-ChildItem -LiteralPath $App -Recurse -File | Get-FileHash
$copy = Join-Path $Work 'abort-upgrade.msi'
$log = Join-Path $Work 'abort-upgrade.log'
Copy-Item -LiteralPath $Candidate -Destination $copy
$db = $engine.OpenDatabase($copy, 1)
try {
    function Get-Sequence($table) {
        $order = @{}
        $view = $db.OpenView('SELECT `Action`, `Sequence` FROM `' + $table + '`')
        [void]$view.Execute()
        while ($row = $view.Fetch()) { $order[$row.StringData(1)] = $row.IntegerData(2) }
        [void]$view.Close()
        [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($view)
        return $order
    }
    $ui = Get-Sequence InstallUISequence
    if (!($ui.CostFinalize -lt $ui.SetSecondaryVolumeUI -and
          $ui.SetSecondaryVolumeUI -lt $ui.WelcomeDlg -and $ui.WelcomeDlg -lt $ui.ProgressDlg -and
          $ui.SetSecondaryVolumeUI -lt $ui.MaintenanceWelcomeDlg -and $ui.MaintenanceWelcomeDlg -lt $ui.ProgressDlg -and
          $ui.ProgressDlg -lt $ui.ExecuteAction -and $ui.ExecuteAction -lt $ui.ApplyOnSecondaryVolume -and
          $ui.ApplyOnSecondaryVolume -lt $ui.RepairOnSecondaryVolume -and $ui.RepairOnSecondaryVolume -lt $ui.LaunchDittoRs)) {
        throw 'Expected volume detection, wizard decisions, progress, execution, checked handoffs and launch in order.'
    }
    $order = Get-Sequence InstallExecuteSequence
    $remove = $order.RemoveExistingProducts
    if (!($order.InstallInitialize -lt $remove -and $remove -lt $order.InstallFinalize)) {
        throw 'Removal outside the installation transaction.'
    }
    $fail = $remove + 1
    foreach ($sql in @(
        "INSERT INTO ``CustomAction`` (``Action``, ``Type``, ``Target``) VALUES ('AbortTestUpgrade', 19, 'Simulated install failure')",
        "INSERT INTO ``InstallExecuteSequence`` (``Action``, ``Condition``, ``Sequence``) VALUES ('AbortTestUpgrade', '1', $fail)"
    )) {
        $view = $db.OpenView($sql)
        [void]$view.Execute()
        [void]$view.Close()
        [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($view)
    }
    [void]$db.Commit()
} finally {
    [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($db)
}

$proc = Start-Process msiexec.exe -Wait -PassThru -ArgumentList "/i ""$copy"" /qn /norestart /l*v ""$log"""
$trace = Get-Content -LiteralPath $log -Raw
if ($proc.ExitCode -ne 1603 -or $trace -notmatch '(?s)RemoveExistingProducts\. Return value 1\..*AbortTestUpgrade\. Return value 3\.') {
    throw "Expected a failure after removal, got $($proc.ExitCode). Check $log"
}
$after = @($engine.RelatedProducts($family))
if ($after.Count -ne 1 -or $after[0] -ne $previous[0]) { throw 'Previous registration lost.' }
foreach ($file in $before) {
    if ((Get-FileHash -LiteralPath $file.Path).Hash -ne $file.Hash) { throw "Rollback lost $($file.Path)" }
}
Write-Output "Rollback restored $($engine.ProductInfo($after[0], 'VersionString')) and $($before.Count) files after error 1603."

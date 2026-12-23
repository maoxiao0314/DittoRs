# Keep the statistics and trace functions free of desktop APIs for offline regression checks.
function Get-InteractionStats($Rows) {
    $times = @($Rows | Where-Object { !$_.error -and $null -ne $_.ms } |
        ForEach-Object { [double]$_.ms } | Sort-Object)
    $n = $times.Count
    $passed = @($times | Where-Object { $_ -le 30 }).Count
    # Nearest rank over successes. Failures remain in the pass-rate denominator.
    [ordered]@{
        attempts = $Rows.Count
        failed = $Rows.Count - $n
        p50_ms = $(if ($n) { $times[[Math]::Ceiling(0.50 * $n) - 1] })
        p95_ms = $(if ($n) { $times[[Math]::Ceiling(0.95 * $n) - 1] })
        max_ms = $(if ($n) { $times[-1] })
        within_30ms = $passed
        within_30ms_percent = $(if ($Rows.Count) { [Math]::Round(100 * $passed / $Rows.Count, 2) })
    }
}

function Get-InteractionSummary($Rows) {
    $summary = Get-InteractionStats $Rows
    if (@($Rows | Where-Object { $null -ne $_.cold_ms }).Count) {
        $summary.launch_to_input_idle = Get-InteractionStats @($Rows | ForEach-Object { @{ms=$_.cold_ms} })
    }
    foreach ($stage in 'frame','selectable') {
        $observations = @($Rows | ForEach-Object {
            $us = $_.trace_us.$stage
            if ($null -ne $us) { @{ms=([double]$us / 1000)} } else { @{error='missing'} }
        })
        $summary[$stage] = Get-InteractionStats $observations
    }
    foreach ($state in 'before','visible','hidden') {
        $readings = @($Rows | ForEach-Object { if ($null -ne $_.$state) { $_.$state } })
        if ($readings.Count) {
            $peaks = [ordered]@{ samples = $readings.Count }
            foreach ($field in 'ws','private_bytes','handles') {
                $peaks[$field] = ($readings | ForEach-Object { $_.$field } | Measure-Object -Maximum).Maximum
            }
            $summary["max_$state"] = $peaks
        }
    }
    $summary
}

function Convert-InteractionTrace($Lines) {
    $sessions = [ordered]@{}
    foreach ($line in $Lines) {
        if ($line -cnotmatch '^([0-9]+),(request|visible|selectable|frame|confirm|loaded|written|completed),([0-9]+)$') {
            throw 'Invalid interaction trace row'
        }
        $id, $stage, $us = $Matches[1], $Matches[2], [uint64]$Matches[3]
        if (!$sessions.Contains($id)) { $sessions[$id] = [ordered]@{ session = $id } }
        if (!$sessions[$id].Contains($stage)) { $sessions[$id][$stage] = $us }
    }
    foreach ($session in $sessions.Values) { $session }
}

function Read-InteractionMemory($Process) {
    $snapshot = Read-Tree $Process
    $snapshot.Remove('usage')
    $snapshot
}

function Measure-InteractionTrials($File, $Cli, $Count) {
    if ($env:USERNAME -ne 'WDAGUtilityAccount' -or $PSScriptRoot -ne 'C:\Kit') {
        throw 'Interaction trials require the isolated benchmark guest.'
    }
    $samples = [ordered]@{ input_idle = @(); settled = @(); reopen = @() }
    $original = $env:DITTORS_DATA_DIR
    try {
        foreach ($index in 1..$Count) {
            Write-Status "Interaction trial $index/$Count"
            foreach ($case in 'input_idle','settled') {
                $row = [ordered]@{ trial = $index }
                $samples[$case] += $row
                if ($case -eq 'settled') {
                    $again = [ordered]@{ trial = $index; error = 'first open failed' }
                    $samples.reopen += $again
                }
                $process = $target = $null
                try {
                    $env:DITTORS_DATA_DIR = "C:\Trials\$case-$index"
                    $import = Invoke-Tool $Cli @('--data-dir',$env:DITTORS_DATA_DIR,'import-jsonl',"$base\history.jsonl")
                    if ($import -notmatch ' imported=10000 ') { throw 'Incomplete trial corpus' }
                    $target = New-ProfileTarget $row
                    $trace = "$env:DITTORS_DATA_DIR\interaction.csv"
                    $process = Start-Tool $File $row $trace
                    if ($case -eq 'settled') {
                        Start-Sleep 7
                        $row.before = Read-InteractionMemory $process
                    }
                    foreach ($phase in @($case; if ($case -eq 'settled') { 'reopen' })) {
                        if ($phase -eq 'reopen') {
                            $row = $again
                            $row.Remove('error')
                            [Desktop]::Focus($target.Id)
                            Start-Sleep 10
                            $row.before = Read-InteractionMemory $process
                        }
                        if (![Desktop]::Active($target.Id)) { throw 'Missing foreground target' }
                        $latency = [Desktop]::OpenHistory($process.Id)
                        if ($latency -lt 0) { throw 'Popup timeout' }
                        $row.ms = $latency
                        Start-Sleep -Milliseconds 600
                        $row.visible = Read-InteractionMemory $process
                        if (![Desktop]::Active($process.Id)) { throw 'Popup lost focus' }
                        [Desktop]::Press(27,0)
                        Start-Sleep -Milliseconds 500
                        if ([Desktop]::Visible($process.Id)) { throw 'Popup failed to hide' }
                        $row.hidden = Read-InteractionMemory $process
                        if (Test-Path -LiteralPath $trace) {
                            $sessions = @(Convert-InteractionTrace (Get-Content -LiteralPath $trace))
                            $expected = $(if ($phase -eq 'reopen') { 2 } else { 1 })
                            if ($sessions.Count -eq $expected) { $row.trace_us = $sessions[-1] }
                        }
                    }
                } catch {
                    $row.error = $_.Exception.Message
                } finally {
                    Stop-Tool $process
                    Stop-Tool $target
                }
            }
        }
    } finally { $env:DITTORS_DATA_DIR = $original }
    $stats = [ordered]@{}
    foreach ($case in $samples.Keys) { $stats[$case] = Get-InteractionSummary $samples[$case] }
    [ordered]@{ endpoint = 'trigger_to_visible_uncloaked_window'; summary = $stats; samples = $samples }
}

#Requires -Version 5.1
# Pure synthetic checks. No product, sandbox, clipboard or desktop APIs are invoked.
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\sandbox\Interactions.ps1"

$rows = @(1..20 | ForEach-Object { @{ ms = $_ * 2 } })
$rows += @{ error = 'timeout' }
$result = Get-InteractionStats $rows
if ($result.attempts -ne 21 -or $result.failed -ne 1 -or $result.p50_ms -ne 20 -or
    $result.p95_ms -ne 38 -or $result.max_ms -ne 40 -or $result.within_30ms -ne 15 -or
    $result.within_30ms_percent -ne 71.43) { throw 'Distribution or failure denominator changed' }

$result = Get-InteractionStats @(@{error='timeout'})
if ($result.failed -ne 1 -or $null -ne $result.p50_ms -or $result.within_30ms_percent -ne 0) {
    throw 'An unavailable latency must not become a zero millisecond success'
}
$result = Get-InteractionStats @(@{ms=0})
if ($result.p95_ms -ne 0 -or $result.within_30ms_percent -ne 100) { throw 'Single sample' }

$events = @(Convert-InteractionTrace @('15,request,0','15,frame,1999','15,selectable,3210','17,request,0'))
if ($events.Count -ne 2 -or $events[0].selectable -ne 3210 -or $null -ne $events[1].frame) {
    throw 'Session boundaries lost'
}
foreach ($line in '1,unknown,99','1,visible,-1','field,frame,0','1,request,0,extra') {
    $failed = $false
    try { Convert-InteractionTrace @($line) | Out-Null } catch { $failed = $true }
    if (!$failed) { throw 'Unexpected trace data accepted' }
}
$sample = Get-InteractionSummary @(
    @{ms=10; cold_ms=37; trace_us=$events[0]; visible=@{ws=123; private_bytes=999; handles=7}},
    @{ms=20; cold_ms=40; trace_us=$events[1]; visible=@{ws=98; private_bytes=1200; handles=3}}
)
if ($sample.launch_to_input_idle.max_ms -ne 40 -or $sample.frame.p95_ms -ne 1.999 -or
    $sample.selectable.failed -ne 1 -or $sample.max_visible.ws -ne 123 -or
    $sample.max_visible.private_bytes -ne 1200 -or $sample.max_visible.handles -ne 7) {
    throw 'Stage metrics, units or per-field peaks changed'
}
'Interaction summary and trace checks passed'

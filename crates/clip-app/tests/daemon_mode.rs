//! Opt-in desktop checks use a disposable profile, no history and zero capture budgets.
#![cfg(any(target_os = "linux", windows))]
#![forbid(unsafe_code)]

use std::{env, fs, io, path::Path, process::Command};

fn binary() -> io::Result<std::path::PathBuf> {
    if let Some(path) = env::var_os("DITTORS_TEST_BINARY") {
        let path = std::path::PathBuf::from(path);
        if !path.is_absolute() || !path.is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        return Ok(path);
    }
    // Preserve the UNC host when the Windows harness runs from WSL.
    Ok(env::current_exe()?.join(env!("CARGO_BIN_EXE_dittors")))
}

#[test]
fn standalone_worker_rejects_a_profile_before_opening_it() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let status = Command::new(binary()?)
        .args(["--ui-worker", "--data-dir"])
        .arg(dir.path())
        .output()?
        .status;
    assert!(!status.success());
    assert_eq!(fs::read_dir(dir.path())?.count(), 0);
    Ok(())
}

#[test]
#[ignore = "set DITTORS_TEST_DAEMON=1 on the Windows host or with xvfb-run installed"]
fn native_owner_wakes_unloads_restarts_and_reaps_the_ui() -> io::Result<()> {
    assert_eq!(env::var("DITTORS_TEST_DAEMON").as_deref(), Ok("1"));
    let workspace = tempfile::tempdir()?;
    let profile = workspace.path().join("Synthetic Profile");
    fs::create_dir(&profile)?;
    fs::write(
        profile.join("config.toml"),
        r#"language = "en"
idle_unload_ui_secs = 2
max_format_bytes = 0
max_total_bytes = 0
ocr_enabled = false
hide_on_blur = false
[hotkeys]
history = "Ctrl+Shift+Alt+F10"
queue = "Ctrl+Shift+Alt+F11"
"#,
    )?;
    let status = desktop(workspace.path())
        .env("TEST_BINARY", binary()?)
        .env("TEST_PROFILE", &profile)
        .env_remove("DITTORS_STARTUP_TRACE")
        .env_remove("DITTORS_INTERACTION_TRACE")
        .current_dir(workspace.path())
        .status()?;
    assert!(status.success(), "daemon desktop probe failed: {status}");
    Ok(())
}

#[cfg(target_os = "linux")]
fn desktop(workspace: &Path) -> Command {
    let mut probe = Command::new("xvfb-run");
    probe
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .env("DITTORS_LINUX_BACKEND", "x11")
        .env("XDG_SESSION_TYPE", "x11")
        .env("XDG_RUNTIME_DIR", workspace)
        .env("HOME", workspace)
        .env("LIBGL_ALWAYS_SOFTWARE", "1")
        .args(["-a", "-s", "-noreset", "bash", "-euc"])
        .arg(r#"
for driver in /usr/share/vulkan/icd.d/lvp_icd*.json; do
    if [[ -f $driver ]]; then export VK_DRIVER_FILES="$driver"; break; fi
done
"$TEST_BINARY" --daemon --data-dir "$TEST_PROFILE" &
owner=$!
trap 'kill "$owner" 2>/dev/null || true; wait "$owner" || true' EXIT
worker() {
    for pid in $(cat /proc/"$owner"/task/*/children 2>/dev/null); do
        if grep -Fqxz -- --ui-worker "/proc/$pid/cmdline" 2>/dev/null; then echo "$pid"; return 0; fi
    done
    return 1
}
mapped() { xdotool search --onlyvisible --name 'DittoRs QuickPaste' >/dev/null; }
ready() { [[ -s "$TEST_PROFILE/history.db" ]]; }
shown() { worker >/dev/null && mapped; }
unloaded() { ! worker >/dev/null && ! mapped; }
wait_for() {
    for _ in {1..200}; do
        kill -0 "$owner"
        if "$@"; then return; fi
        sleep .1
    done
    echo "Timed out waiting for $1" >&2; exit 1
}
wake() { timeout 10 "$TEST_BINARY" --data-dir "$TEST_PROFILE" --show; wait_for shown; }
wait_for ready
sleep 1
unloaded || exit 1
for i in {1..5}; do
    awk -v n="$i" '/^Rss:/{rss=$2} /^Private_(Clean|Dirty):/{private+=$2}
        END{if (!rss || !private) exit 1; print "sample=" n, "owner_rss_kib=" rss, "owner_private_kib=" private}' "/proc/$owner/smaps_rollup"
    sleep .4
done
unloaded || exit 1
wake
crashed=$(worker)
kill -KILL "$crashed"
for _ in {1..100}; do
    [[ -e /proc/$crashed/exe ]] || break
    sleep .1
done
[[ ! -e /proc/$crashed/exe ]]
wake
first=$(worker)
[[ $crashed != "$first" ]]
timeout 10 "$TEST_BINARY" --toggle --data-dir "$TEST_PROFILE"
wait_for unloaded
wake
second=$(worker)
[[ $first != "$second" ]]
kill -TERM "$owner"
wait "$owner"
[[ ! -e /proc/$second/exe ]]
# Keep the separate lifetime-pipe check for sudden owner death.
"$TEST_BINARY" --daemon --data-dir "$TEST_PROFILE" &
owner=$!
sleep 1
wake
second=$(worker)
kill -KILL "$owner"
wait "$owner" || true
trap - EXIT
for _ in {1..100}; do
    if [[ ! -e /proc/$second/exe ]]; then echo "daemon_lifecycle=ok"; exit 0; fi
    sleep .1
done
echo 'UI worker outlived the owner' >&2; exit 1
"#);
    probe
}

#[cfg(windows)]
fn desktop(_: &Path) -> Command {
    let mut probe = Command::new("pwsh.exe");
    probe.args(["-NoProfile", "-NonInteractive", "-Command"]).arg(r#"
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class DaemonTest {
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    static extern IntPtr FindWindowEx(IntPtr parent, IntPtr prev, string cls, string title);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out int owner);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr h, int msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    public static IntPtr Find(int id, bool listener) {
        var parent = listener ? new IntPtr(-3) : IntPtr.Zero;
        var h = IntPtr.Zero;
        while ((h = FindWindowEx(parent, h, null, listener ? "DittoRs" : "DittoRs QuickPaste")) != IntPtr.Zero)
            if (GetWindowThreadProcessId(h, out int owner) != 0 && owner == id) return h;
        return IntPtr.Zero;
    }
    public static bool EndSession(int id, bool confirmed) {
        var h = Find(id, false);
        return h != IntPtr.Zero && PostMessage(h, 0x16, new IntPtr(confirmed ? 1 : 0), IntPtr.Zero);
    }
    public static bool Escape(int id) {
        var h = Find(id, false);
        return h != IntPtr.Zero && IsWindowVisible(h)
            && PostMessage(h, 0x100, new IntPtr(27), new IntPtr(0x10001))
            && PostMessage(h, 0x101, new IntPtr(27), new IntPtr(unchecked((int)0xC0010001)));
    }
}
'@
function Start-App {
    $info = [Diagnostics.ProcessStartInfo]::new($env:TEST_BINARY)
    $info.UseShellExecute = $false
    $info.ArgumentList.Add('--data-dir')
    $info.ArgumentList.Add($env:TEST_PROFILE)
    return [Diagnostics.Process]::Start($info)
}
function Wait-For([scriptblock]$condition) {
    for ($i = 0; $i -lt 120; $i++) {
        if ($owner.HasExited) { throw 'Owner exited unexpectedly' }
        if (& $condition) { return }
        Start-Sleep -Milliseconds 150
    }
    throw "Timed out: $condition"
}
function Get-Worker {
    Get-CimInstance Win32_Process -Filter "ParentProcessId=$($owner.Id) AND Name='dittors.exe'" |
        Where-Object { $_.CommandLine -match ' --ui-worker ' } |
        ForEach-Object { Get-Process -Id $_.ProcessId -ErrorAction SilentlyContinue }
}
function Wake {
    $launcher = Start-App
    if (!$launcher.WaitForExit(10000)) { $launcher.Kill(); throw 'Duplicate did not exit' }
    if ($launcher.ExitCode -ne 0) { throw 'Duplicate launch failed' }
    Wait-For { (Get-Worker) -ne $null }
    $worker = Get-Worker
    $null = $worker.Handle
    Wait-For { [DaemonTest]::IsWindowVisible([DaemonTest]::Find($worker.Id, $false)) }
    return $worker
}
$owner = Start-App
try {
    Wait-For { [DaemonTest]::Find($owner.Id, $true) -ne [IntPtr]::Zero }
    Start-Sleep -Seconds 1
    if ((Get-Worker) -or [DaemonTest]::Find($owner.Id, $false) -ne [IntPtr]::Zero) { throw 'Unexpected UI' }
    for ($i = 1; $i -le 5; $i++) {
        $owner.Refresh()
        Write-Host "sample=$i owner_rss_bytes=$($owner.WorkingSet64) owner_private_bytes=$($owner.PrivateMemorySize64)"
        Start-Sleep -Milliseconds 400
    }
    if (Get-Worker) { throw 'Unexpected UI during idle sampling' }
    $crashed = Wake
    $crashed.Kill()
    if (!$crashed.WaitForExit(10000)) { throw 'Crashed UI did not exit' }
    $first = Wake
    if ($first.Id -eq $crashed.Id) { throw 'Crashed worker was not replaced' }
    if (![DaemonTest]::Escape($first.Id)) { throw 'Could not target synthetic popup' }
    if (!$first.WaitForExit(15000)) { throw 'Idle unload timed out' }
    if ($first.ExitCode -ne 0) { throw "Idle unload failed with exit code $($first.ExitCode)" }
    $second = Wake
    if ($second.Id -eq $first.Id) { throw 'Worker was not replaced' }
    # Target only the synthetic worker, never broadcast to the desktop.
    if (![DaemonTest]::EndSession($second.Id, $false)) { throw 'Missing worker popup' }
    Start-Sleep -Milliseconds 300
    if ($owner.HasExited -or $second.HasExited) { throw 'Cancelled shutdown closed the app' }
    if (![DaemonTest]::EndSession($second.Id, $true)) { throw 'Missing worker popup' }
    if (!$owner.WaitForExit(15000) -or $owner.ExitCode -ne 0) { throw 'Native shutdown did not stop the owner' }
    if (!$second.WaitForExit(1000) -or $second.ExitCode -ne 0) { throw 'Native shutdown did not reap the UI' }
    $owner = Start-App
    Wait-For { [DaemonTest]::Find($owner.Id, $true) -ne [IntPtr]::Zero }
    $third = Wake
    $owner.Kill()
    if (!$third.WaitForExit(10000)) { $third.Kill(); throw 'UI worker outlived the owner' }
    Write-Host 'daemon_lifecycle=ok'
} finally {
    if (!$owner.HasExited) { $owner.Kill() }
    $owner.WaitForExit()
}
"#);
    probe
}

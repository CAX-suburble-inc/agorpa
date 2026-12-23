# WP13 lifecycle test on a Windows runner (see .github/workflows/windows-lifecycle.yml).
# Proves what a runner CAN prove about ending the service: the tray's Quit reaches the service,
# which exits with status 0 and removes its socket; a second start works; a killed service
# leaves a stale socket that the next start clears. A true sign-out (CTRL_LOGOFF_EVENT,
# WM_ENDSESSION from the system) cannot be produced on a runner: see docs/wp13-lifecycle.md.
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$bin = (Resolve-Path 'target\debug').Path
$work = Join-Path $env:RUNNER_TEMP 'agorpa-lc'
Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $work | Out-Null
# A fresh folder named agorpa: the service creates and locks it itself.
$env:AGORPA_SOCKET = "$work\run\agorpa\agorpa.sock"
$env:LOCALAPPDATA = "$work\local"
$env:APPDATA = "$work\roaming"
$socket = $env:AGORPA_SOCKET

function Fail([string]$why) { Write-Host "::error::$why"; exit 1 }

Add-Type @'
using System; using System.Runtime.InteropServices; using System.Text; using System.Collections.Generic;
public static class W {
  delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindow(string c, string t);
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc p, IntPtr l);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassNameW(IntPtr h, StringBuilder s, int n);
  // "class(handle)" of every top-level window the process owns, for the failure message.
  public static string Classes(uint pid) {
    var list = new List<string>();
    EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p); if (p == pid) { var sb = new StringBuilder(256); GetClassNameW(h, sb, 256); list.Add(sb.ToString()); } return true; }, IntPtr.Zero);
    return string.Join(", ", list);
  }
}
'@
function Wait-Line([string]$log, [string]$pattern, $proc, [int]$seconds) {
    $until = (Get-Date).AddSeconds($seconds)
    while ((Get-Date) -lt $until) {
        if ((Test-Path $log) -and (Select-String -Path $log -Pattern $pattern -Quiet)) { return }
        if ($proc.HasExited) { Get-Content $log -ErrorAction SilentlyContinue; Fail "exited (code $($proc.ExitCode)) before '$pattern'" }
        Start-Sleep -Milliseconds 300
    }
    Get-Content $log -ErrorAction SilentlyContinue
    Fail "no '$pattern' in $seconds seconds"
}

function Start-Agorpad([string]$name) {
    $log = "$work\$name.log"
    $p = Start-Process -FilePath "$bin\agorpad.exe" -ArgumentList '--service' -PassThru -WindowStyle Hidden `
        -RedirectStandardError $log -RedirectStandardOutput "$work\$name.out"
    Wait-Line $log 'agorpad: ready' $p 120
    if (-not (Test-Path $socket)) { Fail "$name : ready, but no socket file at $socket" }
    return @{ Proc = $p; Log = $log }
}

function Quit-Through-Tray($svc, [string]$name) {
    $tray = Start-Process -FilePath "$bin\agorpa-tray.exe" -PassThru
    Wait-Line $svc.Log 'agorpad: the tray connected' $svc.Proc 60
    $h = [IntPtr]::Zero
    for ($i = 0; $i -lt 40 -and $h -eq [IntPtr]::Zero; $i++) {
        # [NullString]: PowerShell passes a plain $null to a string parameter as "".
        $h = [W]::FindWindow('AgorpaTrayWindow', [NullString]::Value)
        if ($h -eq [IntPtr]::Zero) { Start-Sleep -Milliseconds 250 }
    }
    if ($h -eq [IntPtr]::Zero) {
        $state = if ($tray.HasExited) { "the tray has exited with $($tray.ExitCode)" } else { 'the tray is still running' }
        Get-Content $svc.Log
        Write-Host "windows of the tray process: $([W]::Classes([uint32]$tray.Id))"
        Fail "$name : the tray window was not found in 10 s ($state; session $((Get-Process -Id $PID).SessionId), tray session $(if (-not $tray.HasExited) { (Get-Process -Id $tray.Id).SessionId }))"
    }
    [void][W]::PostMessage($h, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero)   # WM_CLOSE, as the installer does
    if (-not $svc.Proc.WaitForExit(15000)) { Get-Content $svc.Log; Fail "$name : the service did not exit within 15 s of Quit" }
    $code = $svc.Proc.ExitCode
    if ($code -ne 0) { Get-Content $svc.Log; Fail "$name : the service exited with $code, expected 0" }
    if (Test-Path $socket) { Fail "$name : the socket file is still there after a clean exit" }
    if (-not (Select-String -Path $svc.Log -Pattern 'agorpad: stopping' -Quiet)) { Fail "$name : no orderly 'stopping' line" }
    [void]$tray.WaitForExit(10000)
    if (-not $tray.HasExited) { Fail "$name : the tray did not exit after Quit" }
    Write-Host "OK $name : Quit -> service exit 0, socket removed, tray ended ($($tray.ExitCode))"
}

# 1. Quit through the real tray: exit 0, socket gone.
$a = Start-Agorpad 'first'
Quit-Through-Tray $a 'first'

# 2. A second start works on the same folders.
$b = Start-Agorpad 'second'
Quit-Through-Tray $b 'second'

# 3. A killed service (power cut) leaves a stale socket; the next start clears it and serves.
$c = Start-Agorpad 'killed'
$c.Proc.Kill(); [void]$c.Proc.WaitForExit(10000)
if (-not (Test-Path $socket)) { Write-Host 'note: the killed service left no socket (fine, but the stale case was not exercised)' }
$d = Start-Agorpad 'after-kill'
Quit-Through-Tray $d 'after-kill'

Write-Host 'lifecycle: ALL OK'

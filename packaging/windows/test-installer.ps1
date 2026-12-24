# Silent install / check / upgrade / uninstall of the AGORPA installer, on a Windows runner.
# Prints one line per check (PASS or FAIL) and exits 1 if any failed.
# Usage: packaging\windows\test-installer.ps1 -Installer target\windows\agorpa-setup-0.1.0.exe [-ExpectTray]
# -ExpectTray: the tray program must be installed and the autostart entry must exist.
# The only processes it starts are throwaway copies of ping.exe renamed like AGORPA's programs (to
# prove the installer refuses to continue and kills nothing), which it stops itself, and, with
# -ExpectTray, the installed tray (to prove an upgrade starts it again), which the uninstall quits.
param(
    [Parameter(Mandatory = $true)][string]$Installer,
    [switch]$ExpectTray
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$installer = (Resolve-Path $Installer).Path
$base = if ($env:RUNNER_TEMP) { $env:RUNNER_TEMP } else { $env:TEMP }
$dir = Join-Path $base 'agorpa-install-test'
$log = Join-Path $env:TEMP 'agorpa-setup.log'
$script:failed = 0

function Check([string]$name, [scriptblock]$test) {
    try {
        $r = & $test
        if ($r -eq $false) { throw 'condition was false' }
        Write-Host "PASS $name"
    } catch {
        Write-Host "FAIL $name : $($_.Exception.Message)"
        $script:failed++
    }
}
function Run([string]$exe, [string[]]$arguments) {
    # /D=<folder> must be the last argument and unquoted, for NSIS.
    $p = Start-Process -FilePath $exe -ArgumentList $arguments -Wait -PassThru -WindowStyle Hidden
    return $p.ExitCode
}
# Runs $body (param: the process) while a throwaway ping.exe named $name is running; stops it after.
function WithFake([string]$name, [scriptblock]$body) {
    $fake = Join-Path $env:TEMP "agorpa-fake-$($name -replace '\W', '_')"
    New-Item -ItemType Directory -Force $fake | Out-Null
    Copy-Item "$env:SystemRoot\System32\PING.EXE" (Join-Path $fake $name) -Force
    $child = Start-Process -FilePath (Join-Path $fake $name) -ArgumentList '-t', '127.0.0.1' -PassThru -WindowStyle Hidden
    try {
        Start-Sleep -Seconds 1
        & $body $child
    } finally {
        Stop-Process -Id $child.Id -ErrorAction SilentlyContinue
        $child.WaitForExit(5000) | Out-Null
    }
}
# Like Run, but does not also wait for what the installer started (Start-Process -Wait would).
function RunAlone([string]$exe, [string[]]$arguments) {
    $p = Start-Process -FilePath $exe -ArgumentList $arguments -PassThru -WindowStyle Hidden
    $null = $p.Handle # or ExitCode stays empty
    if (-not $p.WaitForExit(120000)) { throw "$exe did not finish" }
    return $p.ExitCode
}
function Ids([string]$name) { @(Get-Process -Name $name -ErrorAction SilentlyContinue | ForEach-Object { $_.Id }) }
# True once $name runs as a process other than $before, within 30 s.
function Restarted([string]$name, $before) {
    foreach ($i in 1..30) {
        $now = Ids $name
        if ($now.Count -and -not ($now | Where-Object { $before -contains $_ })) { return $true }
        Start-Sleep -Seconds 1
    }
    return $false
}
# A tray quit before it has connected (it waits 2 s first) leaves the service running.
function Settle { Start-Sleep -Seconds 10 }
function RegDefault([string]$path) { (Get-Item -LiteralPath "HKCU:\$path" -ErrorAction Stop).GetValue('') }
function RegValue([string]$path, [string]$name) { (Get-ItemProperty -LiteralPath "HKCU:\$path" -ErrorAction Stop).$name }
function Gone([string]$path) { -not (Test-Path -LiteralPath $path) }

$ext = (Get-Content (Join-Path $root 'chrome-helper\extension.id') -Raw).Trim()
$unkey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\AGORPA'
$runkey = 'Software\Microsoft\Windows\CurrentVersion\Run'
$hosts = 'Software\Google\Chrome\NativeMessagingHosts\org.cax.agorpa', 'Software\Chromium\NativeMessagingHosts\org.cax.agorpa', 'Software\Microsoft\Edge\NativeMessagingHosts\org.cax.agorpa'
$programs = 'agorpad.exe', 'agorpa-window.exe', 'agorpa-chrome-host.exe', 'agorpa-mcp.exe'
if ($ExpectTray) { $programs += 'agorpa-tray.exe' }
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'AGORPA.lnk'
$data = Join-Path $env:APPDATA 'agorpa'

Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
Remove-Item $log -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $data | Out-Null
Set-Content (Join-Path $data 'marker.txt') 'user data'

# Defender's verdict on the installer: information only, never a failing check.
try {
    $since = Get-Date
    Start-MpScan -ScanType CustomScan -ScanPath $installer
    $hits = @(Get-MpThreatDetection | Where-Object { $_.InitialDetectionTime -ge $since })
    Write-Host "INFO Defender scan of the installer: $(if ($hits.Count) { "$($hits.Count) detection(s): " + ($hits.ThreatID -join ',') } else { 'no detections' })"
} catch { Write-Host "INFO Defender scan not available on this runner: $($_.Exception.Message)" }

# 1. It refuses to touch anything while one of these runs, and kills nothing: our own program
# (agorpad.exe) and the two that Chrome / an AI client keep alive (never asked to quit).
foreach ($n in 'agorpad.exe', 'agorpa-chrome-host.exe', 'agorpa-mcp.exe') {
    WithFake $n {
        param($child)
        $code = Run $installer @('/S', "/D=$dir")
        Check "install refused while $n runs (exit code 3)" { if ($code -ne 3) { throw "exit code $code" } }
        Check "refusal for $n is explained in the log" { (Get-Content $log -Raw) -match ('FAILED: ' + [regex]::Escape($n) + ' is (still )?running') }
        Check "the running $n was not killed" { -not $child.HasExited }
        Check "nothing was installed on refusal ($n)" { Gone (Join-Path $dir 'agorpad.exe') }
    }
    Remove-Item $log -ErrorAction SilentlyContinue
}

# 2. Silent install.
$code = Run $installer @('/S', "/D=$dir")
Check 'silent install exits 0' { if ($code -ne 0) { throw "exit code $code" } }
foreach ($f in $programs + 'LICENSE', 'org.cax.agorpa.json', 'uninstall.exe', 'chrome-helper\manifest.json', 'chrome-helper\background.js', 'chrome-helper\extension.id') {
    Check "file exists: $f" { Test-Path -LiteralPath (Join-Path $dir $f) }
}
Check 'the installed programs are exactly the expected ones (no test tool, no stand-in)' {
    $have = @(Get-ChildItem -LiteralPath $dir -Filter *.exe -File | Where-Object { $_.Name -ne 'uninstall.exe' } | ForEach-Object { $_.Name } | Sort-Object)
    $want = @($programs | Sort-Object)
    if (($have -join ',') -ne ($want -join ',')) { throw "installed: $($have -join ', '); expected: $($want -join ', ')" }
}
Check 'THIRD-PARTY.txt exists' { Test-Path (Join-Path $dir 'THIRD-PARTY.txt') }
foreach ($p in 'agorpad.exe', 'agorpa-window.exe', 'agorpa-chrome-host.exe', 'agorpa-mcp.exe') {
    Check "$p looks like a Windows program" {
        $b = [IO.File]::ReadAllBytes((Join-Path $dir $p))
        if ($b.Length -lt 1024 -or $b[0] -ne 0x4D -or $b[1] -ne 0x5A) { throw 'not a PE file' }
    }
}
Check 'nothing was started by a silent install' { -not (Get-Process -Name agorpad, agorpa-tray, agorpa-window -ErrorAction SilentlyContinue) }

$manifestPath = Join-Path $dir 'org.cax.agorpa.json'
$m = $null
Check 'manifest is valid JSON' { $script:m = Get-Content $manifestPath -Raw | ConvertFrom-Json; $true }
Check 'manifest name and type' { if ($m.name -ne 'org.cax.agorpa' -or $m.type -ne 'stdio') { throw "$($m.name) / $($m.type)" } }
Check 'manifest path is the installed host and exists' {
    if ($m.path -ne (Join-Path $dir 'agorpa-chrome-host.exe')) { throw "path is $($m.path)" }
    Test-Path -LiteralPath $m.path
}
Check 'the unpacked Chrome helper has the right ID and the host accepts only it' {
    python -I (Join-Path $root 'packaging\check-chrome-helper.py') (Join-Path $dir 'chrome-helper') $manifestPath | Out-Host # or Check swallows the reason
    if ($LASTEXITCODE -ne 0) { throw 'see above' }
    $true
}
foreach ($h in $hosts) {
    Check "registry: $h" { if ((RegDefault $h) -ne $manifestPath) { throw "value is $(RegDefault $h)" } }
}
Check 'registry: autostart value (the "Start AGORPA when I sign in" box is ticked by default)' {
    $v = RegValue $runkey 'AGORPA'
    if ($ExpectTray) { if ($v -ne "`"$(Join-Path $dir 'agorpa-tray.exe')`"") { throw "value is $v" } }
    elseif ($v) { throw "unexpected value $v (no tray program in this build)" }
}
Check 'registry: Add/Remove Programs entry' {
    $e = Get-ItemProperty "HKCU:\$unkey"
    if ($e.DisplayName -ne 'AGORPA by CAX' -or $e.Publisher -ne 'CAX' -or $e.InstallLocation -ne $dir) { throw 'name, publisher or location wrong' }
    if ($e.UninstallString -ne "`"$(Join-Path $dir 'uninstall.exe')`"") { throw "UninstallString is $($e.UninstallString)" }
    if (-not $e.DisplayVersion -or -not $e.DisplayIcon -or $e.NoModify -ne 1 -or $e.NoRepair -ne 1 -or $e.EstimatedSize -lt 1) { throw 'version, icon, NoModify, NoRepair or size missing' }
}
Check 'Start menu shortcut' { Test-Path $shortcut }

# 3. Install again over the existing one (an upgrade): still works.
$code = Run $installer @('/S', "/D=$dir")
Check 'upgrade over an existing install exits 0' { if ($code -ne 0) { throw "exit code $code" } }
Check 'files still there after upgrade' { Test-Path (Join-Path $dir 'agorpad.exe') }
Check 'upgrade with AGORPA off starts nothing' { -not (Get-Process -Name agorpad, agorpa-tray -ErrorAction SilentlyContinue) }

# 3b. Upgrade and uninstall are refused while Chrome's host program runs; nothing is removed or killed.
WithFake 'agorpa-chrome-host.exe' {
    param($child)
    $code = Run $installer @('/S', "/D=$dir")
    Check 'upgrade refused while agorpa-chrome-host.exe runs (exit code 3)' { if ($code -ne 3) { throw "exit code $code" } }
    $code = Run (Join-Path $dir 'uninstall.exe') @('/S', "_?=$dir")
    Check 'uninstall refused while agorpa-chrome-host.exe runs (exit code 3)' { if ($code -ne 3) { throw "exit code $code" } }
    Check 'refused uninstall left files and registry entry in place' {
        (Test-Path (Join-Path $dir 'agorpad.exe')) -and (Test-Path (Join-Path $dir 'uninstall.exe')) -and (Test-Path "HKCU:\$unkey")
    }
    Check 'the running agorpa-chrome-host.exe was not killed' { -not $child.HasExited }
}

# 3c. An upgrade over a running AGORPA starts it again, and so does a refused one.
if ($ExpectTray) {
    Start-Process -FilePath (Join-Path $dir 'agorpa-tray.exe') -WindowStyle Hidden
    Check 'the installed tray starts the service' { (Restarted 'agorpa-tray' @()) -and (Restarted 'agorpad' @()) }
    Settle
    $tray = Ids 'agorpa-tray'; $service = Ids 'agorpad'
    $code = RunAlone $installer @('/S', "/D=$dir")
    Check 'upgrade over a running AGORPA exits 0' { if ($code -ne 0) { throw "exit code $code" } }
    Check 'upgrade started the tray and service again' { (Restarted 'agorpa-tray' $tray) -and (Restarted 'agorpad' $service) }
    Settle
    WithFake 'agorpa-window.exe' {
        param($child)
        $tray = Ids 'agorpa-tray'; $service = Ids 'agorpad'
        $code = RunAlone $installer @('/S', "/D=$dir")
        Check 'upgrade refused while agorpa-window.exe runs (exit code 3)' { if ($code -ne 3) { throw "exit code $code" } }
        Check 'refused upgrade started the tray and service again' { (Restarted 'agorpa-tray' $tray) -and (Restarted 'agorpad' $service) }
        Check 'the running agorpa-window.exe was not killed' { -not $child.HasExited }
    }
    Settle
    Check 'AGORPA is running before the uninstall' { (Ids 'agorpa-tray').Count -and (Ids 'agorpad').Count }
}

# 4. Silent uninstall. _?= keeps the uninstaller in place so that we can wait for it.
Remove-Item $log -ErrorAction SilentlyContinue
$code = RunAlone (Join-Path $dir 'uninstall.exe') @('/S', "_?=$dir")
Check 'silent uninstall exits 0' { if ($code -ne 0) { throw "exit code $code" } }
Check 'uninstall quit AGORPA and did not start it again' { Start-Sleep -Seconds 3; -not (Get-Process -Name agorpad, agorpa-tray -ErrorAction SilentlyContinue) }
# Later installs wait for everything they start (-Wait): with AGORPA still up they would hang.
if (Get-Process -Name agorpad, agorpa-tray -ErrorAction SilentlyContinue) { Write-Host 'FAIL AGORPA is still running; stopping here'; exit 1 }
foreach ($f in $programs + 'LICENSE', 'THIRD-PARTY.txt', 'org.cax.agorpa.json', 'chrome-helper') {
    Check "file removed: $f" { Gone (Join-Path $dir $f) }
}
foreach ($h in $hosts) { Check "registry removed: $h" { -not (Test-Path "HKCU:\$h") } }
Check 'registry removed: autostart' { -not (RegValue $runkey 'AGORPA') }
Check 'registry removed: Add/Remove Programs entry' { -not (Test-Path "HKCU:\$unkey") }
Check 'Start menu shortcut removed' { Gone $shortcut }
Check 'user data kept' { Test-Path (Join-Path $data 'marker.txt') }
Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue

# 5. /NOAUTOSTART unticks the box: no autostart value; /DELETEDATA removes the user's data.
$code = Run $installer @('/S', '/NOAUTOSTART', "/D=$dir")
Check '/NOAUTOSTART install exits 0' { if ($code -ne 0) { throw "exit code $code" } }
Check '/NOAUTOSTART: no autostart value' { -not (RegValue $runkey 'AGORPA') }
$code = Run (Join-Path $dir 'uninstall.exe') @('/S', '/DELETEDATA', "_?=$dir")
Check '/DELETEDATA uninstall exits 0' { if ($code -ne 0) { throw "exit code $code" } }
Check '/DELETEDATA removed the user data' { Gone $data }
Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue

# 6. The normal uninstaller (no _?=): it copies itself to a temp folder, starts that copy and
# returns at once, so wait for the folder and the registry entry to disappear (up to 30 s).
New-Item -ItemType Directory -Force $data | Out-Null
Set-Content (Join-Path $data 'marker.txt') 'user data'
$code = Run $installer @('/S', "/D=$dir")
Check 'install before the normal-uninstaller check exits 0' { if ($code -ne 0) { throw "exit code $code" } }
$null = Run (Join-Path $dir 'uninstall.exe') @('/S')
$t = 0
while (((Test-Path -LiteralPath $dir) -or (Test-Path "HKCU:\$unkey")) -and $t -lt 30) { Start-Sleep -Seconds 1; $t++ }
Check 'normal uninstaller removed the install folder (self-deleting copy)' { Gone $dir }
Check 'normal uninstaller removed the Add/Remove Programs entry' { -not (Test-Path "HKCU:\$unkey") }
Check 'normal uninstaller kept the user data' { Test-Path (Join-Path $data 'marker.txt') }
Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue

# 7. /D= pointing at an existing folder with someone else's files: they must survive the uninstall.
$other = Join-Path $base 'agorpa-existing-folder'
Remove-Item -Recurse -Force $other -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force (Join-Path $other 'sub') | Out-Null
Set-Content (Join-Path $other 'unrelated.txt') 'not ours'
Set-Content (Join-Path $other 'sub\deep.txt') 'not ours either'
$code = Run $installer @('/S', "/D=$other")
Check 'install into a non-empty folder exits 0' { if ($code -ne 0) { throw "exit code $code" } }
$code = Run (Join-Path $other 'uninstall.exe') @('/S', "_?=$other")
Check 'uninstall from a non-empty folder exits 0' { if ($code -ne 0) { throw "exit code $code" } }
Check 'unrelated file survived the uninstall' { (Get-Content (Join-Path $other 'unrelated.txt') -Raw).Trim() -eq 'not ours' }
Check 'unrelated sub-folder file survived the uninstall' { Test-Path (Join-Path $other 'sub\deep.txt') }
Check 'our files are gone from the non-empty folder' { (Gone (Join-Path $other 'agorpad.exe')) -and (Gone (Join-Path $other 'chrome-helper')) }
Remove-Item -Recurse -Force $other -ErrorAction SilentlyContinue

# 8. A folder name with a space, a letter outside the ANSI code page's ASCII part (e with diaeresis),
# Japanese characters and a character outside the BMP: Chrome needs the manifest as UTF-8 (no BOM).
$weird = Join-Path $base ("AGORPA t$([char]0x00EB)st $([char]0x65E5)$([char]0x672C) " + [char]::ConvertFromUtf32(0x1F600))
$code = Run $installer @('/S', "/D=$weird")
Check 'install into a folder with spaces and non-ASCII characters exits 0' { if ($code -ne 0) { throw "exit code $code" } }
$bytes = [IO.File]::ReadAllBytes((Join-Path $weird 'org.cax.agorpa.json'))
Check 'manifest has no byte order mark' { if ($bytes.Length -ge 3 -and $bytes[0] -eq 0xEF -and $bytes[1] -eq 0xBB -and $bytes[2] -eq 0xBF) { throw 'BOM found' } }
Check 'manifest contains non-ASCII bytes (the test is meaningful)' { ($bytes | Where-Object { $_ -gt 0x7F }).Count -gt 0 }
$text = $null
Check 'manifest is strictly valid UTF-8' { $script:text = [Text.UTF8Encoding]::new($false, $true).GetString($bytes); $true }
Check 'manifest path is the installed host and exists' {
    $j = $text | ConvertFrom-Json
    if ($j.path -ne (Join-Path $weird 'agorpa-chrome-host.exe')) { throw "path is $($j.path)" }
    if (-not (Test-Path -LiteralPath $j.path)) { throw "no file at $($j.path)" }
}
$code = Run (Join-Path $weird 'uninstall.exe') @('/S', "_?=$weird")
Check 'uninstall from the odd folder exits 0' { if ($code -ne 0) { throw "exit code $code" } }
Remove-Item -Recurse -Force $weird -ErrorAction SilentlyContinue
Remove-Item -Recurse -Force $data -ErrorAction SilentlyContinue

if ($script:failed) { Write-Host "$($script:failed) check(s) FAILED"; exit 1 }
Write-Host 'all checks passed'

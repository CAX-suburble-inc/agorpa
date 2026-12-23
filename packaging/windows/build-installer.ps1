# Builds target\windows\agorpa-setup-<version>.exe from release programs that are already built.
# Usage: packaging\windows\build-installer.ps1 -BinDir target\release [-RequireTray] [-ThirdParty <file>]
#
# -RequireTray: stop if agorpa-tray.exe is not in BinDir. Without it the tray program is
# included when it exists and the installer then skips autostart when it does not. The CI job
# passes -RequireTray as soon as crates\agorpa-tray exists, so once the tray branch is merged it is
# simply required (to force it earlier, pass the switch yourself).
param(
    [Parameter(Mandatory = $true)][string]$BinDir,
    [switch]$RequireTray,
    [string]$ThirdParty
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$bins = (Resolve-Path $BinDir).Path

$version = (Select-String -Path (Join-Path $root 'Cargo.toml') -Pattern '^version = "(.*)"' | Select-Object -First 1).Matches[0].Groups[1].Value
if (-not $version) { throw 'no version in Cargo.toml' }
if ($version -notmatch '^(\d+\.\d+\.\d+)(-rc\.(\d+))?$') { throw "version $version is not x.y.z or x.y.z-rc.N" }
$versionNum = if ($Matches[3]) { "$($Matches[1]).$($Matches[3])" } else { "$($Matches[1]).0" }

foreach ($p in 'agorpad', 'agorpa-window', 'agorpa-chrome-host', 'agorpa-mcp') {
    if (-not (Test-Path (Join-Path $bins "$p.exe"))) { throw "missing $bins\$p.exe" }
}
$tray = Test-Path (Join-Path $bins 'agorpa-tray.exe')
if ($RequireTray -and -not $tray) { throw "missing $bins\agorpa-tray.exe (the tray program is required)" }

# Chrome IDs, as build-deb.sh does: the development ID always, the Web Store ID when known.
$extId = (Get-Content (Join-Path $root 'chrome-helper\extension.id') -Raw).Trim()
$storeFile = Join-Path $root 'chrome-helper\store.id'
$store = if ($env:AGORPA_STORE_ID) { $env:AGORPA_STORE_ID } elseif (Test-Path $storeFile) { (Get-Content $storeFile -Raw).Trim() } else { '' }
if ($store -and $store -notmatch '^[a-p]{32}$') { throw 'store ID must be 32 letters a-p' }
if ($extId -notmatch '^[a-p]{32}$') { throw 'chrome-helper\extension.id must be 32 letters a-p' }
if ($store -eq $extId) { $store = '' }

$makensis = (Get-Command makensis.exe -ErrorAction SilentlyContinue).Source
if (-not $makensis) {
    $makensis = @("${env:ProgramFiles(x86)}\NSIS\makensis.exe", "$env:ProgramFiles\NSIS\makensis.exe") |
        Where-Object { Test-Path $_ } | Select-Object -First 1
}
if (-not $makensis) { throw 'makensis.exe not found (choco install nsis)' }

$out = Join-Path $root 'target\windows'
New-Item -ItemType Directory -Force $out | Out-Null
$exe = Join-Path $out "agorpa-setup-$version.exe"
Remove-Item $exe -ErrorAction SilentlyContinue

$nsisArgs = @('/V2', "/DVERSION=$version", "/DVERSION_NUM=$versionNum", "/DOUTFILE=$exe", "/DROOT=$root", "/DBINDIR=$bins", "/DEXTID=$extId")
if ($store) { $nsisArgs += "/DSTOREID=$store" }
if ($tray) { $nsisArgs += '/DWITH_TRAY' }
# The licence page is shown only when the text exists (docs/legal/eula.txt); silent installs skip it.
$eula = Join-Path $root 'docs\legal\eula.txt'
if (Test-Path $eula) { $nsisArgs += "/DEULA=$eula" }
if ($ThirdParty) { $nsisArgs += "/DTHIRDPARTY=$((Resolve-Path $ThirdParty).Path)" }
$nsisArgs += (Join-Path $PSScriptRoot 'agorpa.nsi')

& $makensis @nsisArgs
if ($LASTEXITCODE -ne 0) { throw "makensis failed with $LASTEXITCODE" }
if (-not (Test-Path $exe)) { throw "makensis did not write $exe" }
Write-Host "built $exe (tray: $tray, licence page: $(Test-Path $eula), store ID: $(if ($store) { $store } else { 'none' }))"

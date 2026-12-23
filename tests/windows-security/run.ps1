# WP13 Windows security test, one stage per CI step (see .github/workflows/windows-security.yml).
# Proves that a second local account cannot talk to the AGORPA service, and that the
# folders and files are locked to the account that runs it. Runs on a throwaway runner.
param([Parameter(Mandatory = $true)][string]$Stage)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$Root = 'C:\agorpa-sectest'          # under C:\ so a new account can see the folder: only AGORPA's own ACLs may stop it
$User = 'agorpasec2'
$Probe = "$Root\bin\agorpa-probe.exe"
$Socket = "$Root\run\agorpa.sock"
$Data = "$Root\roaming\agorpa"
$Log = Join-Path $env:RUNNER_TEMP 'agorpad.log'

function Fail([string]$why) { Write-Host "::error::$why"; exit 1 }

function Wait-Ready {
    $until = (Get-Date).AddSeconds(120)
    while ((Get-Date) -lt $until) {
        try { if ((Test-Path $Log) -and (Select-String -Path $Log -Pattern 'agorpad: ready' -Quiet)) { return } } catch { }
        if (-not (Get-Process -Id $env:SEC_PID -ErrorAction SilentlyContinue)) {
            Get-Content $Log; Fail 'agorpad exited before it was ready'
        }
        Start-Sleep -Seconds 1
    }
    Get-Content $Log; Fail 'agorpad was not ready in 120 seconds'
}

# Runs the probe as the second account. Tries Start-Process -Credential, then a scheduled
# task. Returns the probe's output lines (ending with an EXIT= line), or fails.
function Invoke-ProbeAsOther([string]$Tag) {
    $outFile = "$Root\out\$Tag.txt"
    $cmd = "$Root\bin\probe-$Tag.cmd"
    Remove-Item $outFile -ErrorAction SilentlyContinue
    Set-Content -Path $cmd -Encoding ascii -Value @(
        '@echo off',
        "echo STARTED as %USERNAME% > `"$outFile`"",
        "set AGORPA_SOCKET=$Socket",
        "`"$Probe`" --destructive >> `"$outFile`" 2>&1",
        "(echo EXIT=%errorlevel%)>> `"$outFile`""   # a digit right before >> would be read as a file handle number
    )
    $secure = ConvertTo-SecureString $env:SEC_PW -AsPlainText -Force
    $cred = New-Object System.Management.Automation.PSCredential("$env:COMPUTERNAME\$User", $secure)

    Write-Host "Launch method 1: Start-Process -Credential"
    try {
        $p = Start-Process -FilePath "$env:SystemRoot\System32\cmd.exe" -ArgumentList '/c', "`"$cmd`"" `
            -Credential $cred -LoadUserProfile -WorkingDirectory "$Root\out" -WindowStyle Hidden -PassThru
        if (-not $p.WaitForExit(120000)) { Write-Host 'method 1 timed out' }
        else { Write-Host ("method 1: the process ended with exit code 0x{0:X}" -f $p.ExitCode) }
    } catch { Write-Host "method 1 failed: $($_.Exception.Message)" }

    if (-not ((Test-Path $outFile) -and (Select-String -Path $outFile -Pattern '^EXIT=' -Quiet))) {
        Write-Host "Launch method 2: scheduled task running as $User"
        $task = "agorpa-sec-$Tag"
        try {
            schtasks /Create /TN $task /TR "`"$cmd`"" /SC ONCE /ST 00:00 /RU "$env:COMPUTERNAME\$User" /RP $env:SEC_PW /RL LIMITED /F | Out-Host
            schtasks /Run /TN $task | Out-Host
            $until = (Get-Date).AddSeconds(120)
            while ((Get-Date) -lt $until) {
                if ((Test-Path $outFile) -and (Select-String -Path $outFile -Pattern '^EXIT=' -Quiet)) { break }
                Start-Sleep -Seconds 2
            }
        } catch { Write-Host "method 2 failed: $($_.Exception.Message)" }
        finally {
            Write-Host '--- task state ---'
            schtasks /Query /TN $task /V /FO LIST 2>&1 | Select-String 'Status|Last Result|Run As User|Last Run Time' | Out-Host
            if (Test-Path $outFile) { Write-Host '--- output so far ---'; Get-Content $outFile | Out-Host }
            schtasks /Delete /TN $task /F 2>$null | Out-Null
        }
    }

    if (-not ((Test-Path $outFile) -and (Select-String -Path $outFile -Pattern '^EXIT=' -Quiet))) {
        Fail "CANNOT RUN A PROGRAM AS THE SECOND USER on this runner (both Start-Process -Credential and a scheduled task failed). The refusal could not be tested; this is not a pass."
    }
    $lines = Get-Content $outFile
    Write-Host "----- probe output as $User ($Tag) -----"
    $lines | ForEach-Object { Write-Host $_ }
    Write-Host '-----'
    return , $lines
}

# The account names in `icacls` output, as SIDs.
function Get-IcaclsSids([string]$Path) {
    $text = & icacls $Path
    Write-Host "icacls $Path"
    $text | ForEach-Object { Write-Host "  $_" }
    $sids = @()
    foreach ($line in $text) {
        $l = $line.Trim()
        if ($l.StartsWith($Path)) { $l = $l.Substring($Path.Length).Trim() }
        if ($l -match '^(?<who>.+?):\(') {
            $who = $Matches['who']
            if ($who -match '^S-1-') { $sids += $who }
            else { $sids += (New-Object System.Security.Principal.NTAccount($who)).Translate([System.Security.Principal.SecurityIdentifier]).Value }
        }
    }
    return , @{ Sids = $sids; Text = ($text -join "`n") }
}

function Assert-OnlyUs([string]$Path, [bool]$NothingInherited) {
    $own = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $allowed = @($own, 'S-1-5-18', 'S-1-5-32-544')   # this account, SYSTEM, (Administrators: allowed, not granted)
    $got = Get-IcaclsSids $Path
    if ($got.Sids.Count -eq 0) { Fail "No access entries read for $Path" }
    foreach ($s in $got.Sids) {
        if ($allowed -notcontains $s) { Fail "$Path grants access to $s (only $own, SYSTEM and Administrators may appear)" }
    }
    if ($got.Sids -notcontains $own) { Fail "$Path does not grant the service's own account" }
    if ($NothingInherited -and $got.Text -match '\(I\)') { Fail "$Path still inherits access from its parent" }
    Write-Host "OK: $Path is per-user only"
}

function Assert-ServiceAlive {
    if (-not (Get-Process -Id $env:SEC_PID -ErrorAction SilentlyContinue)) {
        Get-Content $Log -ErrorAction SilentlyContinue; Fail 'The service is not running any more, so this stage proves nothing'
    }
}

function Assert-Refused([string[]]$Lines) {
    if ($Lines -match ': ANSWERED') { Fail 'A method was ANSWERED for the second account' }
    if (-not ($Lines -match '^CONNECT (refused|ok)')) { Fail 'The probe printed no CONNECT line' }
    if ($Lines -notcontains 'EXIT=0') { Fail "The probe did not exit with 0: $($Lines -match '^EXIT=')" }
}

switch ($Stage) {
    'prepare' {
        New-Item -ItemType Directory -Force "$Root\bin", "$Root\out" | Out-Null
        Copy-Item target\debug\agorpad.exe, target\debug\agorpa-probe.exe "$Root\bin"
        icacls "$Root\out" /grant '*S-1-5-32-545:(OI)(CI)M' | Out-Host   # Users may write the probe's output here
        # A random password: never printed, masked in the log, kept only for this job.
        $bytes = New-Object byte[] 18
        [System.Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
        $pw = 'Aa1!' + [Convert]::ToBase64String($bytes)
        Write-Host "::add-mask::$pw"
        "SEC_PW=$pw" | Out-File -Append -Encoding utf8 $env:GITHUB_ENV
        New-LocalUser -Name $User -Password (ConvertTo-SecureString $pw -AsPlainText -Force) `
            -AccountNeverExpires -PasswordNeverExpires -Description 'AGORPA security test, deleted at the end' | Out-Null
        Add-LocalGroupMember -Group 'Users' -Member $User
        Add-LocalGroupMember -Group 'Performance Log Users' -Member $User   # holds "log on as a batch job", for the scheduled-task fallback
        Start-Service seclogon -ErrorAction SilentlyContinue   # needed by Start-Process -Credential
        Write-Host "Created local user $User"
    }
    'start' {
        $env:AGORPA_SOCKET = $Socket
        $env:LOCALAPPDATA = "$Root\local"
        $env:APPDATA = "$Root\roaming"
        # The runner ends every process a step started when that step ends, so the service is
        # started through WMI: it is then not a child of this step. cmd sets its own folders.
        $cmd = "cmd.exe /c set `"AGORPA_SOCKET=$Socket`"&& set `"LOCALAPPDATA=$Root\local`"&& set `"APPDATA=$Root\roaming`"&& set `"USERPROFILE=$env:USERPROFILE`"&& set `"TEMP=$env:TEMP`"&& `"$Root\bin\agorpad.exe`" --service 2> `"$Log`""
        $r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{ CommandLine = $cmd; CurrentDirectory = $Root }
        if ($r.ReturnValue -ne 0) { Fail "Could not start the service through WMI (code $($r.ReturnValue))" }
        $svc = $null
        for ($i = 0; $i -lt 60 -and -not $svc; $i++) {
            $child = Get-CimInstance Win32_Process -Filter "ParentProcessId=$($r.ProcessId) AND Name='agorpad.exe'" -ErrorAction SilentlyContinue | Select-Object -First 1
            if ($child) { $svc = Get-Process -Id $child.ProcessId -ErrorAction SilentlyContinue }
            if (-not $svc) { Start-Sleep -Milliseconds 500 }
        }
        if (-not $svc) { if (Test-Path $Log) { Get-Content $Log }; Fail 'The service did not start' }
        "SEC_PID=$($svc.Id)" | Out-File -Append -Encoding utf8 $env:GITHUB_ENV
        $env:SEC_PID = $svc.Id
        Write-Host "service pid $($svc.Id), session $($svc.SessionId); this step: session $((Get-Process -Id $PID).SessionId)"
        Wait-Ready
        Write-Host 'agorpad is ready'
    }
    'own' {
        # (a) positive control: the service's own account is served, and the helper and
        # Chrome-host methods still refuse this program with AGORPA's own messages.
        $env:AGORPA_SOCKET = $Socket
        $lines = & $Probe --expect own --destructive
        $code = $LASTEXITCODE
        $lines | ForEach-Object { Write-Host $_ }
        if ($code -ne 0) {
            Write-Host '--- service log ---'; Get-Content $Log -ErrorAction SilentlyContinue
            Write-Host '--- socket folder ---'; Get-ChildItem -Force "$Root\run" -ErrorAction SilentlyContinue | Out-Host
            icacls "$Root\run" | Out-Host; icacls $Socket | Out-Host
            Write-Host "service running: $([bool](Get-Process -Id $env:SEC_PID -ErrorAction SilentlyContinue))"
            Fail "The probe found something unexpected as the service's own account (exit $code)"
        }
        if ($lines -notcontains 'GetStatus: ANSWERED') { Fail 'GetStatus was not answered to the service''s own account' }
        if (-not ($lines -match '^HelperHello: refused \(.*tray program')) { Fail 'HelperHello was not refused with the tray-program message' }
        if (-not ($lines -match '^ChromeHello: refused \(.*Chrome host')) { Fail 'ChromeHello was not refused with the Chrome-host message' }
        Write-Host 'OK: the service answers its own account and refuses the helper and host methods'
    }
    'acl' {
        # (d) the real ACLs, as the service made them.
        Assert-OnlyUs "$Root\run" $true
        Assert-OnlyUs $Socket $false
        Assert-OnlyUs $Data $true
        Assert-OnlyUs "$Data\agorpa.db" $false
        Get-ChildItem $Data -Force -File | ForEach-Object { Assert-OnlyUs $_.FullName $false }
    }
    'other' {
        # (b) the second account, real ACLs: the socket must not even open.
        Assert-ServiceAlive
        $lines = Invoke-ProbeAsOther 'other'
        Assert-ServiceAlive
        Assert-Refused $lines
        if (-not ($lines -match '^CONNECT refused')) { Fail 'The second account connected although the socket is per-user only' }
        if ($lines -match '(?i)^CONNECT refused.*(not found|cannot find|no such file|os error 2\b)') {
            Fail 'The refusal was "not found", not "access denied": the test did not reach the socket'
        }
        if (-not ($lines -match '(?i)^CONNECT refused.*(denied|os error 5\b|\(5\)|10013|forbidden by its access permissions)')) { Fail "The refusal was not 'access denied': $($lines -match '^CONNECT')" }
        Write-Host 'OK: the second account was refused by the file permissions'
    }
    'widen' {
        # (c) the account check alone: let the second account reach the socket, then
        # require that the service still does not serve it.
        icacls "$Root\run" /grant '*S-1-1-0:(OI)(CI)F' | Out-Host
        icacls $Socket /grant '*S-1-1-0:F' | Out-Host
        Get-IcaclsSids $Socket | Out-Null
        Assert-ServiceAlive
        $pattern = 'a program (of another account )?was refused'
        $before = @(Select-String -Path $Log -Pattern $pattern).Count
        $lines = Invoke-ProbeAsOther 'widened'
        Assert-ServiceAlive
        Assert-Refused $lines
        # Did the connection reach the service? Then it logged it (a refused handshake) or the probe connected.
        $reached = [bool]($lines -match '^CONNECT ok')
        for ($i = 0; (-not $reached) -and ($i -lt 10); $i++) {
            $reached = @(Select-String -Path $Log -Pattern $pattern).Count -gt $before
            if (-not $reached) { Start-Sleep -Seconds 1 }
        }
        if (-not $reached) { Fail 'The second account never reached the service, so the account check was not tested' }
        if ($lines -match '^CONNECT ok') { Write-Host 'The second account connected, and every method was refused by the service.' }
        else { Write-Host 'The handshake itself refused the second account.' }
        Write-Host '----- agorpad log -----'
        Get-Content $Log | ForEach-Object { Write-Host $_ }
        Write-Host 'OK: the service did not serve the second account even with open permissions'
    }
    'cleanup' {
        $ErrorActionPreference = 'Continue'
        if ($env:SEC_PID) { Stop-Process -Id $env:SEC_PID -ErrorAction SilentlyContinue }   # the service this job started
        Get-ScheduledTask -TaskName 'agorpa-sec-*' -ErrorAction SilentlyContinue | Unregister-ScheduledTask -Confirm:$false
        Remove-LocalUser -Name $User -ErrorAction SilentlyContinue
        Get-CimInstance Win32_UserProfile | Where-Object { $_.LocalPath -like "*\$User" } | Remove-CimInstance -ErrorAction SilentlyContinue
        Remove-Item -Recurse -Force $Root -ErrorAction SilentlyContinue
        if (Get-LocalUser -Name $User -ErrorAction SilentlyContinue) { Fail "The user $User was not removed" }
        Write-Host "Removed $User"
    }
    default { Fail "unknown stage $Stage" }
}

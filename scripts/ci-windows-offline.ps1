# Windows PowerShell 5.1 on a disposable hosted runner only. Never disable a firewall profile.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
    $env:RUNNER_OS -ne 'Windows' -or $env:RUNNER_ARCH -ne 'X64' -or
    $env:GITHUB_REPOSITORY -ne 'saroar/ZeroAgentMemory' -or $env:GITHUB_REF -ne 'refs/heads/main' -or
    $env:GITHUB_EVENT_NAME -notin 'push','workflow_dispatch' -or $PSVersionTable.PSEdition -ne 'Desktop') {
    throw 'Only run this check in the native Windows job on main'
}
$release = Join-Path $env:GITHUB_WORKSPACE 'target\x86_64-pc-windows-msvc\release\zeroagentmemory.exe'
$sha = (Get-FileHash -LiteralPath $release -Algorithm SHA256).Hash
$record = Join-Path $env:RUNNER_TEMP 'native-result.txt'
if ("SHA-256: $sha" -notin (Get-Content -LiteralPath $record)) {
    throw 'The Windows executable does not match the release script digest'
}
$python = & python.exe -I -B -c 'import sys; print(sys.executable); sys.exit(sys.version_info < (3, 11))'
if ($LASTEXITCODE -ne 0 -or !(Test-Path -LiteralPath $python -PathType Leaf)) {
    throw 'Expected native Python 3.11 or newer'
}
# Use the same numeric destination throughout. No HTTP, credentials or application data.
$peer = & $python -I -B -c "import socket; print(socket.gethostbyname('api.github.com'))"
if ($LASTEXITCODE -ne 0 -or ([ipaddress]$peer).AddressFamily -ne 'InterNetwork') {
    throw 'Could not resolve the GitHub connectivity control'
}
function Confirm-Connectivity {
    & $python -I -B -c 'import socket, sys; socket.create_connection((sys.argv[1], 443), timeout=10).close()' $peer
    if ($LASTEXITCODE -ne 0) { throw 'Expected the unblocked TCP control to connect' }
    Write-Output 'Unblocked TCP control connected'
}
# Enable protection on the disposable machine if its image has disabled profiles.
# Do not change any profile's default inbound or outbound action.
foreach ($profile in Get-NetFirewallProfile -PolicyStore ActiveStore) {
    if ($profile.Enabled -ne 'True') {
        Set-NetFirewallProfile -Name $profile.Name -Enabled True
    }
}
Confirm-Connectivity

# Program Files gives the test user read/execute access without sharing the runner profile.
$stage = Join-Path $env:ProgramFiles ('zam-verify-' + [guid]::NewGuid().ToString('N'))
$binary = Join-Path $stage 'zeroagentmemory.exe'
$files = 'ci-windows-probe.ps1','properties.py','permissions.py','recovery.py','workload.py','windows_probes.py'
function Confirm-Release {
    if ((Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash -ne $sha) {
        throw 'Staged executable changed'
    }
}
$rules = @{}
function Confirm-Blocks {
    foreach ($profile in 'Public','Private','Domain') {
        if ((Get-NetFirewallProfile -PolicyStore ActiveStore -Name $profile).Enabled -ne 'True') {
            throw "Firewall protection is not active for $profile"
        }
    }
    if ($rules.Count -ne 4) { throw 'Missing test firewall rules' }
    foreach ($name in $rules.Keys) {
        $rule = Get-NetFirewallRule -PolicyStore ActiveStore -Name $name
        $program = ($rule | Get-NetFirewallApplicationFilter).Program
        if ($rule.Action -ne 'Block' -or $rule.Enabled -ne 'True' -or $rule.Profile -ne 'Any' -or
            $rule.Direction -ne $rules[$name].Direction -or
            [Environment]::ExpandEnvironmentVariables($program) -ne $rules[$name].Path) {
            throw 'The effective firewall policy does not include the expected program block'
        }
    }
    Write-Output 'Verified inbound and outbound blocks for the release executable and test interpreter'
}
$safeToUnblock = $false
[void](New-Item -Path $stage -ItemType Directory)
try {
    Copy-Item -LiteralPath $release -Destination $binary
    foreach ($file in $files) {
        Copy-Item -LiteralPath (Join-Path $PSScriptRoot $file) -Destination $stage
    }
    Confirm-Release
    foreach ($path in $binary,$python) {
        foreach ($direction in 'Outbound','Inbound') {
            $name = 'zam-offline-' + [guid]::NewGuid().ToString('N')
            New-NetFirewallRule -Name $name -DisplayName $name -Direction $direction -Program $path -Profile Any -Action Block -Enabled True | Out-Null
            $rules[$name] = @{Path=$path; Direction=$direction}
        }
    }
    Confirm-Blocks
    $probe = Join-Path $stage 'ci-windows-probe.ps1'
    & (Join-Path $PSScriptRoot 'ci-windows-accounts.ps1') -Binary $binary -Python $python -Peer $peer -UserProbe $probe
    Confirm-Blocks
    Confirm-Release
    # Successful probe processes have exited and closed their pipes. Do not remove
    # the blocks if an executable is still running or its path cannot be checked.
    $remaining = Get-CimInstance Win32_Process -Filter "Name='zeroagentmemory.exe' OR Name='python.exe'" |
        Where-Object { !$_.ExecutablePath -or $_.ExecutablePath -in $binary,$python }
    if ($remaining) { throw 'A protected program may still be running' }
    $safeToUnblock = $true
} finally {
    $failed = @()
    if ($safeToUnblock) {
        foreach ($name in $rules.Keys) {
            try { Remove-NetFirewallRule -Name $name } catch { $failed += $name }
        }
    } else {
        Write-Warning 'Leaving the temporary blocks active until the failed runner is discarded'
    }
    try {
        foreach ($file in $files + 'zeroagentmemory.exe') {
            [IO.File]::Delete((Join-Path $stage $file))
        }
        [IO.Directory]::Delete($stage, $false)
    } catch {
        if ($safeToUnblock) { throw }
        Write-Warning 'Staging cleanup deferred to disposal of the failed runner'
    }
    if ($failed) { throw 'Failed to remove one or more test rules' }
}
Confirm-Connectivity
"Windows offline checks passed for elevated and standard users on NTFS. SHA-256 $sha" |
    Out-File -LiteralPath $env:GITHUB_STEP_SUMMARY -Encoding utf8 -Append

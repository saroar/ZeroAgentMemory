# Child of ci-windows-accounts.ps1. Run the same offline tests for each token.
param(
    [Parameter(Mandatory)][string]$Binary,
    [Parameter(Mandatory)][string]$Python,
    [Parameter(Mandatory)][ipaddress]$Peer,
    [Parameter(Mandatory)][string]$ExpectedSid,
    [Parameter(Mandatory)][ValidateSet('standard','elevated')][string]$Role
)
$ErrorActionPreference = 'Stop'
$me = [Security.Principal.WindowsIdentity]::GetCurrent()
$admin = [Security.Principal.WindowsPrincipal]::new($me).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator)
if ($me.User.Value -ne $ExpectedSid -or $admin -ne ($Role -eq 'elevated') -or $me.IsSystem) {
    throw 'Test process has the wrong identity or elevation'
}
$local = [Environment]::GetFolderPath('LocalApplicationData')
$homeDir = [Environment]::GetFolderPath('UserProfile')
if (!$homeDir -or !$local.StartsWith($homeDir + '\', [StringComparison]::OrdinalIgnoreCase) -or
    [IO.DriveInfo]::new([IO.Path]::GetPathRoot($local)).DriveFormat -ne 'NTFS') {
    throw 'Expected a loaded local profile on NTFS'
}
$base = Join-Path $local ('zam-offline-' + [guid]::NewGuid().ToString('N'))
$acl = [Security.AccessControl.DirectorySecurity]::new()
$acl.SetSecurityDescriptorSddlForm(('O:{0}D:P(A;OICI;FA;;;{0})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)' -f $ExpectedSid))
[void][IO.Directory]::CreateDirectory($base, $acl)
$env:TEMP = $env:TMP = $env:TMPDIR = $base
$env:PSModulePath = $null
$env:PATH = "$env:SystemRoot\System32;$env:SystemRoot"

# Require actual access denial. DNS failures, timeouts and unreachable peers do not count.
$test = @'
import pathlib, runpy, socket, sys, tempfile
if pathlib.Path(tempfile.gettempdir()).resolve() != pathlib.Path(sys.argv[1]).resolve():
    sys.exit('Python selected a different temporary directory')
try:
    socket.create_connection((sys.argv[2], 443), timeout=10).close()
except PermissionError as err:
    if err.winerror != 10013:
        raise
else:
    sys.exit('Outbound connection unexpectedly succeeded')
print('TCP control blocked (WSAEACCES 10013)', flush=True)
sys.argv = sys.argv[3:]
sys.path.insert(0, str(pathlib.Path(sys.argv[0]).parent))
runpy.run_path(sys.argv[0], run_name='__main__')
'@
$complete = $false
try {
    foreach ($probe in 'properties','recovery','permissions') {
        Write-Output "Running $probe under $Role account with external program firewall rules"
        & $Python -I -B -c $test $base $Peer.IPAddressToString (Join-Path $PSScriptRoot "$probe.py") --binary $Binary
        if ($LASTEXITCODE -ne 0) { throw "$Role offline test failed for $probe" }
    }
    $complete = $true
} finally {
    # Only the fresh, private synthetic test directory owned by this account.
    try { [IO.Directory]::Delete($base, $true) } catch {
        if ($complete) { throw }
        Write-Warning 'Could not clean the failed probe directory before runner disposal'
    }
}
Write-Output "Verified offline probes for $Role account on NTFS"

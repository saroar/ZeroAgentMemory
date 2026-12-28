#Requires -Version 5.1
#Requires -PSEdition Desktop
#Requires -RunAsAdministrator

# Run a probe script as this elevated account, then as a new standard account. Called by
# ci-windows-offline.ps1 on a disposable hosted runner. Changes no existing account, access
# list, service or policy. Removes its own account and profile, and throws on any failure.
param(
    [Parameter(Mandatory)][string]$Binary,
    [Parameter(Mandatory)][string]$Python,
    [Parameter(Mandatory)][ValidatePattern('\A[0-9]{1,3}(\.[0-9]{1,3}){3}\z')][string]$Peer,
    [Parameter(Mandatory)][string]$UserProbe
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$required = @{
    GITHUB_ACTIONS = 'true'
    RUNNER_ENVIRONMENT = 'github-hosted'
    RUNNER_OS = 'Windows'
    RUNNER_ARCH = 'X64'
    GITHUB_REPOSITORY = 'saroar/ZeroAgentMemory'
    GITHUB_REF = 'refs/heads/main'
}
foreach ($name in $required.Keys) {
    if ([Environment]::GetEnvironmentVariable($name) -cne $required[$name]) {
        throw "Only run this in the native Windows job on main. Unexpected $name"
    }
}
if ($env:GITHUB_EVENT_NAME -cnotin 'push', 'workflow_dispatch') {
    throw 'Only run this for a push or a manual dispatch'
}
if (-not [Environment]::Is64BitProcess -or $env:PROCESSOR_ARCHITECTURE -ne 'AMD64') {
    throw 'Native 64-bit Windows PowerShell is required'
}
foreach ($path in $Binary, $Python, $UserProbe) {
    if ($path -notmatch '\A[A-Za-z]:\\' -or -not [IO.File]::Exists($path)) {
        throw 'Expected absolute paths of existing files'
    }
}
# Load by path before any change, so that cleanup does not depend on PSModulePath.
foreach ($name in 'Microsoft.PowerShell.Management', 'Microsoft.PowerShell.Utility',
    'Microsoft.PowerShell.LocalAccounts', 'CimCmdlets') {
    Import-Module "$PSHOME\Modules\$name"
}

# Without a login the probe runs as the current account.
function Invoke-Probe([string]$Role, [string]$Sid, [string]$Login, [Security.SecureString]$Password) {
    $start = [Diagnostics.ProcessStartInfo]::new("$PSHOME\powershell.exe")
    $start.Arguments = ('-NoLogo -NoProfile -NonInteractive -File "{0}" -Binary "{1}" -Python "{2}" ' +
        '-Peer {3} -ExpectedSid {4} -Role {5}') -f $UserProbe, $Binary, $Python, $Peer, $Sid, $Role
    $start.WorkingDirectory = [Environment]::SystemDirectory
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardInput = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    if ($Login) {
        # Do not even read EnvironmentVariables here, because that copies the environment of
        # the runner. If it is unset, Windows builds a new one from the loaded profile.
        $start.UserName = $Login
        $start.Domain = '.'
        $start.Password = $Password
        $start.LoadUserProfile = $true
    } else {
        # Pass on only what Windows itself defines, without job variables or credentials.
        $start.EnvironmentVariables.Clear()
        foreach ($name in 'ALLUSERSPROFILE', 'APPDATA', 'CommonProgramFiles', 'CommonProgramFiles(x86)',
            'CommonProgramW6432', 'COMPUTERNAME', 'ComSpec', 'HOMEDRIVE', 'HOMEPATH', 'LOCALAPPDATA',
            'NUMBER_OF_PROCESSORS', 'OS', 'PATHEXT', 'PROCESSOR_ARCHITECTURE', 'ProgramData',
            'ProgramFiles', 'ProgramFiles(x86)', 'ProgramW6432', 'PUBLIC', 'SystemDrive', 'SystemRoot',
            'TEMP', 'TMP', 'USERDOMAIN', 'USERNAME', 'USERPROFILE', 'windir') {
            $value = [Environment]::GetEnvironmentVariable($name)
            if ($value) { $start.EnvironmentVariables[$name] = $value }
        }
        $start.EnvironmentVariables['Path'] = [Environment]::GetEnvironmentVariable('Path', 'Machine')
    }

    Write-Host "Starting the probe under the $Role account"
    $process = [Diagnostics.Process]::Start($start)
    try {
        $process.StandardInput.Close()
        # Read both pipes at once, because a full one would block the probe.
        [Threading.Tasks.Task[]]$output = $process.StandardOutput.ReadToEndAsync(),
            $process.StandardError.ReadToEndAsync()
        $ended = $process.WaitForExit(10 * 60 * 1000)
        if (-not $ended -and -not $process.HasExited) {
            & "$env:SystemRoot\System32\taskkill.exe" /PID $process.Id /T /F | Out-Null
            if ($LASTEXITCODE -ne 0 -or -not $process.WaitForExit(10000)) {
                throw "Could not stop the $Role probe"
            }
        }
        # A process that outlives the probe can keep a pipe open.
        $drained = [Threading.Tasks.Task]::WaitAll($output, 10000)
        foreach ($text in $output) {
            if ($text.IsCompleted -and $text.Result) { Write-Host $text.Result.TrimEnd() }
        }
        if (-not $ended) { throw "The $Role probe exceeded 10 minutes" }
        if (-not $drained) { throw "The $Role probe left a process running" }
        if ($process.ExitCode -ne 0) {
            throw ('The {0} probe failed with exit code {1} (0x{1:X8})' -f $Role, $process.ExitCode)
        }
    } finally {
        $process.Dispose()
    }
}

# Windows unloads a profile shortly after the last process of its account ends.
function Remove-Profile([string]$Sid) {
    for ($attempt = 0; $attempt -le 60; $attempt++) {
        $found = Get-CimInstance Win32_UserProfile -Filter "SID = '$Sid'"
        if (!$found) { return }
        if ($attempt -eq 60) { throw 'The profile is still present' }
        if (-not $found.Loaded) {
            try { $found | Remove-CimInstance } catch { Write-Host "Profile not removed yet: $_" }
        }
        Start-Sleep -Seconds 1
    }
}

Invoke-Probe -Role elevated -Sid ([Security.Principal.WindowsIdentity]::GetCurrent().User.Value)

# Eight characters, so that paths in the profile need no short names.
$login = 'zam' + [guid]::NewGuid().ToString('N').Substring(0, 5)
# 192 random bits that never exist as a string. The fixed end satisfies complexity rules.
$alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_'
$bytes = [byte[]]::new(32)
$generator = [Security.Cryptography.RandomNumberGenerator]::Create()
$generator.GetBytes($bytes)
$generator.Dispose()
$password = [Security.SecureString]::new()
foreach ($byte in $bytes) { $password.AppendChar($alphabet[$byte -band 63]) }
foreach ($char in 'aA1-'.ToCharArray()) { $password.AppendChar($char) }
$password.MakeReadOnly()
[Array]::Clear($bytes, 0, $bytes.Length)

$account = $null
try {
    # The expiry is a fallback in case the runner stops before cleanup.
    $account = New-LocalUser -Name $login -Password $password -Description 'Temporary CI account' `
        -AccountExpires ([DateTime]::Now.AddHours(2))
    # Only add the local Users group if it isn't already present.
    $members = Get-LocalGroupMember -SID 'S-1-5-32-545'
    if ($account.SID.Value -notin @($members | ForEach-Object { $_.SID.Value })) {
        Add-LocalGroupMember -SID 'S-1-5-32-545' -Member $account
    }
    Invoke-Probe -Role standard -Sid $account.SID.Value -Login $login -Password $password
} catch {
    # A cleanup failure would otherwise hide this one.
    Write-Host "error: $_"
    throw
} finally {
    $password.Dispose()
    if ($account) {
        $problems = @()
        try {
            Remove-Profile $account.SID.Value
        } catch { $problems += "Profile: $_" }
        try { Remove-LocalUser -SID $account.SID } catch { $problems += "Account: $_" }
        if ($problems) { throw "Could not remove the temporary account. $($problems -join '. ')" }
        Write-Host 'Removed the temporary account and its profile'
    }
}

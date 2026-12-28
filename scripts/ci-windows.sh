# shellcheck shell=bash
# Check a hosted Windows runner and give this shell a new private temporary directory.
# Source this in the step that runs release.sh, because later steps do not see the
# exports. It changes no existing object. The directory goes away with the runner.

zam_ci_fail() {
  printf 'error: %s\n' "$1" >&2
  exit 2
}

zam_ci_windows() {
  local script check temp probe powershell name candidate
  local -a python

  [[ "${BASH_SOURCE[0]}" != "$0" ]] || zam_ci_fail "Source this script instead of running it"
  case "$(uname -s)" in
    MINGW* | MSYS*) ;;
    *) zam_ci_fail "Use Git Bash on Windows" ;;
  esac
  [[ "${RUNNER_ENVIRONMENT:-}" == github-hosted && -n "${GITHUB_WORKSPACE:-}" ]] ||
    zam_ci_fail "Use a disposable GitHub-hosted runner"

  # A module path inherited from PowerShell 7 breaks Windows PowerShell, which the
  # Rust tests also start. Without the variable it uses its own default.
  for name in $(compgen -e); do
    if [[ "${name^^}" == PSMODULEPATH ]]; then
      unset "$name"
    fi
  done

  # Reports to stderr and writes only the new path to stdout. Contains no double
  # quotes, so that it survives the Windows command line. The store refuses links and
  # some grants on any ancestor without naming it, so the log shows each access list.
  script="$(
    cat <<'EOF'
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
try {
  $log = [Console]::Error
  $me = [Security.Principal.WindowsIdentity]::GetCurrent()
  $role = [Security.Principal.WindowsBuiltInRole]::Administrator
  $admin = [Security.Principal.WindowsPrincipal]::new($me).IsInRole($role)
  $os = Get-CimInstance Win32_OperatingSystem
  $key = 'HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
  $update = [Microsoft.Win32.Registry]::GetValue($key, 'UBR', 'unknown')
  # The processor itself, because an emulated process sees x64 on ARM64. 9 is x64.
  $chips = @(Get-CimInstance Win32_Processor | ForEach-Object Architecture | Sort-Object -Unique)
  $log.WriteLine('Windows: ' + $os.Caption + ' ' + $os.Version + '.' + $update)
  $log.WriteLine('Processor architecture: ' + ($chips -join ','))
  $log.WriteLine('Administrator: ' + $admin)
  $log.WriteLine('Windows PowerShell: ' + $PSVersionTable.PSVersion)
  if (($chips -join ',') -ne '9' -or -not [Environment]::Is64BitProcess) {
    throw 'Native x64 Windows is required'
  }

  # Ask Windows, because TEMP may contain short names.
  $user = [Environment]::GetFolderPath('UserProfile')
  $path = [Environment]::GetFolderPath('LocalApplicationData') + '\zam-ci-' + [guid]::NewGuid().ToString('N')
  $checkout = [IO.Path]::GetFullPath($env:GITHUB_WORKSPACE).TrimEnd('\')
  $ignoreCase = [StringComparison]::OrdinalIgnoreCase
  if ($me.IsSystem -or -not $path.StartsWith($user + '\', $ignoreCase)) {
    throw 'An ordinary local user profile is required'
  }
  if ($path.StartsWith($checkout + '\', $ignoreCase)) { throw 'The profile is inside the checkout' }
  if ($path -notmatch '^[A-Za-z]:\\[ -~]+$') { throw 'Unsupported profile path' }
  $drive = [IO.DriveInfo]::new($path.Substring(0, 3))
  if ($drive.DriveType -ne 'Fixed' -or $drive.DriveFormat -ne 'NTFS') {
    throw 'Local fixed NTFS is required'
  }

  # Private from the start, for this user, SYSTEM and local Administrators.
  $acl = [Security.AccessControl.DirectorySecurity]::new()
  $sddl = 'O:{0}D:P(A;OICI;FA;;;{0})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)' -f $me.User.Value
  $acl.SetSecurityDescriptorSddlForm($sddl)
  [void][IO.Directory]::CreateDirectory($path, $acl)

  $icacls = $env:SystemRoot + '\System32\icacls.exe'
  for ($folder = [IO.DirectoryInfo]::new($path); $folder; $folder = $folder.Parent) {
    if ($folder.Attributes -band [IO.FileAttributes]::ReparsePoint) {
      throw 'The profile path contains a link'
    }
    $shown = & $icacls $folder.FullName
    if ($LASTEXITCODE -ne 0) { throw 'icacls.exe failed' }
    $log.WriteLine($shown -join [Environment]::NewLine)
  }
  [Console]::Out.Write($path)
} catch {
  [Console]::Error.WriteLine('error: ' + $_.Exception.Message)
  exit 1
}
exit 0
EOF
  )"

  powershell="$(cygpath -S)/WindowsPowerShell/v1.0/powershell.exe"
  [[ -x "$powershell" ]] || zam_ci_fail "Windows PowerShell is required"
  # Git Bash must not rewrite parts of the script as paths.
  temp="$(MSYS2_ARG_CONV_EXCL='*' "$powershell" -NoLogo -NoProfile -NonInteractive \
    -Command "$script" </dev/null)" || zam_ci_fail "Windows checks failed"
  [[ "$temp" == [A-Za-z]:\\?* ]] || zam_ci_fail "Windows returned no directory"

  # Rust and the compiler read TMP and TEMP. Bash reads TMPDIR, and so does native
  # Python, which also accepts the C:/directory form.
  export TMP="$temp" TEMP="$temp"
  TMPDIR="$(cygpath -am "$temp")" || zam_ci_fail "Could not convert the directory for Bash"
  export TMPDIR
  if ! probe="$(mktemp -d)" || [[ "$(cygpath -am "$probe")" != "$TMPDIR"/?* ]] ||
    ! rmdir -- "$probe"; then
    zam_ci_fail "Bash does not use the new directory"
  fi

  # What a native child of this shell receives. Resolving exposes links and short names.
  check='
import os, sys, tempfile
print("Python:", sys.version, file=sys.stderr)
want = os.path.normcase(sys.argv[1])
found = [os.environ[name] for name in ("TMP", "TEMP", "TMPDIR")] + [tempfile.gettempdir()]
same = all(os.path.normcase(os.path.realpath(path, strict=True)) == want for path in found)
sys.exit(not same or "PSMODULEPATH" in os.environ)
'
  # The same choice as release.sh.
  for candidate in python3 python "py -3"; do
    read -r -a python <<<"$candidate"
    if "${python[@]}" -I -B -c \
      'import sys; sys.exit(sys.platform != "win32" or sys.version_info < (3, 11))' \
      </dev/null >/dev/null 2>&1; then
      "${python[@]}" -I -B -c "$check" "$temp" </dev/null ||
        zam_ci_fail "Native programs do not receive the new directory"
      printf 'Temporary directory: %s\n' "$temp" >&2
      return 0
    fi
  done
  zam_ci_fail "Native Python 3.11 or later is required"
}

zam_ci_windows
unset -f zam_ci_windows zam_ci_fail

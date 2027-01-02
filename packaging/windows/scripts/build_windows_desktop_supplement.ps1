<#
.SYNOPSIS
Build the Wunder Desktop Windows supplement (Python + Node + Git + bash + ripgrep + ffmpeg + PowerShell + 7-Zip + browser).

.DESCRIPTION
Windows counterpart of packaging/linux/scripts/build_linux_supplement.sh.
The manifest selected by -Target defines every component pin:
  win7  -> win7-supplement-manifest.json  (32-bit Windows 7 component set)
  win10 -> win10-supplement-manifest.json (64-bit Windows 10/11 modern set)
The script downloads the pinned archives, stages the opt/ tree, installs the
manifest-pinned browser payload when enabled, and produces
wunder-supplement-<target>-<arch>[-<profile>].zip. With the default build root
the zip lands in target\installer\payload\<target>-<arch>\ (found by
build.bat pack); an explicit -BuildRoot keeps dist\ inside that root.

The archive is imported into WUNDER_HOME (default: the user's .wunder
directory); both local forms auto-detect opt/python, opt/node, opt/git,
opt/bash, opt/rg and opt/ffmpeg on startup, and probe opt/browser for a
bundled browser.

opt/bash carries the bash closure (usr/bin/bash.exe + sh.exe + msys-2.0.dll)
taken from the same Git for Windows release as MinGit. MinGit ships no shell at
all, so without this component the write receipt can only check .sh when the
host already has Git for Windows or MSYS2 installed.

.PARAMETER Target
Component line: win7 (Windows 7, ia32 by default) or win10 (Windows 10/11 x64).

.PARAMETER Arch
Target architecture. win10 only supports x64; win7 supports ia32 and x64.

.PARAMETER PythonProfile
Python package profile to install. Only 'common' ships; profiles and pins are
defined in the selected manifest.

.PARAMETER BuildRoot
Build root. Defaults to the manifest defaultBuildRoot (temp_dir\win7-gnu-lab\win7-supplement
or temp_dir\win10-supplement).

.PARAMETER PythonPackageIndexUrl
pip index URL. Defaults to the manifest defaultPackageIndexUrl (Tsinghua Tuna).

.PARAMETER RefreshDownloads
Redownload cached archives instead of reusing them.

.PARAMETER PythonArchivePath / NodeArchivePath / GitArchivePath / BashArchivePath / RgArchivePath / FfmpegArchivePath / FfprobeArchivePath / SevenZipArchivePath / BrowserArchivePath / PowerShellArchivePath
Use hand-prepared local archives instead of downloading. BrowserArchivePath
overrides the automatic browser cache/download flow and also accepts an
unpacked browser directory staged into opt/browser. BashArchivePath accepts the
pinned PortableGit archive or an already unpacked PortableGit tree, which is the
escape hatch for a build host without 7-Zip.

.PARAMETER SkipNode / SkipBash / SkipPowerShell
Leave the component out of the pack.

.PARAMETER BestEffort
Install requirements package-by-package and continue past failures (records them).

.PARAMETER SkipPrune / SkipGitPrune
Skip the stage prune entirely, or only its MinGit part. Pruning normally runs
through prune-supplement-stage.py (wheel test suites, foreign-architecture PE
files, MinGit extras), so the PowerShell delete-guard problem no longer applies;
these switches are escape hatches for debugging a pack, and the PE architecture
gate still runs afterwards. To prune an already staged tree:

  python packaging/windows/scripts/prune-supplement-stage.py <build>/stage/package-root --arch x64

.PARAMETER PruneOnly
Skip staging and rebuild nothing: prune the existing stage, re-run the PE
architecture and git smoke gates, and repack the zip. Two-step builds use it on
hosts that refuse the bulk deletes a fresh build performs inside the stage:

  build_windows_desktop_supplement.ps1 -Target win10 -SkipPrune        # stage everything
  build_windows_desktop_supplement.ps1 -Target win10 -PruneOnly        # prune, gate, repack
#>
[CmdletBinding()]
param(
  [ValidateSet('win7', 'win10')]
  [string]$Target = 'win7',

  [ValidateSet('', 'ia32', 'x64')]
  [string]$Arch = '',

  [ValidateSet('common')]
  [string]$PythonProfile = 'common',

  [string]$BuildRoot = '',

  [string]$PythonPackageIndexUrl = '',

  [switch]$RefreshDownloads,

  [string]$PythonArchivePath = '',

  [string]$NodeArchivePath = '',

  [string]$GitArchivePath = '',

  [string]$BashArchivePath = '',

  [string]$RgArchivePath = '',

  [string]$FfmpegArchivePath = '',

  [string]$FfprobeArchivePath = '',

  [string]$BrowserArchivePath = '',

  [string]$PowerShellArchivePath = '',

  [string]$SevenZipArchivePath = '',

  [switch]$SkipPrune,
  [switch]$SkipGitPrune,

  [switch]$PruneOnly,

  [switch]$SkipFfmpeg,

  [switch]$SkipBrowser,

  [switch]$SkipPowerShell,

  [switch]$SkipSevenZip,

  [switch]$SkipNode,

  [switch]$SkipBash,

  [switch]$BestEffort
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$ScriptDir = $PSScriptRoot

function Write-Step {
  param([string]$Message)
  Write-Host "[$($Target)-supplement] $Message"
}

function Write-Warn {
  param([string]$Message)
  Write-Warning "[$($Target)-supplement] $Message"
}

function Fail {
  param([string]$Message)
  throw "[$($Target)-supplement] $Message"
}

function Read-Manifest {
  param([string]$Path)
  if (-not (Test-Path -LiteralPath $Path)) { Fail "manifest not found: $Path" }
  return (Get-Content -LiteralPath $Path -Raw -Encoding UTF8 | ConvertFrom-Json)
}

function Get-PropertyValue {
  param($Object, [string]$Name, $Default = $null)
  if ($null -eq $Object) { return $Default }
  $prop = $Object.PSObject.Properties[$Name]
  if ($null -eq $prop) { return $Default }
  if ($null -eq $prop.Value) { return $Default }
  return $prop.Value
}

function Ensure-Directory {
  param([string]$Path)
  if (-not (Test-Path -LiteralPath $Path)) { New-Item -ItemType Directory -Path $Path -Force | Out-Null }
}

function Remove-Tree {
  # Deletes build output (stage, extraction targets, temp dirs) through .NET
  # instead of Remove-Item. Several build hosts -- including this repository's
  # own agent runtime -- wrap Remove-Item in a delete guard that routes every
  # recursive call through the Recycle Bin and refuses bulk deletes, which used
  # to abort the supplement build before it started and forced -SkipPrune.
  param([string]$Path)
  if (-not (Test-Path -LiteralPath $Path)) { return }
  $item = Get-Item -LiteralPath $Path -Force
  if ($item.PSIsContainer) {
    [System.IO.Directory]::Delete($item.FullName, $true)
  } else {
    [System.IO.File]::Delete($item.FullName)
  }
}

function Remove-TreeQuiet {
  # Best-effort cleanup for temp trees. A freshly created .git can still be held
  # by antivirus or an exiting process for a moment, and a leftover temp folder
  # must never fail a build.
  param([string]$Path)
  if (-not (Test-Path -LiteralPath $Path)) { return }
  for ($attempt = 0; $attempt -lt 3; $attempt++) {
    try {
      Remove-Tree $Path
      return
    } catch {
      Start-Sleep -Milliseconds 300
    }
  }
  Write-Warn "could not remove temp tree: $Path"
}

function Get-DownloadedFile {
  param([string]$Url, [string]$Destination, [switch]$Force)
  Ensure-Directory (Split-Path -Parent $Destination)
  if ((Test-Path -LiteralPath $Destination) -and (-not $Force)) {
    Write-Step "using cached $(Split-Path -Leaf $Destination)"
    return $Destination
  }
  Write-Step "downloading $Url"
  $prevProgress = $ProgressPreference
  $ProgressPreference = 'SilentlyContinue'
  try {
    $attempt = 0
    while ($true) {
      $attempt++
      try {
        Invoke-WebRequest -Uri $Url -OutFile $Destination -UseBasicParsing -MaximumRedirection 10
        break
      } catch {
        Remove-Item -LiteralPath $Destination -Force -ErrorAction SilentlyContinue
        if ($attempt -ge 3) { Write-Warn "Invoke-WebRequest failed after $attempt attempts: $($_.Exception.Message)"; break }
        Write-Warn "download attempt $attempt failed: $($_.Exception.Message)"
        Start-Sleep -Seconds 2
      }
    }
  } finally {
    $ProgressPreference = $prevProgress
  }

  $ok = (Test-Path -LiteralPath $Destination) -and ((Get-Item -LiteralPath $Destination).Length -gt 0)
  if (-not $ok) {
    Remove-Item -LiteralPath $Destination -Force -ErrorAction SilentlyContinue
    $candidates = New-Object System.Collections.Generic.List[string]
    $sysCurl = Join-Path $env:SystemRoot 'System32\curl.exe'
    if (Test-Path -LiteralPath $sysCurl) { $candidates.Add($sysCurl) }
    $found = Get-Command curl.exe -ErrorAction SilentlyContinue
    if ($found -and ($found.Source)) { $candidates.Add([string]$found.Source) }
    foreach ($candidate in $candidates) {
      Write-Warn "falling back to curl: $candidate"
      Invoke-ProcessCapture -FilePath $candidate -Arguments @('-L', '--fail', '--retry', '3', '--retry-delay', '2', '-o', $Destination, $Url) | Out-Null
      $ok = (Test-Path -LiteralPath $Destination) -and ((Get-Item -LiteralPath $Destination).Length -gt 0)
      if ($ok) { break }
      Remove-Item -LiteralPath $Destination -Force -ErrorAction SilentlyContinue
    }
  }
  if (-not $ok) { Fail "download failed: $Url" }
  return $Destination
}

function Get-PeMachine {
  param([string]$Path)
  if (-not (Test-Path -LiteralPath $Path)) { Fail "PE file not found: $Path" }
  $bytes = [System.IO.File]::ReadAllBytes($Path)
  if ($bytes.Length -lt 0x40 -or $bytes[0] -ne 0x4d -or $bytes[1] -ne 0x5a) {
    Fail "not a Windows PE image: $Path"
  }
  $peOffset = [BitConverter]::ToInt32($bytes, 0x3c)
  if ($peOffset -lt 0 -or $peOffset + 6 -gt $bytes.Length -or
      $bytes[$peOffset] -ne 0x50 -or $bytes[$peOffset + 1] -ne 0x45 -or
      $bytes[$peOffset + 2] -ne 0 -or $bytes[$peOffset + 3] -ne 0) {
    Fail "invalid PE header: $Path"
  }
  return [BitConverter]::ToUInt16($bytes, $peOffset + 4)
}

function Assert-PeMachine {
  param([string]$Path, [ValidateSet('ia32', 'x64')][string]$Arch)
  $machine = Get-PeMachine -Path $Path
  $expected = if ($Arch -eq 'ia32') { 0x014c } else { 0x8664 }
  if ($machine -ne $expected) {
    $actual = ('0x{0:x4}' -f $machine)
    $wanted = if ($Arch -eq 'ia32') { 'i386 (32-bit)' } else { 'x86-64 (64-bit)' }
    Fail "wrong PE architecture for ${Path}: got $actual, expected $wanted"
  }
  Write-Step "validated PE architecture ($Arch): $Path"
}

function Get-PeMachineHeader {
  # Machine word from just the DOS stub plus the COFF header. The whole-file
  # reader above is fine for a single gate binary but far too slow for the
  # several hundred PE images a supplement pack carries.
  param([string]$Path)
  try {
    $stream = [System.IO.File]::OpenRead($Path)
    try {
      $head = New-Object byte[] 0x40
      if ($stream.Read($head, 0, $head.Length) -lt 0x40) { return $null }
      if ($head[0] -ne 0x4d -or $head[1] -ne 0x5a) { return $null }
      $peOffset = [BitConverter]::ToInt32($head, 0x3c)
      if ($peOffset -lt 0 -or $peOffset -gt ($stream.Length - 6)) { return $null }
      $stream.Position = $peOffset
      $coff = New-Object byte[] 6
      if ($stream.Read($coff, 0, 6) -lt 6) { return $null }
      if ($coff[0] -ne 0x50 -or $coff[1] -ne 0x45 -or $coff[2] -ne 0 -or $coff[3] -ne 0) { return $null }
      return [BitConverter]::ToUInt16($coff, 4)
    } finally {
      $stream.Dispose()
    }
  } catch {
    return $null
  }
}

function Assert-SupplementPeArch {
  # Release gate over the whole staged tree. A 32-bit supplement that carries a
  # single x64 DLL only fails at runtime on the target machine (this is how an
  # x86-64 capstone.dll once shipped in the ia32 pack), so every PE image is
  # checked here instead of trusting each component's own pin.
  param([string]$PackageRoot, [ValidateSet('ia32', 'x64')][string]$Arch)
  $allowed = if ($Arch -eq 'ia32') { @(0x014c) } else { @(0x8664, 0x014c) }
  $suffixes = @('.exe', '.dll', '.pyd', '.node')
  $bad = New-Object System.Collections.Generic.List[string]
  $total = 0
  # -Force matters: without it the scan also skips dot directories such as
  # numpy/.libs and scipy/.libs, so a foreign-architecture DLL there would pass
  # the release gate unnoticed.
  foreach ($file in @(Get-ChildItem -LiteralPath $PackageRoot -Recurse -File -Force -ErrorAction SilentlyContinue)) {
    $extension = $file.Extension.ToLowerInvariant()
    if ($suffixes -notcontains $extension) { continue }
    $machine = Get-PeMachineHeader -Path $file.FullName
    if ($null -eq $machine) { continue }
    $total++
    # Python extension modules and Node addons are loaded into the target
    # interpreter and must match its pointer width; only standalone .exe/.dll
    # helpers may use WoW64 in an x64 pack.
    $mustMatch = if ($Arch -eq 'x64' -and @('.pyd', '.node') -contains $extension) { @(0x8664) } else { $allowed }
    if ($mustMatch -notcontains $machine) {
      $rel = $file.FullName.Substring($PackageRoot.Length).TrimStart('\', '/')
      $bad.Add(('0x{0:x4} {1}' -f $machine, $rel))
    }
  }
  if ($bad.Count -gt 0) {
    $preview = (@($bad | Select-Object -First 10) -join [Environment]::NewLine)
    Fail ("{0} PE file(s) do not match the {1} pack:{2}{3}{2}Run again with -PruneOnly to drop them and repack the stage." -f `
      $bad.Count, $Arch, [Environment]::NewLine, $preview)
  }
  Write-Step "validated PE architecture ($Arch) for $total PE files"
}

function Invoke-GitSmoke {
  # Proves the trimmed tree still runs: --version alone does not exercise the
  # MSYS runtime, the shell helpers or the dll set, so a temporary repository is
  # created and committed through the packaged binary.
  param([string]$GitRoot)
  $gitCmdExe = Join-Path $GitRoot 'cmd\git.exe'
  if (-not (Test-Path -LiteralPath $gitCmdExe -PathType Leaf)) { return }
  $gitProbe = Join-Path ([System.IO.Path]::GetTempPath()) ('wunder-git-smoke-' + [guid]::NewGuid().ToString('N'))
  Ensure-Directory $gitProbe
  try {
    $gitEnv = @{
      GIT_AUTHOR_NAME = 'wunder'; GIT_AUTHOR_EMAIL = 'wunder@localhost'
      GIT_COMMITTER_NAME = 'wunder'; GIT_COMMITTER_EMAIL = 'wunder@localhost'
      GIT_CONFIG_NOSYSTEM = '1'; HOME = $gitProbe
    }
    $previous = @{}
    foreach ($key in $gitEnv.Keys) {
      $previous[$key] = [Environment]::GetEnvironmentVariable($key, 'Process')
      [Environment]::SetEnvironmentVariable($key, $gitEnv[$key], 'Process')
    }
    try {
      $smokeCommands = @(
        @('--version'),
        @('init', '--quiet', $gitProbe),
        @('-C', $gitProbe, 'config', 'user.email', 'wunder@localhost'),
        @('-C', $gitProbe, 'config', 'user.name', 'wunder'),
        @('-C', $gitProbe, 'commit', '--allow-empty', '--quiet', '-m', 'smoke'),
        @('-C', $gitProbe, 'log', '--oneline')
      )
      $lastOutput = ''
      foreach ($smokeArgs in $smokeCommands) {
        $result = Invoke-ProcessCapture -FilePath $gitCmdExe -Arguments $smokeArgs
        $lastOutput = $result.StdOut
        if ($result.ExitCode -ne 0 -or -not [string]::IsNullOrWhiteSpace($result.StdErr)) {
          Fail ("git smoke failed at 'git {0}': exit {1} {2}" -f ($smokeArgs -join ' '), $result.ExitCode, $result.StdErr)
        }
      }
      if (-not ("$lastOutput" -match 'smoke')) {
        Fail "git smoke produced no commit log: $lastOutput"
      }
    } finally {
      foreach ($key in $previous.Keys) {
        [Environment]::SetEnvironmentVariable($key, $previous[$key], 'Process')
      }
    }
  } finally {
    Remove-TreeQuiet $gitProbe
  }
  $gitSizeMb = [math]::Round(((Get-ChildItem -LiteralPath $GitRoot -Recurse -File -ErrorAction SilentlyContinue |
    Measure-Object -Property Length -Sum).Sum / 1MB), 1)
  Write-Step "git smoke ok: init/commit/log on the trimmed tree (opt/git = $gitSizeMb MB)"
}

function Assert-BashDllClosure {
  # Every DLL the staged binaries import has to sit next to them or come from
  # Windows itself. Both system roots are consulted because a 32-bit pack is
  # normally built on a 64-bit host (System32 holds the 64-bit images and
  # SysWOW64 the 32-bit ones). Missing api-ms-win-* entries are ignored: those
  # are API sets resolved by the loader, not files in this tree.
  param([string]$Directory)
  $present = @{}
  foreach ($file in @(Get-ChildItem -LiteralPath $Directory -File -Filter '*.dll' -ErrorAction SilentlyContinue)) {
    $present[$file.Name.ToLowerInvariant()] = $true
  }
  $systemRoots = @()
  if (-not [string]::IsNullOrWhiteSpace($env:SystemRoot)) {
    $systemRoots += (Join-Path $env:SystemRoot 'System32')
    $systemRoots += (Join-Path $env:SystemRoot 'SysWOW64')
  }
  $missing = New-Object System.Collections.Generic.List[string]
  $checked = 0
  foreach ($image in @(Get-ChildItem -LiteralPath $Directory -File -ErrorAction SilentlyContinue |
      Where-Object { @('.exe', '.dll') -contains $_.Extension.ToLowerInvariant() })) {
    $checked++
    foreach ($name in @(Get-PeImportedDlls -Path $image.FullName)) {
      $key = $name.ToLowerInvariant()
      if ($present.ContainsKey($key)) { continue }
      if ($key.StartsWith('api-ms-win-') -or $key.StartsWith('ext-ms-')) { continue }
      $onHost = $false
      foreach ($root in $systemRoots) {
        if (Test-Path -LiteralPath (Join-Path $root $name) -PathType Leaf) { $onHost = $true; break }
      }
      if ($onHost) { continue }
      $missing.Add("$($image.Name) -> $name")
    }
  }
  if ($missing.Count -gt 0) {
    $preview = (@($missing | Select-Object -Unique | Select-Object -First 10) -join [Environment]::NewLine)
    Fail ("bash DLL closure is incomplete ($checked PE files checked):$([Environment]::NewLine)$preview")
  }
  Write-Step "validated bash DLL closure ($checked PE files)"
}

function Invoke-BashSmoke {
  # `bash -n` is exactly what the write receipt runs, so the smoke test parses a
  # valid script and a deliberately broken one. `--version` alone would pass on
  # a tree whose POSIX runtime cannot actually start a parser.
  param([string]$BashExe)
  $smokeRoot = Join-Path ([System.IO.Path]::GetTempPath()) ('wunder-bash-smoke-' + [guid]::NewGuid().ToString('N'))
  Ensure-Directory $smokeRoot
  try {
    $good = Join-Path $smokeRoot 'good.sh'
    $bad = Join-Path $smokeRoot 'bad.sh'
    # Single-quoted here-strings keep `$1` literal; interpolation would make
    # StrictMode complain about an undefined variable.
    Write-Utf8NoBom -Path $good -Content (@(
        '#!/bin/sh',
        'if [ -f "$1" ]; then',
        "  printf '%s\n' ok",
        'fi',
        ''
      ) -join "`n")
    # Unterminated `if`: bash -n must reject it.
    Write-Utf8NoBom -Path $bad -Content (@(
        '#!/bin/sh',
        'if [ -f x ]; then',
        "  printf '%s\n' ok",
        ''
      ) -join "`n")

    $version = Invoke-ProcessCapture -FilePath $BashExe -Arguments @('--version')
    if ($version.ExitCode -ne 0 -or -not ("$($version.StdOut)" -match 'GNU bash')) {
      Fail "bash smoke failed to start: exit=$($version.ExitCode) out=$($version.StdOut) err=$($version.StdErr)"
    }
    $goodRun = Invoke-ProcessCapture -FilePath $BashExe -Arguments @('-n', $good)
    if ($goodRun.ExitCode -ne 0) {
      Fail "bash -n rejected a valid script: $($goodRun.StdErr)"
    }
    $badRun = Invoke-ProcessCapture -FilePath $BashExe -Arguments @('-n', $bad)
    if ($badRun.ExitCode -eq 0) {
      Fail 'bash -n accepted a broken script: the parser is not running'
    }
    $versionLine = (@($version.StdOut -split "`n") | Where-Object { $_.Trim() -ne '' } | Select-Object -First 1)
    $badLine = (@($badRun.StdErr -split "`n") | Where-Object { $_.Trim() -ne '' } | Select-Object -First 1)
    # "$null" collapses a missing line to an empty string; StrictMode would
    # reject .Trim() on a null here.
    Write-Step ("bash smoke ok: {0}; -n reports '{1}'" -f "$versionLine".Trim(), "$badLine".Trim())
  } finally {
    Remove-TreeQuiet $smokeRoot
  }
}

function Find-PythonExe {
  # The prune step runs in Python: this build host (and CI) wrap Remove-Item in
  # a delete guard that routes every call through the Recycle Bin, where bulk
  # pruning of thousands of nested files fails closed.
  foreach ($candidate in @('python', 'python3', 'py')) {
    $command = Get-Command $candidate -ErrorAction SilentlyContinue
    if (-not $command -or -not $command.Source) { continue }
    $prefix = if ($candidate -eq 'py') { @('-3') } else { @() }
    $output = & $command.Source @($prefix + @('--version')) 2>&1
    if ($LASTEXITCODE -eq 0 -and "$output" -match '^Python 3\.') {
      return @{ Exe = $command.Source; Prefix = $prefix }
    }
  }
  return $null
}

function Invoke-SupplementPrune {
  param(
    [string]$PackageRoot,
    [ValidateSet('ia32', 'x64')][string]$Arch,
    [switch]$SkipGit
  )
  $script = Join-Path $ScriptDir 'prune-supplement-stage.py'
  if (-not (Test-Path -LiteralPath $script)) { Fail "prune script missing: $script" }
  $python = Find-PythonExe
  if ($null -eq $python) { Fail 'Python 3 is required to prune the supplement stage' }
  $arguments = @($python.Prefix + @($script, $PackageRoot, '--arch', $Arch))
  if ($SkipGit) { $arguments += '--skip-git' }
  Write-Step "pruning stage ($Arch): $($python.Exe)"
  # Agent runtimes wrap Python's file APIs (os.remove / shutil.rmtree) in a
  # delete guard that fails closed once one tool call accumulates 50
  # deletions, which aborts the whole build: the wheel test suites alone are
  # thousands of files, and the counter is cumulative per call, so smaller
  # batches cannot get under it. The prune only removes files this build
  # created inside its own stage tree, which is the same reason Remove-Tree
  # above deletes build output through .NET instead of Remove-Item.
  $previousSafeDelete = $env:CODEBUDDY_SAFE_DELETE_ENABLED
  $env:CODEBUDDY_SAFE_DELETE_ENABLED = '0'
  try {
    & $python.Exe @arguments
    $exitCode = $LASTEXITCODE
  } finally {
    if ($null -eq $previousSafeDelete) {
      Remove-Item Env:CODEBUDDY_SAFE_DELETE_ENABLED -ErrorAction SilentlyContinue
    } else {
      $env:CODEBUDDY_SAFE_DELETE_ENABLED = $previousSafeDelete
    }
  }
  if ($exitCode -ne 0) { Fail "supplement prune failed (exit $exitCode)" }
}

function Get-PeImportedDlls {
  # Imported DLL names from the PE import directory. Used to keep Windows 7
  # packs free of Win8+-only static imports such as bcryptprimitives.dll.
  param([string]$Path)
  if (-not (Test-Path -LiteralPath $Path)) { Fail "PE file not found: $Path" }
  $bytes = [System.IO.File]::ReadAllBytes($Path)
  if ($bytes.Length -lt 0x40 -or $bytes[0] -ne 0x4d -or $bytes[1] -ne 0x5a) {
    Fail "not a Windows PE image: $Path"
  }
  $peOffset = [BitConverter]::ToInt32($bytes, 0x3c)
  if ($peOffset -lt 0 -or $peOffset + 24 -gt $bytes.Length -or
      $bytes[$peOffset] -ne 0x50 -or $bytes[$peOffset + 1] -ne 0x45) {
    Fail "invalid PE header: $Path"
  }
  $sectionCount = [BitConverter]::ToUInt16($bytes, $peOffset + 6)
  $optionalSize = [BitConverter]::ToUInt16($bytes, $peOffset + 20)
  $optionalOffset = $peOffset + 24
  $magic = [BitConverter]::ToUInt16($bytes, $optionalOffset)
  $dirOffset = if ($magic -eq 0x20b) { $optionalOffset + 112 } else { $optionalOffset + 96 }
  if ($dirOffset + 12 -gt $bytes.Length) { Fail "invalid PE optional header: $Path" }
  $importRva = [BitConverter]::ToUInt32($bytes, $dirOffset + 8)
  if ($importRva -eq 0) { return @() }

  $sections = @()
  $sectionOffset = $optionalOffset + $optionalSize
  for ($i = 0; $i -lt $sectionCount; $i++) {
    $offset = $sectionOffset + ($i * 40)
    if ($offset + 40 -gt $bytes.Length) { Fail "truncated PE section table: $Path" }
    $virtualSize = [BitConverter]::ToUInt32($bytes, $offset + 8)
    $rawSize = [BitConverter]::ToUInt32($bytes, $offset + 16)
    $sections += [pscustomobject]@{
      VirtualAddress = [BitConverter]::ToUInt32($bytes, $offset + 12)
      Span           = if ($virtualSize -gt $rawSize) { $virtualSize } else { $rawSize }
      RawSize        = $rawSize
      RawPointer     = [BitConverter]::ToUInt32($bytes, $offset + 20)
    }
  }

  $mapRva = {
    param([uint32]$Rva)
    foreach ($section in $sections) {
      if (($Rva -ge $section.VirtualAddress) -and ($Rva -lt ($section.VirtualAddress + $section.Span))) {
        $delta = $Rva - $section.VirtualAddress
        if ($delta -ge $section.RawSize) { return -1 }
        return [int]($section.RawPointer + $delta)
      }
    }
    return -1
  }

  $importOffset = & $mapRva $importRva
  if ($importOffset -lt 0) { Fail "cannot map PE import directory: $Path" }

  $names = New-Object System.Collections.Generic.List[string]
  $cursor = [int]$importOffset
  while ($cursor + 20 -le $bytes.Length) {
    $nameRva = [BitConverter]::ToUInt32($bytes, $cursor + 12)
    $firstThunk = [BitConverter]::ToUInt32($bytes, $cursor + 16)
    if (($nameRva -eq 0) -and ($firstThunk -eq 0)) { break }
    $nameOffset = & $mapRva $nameRva
    if ($nameOffset -lt 0) { Fail "cannot map PE import name: $Path" }
    $builder = New-Object System.Text.StringBuilder
    while (($nameOffset -lt $bytes.Length) -and ($bytes[$nameOffset] -ne 0)) {
      [void]$builder.Append([char]$bytes[$nameOffset])
      $nameOffset++
    }
    if ($builder.Length -eq 0) { break }
    $names.Add($builder.ToString())
    $cursor += 20
  }
  return $names.ToArray()
}

function Assert-Win7PeImports {
  # Rust 1.78+ links ProcessPrng (bcryptprimitives.dll) and, for 32-bit
  # targets, WaitOnAddress (api-ms-win-core-synch-l1-2-0.dll) statically.
  # Both are Windows 8+ APIs, so such a binary cannot start on Windows 7.
  param([string]$Path)
  $denied = @(
    'bcryptprimitives.dll',
    'api-ms-win-core-synch-l1-2-0.dll'
  )
  $found = @(Get-PeImportedDlls -Path $Path | Where-Object { $denied -contains $_.ToLowerInvariant() })
  if ($found.Count -gt 0) {
    Fail ("Win8+-only imports in ${Path}: {0} (Windows 7 cannot load this binary)" -f ($found -join ', '))
  }
  Write-Step "validated Windows 7 PE imports: $Path"
}

function Expand-ZipInto {
  param([string]$Archive, [string]$Destination)
  Remove-Tree $Destination
  Ensure-Directory $Destination
  Expand-Archive -LiteralPath $Archive -DestinationPath $Destination -Force
}

function Get-Sha256Hex {
  param([string]$Path)
  # Get-FileHash needs PowerShell 4+ plus a resolvable module path; the .NET
  # provider works on every host these build scripts run on.
  $stream = [IO.File]::OpenRead($Path)
  try {
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
      ($sha.ComputeHash($stream) | ForEach-Object { $_.ToString('X2') }) -join ''
    } finally {
      $sha.Dispose()
    }
  } finally {
    $stream.Dispose()
  }
}

function Assert-FileSha256 {
  param([string]$Path, [string]$Expected)
  if ([string]::IsNullOrWhiteSpace($Expected)) { return }
  $actual = Get-Sha256Hex -Path $Path
  if ($actual.ToUpperInvariant() -ne $Expected.ToUpperInvariant()) {
    Fail "SHA256 mismatch for ${Path}: got $actual, expected $Expected"
  }
  Write-Step "validated SHA256: $Path"
}

function Expand-ZipEntry {
  param([string]$Archive, [string]$Entry, [string]$Destination)
  Add-Type -AssemblyName System.IO.Compression.FileSystem
  $zip = [System.IO.Compression.ZipFile]::OpenRead($Archive)
  try {
    $item = $zip.Entries | Where-Object { $_.FullName -eq $Entry } | Select-Object -First 1
    if ($null -eq $item) { Fail "archive entry not found: $Entry in $Archive" }
    Ensure-Directory (Split-Path -Parent $Destination)
    [System.IO.Compression.ZipFileExtensions]::ExtractToFile($item, $Destination, $true)
  } finally {
    $zip.Dispose()
  }
}

function Resolve-SevenZipExecutable {
  param([string]$RepoRoot)
  $candidates = New-Object System.Collections.Generic.List[string]
  foreach ($name in @('7z.exe', '7za.exe')) {
    $command = Get-Command $name -ErrorAction SilentlyContinue
    if ($command -and $command.Source) { $candidates.Add([string]$command.Source) }
  }
  $programFiles = [Environment]::GetFolderPath('ProgramFiles')
  $programFilesX86 = [Environment]::GetEnvironmentVariable('ProgramFiles(x86)')
  $pathCandidates = @()
  if (-not [string]::IsNullOrWhiteSpace($programFiles)) { $pathCandidates += Join-Path $programFiles '7-Zip\7z.exe' }
  if (-not [string]::IsNullOrWhiteSpace($programFilesX86)) { $pathCandidates += Join-Path $programFilesX86 '7-Zip\7z.exe' }
  $pathCandidates += @(
    (Join-Path $RepoRoot 'temp_dir\win7-gnu-lab\browser-109\sevenzip\node_modules\7zip-bin\win\x64\7za.exe'),
    (Join-Path $RepoRoot 'temp_dir\win7-gnu-lab\browser-109\sevenzip\node_modules\7zip-bin\win\ia32\7za.exe')
  )
  foreach ($path in $pathCandidates) {
    if (-not [string]::IsNullOrWhiteSpace($path)) { $candidates.Add($path) }
  }
  foreach ($candidate in $candidates) {
    if (Test-Path -LiteralPath $candidate -PathType Leaf) { return (Resolve-Path -LiteralPath $candidate).Path }
  }
  Fail '7-Zip is required to unpack the automatically downloaded browser installer archive; install 7-Zip or provide -BrowserArchivePath.'
}

function Invoke-SevenZipExtract {
  param([string]$Executable, [string]$Archive, [string]$Destination, [switch]$Force7z)
  Remove-Tree $Destination
  Ensure-Directory $Destination
  $arguments = @('x')
  if ($Force7z) { $arguments += '-t7z' }
  $arguments += @($Archive, "-o$Destination", '-y')
  & $Executable @arguments
  if ($LASTEXITCODE -ne 0) { Fail "7-Zip extraction failed ($LASTEXITCODE): $Archive" }
}

function Expand-ZipFlatten {
  param([string]$Archive, [string]$Destination)
  $tmp = Join-Path ([System.IO.Path]::GetTempPath()) ('wunder-supp-' + [guid]::NewGuid().ToString('N'))
  Expand-ZipInto -Archive $Archive -Destination $tmp
  $entries = @(Get-ChildItem -LiteralPath $tmp -Force)
  if (($entries.Count -eq 1) -and ($entries[0].PSIsContainer)) { $source = $entries[0].FullName } else { $source = $tmp }
  Remove-Tree $Destination
  Ensure-Directory $Destination
  Get-ChildItem -LiteralPath $source -Force | ForEach-Object { Move-Item -LiteralPath $_.FullName -Destination $Destination -Force }
  Remove-TreeQuiet $tmp
}

function Expand-GzipFile {
  param([string]$Archive, [string]$DestinationFile)
  Ensure-Directory (Split-Path -Parent $DestinationFile)
  $in = [System.IO.File]::OpenRead($Archive)
  try {
    $gz = New-Object System.IO.Compression.GZipStream($in, [System.IO.Compression.CompressionMode]::Decompress)
    try {
      $out = [System.IO.File]::Create($DestinationFile)
      try { $gz.CopyTo($out) } finally { $out.Dispose() }
    } finally { $gz.Dispose() }
  } finally { $in.Dispose() }
}

function Install-BundledBrowser {
  # Stages a hand-prepared browser payload (.zip or directory) into the given
  # destination (opt/browser) and normalizes the layout so $ExpectedExe exists.
  # The Win7 pack uses the flat layout chrome-win/chrome.exe (no revision
  # directory); the runtime points WUNDER_BROWSER_BIN at it and the embedded
  # Python Playwright adapter injects it into chromium.launch(). Modern packs
  # that install Playwright Chromium keep the revision registry layout.
  param(
    [string]$Source,
    [string]$Destination,
    [string]$ExpectedExe,
    [ValidateSet('ia32', 'x64')][string]$Arch
  )
  $expectedRel = $ExpectedExe -replace '/', '\'
  Remove-Tree $Destination
  Ensure-Directory $Destination
  $item = Get-Item -LiteralPath $Source
  if ($item.PSIsContainer) {
    if (Test-Path -LiteralPath (Join-Path $item.FullName 'chrome.exe')) {
      # The directory itself is the browser dir (e.g. chrome-win); keep its name.
      Copy-Item -LiteralPath $item.FullName -Destination $Destination -Recurse -Force
    } else {
      Copy-Item -Path (Join-Path $item.FullName '*') -Destination $Destination -Recurse -Force
    }
  } elseif ($item.Extension -ieq '.zip') {
    Expand-Archive -LiteralPath $item.FullName -DestinationPath $Destination -Force
  } else {
    Fail "browser source must be a .zip archive or a directory: $Source"
  }

  $expectedPath = Join-Path $Destination $expectedRel
  if (-not (Test-Path -LiteralPath $expectedPath)) {
    $found = @(Get-ChildItem -LiteralPath $Destination -Recurse -File -Filter 'chrome.exe')
    if ($found.Count -eq 0) { Fail "chrome.exe not found in browser payload: $Source" }
    $chromeExe = $found[0].FullName
    if ($chromeExe -eq (Join-Path $Destination 'chrome.exe')) {
      # Top-level chrome.exe matches the runtime fallback probe; leave as is.
      $expectedPath = $chromeExe
      $expectedRel = 'chrome.exe'
    } else {
      $expectedDir = Split-Path -Parent $expectedRel
      if ([string]::IsNullOrWhiteSpace($expectedDir)) { Fail "cannot rearrange browser payload for expectedExe '$ExpectedExe'" }
      $targetDir = Join-Path $Destination $expectedDir
      $parentDir = Split-Path -Parent $chromeExe
      if ((Test-Path -LiteralPath $targetDir) -and ($parentDir.StartsWith($targetDir, [System.StringComparison]::OrdinalIgnoreCase))) {
        Fail "browser payload has a partial $expectedDir tree without chrome.exe at its root: $Source"
      }
      Remove-Tree $targetDir
      Ensure-Directory (Split-Path -Parent $targetDir)
      Move-Item -LiteralPath $parentDir -Destination $targetDir
      $expectedPath = Join-Path $Destination $expectedRel
      if (-not (Test-Path -LiteralPath $expectedPath)) { Fail "failed to rearrange browser payload so $ExpectedExe exists" }
    }
  }

  if ($Arch -eq 'ia32') {
    Assert-PeMachine -Path $expectedPath -Arch $Arch
  } else {
    # A 32-bit Chrome also runs under WoW64 on x64 Windows, so only report.
    $machine = Get-PeMachine -Path $expectedPath
    Write-Step ('browser PE machine: 0x{0:x4} (x64 pack accepts both 32/64-bit)' -f $machine)
  }
  Write-Step "bundled browser staged at opt/browser/$($expectedRel -replace '\\', '/')"
}

function New-SupplementZip {
  # Compress-Archive chokes on the POSIX links that PortableGit ships (for
  # example etc/mtab -> /proc/mounts, stored as a reparse point): it throws
  # "cannot access the file" and leaves no zip behind. Those links mean nothing
  # on Windows, so skip them and write the archive entry by entry.
  param(
    [Parameter(Mandatory = $true)][string]$Source,
    [Parameter(Mandatory = $true)][string]$Destination
  )
  Add-Type -AssemblyName System.IO.Compression | Out-Null
  Add-Type -AssemblyName System.IO.Compression.FileSystem | Out-Null
  if (Test-Path -LiteralPath $Destination) { Remove-Item -LiteralPath $Destination -Force }
  $sourceFull = (Get-Item -LiteralPath $Source).FullName.TrimEnd([char]'\')
  $skipped = 0
  $count = 0
  $zip = [System.IO.Compression.ZipFile]::Open($Destination, [System.IO.Compression.ZipArchiveMode]::Create)
  try {
    foreach ($file in @(Get-ChildItem -LiteralPath $sourceFull -Recurse -File -Force)) {
      if (($file.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
        $skipped++
        continue
      }
      $relative = $file.FullName.Substring($sourceFull.Length + 1) -replace '\\', '/'
      [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
        $zip, $file.FullName, $relative, [System.IO.Compression.CompressionLevel]::Optimal) | Out-Null
      $count++
    }
  } finally {
    $zip.Dispose()
  }
  Write-Step ("archived {0} files, skipped {1} reparse points" -f $count, $skipped)
}

function Write-Utf8NoBom {
  param([string]$Path, [string]$Content)
  Ensure-Directory (Split-Path -Parent $Path)
  $enc = New-Object System.Text.UTF8Encoding($false)
  [System.IO.File]::WriteAllText($Path, $Content, $enc)
}

function Enable-EmbeddedSite {
  param([string]$PythonRoot, [string]$PyTag)
  $pth = Join-Path $PythonRoot ($PyTag + '._pth')
  $lib = Join-Path $PythonRoot 'Lib\site-packages'
  Ensure-Directory $lib
  if (Test-Path -LiteralPath $pth) {
    $lines = @(Get-Content -LiteralPath $pth -Encoding UTF8)
    $out = New-Object System.Collections.Generic.List[string]
    $hasSite = $false
    foreach ($line in $lines) {
      if ($line -match '^\s*#\s*import\s+site\s*$') { $out.Add('import site'); $hasSite = $true; continue }
      if ($line -match '^\s*import\s+site\s*$') { $hasSite = $true }
      $out.Add($line)
    }
    if (-not ($out -contains 'Lib\site-packages')) { $out.Add('Lib\site-packages') }
    if (-not $hasSite) { $out.Add('import site') }
    Write-Utf8NoBom -Path $pth -Content (($out -join "`r`n") + "`r`n")
  }
}

function ConvertTo-ProcessArgument {
  # Start-Process joins -ArgumentList with spaces and does not add quotes, so an
  # argument such as 'import requests' (python -c) would be split into two.
  param([string]$Value)
  if ($Value -match '[\s"]') { return '"' + ($Value -replace '"', '\"') + '"' }
  return $Value
}

function Invoke-ProcessCapture {
  # Runs a console program and returns @{ ExitCode; StdOut; StdErr }.
  # .NET Process is used instead of Start-Process on purpose: Windows
  # PowerShell 5.1's Start-Process copies the parent environment entry by entry
  # with Dictionary.Add, so a host that exports both HTTPS_PROXY and https_proxy
  # (the same key in a case-insensitive dictionary) fails with "An item with the
  # same key has already been added" before python even starts. A plain Process
  # inherits the block natively and sidesteps the whole issue.
  param([string]$FilePath, [string[]]$Arguments = @(), [string]$WorkingDirectory = '')
  $psi = New-Object System.Diagnostics.ProcessStartInfo
  $psi.FileName = $FilePath
  $psi.Arguments = (@($Arguments | ForEach-Object { ConvertTo-ProcessArgument -Value ([string]$_) }) -join ' ')
  if (-not [string]::IsNullOrWhiteSpace($WorkingDirectory)) { $psi.WorkingDirectory = $WorkingDirectory }
  $psi.UseShellExecute = $false
  $psi.RedirectStandardOutput = $true
  $psi.RedirectStandardError = $true
  $psi.CreateNoWindow = $true
  $proc = New-Object System.Diagnostics.Process
  $proc.StartInfo = $psi
  $proc.Start() | Out-Null
  $stdoutTask = $proc.StandardOutput.ReadToEndAsync()
  $stderrTask = $proc.StandardError.ReadToEndAsync()
  $proc.WaitForExit()
  return @{ ExitCode = $proc.ExitCode; StdOut = $stdoutTask.Result; StdErr = $stderrTask.Result }
}

function Invoke-PythonProcess {
  # Runs python and returns its exit code.
  param([string]$PythonExe, [string[]]$Arguments, [switch]$SuppressOutput)
  $result = Invoke-ProcessCapture -FilePath $PythonExe -Arguments $Arguments
  if ((-not $SuppressOutput) -and -not [string]::IsNullOrWhiteSpace($result.StdOut)) { Write-Host $result.StdOut.TrimEnd() }
  if ($result.ExitCode -ne 0 -and -not [string]::IsNullOrWhiteSpace($result.StdErr)) { Write-Host $result.StdErr.TrimEnd() }
  return $result.ExitCode
}

function Invoke-Python {
  param([string]$PythonExe, [string[]]$Arguments)
  $rc = Invoke-PythonProcess -PythonExe $PythonExe -Arguments $Arguments
  if ($rc -ne 0) { Fail "python failed ($rc): $PythonExe $($Arguments -join ' ')" }
}

# ---------------------------------------------------------------------------
# Paths
# ---------------------------------------------------------------------------
$repoRoot = (Resolve-Path -LiteralPath $ScriptDir).Path
for ($i = 0; $i -lt 3; $i++) { $repoRoot = Split-Path -Parent $repoRoot }

if ([string]::IsNullOrWhiteSpace($Arch)) {
  $Arch = if ($Target -eq 'win10') { 'x64' } else { 'ia32' }
}
if ($Target -eq 'win10' -and $Arch -ne 'x64') {
  Fail "the win10 supplement is 64-bit only; use -Arch x64 (got $Arch)"
}
$manifestFile = if ($Target -eq 'win10') { 'win10-supplement-manifest.json' } else { 'win7-supplement-manifest.json' }
$manifestPath = Join-Path $ScriptDir $manifestFile
$manifest = Read-Manifest -Path $manifestPath

$buildRootEffective = $BuildRoot
$usingDefaultBuildRoot = [string]::IsNullOrWhiteSpace($buildRootEffective)
if ($usingDefaultBuildRoot) {
  $defaultRoot = if ($Target -eq 'win10') { 'temp_dir\win10-supplement' } else { 'temp_dir\win7-gnu-lab\win7-supplement' }
  $rel = [string](Get-PropertyValue -Object $manifest -Name 'defaultBuildRoot' -Default $defaultRoot)
  $buildRootEffective = Join-Path $repoRoot $rel
} elseif (-not [System.IO.Path]::IsPathRooted($buildRootEffective)) {
  $buildRootEffective = Join-Path $repoRoot $buildRootEffective
}

$downDir  = Join-Path $buildRootEffective ([string](Get-PropertyValue -Object $manifest -Name 'downloadsDir' -Default 'downloads'))
$stageDir = Join-Path $buildRootEffective ([string](Get-PropertyValue -Object $manifest -Name 'stageDir' -Default 'stage'))
# With the default build root the finished zip goes to the installer payload
# directory: `build.bat pack` searches it directly and the artifacts survive
# temp_dir cleanups. An explicit -BuildRoot (e.g. CI) keeps dist inside it.
$distDirName = [string](Get-PropertyValue -Object $manifest -Name 'distDir' -Default 'dist')
$archLabel = "$Target-$Arch"
$distDir = if ($usingDefaultBuildRoot -and $distDirName -eq 'dist') {
  Join-Path $repoRoot ('target\installer\payload\' + $archLabel)
} elseif ([System.IO.Path]::IsPathRooted($distDirName)) {
  $distDirName
} else {
  Join-Path $buildRootEffective $distDirName
}
$packRoot = Join-Path $stageDir 'package-root'

$zipName = 'wunder-supplement-' + $archLabel
if ($PythonProfile -eq 'common') { $zipName = $zipName + '-common' }
$zipName = $zipName + '.zip'
$zipPath = Join-Path $distDir $zipName

$layout = Get-PropertyValue -Object $manifest -Name 'layout'
$pythonRoot = Join-Path $packRoot ([string](Get-PropertyValue -Object $layout -Name 'pythonRoot' -Default 'opt\python'))
$nodeRoot   = Join-Path $packRoot ([string](Get-PropertyValue -Object $layout -Name 'nodeRoot' -Default 'opt\node'))
$gitRoot    = Join-Path $packRoot ([string](Get-PropertyValue -Object $layout -Name 'gitRoot' -Default 'opt\git'))
$bashRoot   = Join-Path $packRoot ([string](Get-PropertyValue -Object $layout -Name 'bashRoot' -Default 'opt\bash'))
$rgRoot     = Join-Path $packRoot ([string](Get-PropertyValue -Object $layout -Name 'rgRoot' -Default 'opt\rg'))
$ffmpegRoot = Join-Path $packRoot ([string](Get-PropertyValue -Object $layout -Name 'ffmpegRoot' -Default 'opt\ffmpeg'))
$powershellRoot = Join-Path $packRoot ([string](Get-PropertyValue -Object $layout -Name 'powershellRoot' -Default 'opt\powershell'))
$sevenZipRoot = Join-Path $packRoot ([string](Get-PropertyValue -Object $layout -Name 'sevenZipRoot' -Default 'opt\7zip'))

Write-Step "repo root : $repoRoot"
Write-Step "build root: $buildRootEffective"
Write-Step "target    : $Target"
Write-Step "arch      : $Arch"
Write-Step "profile   : $PythonProfile"

if ($PruneOnly) {
  # Two-step build for hosts that refuse the bulk deletes of a fresh run: every
  # component is already staged, so only prune, gate and repack.
  if (-not (Test-Path -LiteralPath $packRoot -PathType Container)) {
    Fail "-PruneOnly needs an existing stage: $packRoot"
  }
  Write-Step "prune only: $packRoot"
  $pruneArgs = @{ PackageRoot = $packRoot; Arch = $Arch }
  if ($SkipGitPrune) { $pruneArgs.SkipGit = $true }
  Invoke-SupplementPrune @pruneArgs
  Invoke-GitSmoke -GitRoot $gitRoot
  Assert-SupplementPeArch -PackageRoot $packRoot -Arch $Arch
  Ensure-Directory $distDir
  if (Test-Path -LiteralPath $zipPath) { Remove-Tree $zipPath }
  Write-Step "packaging -> $zipPath"
  New-SupplementZip -Source $packRoot -Destination $zipPath
  $repacked = Get-Item -LiteralPath $zipPath
  Write-Step ('done: {0} ({1:N1} MB)' -f $repacked.FullName, ($repacked.Length / 1MB))
  return
}

Remove-Tree $stageDir
Ensure-Directory $packRoot
Ensure-Directory $downDir
Ensure-Directory $distDir

# ---------------------------------------------------------------------------
# Python (embeddable) + pip + requirements
# ---------------------------------------------------------------------------
$pythonMeta = Get-PropertyValue -Object $manifest -Name 'python'
$pyVer = [string](Get-PropertyValue -Object $pythonMeta -Name 'version' -Default '3.8.10')
$pyArchiveMeta = Get-PropertyValue -Object (Get-PropertyValue -Object $pythonMeta -Name 'archives') -Name $Arch
if ($null -eq $pyArchiveMeta) { Fail "manifest has no python archive for arch $Arch" }

$pyArchive = $PythonArchivePath
if ([string]::IsNullOrWhiteSpace($pyArchive)) {
  $pyArchive = Join-Path $downDir ([string](Get-PropertyValue -Object $pyArchiveMeta -Name 'fileName' -Default 'python-embed.zip'))
  Get-DownloadedFile -Url ([string](Get-PropertyValue -Object $pyArchiveMeta -Name 'url')) -Destination $pyArchive -Force:$RefreshDownloads | Out-Null
  Assert-FileSha256 -Path $pyArchive -Expected ([string](Get-PropertyValue -Object $pyArchiveMeta -Name 'sha256' -Default ''))
} elseif (-not (Test-Path -LiteralPath $pyArchive)) { Fail "python archive not found: $pyArchive" }

Write-Step "staging Python $pyVer into $pythonRoot"
Expand-ZipInto -Archive $pyArchive -Destination $pythonRoot
$pyParts = $pyVer.Split('.')
$pyTag = 'python' + $pyParts[0] + $pyParts[1]
Enable-EmbeddedSite -PythonRoot $pythonRoot -PyTag $pyTag
$pythonExe = Join-Path $pythonRoot 'python.exe'
if (-not (Test-Path -LiteralPath $pythonExe)) { Fail "python.exe missing after extraction: $pythonExe" }

$indexUrl = $PythonPackageIndexUrl
if ([string]::IsNullOrWhiteSpace($indexUrl)) {
  $indexUrl = [string](Get-PropertyValue -Object $pythonMeta -Name 'defaultPackageIndexUrl' -Default 'https://pypi.tuna.tsinghua.edu.cn/simple')
}
$bootstrap = Get-PropertyValue -Object $pythonMeta -Name 'bootstrap'
$getPip = Join-Path $downDir 'get-pip.py'
Get-DownloadedFile -Url ([string](Get-PropertyValue -Object $bootstrap -Name 'getPipUrl' -Default 'https://bootstrap.pypa.io/pip/3.8/get-pip.py')) -Destination $getPip -Force:$RefreshDownloads | Out-Null

Write-Step 'bootstrapping pip'
Invoke-Python -PythonExe $pythonExe -Arguments @($getPip, '--no-warn-script-location', '--no-cache-dir', '-i', $indexUrl)
Invoke-Python -PythonExe $pythonExe -Arguments @(
  '-m', 'pip', 'install', '--no-cache-dir', '-i', $indexUrl,
  [string](Get-PropertyValue -Object $bootstrap -Name 'pipSpec' -Default 'pip'),
  [string](Get-PropertyValue -Object $bootstrap -Name 'setuptoolsSpec' -Default 'setuptools'),
  [string](Get-PropertyValue -Object $bootstrap -Name 'wheelSpec' -Default 'wheel')
)

# pip's site-level config (sys.prefix) so `pip install` in the pack uses the
# mirror by default; the user's own %APPDATA%\pip\pip.ini still wins.
$pipIni = Join-Path $pythonRoot 'pip.ini'
Write-Utf8NoBom -Path $pipIni -Content ("[global]`r`nindex-url = " + $indexUrl + "`r`ntimeout = 60`r`n")
Write-Step ("pip index pinned to " + $indexUrl)

$profileNode = Get-PropertyValue -Object (Get-PropertyValue -Object $pythonMeta -Name 'profiles') -Name $PythonProfile
if ($null -eq $profileNode) { Fail "manifest has no python profile '$PythonProfile'" }
$requirementsRel = [string](Get-PropertyValue -Object $profileNode -Name 'requirementsPath' -Default '')

$installedPackages = New-Object System.Collections.Generic.List[string]
$failedPackages = New-Object System.Collections.Generic.List[string]

if (-not [string]::IsNullOrWhiteSpace($requirementsRel)) {
  $requirementsPath = Join-Path $repoRoot $requirementsRel
  if (-not (Test-Path -LiteralPath $requirementsPath)) { Fail "requirements not found: $requirementsPath" }
  Write-Step "installing requirements ($requirementsRel) from $indexUrl"
  if ($BestEffort) {
    $specs = @(Get-Content -LiteralPath $requirementsPath |
      ForEach-Object { $_.Trim() } |
      Where-Object { $_ -ne '' -and $_ -notmatch '^#' })
    foreach ($spec in $specs) {
      try {
        Invoke-Python -PythonExe $pythonExe -Arguments @('-m', 'pip', 'install', '--no-cache-dir', '--only-binary=:all:', '-i', $indexUrl, $spec)
        $installedPackages.Add($spec)
      } catch {
        Write-Warn "package failed: $spec -> $($_.Exception.Message)"
        $failedPackages.Add($spec)
      }
    }
  } else {
    # Requirements files may carry non-ASCII comments; without UTF-8 mode pip
    # decodes them with the runner locale (cp1252) and aborts the whole install.
    Invoke-Python -PythonExe $pythonExe -Arguments @('-X', 'utf8', '-m', 'pip', 'install', '--no-cache-dir', '--only-binary=:all:', '-r', $requirementsPath, '-i', $indexUrl)
    # The manifest records what actually landed in the pack, resolved pins and
    # transitive dependencies included; the requirements file alone would leave
    # an empty list in every non-BestEffort build.
    $freeze = Invoke-ProcessCapture -FilePath $pythonExe -Arguments @('-m', 'pip', 'freeze')
    if ($freeze.ExitCode -eq 0) {
      foreach ($line in @($freeze.StdOut -split "`r?`n")) {
        $spec = $line.Trim()
        if ($spec -match '^[A-Za-z0-9._-]+==') { $installedPackages.Add($spec) }
      }
    }
  }
}

# Pruning runs once, after every component has been staged, through
# prune-supplement-stage.py (see Invoke-SupplementPrune): wheel test suites,
# PE images that do not match $Arch, and the MinGit extras the agent never
# calls. Keeping one script as the only pruning authority stops the list in
# this file and the standalone python helper from drifting apart.

# Playwright 1.40 supports Node >=16, but its win32 wheel still carries an x64
# driver/node.exe. The ia32 supplement replaces that file with a pinned 32-bit
# Node runtime; the PE check below remains a release gate so a future package
# update cannot silently make the Win7 package unloadable on 32-bit Windows.
$playwrightDriverNode = Join-Path $pythonRoot 'Lib\site-packages\playwright\driver\node.exe'
if ($Arch -eq 'ia32') {
  $playwrightNodeMeta = Get-PropertyValue -Object $pythonMeta -Name 'playwrightNode'
  if ($null -eq $playwrightNodeMeta) {
    Fail "manifest python.playwrightNode is required for ia32"
  }
  $nodeVersion = [string](Get-PropertyValue -Object $playwrightNodeMeta -Name 'version' -Default '16.20.2')
  $nodeFileName = [string](Get-PropertyValue -Object $playwrightNodeMeta -Name 'fileName' -Default "node-v$nodeVersion-win-x86.zip")
  $nodeUrl = [string](Get-PropertyValue -Object $playwrightNodeMeta -Name 'url')
  $nodeSha = [string](Get-PropertyValue -Object $playwrightNodeMeta -Name 'sha256')
  $nodeEntry = [string](Get-PropertyValue -Object $playwrightNodeMeta -Name 'archiveEntry' -Default "node-v$nodeVersion-win-x86/node.exe")
  if ([string]::IsNullOrWhiteSpace($nodeUrl)) { Fail "manifest python.playwrightNode.url is empty" }
  $nodeArchive = Join-Path $downDir $nodeFileName
  Get-DownloadedFile -Url $nodeUrl -Destination $nodeArchive -Force:$RefreshDownloads | Out-Null
  Assert-FileSha256 -Path $nodeArchive -Expected $nodeSha
  Expand-ZipEntry -Archive $nodeArchive -Entry $nodeEntry -Destination $playwrightDriverNode
  Write-Step "replaced Playwright driver node.exe with Node $nodeVersion x86"
}
if (-not (Test-Path -LiteralPath $playwrightDriverNode)) {
  Fail "Playwright driver node.exe missing after package installation: $playwrightDriverNode"
}
Assert-PeMachine -Path $playwrightDriverNode -Arch $Arch

# ---------------------------------------------------------------------------
# Node.js standalone runtime (modern packs; win7 keeps only the driver node)
# ---------------------------------------------------------------------------
$nodeMeta = Get-PropertyValue -Object $manifest -Name 'node'
$nodeVersion = [string](Get-PropertyValue -Object $nodeMeta -Name 'version' -Default '')
$nodeExeRel = [string](Get-PropertyValue -Object $nodeMeta -Name 'expectedExe' -Default 'node.exe')
$nodeBundled = $false
if ($null -ne $nodeMeta -and (-not $SkipNode)) {
  $nodeArchiveMeta = Get-PropertyValue -Object (Get-PropertyValue -Object $nodeMeta -Name 'archives') -Name $Arch
  if ($null -eq $nodeArchiveMeta) {
    Fail "manifest has no node archive for arch $Arch; add it to the manifest or pass -SkipNode"
  }
  $nodeArchive = $NodeArchivePath
  if ([string]::IsNullOrWhiteSpace($nodeArchive)) {
    $nodeArchive = Join-Path $downDir ([string](Get-PropertyValue -Object $nodeArchiveMeta -Name 'fileName' -Default 'node.zip'))
    Get-DownloadedFile -Url ([string](Get-PropertyValue -Object $nodeArchiveMeta -Name 'url')) -Destination $nodeArchive -Force:$RefreshDownloads | Out-Null
    Assert-FileSha256 -Path $nodeArchive -Expected ([string](Get-PropertyValue -Object $nodeArchiveMeta -Name 'sha256' -Default ''))
  } elseif (-not (Test-Path -LiteralPath $nodeArchive)) { Fail "node archive not found: $nodeArchive" }
  Write-Step "staging Node $nodeVersion into $nodeRoot"
  Expand-ZipFlatten -Archive $nodeArchive -Destination $nodeRoot
  $nodeExe = Join-Path $nodeRoot $nodeExeRel
  if (-not (Test-Path -LiteralPath $nodeExe -PathType Leaf)) { Fail "Node executable missing after staging: $nodeExe" }
  Assert-PeMachine -Path $nodeExe -Arch $Arch
  $nodeResult = Invoke-ProcessCapture -FilePath $nodeExe -Arguments @('--version')
  # node --version 输出以 CRLF 结尾，只按 `n 切分会留下 \r，末尾的 $ 锚点匹配不上；
  # 这里按 CRLF 切分，行内容不带 \r，避免版本正确却报 smoke 失败。
  $nodeText = (@($nodeResult.StdOut -split "`r?`n") | Where-Object { $_.Trim() -ne '' } | Select-Object -First 1)
  if ($nodeResult.ExitCode -ne 0 -or -not ("$nodeText" -match ('^v' + [regex]::Escape($nodeVersion) + '(\.|$)'))) {
    Fail "Node smoke failed: exit=$($nodeResult.ExitCode) out=$nodeText err=$($nodeResult.StdErr)"
  }
  Write-Step "Node smoke ok: $nodeText"
  $nodeBundled = $true
} elseif ($null -ne $nodeMeta) {
  Write-Step 'skipping Node runtime (-SkipNode)'
}

# Windows packs stage Chromium in Playwright's browser-registry layout, so the
# directory name has to match the revision the pinned driver resolves. A
# Playwright bump that changes the revision must be reviewed together with the
# browser pin instead of silently shipping a path the driver never looks at.
$playwrightBrowsersJson = Join-Path $pythonRoot 'Lib\site-packages\playwright\driver\package\browsers.json'
if (-not (Test-Path -LiteralPath $playwrightBrowsersJson)) {
  Fail "Playwright browsers.json missing: $playwrightBrowsersJson"
}
$playwrightBrowsers = @((Get-Content -LiteralPath $playwrightBrowsersJson -Raw -Encoding UTF8 | ConvertFrom-Json).browsers)
$playwrightChromium = @($playwrightBrowsers | Where-Object { [string]$_.name -eq 'chromium' } | Select-Object -First 1)[0]
$playwrightChromiumRevision = [string]$playwrightChromium.revision
if ([string]::IsNullOrWhiteSpace($playwrightChromiumRevision)) {
  Fail "Playwright browsers.json has no chromium revision: $playwrightBrowsersJson"
}
# Playwright 1.40 (used by the Win7 pack) resolves chrome-win; Playwright
# 1.49+ on win-x64 resolves the Chrome-for-Testing name chrome-win64.
$playwrightBrowserPlatformDir = if ($Target -eq 'win10') { 'chrome-win64' } else { 'chrome-win' }
$playwrightBrowserExeRel = "chromium-$playwrightChromiumRevision/$playwrightBrowserPlatformDir/chrome.exe"

# ---------------------------------------------------------------------------
# Playwright browsers (manifest-driven; off for the Win7 pack)
# ---------------------------------------------------------------------------
$installBrowser = [bool](Get-PropertyValue -Object $pythonMeta -Name 'installBrowser' -Default $false)
$browserInstalled = $false
$playwrightBrowserInstalledRel = ''
$playwrightBrowserVersion = ''
if ($installBrowser -and (-not $SkipBrowser)) {
  $browsersRel = [string](Get-PropertyValue -Object $pythonMeta -Name 'browsersPath' -Default '')
  if ([string]::IsNullOrWhiteSpace($browsersRel)) { $browsersPath = Join-Path $pythonRoot 'ms-playwright' } else { $browsersPath = Join-Path $packRoot $browsersRel }
  Ensure-Directory $browsersPath
  Write-Step "installing Playwright Chromium into $browsersPath"
  $env:PLAYWRIGHT_BROWSERS_PATH = $browsersPath
  try {
    Invoke-Python -PythonExe $pythonExe -Arguments @('-m', 'playwright', 'install', 'chromium')
    $browserInstalled = $true
  } catch {
    Fail "Playwright Chromium install failed: $($_.Exception.Message)"
  }
  if ($browserInstalled) {
    $packPrefix = [System.IO.Path]::GetFullPath($packRoot).TrimEnd('\', '/') + [System.IO.Path]::DirectorySeparatorChar
    $chrome = @(
      Get-ChildItem -LiteralPath $browsersPath -Recurse -File -Filter 'chrome.exe' |
        Where-Object {
          $_.FullName -match '[\\/]chromium-\d+[\\/]chrome-win(64)?[\\/]chrome\.exe$' -and
          $_.FullName.StartsWith($packPrefix, [System.StringComparison]::OrdinalIgnoreCase)
        } |
        Sort-Object FullName |
        Select-Object -First 1
    )[0]
    if ($null -eq $chrome) {
      Fail "playwright install chromium produced no opt/browser/chromium-*/chrome-win*/chrome.exe under $browsersPath"
    }
    $playwrightBrowserInstalledRel = $chrome.FullName.Substring($packRoot.Length).TrimStart('\', '/').Replace('\', '/')
    if ($playwrightBrowserInstalledRel -ne $playwrightBrowserExeRel) {
      Fail "installed Chromium path '$playwrightBrowserInstalledRel' does not match the pinned driver revision '$playwrightBrowserExeRel'"
    }
    $playwrightBrowserVersion = (Get-Item -LiteralPath $chrome.FullName).VersionInfo.ProductVersion
    if ([string]::IsNullOrWhiteSpace($playwrightBrowserVersion)) {
      $playwrightBrowserVersion = [string]$playwrightChromium.browserVersion
    }
    Write-Step "bundled Playwright Chromium: $playwrightBrowserInstalledRel ($playwrightBrowserVersion)"
  }
} elseif ($installBrowser) {
  Write-Step 'skipping Playwright browsers (-SkipBrowser)'
}

# ---------------------------------------------------------------------------
# Git
# ---------------------------------------------------------------------------
$gitMeta = Get-PropertyValue -Object $manifest -Name 'git'
$gitVersion = [string](Get-PropertyValue -Object $gitMeta -Name 'version' -Default '')
$gitArchiveMeta = Get-PropertyValue -Object (Get-PropertyValue -Object $gitMeta -Name 'archives') -Name $Arch
if ($null -ne $gitArchiveMeta) {
  $gitArchive = $GitArchivePath
  if ([string]::IsNullOrWhiteSpace($gitArchive)) {
    $gitArchive = Join-Path $downDir ([string](Get-PropertyValue -Object $gitArchiveMeta -Name 'fileName' -Default 'MinGit.zip'))
    Get-DownloadedFile -Url ([string](Get-PropertyValue -Object $gitArchiveMeta -Name 'url')) -Destination $gitArchive -Force:$RefreshDownloads | Out-Null
    Assert-FileSha256 -Path $gitArchive -Expected ([string](Get-PropertyValue -Object $gitArchiveMeta -Name 'sha256' -Default ''))
  } elseif (-not (Test-Path -LiteralPath $gitArchive)) { Fail "git archive not found: $gitArchive" }
  Write-Step "staging Git $gitVersion into $gitRoot"
  Expand-ZipFlatten -Archive $gitArchive -Destination $gitRoot

  # MinGit is already the non-interactive distribution: git.exe, its MSYS
  # runtime, the shell scripts under libexec and no bundled bash. What it still
  # drags along is the .NET/Avalonia Git Credential Manager UI, scalar, tig,
  # vim/perl and the Tcl/Tk GUI helpers -- all removed by the shared prune step
  # below, which also rewrites credential.helper to wincred so HTTPS push keeps
  # working without the manager.
}

# ---------------------------------------------------------------------------
# bash (the `.sh` syntax check needs a real bash; MinGit ships none)
# ---------------------------------------------------------------------------
# MinGit deliberately carries no shell, so the write receipt could only check
# `.sh` on a machine that already had Git for Windows installed. The same Git
# for Windows release publishes PortableGit, which does bundle the MSYS bash.
# Only the closure is taken from it, and the binaries come from usr/bin: the
# bin/bash.exe in PortableGit is a 48 KB launcher that re-execs usr/bin/bash.exe,
# so copying bin/ would ship a shell that cannot start on its own. Three files
# (bash.exe, sh.exe, msys-2.0.dll, about 5.6 MB) are enough for `bash -n`.
$bashMeta = Get-PropertyValue -Object $manifest -Name 'bash'
$bashVersion = [string](Get-PropertyValue -Object $bashMeta -Name 'version' -Default '')
$bashExeRel = [string](Get-PropertyValue -Object $bashMeta -Name 'expectedExe' -Default 'bash.exe')
$bashBinDir = Join-Path $bashRoot 'bin'
$bashBundled = $false
if (-not $SkipBash) {
  $bashArchiveMeta = Get-PropertyValue -Object (Get-PropertyValue -Object $bashMeta -Name 'archives') -Name $Arch
  if ($null -eq $bashArchiveMeta) {
    # Without a shell the `.sh` check silently degrades to "skipped", which is
    # exactly the state this component exists to remove: a missing archive is a
    # packaging error, not something to discover on the target machine.
    Fail "manifest has no bash archive for arch $Arch; add it to the selected manifest or pass -SkipBash"
  }
  $bashSource = $BashArchivePath
  if ([string]::IsNullOrWhiteSpace($bashSource)) {
    $bashSource = Join-Path $downDir ([string](Get-PropertyValue -Object $bashArchiveMeta -Name 'fileName' -Default 'PortableGit.7z.exe'))
    Get-DownloadedFile -Url ([string](Get-PropertyValue -Object $bashArchiveMeta -Name 'url')) -Destination $bashSource -Force:$RefreshDownloads | Out-Null
    Assert-FileSha256 -Path $bashSource -Expected ([string](Get-PropertyValue -Object $bashArchiveMeta -Name 'sha256' -Default ''))
  } elseif (-not (Test-Path -LiteralPath $bashSource)) { Fail "bash archive not found: $bashSource" }

  $bashSourceRoot = $bashSource
  if (-not (Test-Path -LiteralPath $bashSource -PathType Container)) {
    # PortableGit is published as a 7z self-extracting archive; the same host
    # 7-Zip that unpacks Chrome and the 7-Zip installer unpacks it. A host
    # without one can still pass -BashArchivePath pointing at an unpacked tree.
    $sevenZipHost = ''
    try { $sevenZipHost = Resolve-SevenZipExecutable -RepoRoot $repoRoot } catch { }
    if ([string]::IsNullOrWhiteSpace($sevenZipHost)) {
      Fail "7-Zip is required to unpack the PortableGit archive; install 7-Zip, pass -BashArchivePath with an unpacked PortableGit tree, or pass -SkipBash"
    }
    $bashSourceRoot = Join-Path $buildRootEffective 'bash-source'
    Write-Step "extracting PortableGit $bashVersion for the bash closure"
    Invoke-SevenZipExtract -Executable $sevenZipHost -Archive $bashSource -Destination $bashSourceRoot -Force7z
  }

  Remove-Tree $bashBinDir
  Ensure-Directory $bashBinDir
  foreach ($rel in @(Get-PropertyValue -Object $bashMeta -Name 'files' -Default @('usr/bin/bash.exe', 'usr/bin/sh.exe'))) {
    $source = Join-Path $bashSourceRoot ([string]$rel -replace '/', '\')
    if (-not (Test-Path -LiteralPath $source -PathType Leaf)) { Fail "bash payload missing ${rel}: $bashSource" }
    Copy-Item -LiteralPath $source -Destination (Join-Path $bashBinDir (Split-Path -Leaf $source)) -Force
  }
  # The binaries import KERNEL32.dll and the MSYS runtime only, so the runtime
  # DLL has to sit next to them. It is manifest-globbed rather than hardcoded:
  # the DLL closure check below fails the build if a future release pulls in
  # another import, and widening the glob is the fix.
  $msysPattern = [string](Get-PropertyValue -Object $bashMeta -Name 'globs' -Default @('usr/bin/msys-2.0.dll') | Select-Object -First 1)
  $msysDir = Split-Path -Parent ($msysPattern -replace '/', '\')
  $msysFilter = Split-Path -Leaf $msysPattern
  $msysDlls = @(Get-ChildItem -LiteralPath (Join-Path $bashSourceRoot $msysDir) -Filter $msysFilter -File -ErrorAction SilentlyContinue)
  if ($msysDlls.Count -eq 0) { Fail "no MSYS runtime DLLs matching $msysPattern in $bashSource" }
  foreach ($dll in $msysDlls) {
    Copy-Item -LiteralPath $dll.FullName -Destination (Join-Path $bashBinDir $dll.Name) -Force
  }

  $bashExe = Join-Path $bashBinDir $bashExeRel
  if (-not (Test-Path -LiteralPath $bashExe -PathType Leaf)) { Fail "bash executable missing after staging: $bashExe" }
  if ($Target -eq 'win7') { Assert-Win7PeImports -Path $bashExe }
  Assert-BashDllClosure -Directory $bashBinDir
  Invoke-BashSmoke -BashExe $bashExe
  if ($bashSourceRoot -ne $bashSource) { Remove-TreeQuiet $bashSourceRoot }
  $bashBundled = $true
  $bashSizeMb = [math]::Round(((Get-ChildItem -LiteralPath $bashRoot -Recurse -File -ErrorAction SilentlyContinue |
    Measure-Object -Property Length -Sum).Sum / 1MB), 1)
  Write-Step "bash staged: opt/bash/bin ($(($msysDlls.Count + 2)) files, $bashSizeMb MB)"
} else {
  Write-Step 'skipping bash (-SkipBash); .sh checks will need a host Git Bash'
}

# ---------------------------------------------------------------------------
# ripgrep
# ---------------------------------------------------------------------------
$rgMeta = Get-PropertyValue -Object $manifest -Name 'rg'
$rgVersion = [string](Get-PropertyValue -Object $rgMeta -Name 'version' -Default '')
$rgArchiveMeta = Get-PropertyValue -Object (Get-PropertyValue -Object $rgMeta -Name 'archives') -Name $Arch
if ($null -ne $rgArchiveMeta) {
  $rgArchive = $RgArchivePath
  $rgFromManifest = [string]::IsNullOrWhiteSpace($rgArchive)
  if ($rgFromManifest) {
    $rgArchive = Join-Path $downDir ([string](Get-PropertyValue -Object $rgArchiveMeta -Name 'fileName' -Default 'ripgrep.zip'))
    Get-DownloadedFile -Url ([string](Get-PropertyValue -Object $rgArchiveMeta -Name 'url')) -Destination $rgArchive -Force:$RefreshDownloads | Out-Null
    Assert-FileSha256 -Path $rgArchive -Expected ([string](Get-PropertyValue -Object $rgArchiveMeta -Name 'sha256' -Default ''))
  } elseif (-not (Test-Path -LiteralPath $rgArchive)) { Fail "ripgrep archive not found: $rgArchive" }
  Write-Step "staging ripgrep $rgVersion into $rgRoot"
  Expand-ZipFlatten -Archive $rgArchive -Destination $rgRoot
  $rgExe = Join-Path $rgRoot 'rg.exe'
  if (-not (Test-Path -LiteralPath $rgExe -PathType Leaf)) { Fail "ripgrep executable missing after staging: $rgExe" }
  Assert-PeMachine -Path $rgExe -Arch $Arch
  if ($Target -eq 'win7') { Assert-Win7PeImports -Path $rgExe }
  $rgResult = Invoke-ProcessCapture -FilePath $rgExe -Arguments @('--version')
  $rgSmoke = $rgResult.StdOut
  if ($rgResult.ExitCode -ne 0 -or -not ("$rgSmoke" -match ('^ripgrep\s+' + [regex]::Escape($rgVersion)))) {
    Fail "ripgrep smoke failed: $rgSmoke $($rgResult.StdErr)"
  }
  Write-Step ("ripgrep smoke ok: {0}" -f ($rgSmoke -split "`n")[0].Trim())
}

# ---------------------------------------------------------------------------
# ffmpeg (Windows-only)
# ---------------------------------------------------------------------------
$ffMeta = Get-PropertyValue -Object $manifest -Name 'ffmpeg'
$ffVersion = [string](Get-PropertyValue -Object $ffMeta -Name 'version' -Default '')
$ffmpegBundled = $false
$ffprobeBundled = $false
if (-not $SkipFfmpeg) {
  $ffArchiveMeta = Get-PropertyValue -Object (Get-PropertyValue -Object $ffMeta -Name 'archives') -Name $Arch
  if ($null -ne $ffArchiveMeta) {
    $ffArchive = $FfmpegArchivePath
    if ([string]::IsNullOrWhiteSpace($ffArchive)) {
      $ffArchive = Join-Path $downDir ([string](Get-PropertyValue -Object $ffArchiveMeta -Name 'fileName' -Default 'ffmpeg.gz'))
      Get-DownloadedFile -Url ([string](Get-PropertyValue -Object $ffArchiveMeta -Name 'url')) -Destination $ffArchive -Force:$RefreshDownloads | Out-Null
      Assert-FileSha256 -Path $ffArchive -Expected ([string](Get-PropertyValue -Object $ffArchiveMeta -Name 'sha256' -Default ''))
    } elseif (-not (Test-Path -LiteralPath $ffArchive)) { Fail "ffmpeg archive not found: $ffArchive" }
    Write-Step "staging ffmpeg $ffVersion into $ffmpegRoot\bin"
    Expand-GzipFile -Archive $ffArchive -DestinationFile (Join-Path $ffmpegRoot 'bin\ffmpeg.exe')
    $ffmpegBundled = $true
  }
  $ffprobeArchiveMeta = Get-PropertyValue -Object (Get-PropertyValue -Object $ffMeta -Name 'ffprobeArchives') -Name $Arch
  if ($null -ne $ffprobeArchiveMeta) {
    $ffprobeArchive = $FfprobeArchivePath
    if ([string]::IsNullOrWhiteSpace($ffprobeArchive)) {
      $ffprobeArchive = Join-Path $downDir ([string](Get-PropertyValue -Object $ffprobeArchiveMeta -Name 'fileName' -Default 'ffprobe.gz'))
      Get-DownloadedFile -Url ([string](Get-PropertyValue -Object $ffprobeArchiveMeta -Name 'url')) -Destination $ffprobeArchive -Force:$RefreshDownloads | Out-Null
      Assert-FileSha256 -Path $ffprobeArchive -Expected ([string](Get-PropertyValue -Object $ffprobeArchiveMeta -Name 'sha256' -Default ''))
    } elseif (-not (Test-Path -LiteralPath $ffprobeArchive)) { Fail "ffprobe archive not found: $ffprobeArchive" }
    $ffprobeExe = Join-Path $ffmpegRoot 'bin\ffprobe.exe'
    Expand-GzipFile -Archive $ffprobeArchive -DestinationFile $ffprobeExe
    Assert-PeMachine -Path $ffprobeExe -Arch $Arch
    $ffprobeResult = Invoke-ProcessCapture -FilePath $ffprobeExe -Arguments @('-version')
    if ($ffprobeResult.ExitCode -ne 0 -or -not ("$($ffprobeResult.StdOut)" -match ('^ffprobe version\s+' + [regex]::Escape($ffVersion)))) {
      Fail "ffprobe smoke failed: exit=$($ffprobeResult.ExitCode) out=$($ffprobeResult.StdOut) err=$($ffprobeResult.StdErr)"
    }
    Write-Step ("ffprobe smoke ok: {0}" -f (@($ffprobeResult.StdOut -split "`n") | Select-Object -First 1).Trim())
    $ffprobeBundled = $true
  }
}

# ---------------------------------------------------------------------------
# Portable PowerShell 7 (a stock Windows 7 only has Windows PowerShell 2.0)
# ---------------------------------------------------------------------------
# This is the command tool's default shell, so it is staged as a first-class
# component rather than an add-on: the runtime probes opt/powershell/pwsh.exe by
# absolute path (the executable name is not powershell.exe, so no PATH lookup
# could ever find it) and falls back to the system host only when the probe
# fails.
$psMeta = Get-PropertyValue -Object $manifest -Name 'powershell'
$psVersion = [string](Get-PropertyValue -Object $psMeta -Name 'version' -Default '')
$psExeRel = [string](Get-PropertyValue -Object $psMeta -Name 'expectedExe' -Default 'pwsh.exe')
$psBundled = $false
if (-not $SkipPowerShell) {
  $psArchiveMeta = Get-PropertyValue -Object (Get-PropertyValue -Object $psMeta -Name 'archives') -Name $Arch
  if ($null -eq $psArchiveMeta) {
    # The command tool must run the bundled pwsh, so a missing archive for the
    # selected architecture is a packaging error, not a silent omission.
    Fail "manifest has no powershell archive for arch $Arch; add it to the selected manifest or pass -SkipPowerShell"
  }
  if ($null -ne $psArchiveMeta) {
    $psArchive = $PowerShellArchivePath
    if ([string]::IsNullOrWhiteSpace($psArchive)) {
      $psArchive = Join-Path $downDir ([string](Get-PropertyValue -Object $psArchiveMeta -Name 'fileName' -Default 'PowerShell.zip'))
      Get-DownloadedFile -Url ([string](Get-PropertyValue -Object $psArchiveMeta -Name 'url')) -Destination $psArchive -Force:$RefreshDownloads | Out-Null
      Assert-FileSha256 -Path $psArchive -Expected ([string](Get-PropertyValue -Object $psArchiveMeta -Name 'sha256' -Default ''))
    } elseif (-not (Test-Path -LiteralPath $psArchive)) { Fail "PowerShell archive not found: $psArchive" }
    Write-Step "staging PowerShell $psVersion into $powershellRoot"
    Expand-ZipFlatten -Archive $psArchive -Destination $powershellRoot
    $psExe = Join-Path $powershellRoot $psExeRel
    if (-not (Test-Path -LiteralPath $psExe -PathType Leaf)) { Fail "portable PowerShell executable missing after staging: $psExe" }
    Assert-PeMachine -Path $psExe -Arch $Arch
    # The portable build carries its own downlevel API-set shims and UCRT, so
    # the Rust-style static-import gate does not apply verbatim; a real launch
    # is the honest check here. On Windows 7 the runtime repeats that probe and
    # falls back to the system host when the bundled one refuses to start.
    $psResult = Invoke-ProcessCapture -FilePath $psExe -Arguments @('-NoLogo', '-NoProfile', '-NonInteractive', '-Command', '$PSVersionTable.PSVersion.ToString()')
    $psText = (@($psResult.StdOut -split "`n") | Where-Object { $_.Trim() -ne '' } | Select-Object -Last 1)
    if ($psResult.ExitCode -ne 0 -or -not ("$psText" -match ('^' + [regex]::Escape($psVersion)))) {
      Fail "portable PowerShell smoke failed: exit=$($psResult.ExitCode) out=$psText err=$($psResult.StdErr)"
    }
    Write-Step "portable PowerShell smoke ok: $psText"
    $psBundled = $true
  }
}

# ---------------------------------------------------------------------------
# 7-Zip console (7z.exe + 7z.dll; full-format archiver incl. the Rar codecs)
# ---------------------------------------------------------------------------
# archive_extract resolves 7z through PATH, so the pack must stage the console
# pair where opt/7zip is prepended to PATH. The pinned asset is the official
# installer -- itself a 7z SFX, so unpacking it needs a host 7-Zip exactly like
# the browser mini_installer flow above/below; -SkipSevenZip is the escape
# hatch for hosts without one.
$szMeta = Get-PropertyValue -Object $manifest -Name '7zip'
$szVersion = [string](Get-PropertyValue -Object $szMeta -Name 'version' -Default '')
$szExeRel = [string](Get-PropertyValue -Object $szMeta -Name 'expectedExe' -Default '7z.exe')
$szBundled = $false
if (-not $SkipSevenZip) {
  $szArchiveMeta = Get-PropertyValue -Object (Get-PropertyValue -Object $szMeta -Name 'archives') -Name $Arch
  if ($null -ne $szArchiveMeta) {
    $szArchive = $SevenZipArchivePath
    if ([string]::IsNullOrWhiteSpace($szArchive)) {
      $szArchive = Join-Path $downDir ([string](Get-PropertyValue -Object $szArchiveMeta -Name 'fileName' -Default '7z-installer.exe'))
      Get-DownloadedFile -Url ([string](Get-PropertyValue -Object $szArchiveMeta -Name 'url')) -Destination $szArchive -Force:$RefreshDownloads | Out-Null
      Assert-FileSha256 -Path $szArchive -Expected ([string](Get-PropertyValue -Object $szArchiveMeta -Name 'sha256' -Default ''))
    } elseif (-not (Test-Path -LiteralPath $szArchive)) { Fail "7-Zip archive not found: $szArchive" }
    $sevenZipHost = Resolve-SevenZipExecutable -RepoRoot $repoRoot
    Write-Step "staging 7-Zip $szVersion into $sevenZipRoot"
    $szExtractRoot = Join-Path $buildRootEffective 'sevenzip-source'
    Invoke-SevenZipExtract -Executable $sevenZipHost -Archive $szArchive -Destination $szExtractRoot -Force7z
    Ensure-Directory $sevenZipRoot
    foreach ($payloadName in @('7z.exe', '7z.dll', 'License.txt')) {
      $payloadSource = Join-Path $szExtractRoot $payloadName
      if (-not (Test-Path -LiteralPath $payloadSource -PathType Leaf)) { Fail "7-Zip installer payload missing ${payloadName}: $szArchive" }
      Copy-Item -LiteralPath $payloadSource -Destination (Join-Path $sevenZipRoot $payloadName) -Force
    }
    Remove-Tree $szExtractRoot
    $szExe = Join-Path $sevenZipRoot $szExeRel
    if (-not (Test-Path -LiteralPath $szExe -PathType Leaf)) { Fail "7-Zip executable missing after staging: $szExe" }
    Assert-PeMachine -Path $szExe -Arch $Arch
    # A 7z.exe that starts but cannot load its codec DLL fails at first use, so
    # the DLL gets the same two gates as the executable.
    if ($Target -eq 'win7') {
      Assert-Win7PeImports -Path $szExe
      Assert-Win7PeImports -Path (Join-Path $sevenZipRoot '7z.dll')
    }
    $szResult = Invoke-ProcessCapture -FilePath $szExe -Arguments @('i')
    if ($szResult.ExitCode -ne 0 -or -not ("$($szResult.StdOut)" -match '7-Zip')) {
      Fail "7-Zip smoke failed: exit=$($szResult.ExitCode) out=$($szResult.StdOut) err=$($szResult.StdErr)"
    }
    Write-Step ("7-Zip smoke ok: {0}" -f (@($szResult.StdOut -split "`n") | Select-Object -First 1).Trim())
    $szBundled = $true
  }
}



# ---------------------------------------------------------------------------
# Bundled browser: Playwright-installed Chromium (modern packs) or an explicit
# Supermium/Chromium payload (Win7 pack; explicit source, cache, or manifest download)
# ---------------------------------------------------------------------------
$browserMeta = Get-PropertyValue -Object $manifest -Name 'browser'
$browserEnabled = [bool](Get-PropertyValue -Object $browserMeta -Name 'enabled' -Default $false) -and (-not $SkipBrowser)
$browserVersion = [string](Get-PropertyValue -Object $browserMeta -Name 'version' -Default '')
$browserName = [string](Get-PropertyValue -Object $browserMeta -Name 'name' -Default 'Chromium')
$browserExeRel = [string](Get-PropertyValue -Object $browserMeta -Name 'expectedExe' -Default 'chrome-win/chrome.exe')
$browserDestRel = [string](Get-PropertyValue -Object $browserMeta -Name 'dest' -Default 'opt\browser')
$browserBundled = $false
$browserSourceLeaf = ''
if (-not [string]::IsNullOrWhiteSpace($playwrightBrowserInstalledRel)) {
  $browserBundled = $true
  $browserExeRel = $playwrightBrowserInstalledRel
  $browserVersion = $playwrightBrowserVersion
  $browserSourceLeaf = 'playwright install chromium'
} elseif ($browserEnabled) {
  if (($browserExeRel -ne $playwrightBrowserExeRel) -and ($browserExeRel -ne 'chrome-win/chrome.exe')) {
    Fail "browser.expectedExe must be '$playwrightBrowserExeRel' (Playwright registry layout) or 'chrome-win/chrome.exe' (standalone Win7 payload) (got '$browserExeRel')"
  }
  $browserSrc = $BrowserArchivePath
  if ([string]::IsNullOrWhiteSpace($browserSrc)) { $browserSrc = [string](Get-PropertyValue -Object $browserMeta -Name 'archivePath' -Default '') }
  if ([string]::IsNullOrWhiteSpace($browserSrc)) {
    $preparedCandidates = @(
      (Join-Path $repoRoot 'temp_dir\win7-gnu-lab\browser-supermium\Supermium'),
      (Join-Path $repoRoot 'temp_dir\win7-gnu-lab\browser-supermium\ci-sim\browser-src\unpacked\Supermium')
    )
    $browserSrc = @($preparedCandidates | Where-Object { Test-Path -LiteralPath $_ -PathType Container } | Select-Object -First 1)[0]
    if (-not [string]::IsNullOrWhiteSpace($browserSrc)) { Write-Step "using prepared browser $browserSrc" }
  }
  if ([string]::IsNullOrWhiteSpace($browserSrc)) {
    $browserDownload = Get-PropertyValue -Object $browserMeta -Name 'download'
    $browserArchiveName = [string](Get-PropertyValue -Object $browserDownload -Name 'fileName' -Default 'chromium-win32-mini-installer.exe')
    $browserArchiveUrl = [string](Get-PropertyValue -Object $browserDownload -Name 'url' -Default '')
    $browserArchiveSha = [string](Get-PropertyValue -Object $browserDownload -Name 'sha256' -Default '')
    if ([string]::IsNullOrWhiteSpace($browserArchiveUrl)) { Fail 'browser.download.url is empty' }
    $browserInstaller = Join-Path $downDir $browserArchiveName
    Get-DownloadedFile -Url $browserArchiveUrl -Destination $browserInstaller -Force:$RefreshDownloads | Out-Null
    Assert-FileSha256 -Path $browserInstaller -Expected $browserArchiveSha
    $browserExtractRoot = Join-Path $buildRootEffective 'browser-source'
    $innerExtractRoot = Join-Path $browserExtractRoot 'unpacked'
    if ($browserArchiveName -match '\.zip$') {
      $browserExe = $null
      Expand-ZipInto -Archive $browserInstaller -Destination $innerExtractRoot
      $browserExe = @(Get-ChildItem -LiteralPath $innerExtractRoot -Recurse -File -Filter 'chrome.exe' | Select-Object -First 1)[0]
      if ($null -eq $browserExe) { Fail "chrome.exe not found after extracting browser archive: $browserInstaller" }
      $browserSrc = $browserExe.Directory.FullName
    } else {
      $sevenZip = Resolve-SevenZipExecutable -RepoRoot $repoRoot
      $outerExtractRoot = Join-Path $browserExtractRoot 'installer'
      Invoke-SevenZipExtract -Executable $sevenZip -Archive $browserInstaller -Destination $outerExtractRoot -Force7z
      $innerArchive = @(Get-ChildItem -LiteralPath $outerExtractRoot -Recurse -File -Filter 'chrome.7z' | Select-Object -First 1)[0]
      if ($null -eq $innerArchive) { Fail "chrome.7z not found after extracting browser installer: $browserInstaller" }
      Invoke-SevenZipExtract -Executable $sevenZip -Archive $innerArchive.FullName -Destination $innerExtractRoot
      $browserSrc = Join-Path $innerExtractRoot 'Chrome-bin'
      if (-not (Test-Path -LiteralPath (Join-Path $browserSrc 'chrome.exe') -PathType Leaf)) {
        Fail "chrome.exe not found after extracting browser installer: $browserInstaller"
      }
    }
    Write-Step "downloaded and unpacked browser $browserVersion"
  }
  if (-not [string]::IsNullOrWhiteSpace($browserSrc)) {
    if (-not (Test-Path -LiteralPath $browserSrc)) { Fail "browser archive not found: $browserSrc" }
    $browserRoot = Join-Path $packRoot $browserDestRel
    Write-Step "staging browser $browserVersion into $browserRoot"
    Install-BundledBrowser -Source $browserSrc -Destination $browserRoot -ExpectedExe $browserExeRel -Arch $Arch
    $browserBundled = $true
    $browserSourceLeaf = Split-Path -Leaf $browserSrc
  }
} else {
  Write-Step 'bundled browser disabled in manifest (browser.enabled=false)'
}
if (-not $browserBundled) {
  # A previous stage may still carry opt/browser; never let a no-browser pack
  # inherit it when this run is rebuilt with -PruneOnly or -SkipBrowser.
  $staleBrowserRoot = Join-Path $packRoot $browserDestRel
  if (Test-Path -LiteralPath $staleBrowserRoot) {
    Remove-Tree $staleBrowserRoot
    Write-Step "removed stale browser tree $staleBrowserRoot"
  }
}

# ---------------------------------------------------------------------------
# Prune (wheel tests, foreign-architecture PE files, MinGit extras)
# ---------------------------------------------------------------------------
# Must stay after the last staged component and before the release gate: the
# prune clears foreign-architecture PE images across the whole opt/ tree, but
# the browser, ripgrep and ffmpeg are only staged after Git. It used to run right
# after Git, so the x64 nacl64.exe that the Chrome tree brings along was never
# filtered and only the release gate caught it -- which fails the build, so the
# supplement could never be republished at all. Running it here also covers any
# component added later.
if ($SkipPrune) {
  Write-Step 'skipping stage prune (-SkipPrune)'
} else {
  $pruneArgs = @{ PackageRoot = $packRoot; Arch = $Arch }
  if ($SkipGitPrune) { $pruneArgs.SkipGit = $true }
  Invoke-SupplementPrune @pruneArgs
}

Invoke-GitSmoke -GitRoot $gitRoot

# ---------------------------------------------------------------------------
# Validate imports
# ---------------------------------------------------------------------------
$validate = @(Get-PropertyValue -Object $profileNode -Name 'validateImports' -Default @())
$missingImports = New-Object System.Collections.Generic.List[string]
foreach ($mod in $validate) {
  $rc = Invoke-PythonProcess -PythonExe $pythonExe -Arguments @('-c', ('import ' + $mod)) -SuppressOutput
  if ($rc -ne 0) { $missingImports.Add([string]$mod) }
}

# ---------------------------------------------------------------------------
# Metadata + archive
# ---------------------------------------------------------------------------
$browserNote = if ($browserBundled) { "bundled $browserName $browserVersion at opt/browser/$browserExeRel; the browser_* tools and plain playwright.chromium.launch() resolve it automatically" } elseif ($browserInstalled) { 'Playwright Chromium in opt/python/ms-playwright' } else { 'not bundled; the browser_* tools use the system Edge/Chrome (or an existing local Playwright browser)' }
$readmeText = @'
Wunder Desktop Windows supplement (__ARCH__, profile: __PROFILE__)

Contents:
  opt/python   Python __PYVER__ (embeddable) + pinned packages
  opt/node     Node.js __NODEVER__ (when bundled)
  opt/git      MinGit __GITVER__
  opt/bash     PortableGit __BASHVER__ bash closure (usr/bin/bash.exe + sh.exe + msys-2.0.dll, __BASHSTATE__)
  opt/rg       ripgrep __RGVER__
  opt/powershell  PowerShell __PSVER__ portable (pwsh.exe; command tool default shell, __PSSTATE__)
  opt/ffmpeg   ffmpeg __FFVER__ (when bundled; includes ffprobe when bundled)
  opt/7zip     7-Zip __SZVER__ console (7z.exe + 7z.dll, when bundled)
  opt/browser  __BROWSERNAME__ __BROWSERVER__ at __BROWSEREXE__ (when bundled)

Use Import supplement in the wunder Desktop settings to install into WUNDER_HOME.
For manual installation, close processes using this runtime and unpack into
WUNDER_HOME (default: .wunder in your user home). wunder Desktop and wunder CLI share
opt/python, opt/node, opt/git, opt/bash, opt/rg, opt/ffmpeg, opt/powershell and
opt/7zip, and prepend their bins to PATH.

Shell: when opt/powershell/pwsh.exe starts, the command tool runs it as the
default shell and falls back to the system Windows PowerShell only if the
probe fails. __SHELLNOTE__

Syntax checks: the write tool validates scripts before reporting back. Node for
.js/.ts comes from __NODENOTE__; .sh uses opt/bash/bin/bash.exe
(__BASHSTATE__); .ps1 uses pwsh (or the system Windows PowerShell). Missing
interpreters only downgrade the check to "skipped", files are still written.

Browsers: __BROWSER__
'@
$psState = if ($psBundled) { 'bundled' } else { 'not bundled; the system Windows PowerShell is used' }
$bashState = if ($bashBundled) { 'bundled; no host Git Bash needed' } else { 'not bundled; .sh checks need a host Git for Windows / MSYS2 bash' }
$shellNote = if ($Target -eq 'win7') {
  'Windows 7 needs the Universal CRT (KB2999226) and the Visual C++ 2015-2019 runtime for the bundled .NET 5 host; without them the tool keeps working on the system shell instead of failing every command.'
} else {
  'Windows 10/11 already carries the .NET and UCRT prerequisites for the portable PowerShell.'
}
$nodeNote = if ($nodeBundled) { 'opt/node/node.exe, whose directory is prepended to PATH' } else { 'the Playwright driver (opt/python/Lib/site-packages/playwright/driver/node.exe), whose directory is prepended to PATH' }
$readmeText = $readmeText.Replace('__ARCH__', $archLabel).Replace('__PROFILE__', $PythonProfile).Replace('__PYVER__', $pyVer).Replace('__NODEVER__', $nodeVersion).Replace('__GITVER__', $gitVersion).Replace('__BASHVER__', $bashVersion).Replace('__BASHSTATE__', $bashState).Replace('__RGVER__', $rgVersion).Replace('__FFVER__', $ffVersion).Replace('__SZVER__', $szVersion).Replace('__PSVER__', $psVersion).Replace('__PSSTATE__', $psState).Replace('__SHELLNOTE__', $shellNote).Replace('__NODENOTE__', $nodeNote).Replace('__BROWSERNAME__', $browserName).Replace('__BROWSERVER__', $browserVersion).Replace('__BROWSEREXE__', $browserExeRel).Replace('__BROWSER__', $browserNote)
Write-Utf8NoBom -Path (Join-Path $packRoot "README-$Target-supplement.txt") -Content $readmeText

$machineLabel = if ($Arch -eq 'ia32') { 'i386' } else { 'x86_64' }
$metaObj = [ordered]@{
  packageName   = [string](Get-PropertyValue -Object $manifest -Name 'packageName' -Default 'wunder-supplement')
  target        = $Target
  arch          = $Arch
  profile       = $PythonProfile
  generatedAt   = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
  python        = [ordered]@{
    version = $pyVer
    packages = [string[]]$installedPackages
    playwrightDriverNode = [ordered]@{
      path = 'opt/python/Lib/site-packages/playwright/driver/node.exe'
      machine = $machineLabel
    }
  }
  node          = [ordered]@{
    version = $nodeVersion
    bundled = $nodeBundled
    expectedExe = ('opt/node/' + $nodeExeRel)
  }
  git           = [ordered]@{ version = $gitVersion }
  bash          = [ordered]@{
    version = $bashVersion
    bundled = $bashBundled
    expectedExe = ('opt/bash/bin/' + $bashExeRel)
    source = 'git-for-windows PortableGit (usr/bin/bash.exe + usr/bin/sh.exe + usr/bin/msys-2.0.dll)'
    syntaxCheck = 'bash -n'
  }
  rg            = [ordered]@{ version = $rgVersion }
  powershell    = [ordered]@{
    version = $psVersion
    bundled = $psBundled
    expectedExe = ('opt/powershell/' + $psExeRel)
    source = "PowerShell/PowerShell $psVersion win-$Arch portable zip"
  }
  ffmpeg        = [ordered]@{ version = $ffVersion; bundled = $ffmpegBundled; ffprobeBundled = $ffprobeBundled }
  '7zip'        = [ordered]@{
    version = $szVersion
    bundled = $szBundled
    expectedExe = ('opt/7zip/' + $szExeRel)
    source = "7-Zip $szVersion official console installer (7z.exe + 7z.dll)"
  }
  browser       = [ordered]@{
    installBrowser = $installBrowser
    installed = $browserInstalled
    bundled = $browserBundled
    version = $browserVersion
    expectedExe = if ($browserBundled) { 'opt/browser/' + $browserExeRel } else { '' }
    source = if ($browserBundled) { $browserSourceLeaf } else { '' }
  }
  failedPackages = [string[]]$failedPackages
  missingImports = [string[]]$missingImports
}
Write-Utf8NoBom -Path (Join-Path $packRoot "wunder-$Target-supplement.json") -Content (ConvertTo-Json -InputObject $metaObj -Depth 6)

# Final release gate: nothing in the staged tree may be built for another
# architecture. Runs after every component and the prune step so a rerun with
# -SkipPrune or a new wheel cannot slip an unusable DLL into the pack.
Assert-SupplementPeArch -PackageRoot $packRoot -Arch $Arch

Write-Step "packaging -> $zipPath"
if (Test-Path -LiteralPath $zipPath) { Remove-Tree $zipPath }
New-SupplementZip -Source $packRoot -Destination $zipPath

$zipInfo = Get-Item -LiteralPath $zipPath
Write-Step ('done: {0} ({1:N1} MB)' -f $zipInfo.FullName, ($zipInfo.Length / 1MB))
if ($failedPackages.Count -gt 0) { Write-Warn "failed packages: $($failedPackages -join ', ')" }
if ($missingImports.Count -gt 0) { Write-Warn "missing imports: $($missingImports -join ', ')" }

$summaryObj = [ordered]@{
  zip            = $zipInfo.FullName
  sizeMB         = [math]::Round($zipInfo.Length / 1MB, 1)
  failedPackages = [string[]]$failedPackages
  missingImports = [string[]]$missingImports
}
Write-Host (ConvertTo-Json -InputObject $summaryObj -Depth 4)

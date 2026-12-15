param(
  [ValidateSet("win7-x86", "win10-x64")]
  [string]$Arch = "win7-x86",
  [string]$Version = "",
  [string]$DesktopExe = "",
  [string]$CliExe = "",
  [string]$Supplement = "",
  [string]$OutputDir = "",
  [switch]$CoreOnly,
  [string]$Makensis = "",
  [ValidateSet("lzma", "zlib", "bzip2", "none")]
  [string]$Compression = "lzma"
)

$ErrorActionPreference = "Stop"
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..\..")).Path
$win7BuilderRoot = if ($env:WUNDER_WIN7_BUILDER_ROOT) {
  $env:WUNDER_WIN7_BUILDER_ROOT
} elseif ($env:WUNDER_BUILDER_ROOT) {
  $env:WUNDER_BUILDER_ROOT
} else {
  Join-Path (Split-Path $repoRoot -Parent) "Rust-builder\win7"
}
$offlineRoot = Join-Path $win7BuilderRoot "offline"

function Resolve-RepoPath([string]$Path) {
  if (-not $Path) { return "" }
  if ([IO.Path]::IsPathRooted($Path)) { return [IO.Path]::GetFullPath($Path) }
  return [IO.Path]::GetFullPath((Join-Path $repoRoot $Path))
}

function Find-Python {
  $candidates = @()
  $offlinePython = Join-Path $offlineRoot "tools\python\python.exe"
  if (Test-Path -LiteralPath $offlinePython -PathType Leaf) {
    $candidates += @{ Exe = $offlinePython; Prefix = @() }
  }
  $candidates += @(
    @{ Exe = "python"; Prefix = @() },
    @{ Exe = "python3"; Prefix = @() },
    @{ Exe = "py"; Prefix = @("-3") }
  )
  foreach ($candidate in $candidates) {
    $command = Get-Command $candidate.Exe -ErrorAction SilentlyContinue
    if (-not $command -or -not $command.Source) { continue }
    $output = & $command.Source @($candidate.Prefix + @("--version")) 2>&1
    if ($LASTEXITCODE -eq 0 -and "$output" -match '^Python 3\.') {
      return @{ Exe = $command.Source; Prefix = $candidate.Prefix }
    }
  }
  throw "Python 3 is required to assemble the Windows installer."
}

if (-not $DesktopExe -or -not $CliExe) {
  $appVersion = Get-Content -LiteralPath (Join-Path $repoRoot "config\app_version.json") -Raw -Encoding UTF8 | ConvertFrom-Json
  $resolvedVersion = if ($Version) { $Version } else { [string]$appVersion.version }
  if (-not $DesktopExe) { $DesktopExe = "target\frontend-slint\dist\$Arch\wunder-desktop-$resolvedVersion-$Arch.exe" }
  if (-not $CliExe) { $CliExe = "target\cli\dist\$Arch\wunder-cli-$resolvedVersion-$Arch.exe" }
}
if (-not $OutputDir) { $OutputDir = "target\installer\dist\$Arch" }
if (-not $Supplement -and -not $CoreOnly) {
  $directories = @("dist\$Arch", "target\installer\payload\$Arch")
  $directories += if ($Arch -eq "win10-x64") {
    "temp_dir\win10-supplement\dist"
  } else {
    "temp_dir\win7-gnu-lab\win7-supplement\dist", "temp_dir\win7-supplement\dist"
  }
  $supplementArch = if ($Arch -eq "win7-x86") { "win7-ia32" } else { $Arch }
  $found = @()
  foreach ($directory in $directories) {
    $full = Join-Path $repoRoot $directory
    if (Test-Path -LiteralPath $full -PathType Container) {
      $found += @(Get-ChildItem -LiteralPath $full -Filter "wunder-supplement-$supplementArch-*.zip" -File -ErrorAction SilentlyContinue)
    }
  }
  $found = @($found | Sort-Object -Property FullName -Unique)
  if ($found.Count -ne 1) {
    throw "Pass -Supplement explicitly; found $($found.Count) candidate archives."
  }
  $Supplement = $found[0].FullName
}

$python = Find-Python
$script = Join-Path $repoRoot "packaging\windows\scripts\build_windows_installer.py"
$arguments = @($python.Prefix) + @(
  $script,
  "--arch", $Arch,
  "--desktop", (Resolve-RepoPath $DesktopExe),
  "--cli", (Resolve-RepoPath $CliExe),
  "--output-dir", (Resolve-RepoPath $OutputDir),
  "--compression", $Compression
)
if ($Version) { $arguments += @("--version", $Version) }
if ($Supplement) { $arguments += @("--supplement", (Resolve-RepoPath $Supplement)) }
if ($CoreOnly) { $arguments += "--core-only" }
if ($Makensis) { $arguments += @("--makensis", (Resolve-RepoPath $Makensis)) }
& $python.Exe @arguments
if ($LASTEXITCODE -ne 0) { throw "Windows installer assembly failed with exit code $LASTEXITCODE" }

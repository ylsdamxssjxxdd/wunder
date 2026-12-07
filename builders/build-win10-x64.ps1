param(
  [string]$Toolchain = "1.95.0",
  [ValidateSet("all", "desktop", "cli")][string]$Target = "all",
  [string]$DesktopOutputDirectory = "",
  [string]$CliOutputDirectory = "",
  [string]$OutputDirectory = "",
  [ValidateRange(1, 32)][int]$Jobs = 8,
  [switch]$Check
)

# Native Windows 10/11 x64 build on the standard Tier 1 x86_64-pc-windows-msvc
# target. This must run inside a Visual Studio developer environment (cl.exe,
# link.exe, rc.exe, cvtres.exe and dumpbin.exe on PATH), either from a Developer
# PowerShell or after ilammy/msvc-dev-cmd in GitHub Actions. The static CRT keeps
# the release exe independent of the host's VC++ runtime DLLs.
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$frontendManifest = Join-Path $repoRoot "crates/wunder-desktop/frontend/Cargo.toml"
$workspaceManifest = Join-Path $repoRoot "Cargo.toml"
$targetTriple = "x86_64-pc-windows-msvc"

function Require-Path([string]$Path, [string]$Label) {
  if (-not (Test-Path -LiteralPath $Path)) { throw "$Label is missing: $Path" }
}

function Require-Command([string]$Name, [string]$Label) {
  if (-not (Get-Command $Name -ErrorAction SilentlyContinue)) {
    throw "$Label is missing from PATH: $Name (run from a Visual Studio Developer PowerShell or set up MSVC first)"
  }
}

function Resolve-OutputDirectory([string]$Path, [string]$DefaultRelative) {
  if (-not $Path) { $Path = Join-Path $repoRoot $DefaultRelative }
  elseif (-not [System.IO.Path]::IsPathRooted($Path)) { $Path = Join-Path $repoRoot $Path }
  $Path = [System.IO.Path]::GetFullPath($Path)
  New-Item -ItemType Directory -Force -Path $Path | Out-Null
  return $Path
}

if ($OutputDirectory) {
  $desktopOut = Resolve-OutputDirectory $OutputDirectory "target\frontend-slint\dist\win10-x64"
  $cliOut = Resolve-OutputDirectory $OutputDirectory "target\cli\dist\win10-x64"
} else {
  $desktopOut = Resolve-OutputDirectory $DesktopOutputDirectory "target\frontend-slint\dist\win10-x64"
  $cliOut = Resolve-OutputDirectory $CliOutputDirectory "target\cli\dist\win10-x64"
}

Require-Path $frontendManifest "Frontend manifest"
Require-Path $workspaceManifest "Workspace manifest"
$requiredTools = @{
  "cl.exe" = "MSVC C compiler"
  "link.exe" = "MSVC linker"
  "rc.exe" = "Windows resource compiler"
  "cvtres.exe" = "Windows resource converter"
  "dumpbin.exe" = "PE inspector"
}
foreach ($name in $requiredTools.Keys) {
  Require-Command $name $requiredTools[$name]
}

$appVersionPath = Join-Path $repoRoot "config\app_version.json"
Require-Path $appVersionPath "App version file"
$packageVersion = (Get-Content -LiteralPath $appVersionPath -Raw | ConvertFrom-Json).version
if ($packageVersion -notmatch '^[0-9A-Za-z][0-9A-Za-z.+-]*$') {
  throw "Package version contains characters unsafe for a release filename: $packageVersion"
}

$env:CARGO_TARGET_DIR = Join-Path $repoRoot "target\win10-x64\cargo"
$previousRayonThreads = $env:RAYON_NUM_THREADS
$previousRustFlags = $env:RUSTFLAGS
$previousCFlags = $env:CFLAGS
$previousCxxFlags = $env:CXXFLAGS
$staticFlags = "-C target-feature=+crt-static"
try {
  $env:RAYON_NUM_THREADS = "$Jobs"
  $env:RUSTFLAGS = if ($previousRustFlags) { "$previousRustFlags $staticFlags" } else { $staticFlags }
  # C/C++ dependencies compiled through cc/CMake must use the static CRT too,
  # otherwise the final link mixes libcmt with msvcrt.
  $env:CFLAGS = if ($previousCFlags) { "$previousCFlags /MT" } else { "/MT" }
  $env:CXXFLAGS = if ($previousCxxFlags) { "$previousCxxFlags /MT" } else { "/MT" }
  Write-Host "Win10 x64 build: target=$targetTriple, toolchain=$Toolchain, jobs=$Jobs, CRT=static"

  if ($Target -in @("all", "desktop")) {
    $desktopArgs = @(
      "+$Toolchain", "build", "--locked", "--release",
      "--bin", "wunder-desktop",
      "--jobs", "$Jobs",
      "--manifest-path", $frontendManifest,
      "--target", $targetTriple
    )
    if ($Check) { $desktopArgs[$desktopArgs.IndexOf("build")] = "check" }
    & cargo @desktopArgs
    if ($LASTEXITCODE -ne 0) { throw "Win10 x64 desktop build failed with exit code $LASTEXITCODE" }
  }

  if ($Target -in @("all", "cli")) {
    $cliArgs = @(
      "+$Toolchain", "build", "--locked", "--release",
      "-p", "wunder-cli", "--bin", "wunder-cli",
      "--jobs", "$Jobs",
      "--manifest-path", $workspaceManifest,
      "--target", $targetTriple
    )
    if ($Check) { $cliArgs[$cliArgs.IndexOf("build")] = "check" }
    & cargo @cliArgs
    if ($LASTEXITCODE -ne 0) { throw "Win10 x64 CLI build failed with exit code $LASTEXITCODE" }
  }
} finally {
  $env:RAYON_NUM_THREADS = $previousRayonThreads
  $env:RUSTFLAGS = $previousRustFlags
  $env:CFLAGS = $previousCFlags
  $env:CXXFLAGS = $previousCxxFlags
}

if ($Check) { return }

function Get-PeMachine([string]$Path) {
  $stream = [System.IO.File]::OpenRead($Path)
  try {
    $reader = New-Object System.IO.BinaryReader($stream)
    $stream.Position = 0x3c
    $offset = $reader.ReadInt32()
    $stream.Position = $offset + 4
    return $reader.ReadUInt16()
  } finally {
    $stream.Dispose()
  }
}

function Test-PeX64([string]$Path, [string]$Label) {
  $machine = Get-PeMachine $Path
  if ($machine -ne 0x8664) {
    throw "$Label must be a 64-bit x86-64 PE (machine 0x8664), got 0x$($machine.ToString('x4')): $Path"
  }
  $details = (& dumpbin.exe /nologo /dependents $Path 2>&1) -join [Environment]::NewLine
  if ($LASTEXITCODE -ne 0) { throw "PE inspection failed for ${Label}: $Path" }
  $blocked = @(
    'VCRUNTIME', 'MSVCP', 'ucrtbase', 'api-ms-win-crt',
    'libwinpthread', 'libgcc_s', 'libstdc++'
  ) | Where-Object { $details -match [regex]::Escape($_) }
  if ($blocked.Count -gt 0) {
    throw "$Label imports a runtime DLL that is not shipped (release builds must use the static CRT): $($blocked -join ', ')"
  }
}

if ($Target -in @("all", "desktop")) {
  $desktopExe = Join-Path $env:CARGO_TARGET_DIR "$targetTriple\release\wunder-desktop.exe"
  Require-Path $desktopExe "Win10 x64 desktop executable"
  Test-PeX64 $desktopExe "Win10 x64 desktop"
  $desktopRelease = Join-Path $desktopOut "wunder-desktop-$packageVersion-win10-x64.exe"
  Copy-Item -LiteralPath $desktopExe -Destination $desktopRelease -Force
  Write-Host "Win10 x64 desktop executable: $desktopRelease"
}

if ($Target -in @("all", "cli")) {
  $cliExe = Join-Path $env:CARGO_TARGET_DIR "$targetTriple\release\wunder-cli.exe"
  Require-Path $cliExe "Win10 x64 CLI executable"
  Test-PeX64 $cliExe "Win10 x64 CLI"
  $cliRelease = Join-Path $cliOut "wunder-cli-$packageVersion-win10-x64.exe"
  Copy-Item -LiteralPath $cliExe -Destination $cliRelease -Force
  $resourceRoot = Join-Path $cliOut "resources"
  if (Test-Path -LiteralPath $resourceRoot) { Remove-Item -LiteralPath $resourceRoot -Recurse -Force }
  Write-Host "Win10 x64 CLI executable: $cliRelease"
}

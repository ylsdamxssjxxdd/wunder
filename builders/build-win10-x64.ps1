param(
  [string]$Toolchain = "1.95.0",
  [string]$MingwBin = $(if ($env:WUNDER_WIN10_MINGW_BIN) { $env:WUNDER_WIN10_MINGW_BIN } else { "C:\msys64\mingw64\bin" }),
  [ValidateSet("all", "desktop", "cli")][string]$Target = "all",
  [string]$DesktopOutputDirectory = "",
  [string]$CliOutputDirectory = "",
  [string]$OutputDirectory = "",
  [ValidateRange(1, 32)][int]$Jobs = 8,
  [switch]$Check
)

# Native Windows 10/11 x64 build on the standard Tier 1 x86_64-pc-windows-gnu
# target. Unlike the Win7 builders this needs no custom target or build-std:
# the prebuilt std in the rustup toolchain and an MSYS2 MinGW64 linker are
# enough, and the modern target unlocks the Windows 10 imports and the
# application manifest embedded by the frontend build script.
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$frontendManifest = Join-Path $repoRoot "crates/wunder-desktop/frontend/Cargo.toml"
$workspaceManifest = Join-Path $repoRoot "Cargo.toml"
$target = "x86_64-pc-windows-gnu"

function Require-Path([string]$Path, [string]$Label) {
  if (-not (Test-Path -LiteralPath $Path)) { throw "$Label is missing: $Path" }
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
Require-Path (Join-Path $MingwBin "x86_64-w64-mingw32-gcc.exe") "MinGW64 C compiler"
Require-Path (Join-Path $MingwBin "x86_64-w64-mingw32-g++.exe") "MinGW64 C++ compiler"
Require-Path (Join-Path $MingwBin "objdump.exe") "MinGW64 PE inspector"
Require-Path (Join-Path $MingwBin "strip.exe") "MinGW64 strip tool"

$appVersionPath = Join-Path $repoRoot "config\app_version.json"
Require-Path $appVersionPath "App version file"
$packageVersion = (Get-Content -LiteralPath $appVersionPath -Raw | ConvertFrom-Json).version
if ($packageVersion -notmatch '^[0-9A-Za-z][0-9A-Za-z.+-]*$') {
  throw "Package version contains characters unsafe for a release filename: $packageVersion"
}

$linker = Join-Path $MingwBin "x86_64-w64-mingw32-gcc.exe"
$env:PATH = "$MingwBin;$env:PATH"
$env:WUNDER_WINDOWS_MINGW_BIN = $MingwBin
$env:CARGO_TARGET_DIR = Join-Path $repoRoot "target\win10-x64\cargo"
$env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER = $linker
$env:CC_x86_64_pc_windows_gnu = $linker
$env:CXX_x86_64_pc_windows_gnu = Join-Path $MingwBin "x86_64-w64-mingw32-g++.exe"
$env:AR_x86_64_pc_windows_gnu = Join-Path $MingwBin "x86_64-w64-mingw32-gcc-ar.exe"
$env:RANLIB_x86_64_pc_windows_gnu = Join-Path $MingwBin "x86_64-w64-mingw32-gcc-ranlib.exe"

$previousRayonThreads = $env:RAYON_NUM_THREADS
try {
  $env:RAYON_NUM_THREADS = "$Jobs"
  Write-Host "Win10 x64 build: target=$target, toolchain=$Toolchain, jobs=$Jobs, MinGW=$MingwBin"

  if ($Target -in @("all", "desktop")) {
    $desktopArgs = @(
      "+$Toolchain", "build", "--locked", "--release",
      "--bin", "wunder-desktop",
      "--jobs", "$Jobs",
      "--manifest-path", $frontendManifest,
      "--target", $target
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
      "--target", $target
    )
    if ($Check) { $cliArgs[$cliArgs.IndexOf("build")] = "check" }
    & cargo @cliArgs
    if ($LASTEXITCODE -ne 0) { throw "Win10 x64 CLI build failed with exit code $LASTEXITCODE" }
  }
} finally {
  $env:RAYON_NUM_THREADS = $previousRayonThreads
}

if ($Check) { return }

function Test-PeX64([string]$Path, [string]$Label) {
  $objdump = Join-Path $MingwBin "objdump.exe"
  $details = (& $objdump -p $Path) -join [Environment]::NewLine
  if ($LASTEXITCODE -ne 0) { throw "PE inspection failed for ${Label}: $Path" }
  if ($details -notmatch 'file format pei-x86-64') {
    throw "$Label must be a 64-bit x86-64 PE: $Path"
  }
  $blocked = @(
    'libwinpthread[-_.0-9a-zA-Z]*\.dll',
    'libgcc_s[-_.0-9a-zA-Z]*\.dll',
    'libstdc\+\+[-_.0-9a-zA-Z]*\.dll'
  ) | Where-Object { $details -match $_ }
  if ($blocked.Count -gt 0) {
    throw "$Label imports MinGW runtime DLLs that are not shipped (release builds must link them statically): $($blocked -join ', ')"
  }
  & (Join-Path $MingwBin "strip.exe") --strip-all $Path
  if ($LASTEXITCODE -ne 0) { throw "strip failed for ${Label}: $Path" }
}

if ($Target -in @("all", "desktop")) {
  $desktopExe = Join-Path $env:CARGO_TARGET_DIR "$target\release\wunder-desktop.exe"
  Require-Path $desktopExe "Win10 x64 desktop executable"
  Test-PeX64 $desktopExe "Win10 x64 desktop"
  $desktopRelease = Join-Path $desktopOut "wunder-desktop-$packageVersion-win10-x64.exe"
  Copy-Item -LiteralPath $desktopExe -Destination $desktopRelease -Force
  Write-Host "Win10 x64 desktop executable: $desktopRelease"
}

if ($Target -in @("all", "cli")) {
  $cliExe = Join-Path $env:CARGO_TARGET_DIR "$target\release\wunder-cli.exe"
  Require-Path $cliExe "Win10 x64 CLI executable"
  Test-PeX64 $cliExe "Win10 x64 CLI"
  $cliRelease = Join-Path $cliOut "wunder-cli-$packageVersion-win10-x64.exe"
  Copy-Item -LiteralPath $cliExe -Destination $cliRelease -Force
  $resourceRoot = Join-Path $cliOut "resources"
  if (Test-Path -LiteralPath $resourceRoot) { Remove-Item -LiteralPath $resourceRoot -Recurse -Force }
  Write-Host "Win10 x64 CLI executable: $cliRelease"
}

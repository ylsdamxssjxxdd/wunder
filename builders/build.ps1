param(
  [Alias("t")][ValidateSet("desktop", "cli")][string]$Target = "",
  [Alias("a")][ValidateSet("linux-arm64", "linux-x64", "win7-x86", "win10-x64")][string]$Arch = "",
  [switch]$All,
  [string]$KylinBuilderRoot = "",
  [string]$Win7BuilderRoot = "",
  [string]$Win10MingwBin = $(if ($env:WUNDER_WIN10_MINGW_BIN) { $env:WUNDER_WIN10_MINGW_BIN } else { "C:\msys64\mingw64\bin" }),
  [string]$Image = "rcho-slint-arm64-ubuntu18:latest",
  [ValidateRange(1, 8)][int]$Jobs = 8,
  [switch]$Check
)

# Public Windows build dispatcher. Linux cross work runs in the kylin-arm
# Docker image; the Win7 x86 target stays on the local win7 offline SDK, which
# covers the full 32-bit Windows range (a Win7-compatible binary also runs on
# Win10/11 x86), so no separate Win32 Docker cross is needed.
$ErrorActionPreference = "Stop"
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
if (-not $KylinBuilderRoot) { $KylinBuilderRoot = if ($env:WUNDER_KYLIN_BUILDER_ROOT) { $env:WUNDER_KYLIN_BUILDER_ROOT } else { Join-Path (Split-Path $repoRoot -Parent) "Rust-builder\kylin-arm" } }
if (-not $Win7BuilderRoot) { $Win7BuilderRoot = if ($env:WUNDER_WIN7_BUILDER_ROOT) { $env:WUNDER_WIN7_BUILDER_ROOT } else { Join-Path (Split-Path $repoRoot -Parent) "Rust-builder\win7" } }
$KylinBuilderRoot = [IO.Path]::GetFullPath($KylinBuilderRoot)
$Win7BuilderRoot = [IO.Path]::GetFullPath($Win7BuilderRoot)

if ($All) {
  if ($Target -or $Arch) { throw "-All selects every distribution; do not combine it with -Target or -Arch." }
} elseif (-not $Target -or -not $Arch) {
  throw "Specify both -t desktop|cli and -a linux-arm64|linux-x64|win7-x86|win10-x64, or use -All."
}

function Invoke-LinuxBuild {
  param(
    [ValidateSet("desktop", "cli")][string]$SelectedTarget,
    [ValidateSet("linux-arm64", "linux-x64")][string]$SelectedArch
  )

  if (-not (Get-Command docker -ErrorAction SilentlyContinue)) {
    throw "docker.exe is required for the Linux/Win32 Docker build dispatcher."
  }
  # Linux desktop builds produce an AppDir directory archive; CLI stays a plain ELF.
  $dockerArgs = @(
    "run", "--rm", "--network", "none", "--platform", "linux/arm64",
    "-e", "WUNDER_IN_DOCKER=1",
    "-e", "WUNDER_REPO_ROOT=/workspace",
    "-e", "WUNDER_BUILDER_ROOT=/builder/kylin-arm",
    "-e", "WUNDER_OFFLINE_ROOT=/builder/kylin-arm/offline",
    "-v", "${repoRoot}:/workspace",
    "-v", "${KylinBuilderRoot}:/builder/kylin-arm:ro"
  )
  $dockerArgs += @(
    "-w", "/workspace",
    $Image,
    "bash", "/workspace/build.sh", "-t", $SelectedTarget, "-a", $SelectedArch, "--native"
  )
  & docker @dockerArgs
  if ($LASTEXITCODE -ne 0) { throw "Docker build failed with exit code $LASTEXITCODE" }
}

function Invoke-Win7Build {
  param([ValidateSet("desktop", "cli")][string]$SelectedTarget)

  $scriptName = switch ($SelectedTarget) {
    "desktop" { "build-win7-offline.ps1"; break }
    "cli" { "build-win7-cli.ps1"; break }
  }
  & (Join-Path $PSScriptRoot $scriptName) -BuilderRoot $Win7BuilderRoot -Jobs $Jobs -Check:$Check
  if ($LASTEXITCODE -ne 0) { throw "Win7 $SelectedTarget build failed with exit code $LASTEXITCODE" }
}

function Invoke-Win10Build {
  param([ValidateSet("desktop", "cli")][string]$SelectedTarget)

  & (Join-Path $PSScriptRoot "build-win10-x64.ps1") `
    -Target $SelectedTarget -MingwBin $Win10MingwBin -Jobs $Jobs -Check:$Check
  if ($LASTEXITCODE -ne 0) { throw "Win10 x64 $SelectedTarget build failed with exit code $LASTEXITCODE" }
}

if ($All) {
  foreach ($selectedArch in @("linux-arm64", "linux-x64")) {
    Invoke-LinuxBuild -SelectedTarget desktop -SelectedArch $selectedArch
    Invoke-LinuxBuild -SelectedTarget cli -SelectedArch $selectedArch
  }
  Invoke-Win7Build -SelectedTarget desktop
  Invoke-Win7Build -SelectedTarget cli
  if (Test-Path (Join-Path $Win10MingwBin "x86_64-w64-mingw32-gcc.exe")) {
    Invoke-Win10Build -SelectedTarget desktop
    Invoke-Win10Build -SelectedTarget cli
  } else {
    Write-Host "[wunder-build] MinGW64 not found at $Win10MingwBin; skipping win10-x64 (use -Win10MingwBin to point at MSYS2 mingw64\bin)"
  }
  return
}

if ($Arch -eq "win7-x86") {
  Invoke-Win7Build -SelectedTarget $Target
} elseif ($Arch -eq "win10-x64") {
  Invoke-Win10Build -SelectedTarget $Target
} else {
  Invoke-LinuxBuild -SelectedTarget $Target -SelectedArch $Arch
}

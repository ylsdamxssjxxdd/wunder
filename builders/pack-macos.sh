#!/usr/bin/env bash
# Assemble the macOS release artifacts from already-built Mach-O binaries.
#
# This entry runs on Linux (cross build) and on macOS (native build); it never
# compiles Rust itself. Outputs, both consumed by the release job:
#   wunder-desktop-<version>-macos-<arch>.tar.gz  (wunder-desktop.app bundle)
#   wunder-cli-<version>-macos-<arch>.tar.gz      (CLI with the bundled config)
set -euo pipefail

repo_root="$(cd -- "$(dirname -- "$0")/.." && pwd -P)"
# shellcheck source=builders/macos-common.sh
. "$repo_root/builders/macos-common.sh"

arch=""
desktop_binary=""
cli_binary=""
supplement_archive=""
output_dir=""

usage() {
  cat <<'EOF'
Usage: build.sh pack-macos [-a macos-arm64|macos-x64] --desktop PATH [--cli PATH]
                           [--supplement PATH] [-o DIR]

  -a, --arch      Defaults to macos-arm64; macos-x64 stays opt-in.
  --desktop PATH  Raw wunder-desktop Mach-O (builders/build-macos-desktop.sh).
  --cli PATH      Raw wunder-cli Mach-O (builders/build-macos-cli.sh); its
                  archive is only produced when this option is present.
  --supplement PATH
                  wunder-supplement-macos-arm64.tar.gz; extracted into
                  wunder-desktop.app/Contents/Resources so the engine finds
                  opt/rg and opt/browser next to the bundled config.
  -o, --output-dir DIR
                  Defaults to target/dist/macos-<arch>.
EOF
}

while (($#)); do
  case "$1" in
    -a|--arch) shift; (($#)) || macos_fail "missing value after --arch"; arch="$1" ;;
    --desktop) shift; (($#)) || macos_fail "missing value after --desktop"; desktop_binary="$1" ;;
    --cli) shift; (($#)) || macos_fail "missing value after --cli"; cli_binary="$1" ;;
    --supplement) shift; (($#)) || macos_fail "missing value after --supplement"; supplement_archive="$1" ;;
    -o|--output-dir) shift; (($#)) || macos_fail "missing value after --output-dir"; output_dir="$1" ;;
    -h|--help) usage; exit 0 ;;
    *) macos_fail "unsupported option: $1" ;;
  esac
  shift
done

case "${arch:-macos-arm64}" in
  macos-x64) mac_arch=x64 ;;
  macos-arm64) mac_arch=arm64 ;;
  *) macos_fail "unsupported architecture: $arch" ;;
esac
output_dir="${output_dir:-$repo_root/target/dist/macos-$mac_arch}"
macos_require_file "$desktop_binary"
macos_check_macho "$desktop_binary" "$mac_arch"
[[ -z "$cli_binary" ]] || macos_check_macho "$cli_binary" "$mac_arch"
if [[ -n "$supplement_archive" ]]; then
  macos_require_file "$supplement_archive"
  [[ "$mac_arch" == arm64 ]] || macos_fail "the macOS supplement is arm64 only; drop --supplement for x64"
fi

version="$(sed -n 's/.*"version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$repo_root/config/app_version.json" | head -n 1)"
[[ "$version" =~ ^[0-9A-Za-z][0-9A-Za-z.+-]*$ ]] || macos_fail "could not read a safe package version"
mkdir -p "$output_dir"

stage_parent="$(mktemp -d "${TMPDIR:-/tmp}/wunder-macos-pack.XXXXXXXX")"
stage_cleanup() {
  local status=$?
  rm -rf -- "$stage_parent"
  if ((status != 0)); then echo "[wunder-pack-macos] failed; no new archive was published" >&2; fi
  exit "$status"
}
trap stage_cleanup EXIT

# GNU tar on the Linux worker keeps the archives reproducible; bsdtar on macOS
# has no --sort, so only the common flags are used there.
tar_gnu=0
if tar --version 2>/dev/null | head -n 1 | grep -q 'GNU tar'; then tar_gnu=1; fi
tar_create() {
  local archive="$1" directory="$2" name="$3"
  if ((tar_gnu)); then
    tar --sort=name --numeric-owner -czf "$archive" -C "$directory" "$name"
  else
    ( cd "$directory" && COPYFILE_DISABLE=1 tar -czf "$archive" "$name" )
  fi
}

# --- desktop .app bundle -----------------------------------------------------
# Layout matches what the engine already looks for: the bundled asset root is
# Contents/Resources (app_dir.parent()/Resources), so config/ and images/ live
# there and the user home stays ~/.wunder.
app="$stage_parent/wunder-desktop.app"
app_contents="$app/Contents"
mkdir -p "$app_contents/MacOS" "$app_contents/Resources/config" "$app_contents/Resources/images"
cp -f "$desktop_binary" "$app_contents/MacOS/wunder-desktop"
chmod 755 "$app_contents/MacOS/wunder-desktop"
printf 'APPL????' > "$app_contents/PkgInfo"

icon_source="$repo_root/images/eva01-head.png"
[[ -f "$icon_source" ]] || icon_source="$repo_root/images/wunder.png"
macos_require_file "$icon_source"
macos_require_command python3
python3 "$repo_root/scripts/generate_macos_icns.py" \
  --input "$icon_source" --output "$app_contents/Resources/wunder.icns"
cp -f "$icon_source" "$app_contents/Resources/images/wunder.png"

macos_require_file "$repo_root/config/wunder-example.yaml"
cp -f "$repo_root/config/wunder-example.yaml" "$app_contents/Resources/config/wunder.yaml"
for resource in prompts skills preset_worker_cards ppt_templates i18n.messages.json fonts.conf matplotlibrc; do
  source_path="$repo_root/config/$resource"
  if [[ -d "$source_path" ]]; then cp -a "$source_path" "$app_contents/Resources/config/"; fi
  if [[ -f "$source_path" ]]; then cp -f "$source_path" "$app_contents/Resources/config/"; fi
done

if [[ -n "$supplement_archive" ]]; then
  # 补充包必须落在 Contents/Resources：引擎把 app_dir.parent()/Resources 当资产根，
  # opt/rg 与 opt/browser 都在这一层被探到；放进 Contents/MacOS 就永远找不到。
  tar -xzf "$supplement_archive" -C "$app_contents/Resources"
  macos_require_file "$app_contents/Resources/wunder-macos-supplement.json"
  rg_binary="$app_contents/Resources/opt/rg/bin/rg"
  browser_binary="$(find "$app_contents/Resources/opt/browser" -type f \
    -path '*Chromium.app/Contents/MacOS/Chromium' -print -quit || true)"
  [[ -x "$rg_binary" ]] || macos_fail "supplement is missing the ripgrep binary"
  [[ -n "$browser_binary" ]] || macos_fail "supplement is missing the Chromium bundle"
  macos_check_macho "$rg_binary" arm64
  macos_check_macho "$browser_binary" arm64
fi

cat > "$app_contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>zh_CN</string>
    <key>CFBundleDisplayName</key>
    <string>wunder 桌面版</string>
    <key>CFBundleExecutable</key>
    <string>wunder-desktop</string>
    <key>CFBundleIconFile</key>
    <string>wunder.icns</string>
    <key>CFBundleIdentifier</key>
    <string>dev.wunder.desktop</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>wunder</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>$version</string>
    <key>CFBundleVersion</key>
    <string>$version</string>
    <key>LSApplicationCategoryType</key>
    <string>public.app-category.productivity</string>
    <key>LSMinimumSystemVersion</key>
    <string>11.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
EOF

# arm64 的 Mach-O 必须带签名才允许执行。Linux 交叉机没有 Apple 签名身份，
# 只能在有 codesign 的宿主（Darwin）上做 ad-hoc 签名；否则打包后在 Mac 上补签。
sign_adhoc() {
  local target="$1"
  command -v codesign >/dev/null 2>&1 || return 1
  codesign --force --sign - "$target" >/dev/null 2>&1 \
    || echo "[wunder-pack-macos] WARN: ad-hoc signing failed: $target" >&2
  return 0
}
signed=0
if sign_adhoc "$app"; then signed=1; fi

desktop_archive="$output_dir/wunder-desktop-$version-macos-$mac_arch.tar.gz"
tar_create "$desktop_archive" "$stage_parent" "wunder-desktop.app"

# --- CLI archive -------------------------------------------------------------
if [[ -n "$cli_binary" ]]; then
  cli_stage="$stage_parent/wunder-cli-$version-macos-$mac_arch"
  mkdir -p "$cli_stage"
  cp -f "$cli_binary" "$cli_stage/wunder-cli"
  chmod 755 "$cli_stage/wunder-cli"
  if sign_adhoc "$cli_stage/wunder-cli"; then signed=1; fi
  # The CLI resolves its bundled assets next to the executable, so the shipped
  # config tree travels with it just like in the desktop bundle.
  mkdir -p "$cli_stage/config"
  cp -f "$repo_root/config/wunder-example.yaml" "$cli_stage/config/wunder.yaml"
  for resource in prompts skills i18n.messages.json fonts.conf matplotlibrc; do
    source_path="$repo_root/config/$resource"
    if [[ -d "$source_path" ]]; then cp -a "$source_path" "$cli_stage/config/"; fi
    if [[ -f "$source_path" ]]; then cp -f "$source_path" "$cli_stage/config/"; fi
  done
  tar_create "$output_dir/wunder-cli-$version-macos-$mac_arch.tar.gz" "$stage_parent" "wunder-cli-$version-macos-$mac_arch"
fi

echo "[wunder-pack-macos] produced: $desktop_archive"
[[ -z "$cli_binary" ]] || echo "[wunder-pack-macos] produced: $output_dir/wunder-cli-$version-macos-$mac_arch.tar.gz"
if ((signed == 0)) && [[ "$mac_arch" == arm64 ]]; then
  echo "[wunder-pack-macos] NOTE: no codesign on this host, the Mach-O files are unsigned." >&2
  echo "[wunder-pack-macos]       arm64 requires a signature; run on a Mac before distributing:" >&2
  echo "[wunder-pack-macos]       codesign --force --sign - wunder-desktop.app && xattr -dr com.apple.quarantine wunder-desktop.app" >&2
fi

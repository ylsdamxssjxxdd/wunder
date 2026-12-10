#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd -- "$(dirname -- "$0")/.." && pwd -P)"
offline_root=""
supplement_prebuilt=""
source_offline=""
profile=""
host_arch=""
archive=""
node_version="24.23.0"
nsis_version="3.08-2"
nsis_common_sha256="a6c50d3fb74656da8ea0c64e4a8ef9a688f9475a19665d56c61c8a87c8521429"

usage() {
  cat <<'EOF'
Usage:
  bash builders/prepare-offline-packaging.sh [--profile kylin-arm|kylin-x86]
    [--offline-root PATH] [--supplement-prebuilt PATH]
    [--source-offline PATH] [--host-arch arm64|amd64] [--archive PATH]

Defaults use ../Rust-builder/<profile>/offline. With --profile kylin-x86,
shared assets and supplement packs default to ../Rust-builder/kylin-arm/offline.

Prepare Linux x64, Linux ARM64 and Win7 x86 supplement packs, native Node and
npm cache, shared Slint assets, plus NSIS and its private userspace runtime.
Run on a networked preparation host; the resulting offline root needs no network.
Extra project packages can be added with:
  OFFLINE_NPM_EXTRA_DEPS="pkg-a@version pkg-b@version"
EOF
}

fail() { echo "[wunder-offline-pack] $*" >&2; exit 2; }

while (($#)); do
  case "$1" in
    --profile)
      shift
      (($#)) || fail "missing value after --profile"
      profile="$1"
      ;;
    --offline-root)
      shift
      (($#)) || fail "missing value after --offline-root"
      offline_root="$1"
      ;;
    --supplement-prebuilt)
      shift
      (($#)) || fail "missing value after --supplement-prebuilt"
      supplement_prebuilt="$1"
      ;;
    --host-arch)
      shift
      (($#)) || fail "missing value after --host-arch"
      host_arch="$1"
      ;;
    --source-offline)
      shift
      (($#)) || fail "missing value after --source-offline"
      source_offline="$1"
      ;;
    --archive)
      shift
      (($#)) || fail "missing value after --archive"
      archive="$1"
      ;;
    -h|--help) usage; exit 0 ;;
    *) fail "unsupported option: $1" ;;
  esac
  shift
done

if [[ -z "$profile" ]]; then
  if [[ -n "$host_arch" ]]; then
    case "$host_arch" in
      arm64) profile=kylin-arm ;;
      amd64) profile=kylin-x86 ;;
    esac
  else
    case "$(uname -m)" in
      aarch64|arm64) profile=kylin-arm ;;
      x86_64|amd64) profile=kylin-x86 ;;
      *) fail "unsupported preparation host: $(uname -m)" ;;
    esac
  fi
fi
case "$profile" in
  kylin-arm) default_host_arch=arm64 ;;
  kylin-x86) default_host_arch=amd64 ;;
  *) fail "--profile must be kylin-arm or kylin-x86" ;;
esac
host_arch="${host_arch:-$default_host_arch}"
offline_root="${offline_root:-$repo_root/../Rust-builder/$profile/offline}"
if [[ -z "$source_offline" && "$profile" == kylin-x86 ]]; then
  candidate="$repo_root/../Rust-builder/kylin-arm/offline"
  [[ ! -d "$candidate" ]] || source_offline="$candidate"
fi
if [[ -z "$supplement_prebuilt" ]]; then
  if [[ -n "$source_offline" ]]; then
    supplement_prebuilt="$source_offline/supplement-prebuilt"
  else
    supplement_prebuilt="$offline_root/supplement-prebuilt"
  fi
fi
case "$host_arch" in
  arm64)
    nsis_arch_sha256="940007bfdf2e65e69c9c3dfa8c5370c15939299c876ad65cd9771a5df2c1524e"
    package_base_url="https://ports.ubuntu.com/ubuntu-ports"
    expected_machine="AArch64"
    expected_uname="aarch64"
    loader="lib/ld-linux-aarch64.so.1"
    lib_dir="lib/aarch64-linux-gnu"
    node_arch="arm64"
    node_sha256="2887a787e600588c0bac69748f8544b5627aff1e6957634225e6f59940297d7b"
    runtime_specs=(
      "60928731631c2ee84b7768c6ab09c6d1c6fc80d3bb92633f3c32e8b22c65fa4d pool/main/g/glibc/libc6_2.35-0ubuntu3.19_arm64.deb"
      "46626e1af6b159061e055f843654ee1f0f1e65fa280331ed47ee76ba1b1f6045 pool/main/g/gcc-12/libgcc-s1_12.3.0-1ubuntu1~22.04.3_arm64.deb"
      "59d244119e6129c7e9c0897491c0e210e925d15881b2dedcf8965ceb4fbf1aa3 pool/main/g/gcc-12/libstdc++6_12.3.0-1ubuntu1~22.04.3_arm64.deb"
      "cfd99d1ca41e710fdd3f68bfdc4d36dd24e14377656764f00b215b89cf6976e8 pool/main/z/zlib/zlib1g_1.2.11.dfsg-2ubuntu9.2_arm64.deb"
    )
    ;;
  amd64)
    nsis_arch_sha256="c36e6be757d7d4686c14cec3d7443746889fd48eced2a0a75f2bfecac3401176"
    package_base_url="https://archive.ubuntu.com/ubuntu"
    expected_machine="Advanced Micro Devices X86-64"
    expected_uname="x86_64"
    loader="lib/x86_64-linux-gnu/ld-linux-x86-64.so.2"
    lib_dir="lib/x86_64-linux-gnu"
    node_arch="x64"
    node_sha256="2fc22187ff0f84142061112bb34fa8e1f5161172f0735b8aa98ba45917fa2369"
    runtime_specs=(
      "9ee418dd0a499842f5b59f9698c49ed7a94e2e10b0ca6110563a6ab7a0f9e44a pool/main/g/glibc/libc6_2.35-0ubuntu3.19_amd64.deb"
      "d383e642d83263147f7b4b69fb92cf1036e5246c6be3accf10b77f986684589a pool/main/g/gcc-12/libgcc-s1_12.3.0-1ubuntu1~22.04.3_amd64.deb"
      "29ef3d289b272704b75141906c8f683db0f2bdb0942061366691333bfb289bdc pool/main/g/gcc-12/libstdc++6_12.3.0-1ubuntu1~22.04.3_amd64.deb"
      "9dc17e51a1be2d9ed63b7b84ef0e4e29c5abe6f1bc62cb03e7181483cce8a2f2 pool/main/z/zlib/zlib1g_1.2.11.dfsg-2ubuntu9.2_amd64.deb"
    )
    ;;
  *) fail "--host-arch must be arm64 or amd64" ;;
esac
nsis_base_url="$package_base_url/pool/universe/n/nsis"

for tool in curl dpkg-deb readelf sha256sum; do
  command -v "$tool" >/dev/null || fail "$tool is required"
done
[[ -d "$supplement_prebuilt" ]] || fail "supplement cache is missing: $supplement_prebuilt"
mkdir -p "$offline_root"
offline_root="$(cd "$offline_root" && pwd -P)"
supplement_prebuilt="$(cd "$supplement_prebuilt" && pwd -P)"
if [[ -n "$source_offline" ]]; then
  command -v rsync >/dev/null || fail "rsync is required with --source-offline"
  source_offline="$(cd "$source_offline" && pwd -P)"
  for name in cargo-vendor-slint slint-patch web-wasm appimage-tools; do
    [[ -d "$source_offline/$name" ]] || fail "source SDK asset is missing: $source_offline/$name"
    mkdir -p "$offline_root/$name"
    rsync -a "$source_offline/$name/" "$offline_root/$name/"
  done
fi

for component in arm64 amd64 win7-ia32; do
  case "$component" in
    arm64) supplement_archive="wunder-supplement-linux-arm64.tar.gz" ;;
    amd64) supplement_archive="wunder-supplement-linux-amd64.tar.gz" ;;
    win7-ia32) supplement_archive="wunder-supplement-win7-ia32-common.zip" ;;
  esac
  source_dir="$supplement_prebuilt/$component"
  [[ -s "$source_dir/$supplement_archive" && -s "$source_dir/$supplement_archive.sha256" ]] \
    || fail "supplement or checksum is missing: $source_dir/$supplement_archive"
  (cd "$source_dir" && sha256sum --check --strict "$supplement_archive.sha256")
  destination_dir="$offline_root/supplement-prebuilt/$component"
  mkdir -p "$destination_dir"
  if [[ "$source_dir" != "$destination_dir" ]]; then
    cp -a "$source_dir/$supplement_archive" "$source_dir/$supplement_archive.sha256" "$destination_dir/"
  fi
done

download_checked() {
  local url="$1" destination="$2" expected="$3"
  [[ -f "$destination" ]] || curl -fsSL --retry 3 -o "$destination" "$url"
  printf '%s  %s\n' "$expected" "$destination" | sha256sum --check --strict
}

nsis_root="$offline_root/tools/nsis"
nsis_binary="$nsis_root/root/usr/bin/makensis"
if [[ ! -x "$nsis_binary" || ! -e "$nsis_root/root/$loader" ]]; then
  packages="$nsis_root/packages"
  staging="$nsis_root/.staging"
  rm -rf "$staging"
  mkdir -p "$packages" "$staging/root"
  common_package="$packages/nsis-common_${nsis_version}_all.deb"
  arch_package="$packages/nsis_${nsis_version}_${host_arch}.deb"
  download_checked "$nsis_base_url/nsis-common_${nsis_version}_all.deb" "$common_package" "$nsis_common_sha256"
  download_checked "$nsis_base_url/nsis_${nsis_version}_${host_arch}.deb" "$arch_package" "$nsis_arch_sha256"
  dpkg-deb -x "$common_package" "$staging/root"
  dpkg-deb -x "$arch_package" "$staging/root"
  for spec in "${runtime_specs[@]}"; do
    read -r expected relative <<< "$spec"
    destination="$packages/$(basename "$relative")"
    download_checked "$package_base_url/$relative" "$destination" "$expected"
    dpkg-deb -x "$destination" "$staging/root"
  done
  rm -rf "$nsis_root/root"
  mv "$staging/root" "$nsis_root/root"
  rm -rf "$staging" "$packages"
fi

machine="$(LC_ALL=C readelf -h "$nsis_binary" | LC_ALL=C awk -F: '/Machine:/{gsub(/^[ \t]+/, "", $2); print $2}')"
[[ "$machine" == "$expected_machine" ]] || fail "NSIS architecture is $machine, expected $expected_machine"
[[ -e "$nsis_root/root/$loader" ]] || fail "private NSIS loader is missing: $nsis_root/root/$loader"
cat > "$nsis_root/makensis" <<EOF
#!/usr/bin/env sh
set -eu
root=\$(CDPATH= cd -- "\$(dirname -- "\$0")" && pwd -P)
export NSISDIR="\$root/root/usr/share/nsis"
export GCONV_PATH="\$root/root/usr/$lib_dir/gconv"
exec "\$root/root/$loader" \\
  --library-path "\$root/root/$lib_dir:\$root/root/usr/$lib_dir" \\
  "\$root/root/usr/bin/makensis" "\$@"
EOF
chmod 755 "$nsis_root/makensis"
printf 'NSIS %s\nhost-arch %s\nprivate-runtime ubuntu-22.04\n' "$nsis_version" "$host_arch" > "$nsis_root/VERSION"
if [[ "$(uname -m)" == "$expected_uname" ]]; then
  "$nsis_root/makensis" -VERSION
  printf '\n'
fi

node_work="$(mktemp -d "$offline_root/.prepare-node.XXXXXXXX")"
trap 'rm -rf -- "$node_work"' EXIT
node_archive="$node_work/node.tar.xz"
node_url="https://nodejs.org/dist/v$node_version/node-v$node_version-linux-$node_arch.tar.xz"
download_checked "$node_url" "$node_archive" "$node_sha256"
tar -xJf "$node_archive" -C "$node_work"
rm -rf "$offline_root/nodejs"
mv "$node_work/node-v$node_version-linux-$node_arch" "$offline_root/nodejs"
printf 'Node.js %s\nhost-arch %s\n' "$node_version" "$node_arch" > "$offline_root/nodejs/VERSION"
node_machine="$(LC_ALL=C readelf -h "$offline_root/nodejs/bin/node" | LC_ALL=C awk -F: '/Machine:/{gsub(/^[ \t]+/, "", $2); print $2}')"
[[ "$node_machine" == "$expected_machine" ]] || fail "Node.js architecture is $node_machine, expected $expected_machine"

npm_cache="$node_work/npm-cache"
mkdir -p "$npm_cache"
if [[ -n "$source_offline" && -f "$source_offline/npm-cache.tar.gz" ]]; then
  tar -xzf "$source_offline/npm-cache.tar.gz" -C "$npm_cache"
elif [[ -f "$offline_root/npm-cache.tar.gz" ]]; then
  tar -xzf "$offline_root/npm-cache.tar.gz" -C "$npm_cache"
fi
export NPM_CONFIG_CACHE="$npm_cache"
if [[ "$(uname -m)" == "$expected_uname" ]]; then
  npm_command=("$offline_root/nodejs/bin/node" "$offline_root/nodejs/lib/node_modules/npm/bin/npm-cli.js")
else
  command -v npm >/dev/null || fail "npm on the preparation host is required for cross-architecture cache preparation"
  npm_command=("$(command -v npm)")
fi
mkdir -p "$node_work/project" "$node_work/verify"
cp "$repo_root/frontend/package.json" "$repo_root/frontend/package-lock.json" "$node_work/project/"
(
  cd "$node_work/project"
  "${npm_command[@]}" install --package-lock=false --ignore-scripts --no-audit --no-fund --os=linux --cpu="$node_arch"
)
extra_packages=()
while IFS= read -r package; do
  [[ -n "$package" && "$package" != \#* ]] && extra_packages+=("$package")
done < "$repo_root/config/npm-offline-packages.txt"
if [[ -n "${OFFLINE_NPM_EXTRA_DEPS:-}" ]]; then
  read -r -a user_packages <<< "$OFFLINE_NPM_EXTRA_DEPS"
  extra_packages+=("${user_packages[@]}")
fi
for package in "${extra_packages[@]}"; do
  rm -rf "$node_work/extra"
  mkdir -p "$node_work/extra"
  printf '%s\n' '{"name":"offline-npm-extra","private":true}' > "$node_work/extra/package.json"
  (
    cd "$node_work/extra"
    "${npm_command[@]}" install --package-lock=false --ignore-scripts --no-audit --no-fund --os=linux --cpu="$node_arch" "$package"
  )
done
cp "$repo_root/config/npm-offline-packages.txt" "$offline_root/npm-packages.txt"

native_packages=(
  "@esbuild/linux-$node_arch"
  "@rollup/rollup-linux-$node_arch-gnu"
  "@rollup/rollup-linux-$node_arch-musl"
  "lightningcss-linux-$node_arch-gnu@1.33.0"
  "@tailwindcss/oxide-linux-$node_arch-gnu@4.3.5"
)
for package in "${native_packages[@]}"; do
  "${npm_command[@]}" cache add "$package"
done
tar -czf "$node_work/npm-cache.tar.gz" -C "$npm_cache" _cacache
mv -f "$node_work/npm-cache.tar.gz" "$offline_root/npm-cache.tar.gz"
cp "$repo_root/frontend/package.json" "$repo_root/frontend/package-lock.json" "$node_work/verify/"
(
  cd "$node_work/verify"
  "${npm_command[@]}" install --offline --package-lock=false --ignore-scripts --no-audit --no-fund --os=linux --cpu="$node_arch"
)
for package in "${extra_packages[@]}"; do
  rm -rf "$node_work/extra-verify"
  mkdir -p "$node_work/extra-verify"
  printf '%s\n' '{"name":"offline-npm-verify","private":true}' > "$node_work/extra-verify/package.json"
  (
    cd "$node_work/extra-verify"
    "${npm_command[@]}" install --offline --package-lock=false --ignore-scripts --no-audit --no-fund --os=linux --cpu="$node_arch" "$package"
  )
done
for native_file in \
  "node_modules/@esbuild/linux-$node_arch/bin/esbuild" \
  "node_modules/@rollup/rollup-linux-$node_arch-gnu/rollup.linux-$node_arch-gnu.node"; do
  [[ -f "$node_work/verify/$native_file" ]] || fail "offline npm cache missed $native_file"
  native_machine="$(LC_ALL=C readelf -h "$node_work/verify/$native_file" | LC_ALL=C awk -F: '/Machine:/{gsub(/^[ \t]+/, "", $2); print $2}')"
  [[ "$native_machine" == "$expected_machine" ]] || fail "$native_file has architecture $native_machine"
done
rm -rf "$node_work"
trap - EXIT

printf 'Offline packaging inputs ready: %s\n' "$offline_root"
printf '  Linux x64:    supplement-prebuilt/amd64/\n'
printf '  Linux ARM64:  supplement-prebuilt/arm64/\n'
printf '  Win7 x86:     supplement-prebuilt/win7-ia32/\n'
printf '  NSIS (%s): tools/nsis/makensis (private runtime)\n' "$host_arch"
printf '  Node.js (%s): nodejs/ + npm-cache.tar.gz\n' "$node_arch"
profile_root="$(dirname "$offline_root")"
if [[ -f "$profile_root/metadata/profile.json" ]]; then
  command -v python3 >/dev/null || fail "python3 is required to index the SDK"
  python3 "$repo_root/builders/index-kylin-x86-sdk.py" "$profile_root"
fi
if [[ -n "$archive" ]]; then
  [[ -f "$profile_root/metadata/profile.json" ]] || fail "--archive requires a complete SDK with metadata/profile.json"
  archive_dir="$(dirname "$archive")"
  mkdir -p "$archive_dir"
  archive="$(cd "$archive_dir" && pwd -P)/$(basename "$archive")"
  temporary="$archive.tmp"
  rm -f "$temporary"
  tar -czf "$temporary" -C "$(dirname "$profile_root")" "$(basename "$profile_root")"
  mv "$temporary" "$archive"
  (cd "$(dirname "$archive")" && sha256sum "$(basename "$archive")" > "$(basename "$archive").sha256")
  printf '  Archive: %s\n' "$archive"
fi

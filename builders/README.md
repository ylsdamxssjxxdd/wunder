# Desktop and CLI builders

本目录集中放置桌面 Slint 与 CLI 的离线发布、交叉编译和分发门禁脚本。仓库根目录只保留两个公开入口：Linux 使用 `build.sh`，Windows 使用 `build.bat`。`crates/wunder-desktop/frontend/scripts/` 只保留原生联调与启动回归。

公开入口统一以程序目标和分发架构选择构建，并按宿主自动选择离线 SDK：ARM64 Linux 使用 `Rust-builder/kylin-arm`，x86_64 Linux 使用 `Rust-builder/kylin-x86`（准备方法见“kylin-x86”章节）。推荐使用简拼 `-t`/`-a`，`-target`/`-arch`/`--target`/`--arch` 写法等价：

```bash
# 两种 Linux 宿主都可直接执行；x86_64 上 linux-x64 原生构建，
# linux-arm64 与 win7-x86 由该 SDK 的交叉工具链构建。
bash build.sh -t desktop -a linux-x64
bash build.sh -t cli -a linux-x64
bash build.sh -t desktop -a linux-arm64
bash build.sh -t cli -a linux-arm64
bash build.sh -t desktop -a win7-x86
bash build.sh -t cli -a win7-x86
bash build.sh -t desktop -a win10-x64
bash build.sh -t cli -a win10-x64

# Linux Desktop（arm64 与 x64）产出裸 ELF 和同目录的 AppDir 目录归档
# （wunder-desktop-<ver>-linux-<arch>.tar.gz），.run 安装包与便携包都从该归档
# 解压安装，目标机无需 FUSE/libfuse2；CLI 永远是普通 ELF。

# 构建当前 Linux 主机可发布的全部程序：三个架构 × Desktop/CLI。
bash build.sh -all

# 打出免安装便携包（单文件，首次启动自解压到 ~/.wunder，无需 FUSE）。
bash build.sh portable -a linux-x64
```

`--docker` 固定使用 ARM64 Ubuntu 18.04 构建镜像并读取 `Rust-builder/kylin-arm`，与宿主架构无关；ARM64 宿主的默认 `--native` 走 kylin-arm，x86_64 宿主走 kylin-x86。

## macOS（桌面 .app 与 CLI）

macOS 走同一套构建入口，宿主分两种：Darwin 上用 Xcode 命令行工具原生编译，Linux 上用套件预制的
`macos-cross`（osxcross + MacOSX*.sdk + darwin std）交叉产出 Mach-O，CI 不需要 Mac 在环。

```bash
# Darwin 原生：先 rustup target add x86_64-apple-darwin / aarch64-apple-darwin
bash build.sh -t desktop -a macos-arm64
bash build.sh -t cli -a macos-arm64

# Linux 交叉：读 $WUNDER_OFFLINE_ROOT/macos-cross（准备方法见 packaging/gitea/README.md）
bash build.sh -t desktop -a macos-x64
bash build.sh -t cli -a macos-x64

# 组包：只包装已编译好的二进制，不再编译
bash build.sh pack-macos -a macos-arm64 \
  --desktop target/slint/dist/macos-arm64/wunder-desktop-<ver>-macos-arm64 \
  --cli target/cli/dist/macos-arm64/wunder-cli-<ver>-macos-arm64
```

- 桌面产物 `wunder-desktop-<版本>-macos-<x64|arm64>.tar.gz` 解出的是 `wunder-desktop.app`：
  `Contents/MacOS/wunder-desktop` 为可执行文件，`Contents/Resources/{config,images,wunder.icns}` 是
  引擎按 `app_dir.parent()/Resources` 期望的资产根，用户数据仍落 `~/.wunder`。
- `Info.plist` 的 `CFBundleIdentifier` 固定 `dev.wunder.desktop`，`LSMinimumSystemVersion` 与
  `MACOSX_DEPLOYMENT_TARGET` 都是 11.0（`WUNDER_MACOSX_DEPLOYMENT_TARGET` 可覆盖）。
- 图标由 `scripts/generate_macos_icns.py` 把 `images/eva01-head.png` 原样包成 icns，不引入图像库。
- 命令行产物 `wunder-cli-<版本>-macos-<arch>.tar.gz` 内含 `wunder-cli` 与它旁边的 `config/`，
  CLI 按可执行文件所在目录解析资产。
- 默认只出 arm64：`build.sh -all` 与 Gitea 任务只构建 `macos-arm64`，Intel 版要显式 `-a macos-x64`；
  GitHub 夜间任务则同时构建 `macos-arm64` 与 `macos-x64`（`macos-15` 与 `macos-15-intel` 原生 runner）。
- macOS 补充包由 `packaging/macos/scripts/build_macos_supplement.py` 生成
  `wunder-supplement-macos-arm64.tar.gz`：内含 Playwright Chromium 与 ripgrep 两个 arm64 Mach-O，
  落到 `opt/browser/chromium-<rev>/chrome-mac/Chromium.app`、`opt/rg/bin/rg` 和
  `wunder-macos-supplement.json`，下载项与 SHA256 都在 `packaging/macos/scripts/macos-supplement-manifest.json`。
  该脚本只做下载、解包与 Mach-O 头校验，Linux worker 也能跑。
  组包时 `pack-macos --supplement <tar.gz>` 把它解到 `Contents/Resources`，引擎在 `.app` 里就从这一层
  找 `opt/`（`app_dir.parent()/Resources`）。x64 没有补充包，Chromium 与 ripgrep 都只有 arm64 版本。
- 签名：Darwin 上组包时会用 `codesign --sign -` 做 ad-hoc 签名；Linux 交叉机没有签名身份，arm64 产物
  未签名（Apple Silicon 要求至少有签名），发布前需在 Mac 上补
  `codesign --force --sign - wunder-desktop.app`。两种来源都未做公证，首次打开需
  `xattr -dr com.apple.quarantine wunder-desktop.app`，或右键“打开”一次放行。

Windows 使用同一套目标/架构名称。Windows 上的 Linux 目标通过 Docker 使用 `kylin-arm`；`win7-x86` 在 Windows 上通过 `win7` SDK 本地构建，Linux 宿主用 `build.sh` 交叉生成（ARM64 与 x86_64 均可，Desktop 与 CLI 同一 `i686-win7-windows-gnu` 目标，build-std 方式）。`win10-x64` 是标准 Tier 1 `x86_64-pc-windows-msvc`：Windows 上用 `build-win10-x64.ps1`（Visual Studio Developer PowerShell，普通 MSVC 工具链），Linux x86_64 宿主用 `build.sh` / `cargo-xwin`（Gitea 任务镜像已内置 LLVM 18、cargo-xwin 与 MSVC CRT/SDK 缓存；build-std 仅因离线 SDK 不带目标 std）。旧的 `win32-x86` 名称已并入 `win7-x86`（Win7 兼容构建覆盖全部 32 位 Windows 场景）：

```bat
build.bat -t desktop -a win7-x86
build.bat -t cli -a linux-x64
build.bat -t desktop -a win10-x64
build.bat -All
```

Windows 本机 `win10-x64` 需要在 Visual Studio Developer PowerShell / cmd 中运行（`cl.exe`、`link.exe`、`rc.exe`、`cvtres.exe`、`dumpbin.exe` 都在 PATH）；普通终端会直接报缺 MSVC 工具链。

## 打包安装器（pack）

Linux 的 `pack` 默认依次构建 Desktop、CLI 并组包，一条命令完成整个流程：

```bash
bash build.sh pack -a linux-x64
bash build.sh pack -a linux-arm     # 等价于 linux-arm64
bash build.sh pack -a win7          # 等价于 win7-x86
```

已有构建产物时传 `--no-build` 跳过编译；CI 使用这个模式，避免重复构建。`--core-only` 排除补充组件，`--supplement` 可覆盖默认补充包路径。

Windows 本机仍使用 PowerShell 入口：

```bat
build.bat pack -a win7-x86
build.bat pack -a win10-x64
build.bat pack -a linux-x64
build.bat pack -a linux-arm64
```

Windows 安装包使用 NSIS 3，按 `WUNDER_MAKENSIS`、`WUNDER_OFFLINE_ROOT/tools/nsis/makensis`、PATH 的顺序查找编译器；也可以用 `-Makensis` 覆盖。Linux x86_64/ARM64 直接运行原生 `makensis`，不依赖 Wine/QEMU；Windows 与 Linux 共用 `packaging/windows/scripts/build_windows_installer.py`。SDK 根目录可用 `WUNDER_OFFLINE_ROOT` 或 `WUNDER_BUILDER_ROOT` 覆盖。

Linux 免安装便携包由 `build.sh portable` 生成：`packaging/linux/portable/portable-header.sh` 是 POSIX shell 启动器，`builders/pack-portable.sh` 把渲染后的启动器与 AppDir 目录归档直接拼成 `wunder-desktop-<ver>-linux-<x64|arm64>.portable`。首次启动解压到 `<home>/app/desktop` 并写入 `.wunder-home`，之后按 `.portable-version` 跳过解压；布局与 `.run` 的安装结果完全一致，两者可互相替换且不会动用户数据。它不需要 FUSE、`libfuse2`、AppImage runtime 或 root 权限，是现代 Linux 上"下载即跑"的推荐形态。

Linux 安装包是单文件自解压 `.run`，由 Python 3.6+ 组装，不需要 Docker 或 Rust 工具链，也不访问网络。Windows 上组包时优先复用 SDK 的 `Rust-builder/win7/offline/tools/python/python.exe`（Python 3.8.10 embeddable），因此宿主机未安装 Python 也能离线生成 `.run`；Linux 宿主使用系统 `python3`。

输入默认从构建产物目录查找：

- 桌面版：`target/frontend-slint/dist/win7-x86/wunder-desktop-<ver>-win7-x86.exe`、`target/frontend-slint/dist/win10-x64/wunder-desktop-<ver>-win10-x64.exe`；Linux 优先使用 `target/slint/dist/linux-<arch>/wunder-desktop-<ver>-linux-<arch>.tar.gz`（AppDir 目录归档，安装时解压，无需 FUSE）
- 命令行：`target/cli/dist/<target>/wunder-cli-<ver>-<target>[.exe]`
- 补充包：优先查 `dist/<target>/`、`target/installer/payload/<target>/`、各补充包构建目录；未命中时读 `$WUNDER_OFFLINE_ROOT/supplement-prebuilt/<架构>/`。也可以用 `-Supplement`/`--supplement` 显式指定。Windows 的补充包参数同样接受已解开的目录（其下直接有 `opt/<component>` 和 `wunder-<target>-supplement.json`）。

`pack` 会校验版本、PE/ELF 架构和补充包的 `opt/<component>` 结构，输出到 `target/installer/dist/<target>/`，并生成 `.sha256` 与 `.manifest.json`。`-CoreOnly` 只生成不含补充组件的安装器，便于快速验证。

### Linux x64/ARM64 与 Win7 离线组包

联网准备机上，用已有 Gitea 补充包缓存与统一 profile 生成离线内容：

```bash
bash builders/prepare-offline-packaging.sh --profile kylin-arm
```

脚本默认使用仓库同级的 `Rust-builder/kylin-arm/offline`，也可用 `--offline-root` 和 `--supplement-prebuilt` 指定其他位置。它会校验并复制 Linux x64、Linux ARM64、Win7 x86 三份补充包及 `.sha256`，准备对应宿主架构的 Node/npm 缓存、NSIS 3.08 与私有用户态运行库（glibc、libstdc++、libgcc、zlib、gconv）。Windows 组包器自动使用其中的 `tools/nsis/makensis`，无需在离线服务器安装 NSIS，也不依赖宿主 glibc/libstdc++ 版本。`--host-arch` 仅用于跨架构准备，指执行组包的服务器架构，不是安装包目标架构。

服务器设置 SDK 路径后，一条命令即可完成 Desktop、CLI 构建与组包：

```bash
export WUNDER_OFFLINE_ROOT=/path/to/Rust-builder/kylin-arm/offline

bash build.sh pack -a linux-x64
bash build.sh pack -a linux-arm
bash build.sh pack -a win7
```

如果 Desktop/CLI 已编译，只想重新组包，在命令后加 `--no-build`。需要分步执行时仍可先运行 `build.sh -t desktop|cli -a <目标>`，再调用 `pack --no-build`；Win7 底层组包入口仍是 `packaging/windows/scripts/build_windows_installer.py`。

Linux 两条 `pack` 和 Win7 的 Python 入口都会自动读取离线缓存补充包；产物分别位于 `target/installer/dist/linux-x64/`、`linux-arm64/`、`win7-x86/`。Win7 不需要 Wine/QEMU，Linux `.run` 不需要 NSIS。

安装器默认目录为 `%USERPROFILE%\.wunder`（Windows）或 `~/.wunder`（Linux）；Windows 安装向导可改到任意可写目录，Linux 用 `--home=PATH` 指定（交互模式只有一屏组件选择，回车即开始安装）。安装根会写入 `.wunder-home` 标记，桌面版和命令行在启动最早期把 `WUNDER_HOME` 指向该根，因此配置、会话、工作区、日志、数据库和 `opt/` 补充组件都会跟着迁移；显式设置的非空 `WUNDER_HOME` 仍然优先。补充组件默认全选；Windows 组件页把主程序和运行环境分组、用两列列出工具大小，并汇总已选内容的安装后体积。Windows 同架构升级默认按内容指纹跳过未变化的组件；勾选“修复安装”或加 `/REPAIR` 可强制重装所选组件。需要重装的补充组件会清空并替换 `opt/<component>`。安装阶段耗时见安装根的 `logs/installer-timing.log`。

## CI 发布

`.github/workflows/desktop-nightly.yml` 在每次分支推送时构建多套桌面版和命令行，并从隐藏草稿 `supplement` release 下载对应补充包，再用 `builders/pack.ps1` / `builders/pack.sh` 组装安装包。`nightly` release 只发布可直接分发的东西：Win7 x86 setup、Win10 x64 setup、Linux x64/arm64 的 `.run`、Android arm64 APK，以及 macOS arm64/x64 的桌面 `.app` 与命令行归档（arm64 `.app` 内已含 Chromium 与 ripgrep 补充包，x64 版不含 Chromium、使用系统 Chrome）；裸桌面程序、`.portable` 和补充包都不作为公开资产。打包前会等待同一提交触发的 Desktop Supplements 运行完成，避免旧补充包被打进安装包。macOS 补充包缺位时不会阻塞夜间构建，只打印警告并出不含 `opt/` 的 `.app`。

草稿 Release 只对具备 push 权限的 token 可见；工作流已声明 `contents: write`，`GITHUB_TOKEN` 因此可以直接发布和下载补充包/Android runtime 草稿，不需要额外 PAT。`RELEASE_TOKEN` Secret 不再使用。

同一工作流还包含 `build-android-arm64` 任务：在 ubuntu-latest 上安装 JDK 17、SDK 36、NDK 30.0.16248370 与 Gradle 8.13，从隐藏草稿 `android-runtime` release 下载 APK 内嵌的运行时资产（rootfs、common 离线工具包、proot/busybox 库），随后走 `builders/build-android-arm64.sh` 在线构建 arm64 debug APK。APK 与安装包一起上传到 `nightly` release。

运行时资产不入库，由 `packaging/android/pack-runtime.sh` 从已 stage 的应用源码树打包并上传（rootfs 与 proot 库来自 `builders/stage-android-ubuntu.sh` 的参考实现，common 包来自 `builders/build-android-ubuntu-pack.sh`）：

```bash
packaging/android/pack-runtime.sh            # 生成 target/android/runtime/
packaging/android/pack-runtime.sh --publish  # 并上传到隐藏草稿 android-runtime release
```

APK 使用仓库内 `packaging/android/debug.keystore`（标准调试密钥，store 口令 `android`、别名 `androiddebugkey`），与本地及 Gitea 离线套件构建共用同一签名，各渠道的 APK 可互相覆盖安装。

CI 使用的构建入口：

- Windows：`builders/build-win7-cli.ps1 -Toolchain <rustup工具链> -MingwBin <mingw32/bin> -HostMingwBin <mingw64/bin> -OutputDirectory <目录>`；不传 `-Toolchain` 时仍使用相邻离线 SDK。Win10 x64 用 `builders/build-win10-x64.ps1 -Toolchain <rustup工具链> -Target all|desktop|cli`，在 Visual Studio Developer PowerShell 里走标准 `x86_64-pc-windows-msvc`、静态 CRT，不需要 build-std。
- Linux：`builders/build-linux-cli-native.sh`，在 `packaging/docker/Dockerfile.ubuntu18-desktop` 容器内原生构建 x64 或交叉构建 arm64；输出到 `target/cli/dist/linux-<arch>/`，可用 `WUNDER_CLI_OUTPUT_DIR` 覆盖。
- macOS：`build-macos` 任务跑在原生 runner 上（`macos-15-intel` 出 x64、`macos-15` 出 arm64），只需 `rustup target add`，不需要 osxcross 与 SDK 预制；先 `builders/build-macos-desktop.sh -a <arch>` 与 `builders/build-macos-cli.sh -a <arch>` 出裸 Mach-O，再 `build.sh pack-macos` 组归档并 `packaging/gitea/ci/verify.py release-assets macos-<arch>` 校验。runner 自带 `codesign`，arm64 产物在其中完成 ad-hoc 签名。

`-all` 为完整发布构建 Linux ARM64、Linux x64、Win7 x86 与 Win10 x64 的 Desktop/CLI（Win10 仅在 x86_64 宿主且 MSVC 工具链或 `cargo-xwin`/`clang-cl` 就绪时执行）；Linux Desktop 产物为 AppDir 目录归档，`.run` 与 `-portable` 都从它解压，目标机不需要 FUSE；CLI 在所有目标都只产生普通 ELF/EXE。Windows 的 `-All` 默认分别使用相邻的 `Rust-builder/kylin-arm` 和 `Rust-builder/win7`；如需覆盖，使用 `-KylinBuilderRoot` 与 `-Win7BuilderRoot`，不要把两套 SDK 指到同一目录。

ARM64 原生 Linux 构建通过 `builders/offline-rust-toolchain.sh` 自动选择 SDK 中不低于 1.92 的最高稳定版工具链：只有 1.92 时用 1.92，存在 1.95 时优先 1.95。可用 `WUNDER_RUST_TOOLCHAIN=1.92.0`、完整工具链目录名或绝对路径显式覆盖；Win7 与 x86_64 交叉构建仍使用各自的 nightly 路径。

底层实现包括 `build-linux-*-*.sh`、`build-cli-*.sh`、`build-win7-*.ps1`、`build-win7-arm64-offline.sh`、`build-cli-win7-arm64-offline.sh`、`build-win10-x64.ps1`、`build-win10-x64-offline.sh`、`build-cli-win10-x64-offline.sh` 和链接器辅助脚本。其中 `build-linux-desktop-native.sh` 是 CI 专用入口：在已预装 Ubuntu 18.04 工具链的容器内在线原生构建并打包 AppDir 归档，不依赖 kylin-arm 离线 SDK，打包语义与 `build-linux-arm64-desktop.sh` 保持同步。Win7 Windows 本机构建固定使用相邻的 `Rust-builder/win7/offline`；Linux ARM64 开发机与 Windows Docker 的 Linux 交叉构建固定使用相邻的 `Rust-builder/kylin-arm/offline`（Win7 交叉使用其中的 `nightly-2026-03-14-aarch64-unknown-linux-gnu` 工具链 + rust-src，-Z build-std 重编 std，MinGW 链接与导入库由 `mingw-i686-windows-gnu` 提供，sdk-version 戳接受 wunder/rcho 两种印记）。Linux 可通过 `WUNDER_BUILDER_ROOT` 覆盖 kylin-arm 根目录；Windows 分别通过 `-KylinBuilderRoot`、`-Win7BuilderRoot` 覆盖两套 SDK。脚本不探测或回退到旧 SDK 目录。

`prepare-linux-x64-runtime-sysroot.sh` 是 `kylin-arm` 的一次性维护脚本，用于补齐 Linux x64 Desktop 的 X11、XTest 与 ALSA 运行库。它不是日常构建步骤，必须在 **x86_64 Ubuntu 18.04** 环境执行，且只能将 SDK 挂载为可写；脚本固定使用 Ubuntu Bionic 归档源，下载完成后会把校验清单写入 SDK。常规 `build.sh`、`build.bat` 构建始终离线，不会调用它。例如：

```bash
docker run --rm --network host \
  -v /path/to/kylin-arm:/builder/kylin-arm \
  -v /path/to/wunder:/workspace:ro \
  -w /workspace ubuntu:18.04 \
  env WUNDER_BUILDER_ROOT=/builder/kylin-arm \
  bash builders/prepare-linux-x64-runtime-sysroot.sh
```

### kylin-x86：x86_64 主机原生离线 SDK

没有 `kylin-arm` 源 SDK 时，可在 x86_64 主机上从零准备等价的 `Rust-builder/kylin-x86`，全部钉在 Ubuntu 18.04（glibc 2.27）：

```bash
# 1. 构建离线构建镜像（bionic + gcc-7/aarch64 交叉链/i686 mingw + 双 Rust 工具链）。
#    rustup 走 USTC rust-static 镜像（pinned nightly 只有它还镜像）。
docker build --platform linux/amd64 \
  -f packaging/docker/Dockerfile.rust-builder-kylin-x86 \
  -t wunder-rust-builder-kylin-x86:ubuntu18 .

# 2. 生成 x64/arm64 sysroot（bionic 运行库闭包 + 开发头文件，含 deb 缓存）。
docker run --rm --network host --platform linux/amd64 \
  -v /path/to/wunder:/workspace:ro -v /path/to/Rust-builder/kylin-x86:/output \
  -w /workspace ubuntu:18.04 \
  env WUNDER_OFFLINE_ROOT=/output/offline \
  bash builders/prepare-kylin-x86-sysroots.sh

# 3. 从镜像导出工具链、host tools 与元数据。
docker run --rm --network none --platform linux/amd64 --entrypoint bash \
  -e OUTPUT_PROFILE=/output -v /path/to/Rust-builder/kylin-x86:/output \
  -v /path/to/wunder/builders:/scripts:ro \
  wunder-rust-builder-kylin-x86:ubuntu18 /scripts/export-kylin-x86-sdk.sh

# 4. cargo vendor（主 workspace + crates/wunder-desktop/frontend + rust-src 的 std 依赖三者并集；
#    cargo vendor 会清空目标目录，必须各自 vendor 到临时目录后合并）。
# 6. docker image save 到 offline/archives/builder-amd64-ubuntu18.docker.tar，
#    再跑 check-kylin-x86-sdk.sh 门禁与 index-kylin-x86-sdk.py 索引。
```

SDK 就绪后，x86_64 主机直接用根入口构建全部目标（无需 Docker）：

```bash
WUNDER_BUILD_JOBS=$(nproc) bash build.sh -t desktop -a linux-x64   # 原生桌面归档
WUNDER_BUILD_JOBS=$(nproc) bash build.sh -t cli     -a linux-x64   # 原生 ELF
WUNDER_BUILD_JOBS=$(nproc) bash build.sh -t desktop -a linux-arm64   # 交叉桌面归档
WUNDER_BUILD_JOBS=$(nproc) bash build.sh -t cli     -a linux-arm64   # 交叉 ELF
WUNDER_BUILD_JOBS=$(nproc) bash build.sh -t desktop -a win7-x86      # 交叉 PE
WUNDER_BUILD_JOBS=$(nproc) bash build.sh -t cli     -a win7-x86      # 交叉 PE
```

ARM64 交叉使用 `offline/host-tools-amd64/root` 中 x86_64 宿主的 aarch64 gcc-7 与 binutils（缺失时由 `prepare-x86-arm64-cross.sh` 从 `offline/archives/host-tools-amd64-ubuntu18.tar` 按需解包），目标用户的库来自 `linux-arm64-ubuntu18` sysroot；无需宿主机安装交叉编译器。

注意：离线脚本通过 `--config 'source.crates-io.replace-with="vendored-sources"'` 传
入 vendor 替换，因为 cargo ≥1.96 解析配置主目录依据 passwd 而非 `HOME`/`CARGO_HOME`，
开发者全局 `~/.cargo/config.toml`（镜像源等）会压过写入 cargo-home 的配置文件。

Win7 x86 与 Win10 x64 同样可以在 x86_64 主机离线交叉构建（桌面版与命令行，根入口见上）：

```bash
WUNDER_OFFLINE_ROOT=/path/to/Rust-builder/kylin-x86/offline \
WUNDER_BUILD_JOBS=$(nproc) bash builders/build-win7-x86-offline.sh
WUNDER_OFFLINE_ROOT=/path/to/Rust-builder/kylin-x86/offline \
WUNDER_BUILD_JOBS=$(nproc) bash builders/build-cli-win7-x86-offline.sh

WUNDER_OFFLINE_ROOT=/path/to/Rust-builder/kylin-x86/offline \
WUNDER_BUILD_JOBS=$(nproc) bash builders/build-win10-x64-offline.sh
WUNDER_OFFLINE_ROOT=/path/to/Rust-builder/kylin-x86/offline \
WUNDER_BUILD_JOBS=$(nproc) bash builders/build-cli-win10-x64-offline.sh
```

这条链路依赖 `offline/mingw-i686-windows-gnu/` 的 portable MinGW：bionic 的
`i686-w64-mingw32-gcc` 是 SJLJ 展开，而 Rust 的 `i686-windows-gnu` std 需要 DW2 的
`_Unwind_Resume`，所以 rust-target/lib 里放 mingw-builds 7.3.0 posix-dwarf 的
`libgcc_eh.a`/`libgcc.a`，`portable-bin` 用重定位包装器（`-B` 前缀 + 捆绑
libisl/libmpc/libmpfr/libgmp）剔除 `-lgcc_eh/-lgcc` 后追加 DW2 存档和
`-Wl,-Bstatic -lwinpthread -Wl,-Bdynamic`——**winpthread 必须静态**：portable 包是 7.3-**posix** 线程模型，裸 `-lwinpthread` 会解析到 `libwinpthread.dll.a`，产物因此在 Win7 上报「缺少 libwinpthread-1.dll」（开发机用的 winlibs 是 win32 线程模型，没有这个依赖，所以只有离线交叉的产物会中招）。`libsynchronization.a` 是空存档：winapi 0.3.9 的 synchapi 特性在
GNU 目标会请求它，Win7 下相关符号由 kernel32 提供，空存档即可通过链接且不引入
`api-ms-win-*` 导入。产物仍需通过 PE 导入表门禁。

Win10 x64 交叉不依赖 MinGW：任务镜像安装 LLVM 18（`clang-cl`/`lld-link`/`llvm-rc`/`llvm-cvtres`/`llvm-objdump`）与固定版本 `cargo-xwin`，并在镜像构建期用 `cargo xwin cache xwin --xwin-arch x86_64 --xwin-version 17` 预缓存 MSVC CRT + Windows SDK；SDK 仍只提供 nightly 的 rust-src 与 vendored crates。离线构建时 `XWIN_CACHE_DIR` 指向镜像内的 `/opt/xwin-cache`，全程不访问网络；直接在宿主跑这两个脚本时，需在宿主装同版本 cargo-xwin、LLVM 18，并让 `XWIN_CACHE_DIR` 指向已缓存的 CRT/SDK。产物是标准 `x86_64-pc-windows-msvc`，静态 CRT，仍需过 PE x64、Windows 10 清单和运行时 DLL 导入门禁。准备完成后，`linux-amd64-ubuntu18/root` 仍须包含 `libX11.so.6`、`libXtst.so.6`、`libasound.so.2`、`libasound.so`、`libxcb.so.1`、`libxcb-xkb.so.1`、`libxkbcommon.so.0` 和 `libxkbcommon-x11.so.0`；其中 `libasound.so` 只用于交叉链接，打包脚本验证其余运行库。

`prepare-linux-arm64-runtime-sysroot.sh` 是 arm64 侧的同类一次性维护脚本，把 bionic arm64 的 X11/XCB/XKB/ALSA 运行库闭包和 `squashfs-tools`（含压缩依赖）装进 `linux-arm64-ubuntu18/root`；必须在 **aarch64 Ubuntu 18.04** 环境（如 `rcho-slint-arm64-ubuntu18` 镜像）执行并将 SDK 挂载为可写。准备完成后，ARM64 Desktop 构建的运行库和 `mksquashfs` 都可完全来自 SDK，不再要求主机安装这些包。

GitHub Actions 的 ARM64 Desktop 发布使用 `build-linux-arm64-cross-desktop.sh`：在 amd64 Ubuntu 18.04 容器中调用 `aarch64-linux-gnu-gcc`、Rust `aarch64-unknown-linux-gnu` target 和 ARM64 多架构 sysroot，编译与 AppDir 归档均不经过 QEMU。需要启动验证时再单独加入轻量 QEMU smoke test；这样不会把数小时的 Rust 编译放进模拟器。

Linux ARM64 Desktop 的 X11/XCB 运行库默认取自建机 `ldconfig`；当 ARM 主机缺少这些库（典型如 `libxkbcommon-x11.so.0`）时，`build-linux-arm64-desktop.sh` 会按库逐一优先改用 kylin-arm SDK 的 `offline/linux-arm64-ubuntu18/root/usr/lib/aarch64-linux-gnu` 或 `offline/runtime-libs/aarch64-linux-gnu`，其余库仍回退到 ldconfig，也可用 `WUNDER_SLINT_RUNTIME_LIB_DIR=/path/to/libs` 显式指定整个目录。从目录取用的库会校验 AArch64 ELF，防止误指其它架构的库目录。

glibc 始终使用目标系统自带版本，不得进入 AppDir。原生 ARM64 与 CI 原生构建按库文件名过滤 `ldd` 结果，兼容 `/lib`、`/lib64`、`/usr/lib` 及多架构目录；归档发布前还会扫描 `usr/lib`，发现 libc、libm、libpthread、动态加载器等 glibc 组件立即失败。测试入口为 `python3 -m unittest tests.test_linux_desktop_runtime_libraries`。

ARM64 开发 sysroot 首次准备使用 `bash builders/prepare-linux-arm64-devel-sysroot.sh`。如果构建提示 `absolute libgcc_s.so link`、`dangling libgcc_s.so link` 或 `cannot find -lgcc_s`，可在 ARM64 Docker 容器中执行 `bash builders/prepare-linux-arm64-devel-sysroot.sh --repair`；它只修复已有 `Rust-builder/kylin-arm/offline/linux-arm64-ubuntu18/root` 内的软链接，不重新下载 SDK。

### kylin-arm / kylin-x86：统一离线包布局

两套完整 SDK 固定放在仓库同级的 `Rust-builder/kylin-arm` 与 `Rust-builder/kylin-x86`，不再使用 `kylin-arm64` 作为交付目录名。两者共享依赖源码、Slint 补丁、WebAssembly 与三份安装补充包，但 Rust/GCC/Node/NSIS 始终保留各自的原生宿主架构：

```text
Rust-builder/<kylin-arm|kylin-x86>/
  offline/
    rust/toolchains/          # 对应宿主架构的 Rust 工具链
    cargo-vendor-slint/       # 当前三个锁文件的完整依赖并集
    slint-patch/、web-wasm/
    linux-*-ubuntu18/、mingw-i686-windows-gnu/
    nodejs/                   # Node 24.23.0，ARM64 或 x86_64 原生二进制
    npm-cache.tar.gz          # 完整前端依赖 + 对应架构原生可选包
    supplement-prebuilt/      # amd64、arm64、win7-ia32 三份补充包及校验和
    tools/nsis/               # 原生 NSIS 3.08 + 私有 glibc/libstdc++/zlib/gconv
  metadata/profile.json
  manifest.json、SHA256SUMS
```

在有网的准备机上更新完整包。先让 `kylin-arm/offline` 保存完整 ARM SDK 与 Gitea 补充包缓存，然后执行：

```bash
# ARM SDK：补齐共享资产、ARM64 Node/npm、补充包和 ARM64 NSIS。
bash builders/prepare-offline-packaging.sh \
  --profile kylin-arm \
  --archive /path/to/Rust-builder-kylin-arm.tar.gz

# x86 SDK：默认从同级 kylin-arm/offline 同步共享资产与补充包，再准备 x86_64 原生工具。
bash builders/prepare-offline-packaging.sh \
  --profile kylin-x86 \
  --archive /path/to/Rust-builder-kylin-x86.tar.gz
```

脚本自动选择仓库同级的 `Rust-builder/<profile>/offline`，可用 `--offline-root`、`--source-offline`、`--supplement-prebuilt` 覆盖。它按当前前端依赖准备完整 npm 缓存，补 `@esbuild/linux-*`、`@rollup/rollup-linux-*-{gnu,musl}`、`lightningcss-linux-*-gnu` 与 `@tailwindcss/oxide-linux-*-gnu`，并执行离线安装和 ELF 架构验证。

多项目依赖固定在 `config/npm-offline-packages.txt`：包含 React/Vue/Svelte、Vite 7/8、TypeScript 5/7、Tailwind、PostCSS、Sass、ESLint/Prettier、Vitest/Playwright、Three、Remotion、Axios/Lodash/Day.js/Zod 及其完整依赖闭包。准备脚本会逐项执行联网预取和离线安装验证；项目有额外依赖时，可用 `OFFLINE_NPM_EXTRA_DEPS="pkg-a@版本 pkg-b@版本"` 追加，不必修改脚本。跨架构准备时使用准备机的 npm 操作缓存，交付的 Node 与原生依赖仍属于目标架构。

x86_64 准备机若要从 Docker 重建基础 SDK，继续执行 `bash builders/build-kylin-x86-sdk-docker.sh`；该入口现在也会自动完成上述补充包、Node/npm 与 NSIS 对齐。设 `OFFLINE_SDK_ARCHIVE=/path/to/Rust-builder-kylin-x86.tar.gz` 可同时产出归档。所有入口都会刷新 `manifest.json` 和 `SHA256SUMS`。

服务器运行 Windows 组包器时自动使用 `offline/tools/nsis/makensis`，**不需要另装 NSIS、Wine 或 QEMU**；私有加载器与字符集模块使 NSIS 不依赖宿主 glibc/libstdc++ 版本。Gitea 的 `offline-sdk.tar.gz` 仍只是 `sdk_required` 子集，不含完整 Node/npm、Slint 补丁与 metadata，不能替代这里的完整 profile。

## Cargo vendor 树维护

`Rust-builder/win7/offline/cargo-vendor-slint`、`Rust-builder/kylin-arm/offline/cargo-vendor-slint` 与 `Rust-builder/kylin-x86/offline/cargo-vendor-slint` 是锁文件之外的独立快照：`Cargo.toml` 或 `Cargo.lock` 变化后，只改工作区不会让离线构建可用，解析会在 vendor 树里以 `no matching package named ...` 或 `failed to select a version ...` 终止，desktop 与 cli 一起失败。

Cargo 解析的是**完整锁文件闭包**，不是当前目标的编译闭包。即使只构建 Win7 CLI，vendor 里也必须同时存在 macOS/Android 的 `objc2`、`calloop`、`wayland-backend`、wasm 的 `wgpu-core-deps-wasm` 等永远不参与本次编译的 crate，否则解析阶段就会失败。判断是否完整不能只看目录名：vendor 目录既有 `objc2` 这种不带版本的名字，也有 `objc2-0.5.3`，必须读取每个目录 `Cargo.toml` 的 `package.name/version` 后与 `Cargo.lock` 比对。

补齐首选 `builders/sync-vendor-crates.py`：它按三份锁文件（仓库根、`crates/wunder-desktop/frontend`、`crates/wunder-android`）列出缺口，只复制缺的 `名字-版本` 目录，逐个核对 `.cargo-checksum.json` 的文件哈希，最后用 `cargo metadata --locked --offline` 复验三份锁文件的离线解析：

```bash
# 联网机：缺口先从本机已生成的完整快照复制，快照也没有时才临时 cargo vendor
python3 builders/sync-vendor-crates.py --vendor ../Rust-builder/kylin-x86/offline/cargo-vendor-slint \
  --source /tmp/vendor-main --source /tmp/vendor-desktop --source /tmp/vendor-android

# 离线机 / CI 前置自检：只验不改，缺口直接列名字
python3 builders/sync-vendor-crates.py --vendor /opt/offline-sdk/cargo-vendor-slint --verify-only
```

要修的是构建真正读取的那棵树：Gitea 套件是 `rust-builder/offline/cargo-vendor-slint`，本地是 `Rust-builder/<profile>/offline/cargo-vendor-slint`，两处都要齐。下面是等价的手工步骤：

补齐的可靠做法是按锁文件分别生成完整快照再增量复制，而不是猜单个依赖：

```bash
cargo vendor --locked --versioned-dirs /tmp/vendor-main
(cd crates/wunder-desktop/frontend && cargo vendor --locked --versioned-dirs /tmp/vendor-desktop)
(cd crates/wunder-android && cargo vendor --locked --versioned-dirs /tmp/vendor-android)
```

这些命令从本机 registry 缓存生成全部锁定包，缓存缺失时联网补齐；只更新仓库内的 `vendor/` 不会更新 `cargo-vendor-slint`。再按上面的元数据映射把目标 vendor 缺少的 `名字-版本` 目录复制进去。复制后用 `builders/check-vendor-crate.ps1` 逐文件核对校验和，避免半份拷贝静默通过：

```powershell
./builders/check-vendor-crate.ps1 -VendorRoot /path/to/cargo-vendor-slint `
  -Crate vt100-0.15.2, vte-0.11.1, vte_generate_state_changes-0.1.2
```

最后必须验证解析与真实编译两件事：为每棵 vendor 树临时生成只含 `source.crates-io -> vendored-sources` 的 `CARGO_HOME/config.toml`，执行 `cargo metadata --locked --offline` 确认解析；再跑 `build.bat -t desktop -a win7-x86`、`build.bat -t cli -a win7-x86` 或对应的 Linux 构建，确认新 crate 能编过并进入 PE/ELF 门禁。只做 `-Check` 会跳过 codegen 与链接，不能作为最终验收。交付给离线 CI 的 SDK 还要同步重打 `offline-sdk.tar.gz` 与 `SHA256SUMS`，否则重新部署套件会恢复旧 vendor。


## Linux x64 离线 SDK 维护

`kylin-x86` 表示 Linux x64 宿主。联网准备一次：

```bash
bash builders/build-kylin-x86-sdk-docker.sh
```

生成目录包含固定 Rust 工具链、Cargo vendor、两架构 sysroot tar、宿主工具 tar 和 Docker 镜像归档。Linux 符号链接与权限保存在 tar 中，不能把 Windows 解压结果当成同等 SDK。

离线机器先执行 `docker load -i offline/archives/builder-amd64-ubuntu18.docker.tar`，再用 `--network none` 运行镜像。ARM64 sysroot 从 `offline/archives/linux-arm64-ubuntu18.tar` 解压到 Linux 文件系统；编译器使用镜像的 `aarch64-linux-gnu-gcc`，不能运行 ARM 宿主 sysroot 中的 GCC。Win7 使用 nightly 的 `-Z build-std=std,panic_abort` 与 `i686-w64-mingw32-gcc`，不能用普通 Windows target 替代 Win7 验收；Win10 x64 用同一 nightly 的 build-std，但目标改为标准 `x86_64-pc-windows-msvc`，由 `cargo-xwin` 的 clang-cl/lld-link 与预缓存的 MSVC CRT/SDK 链接，产物仍需过 PE x64、Windows 10 清单与运行时 DLL 导入门禁。

`metadata/smoke-test.txt` 保存实际禁网工具链验证，`metadata/packages.tsv` 保存系统工具版本，`manifest.json` / `SHA256SUMS` 保存最终文件校验信息。小程序验证不替代完整桌面应用与真实系统运行验收。

## 安卓版的离线 Ubuntu 工具包

`builders/build-android-ubuntu-pack.sh` 在构建机上用 QEMU binfmt + chroot 以 APK 内的 rootfs 为基线，安装 python、git、ripgrep、7zip、静态 ffmpeg、fontconfig 与常用字体（DejaVu、Liberation、Noto Color Emoji、文泉驿微米黑，覆盖拉丁/等宽/中文/emoji）、常用运行时命令（curl、wget、zip/unzip、procps、psmisc、lsof、bc、bzip2、time、python 别名、iproute2），以及一套安卓镜像/恢复/网络工具箱：`adb`、`simg2img`、`erofs-utils`、`debugfs`、`squashfs-tools`、`mtools`/`dosfstools`/`exfatprogs`/`ntfs-3g`、`testdisk`/`photorec`、`ddrescue`、`binwalk`、`foremost`、`sqlite3`、`nmap`、`rsync`、`tmux`、`binutils`、`patchelf`、`upx` 等。工具只做文件级操作：proot 没有块设备、FUSE 和 raw socket，`fastboot`、`mount`、`tcpdump`、USB/蓝牙控制这类依赖内核权限的操作不可用。然后只打包相对基线新增或变化的文件。设备端 `UbuntuRuntime` 把包直接解压回同一 rootfs，全程不访问网络。

```bash
# arm64（默认）；x86_64 用于模拟器，需显式传 WUNDER_PACK_ABI=x86_64
WUNDER_UBUNTU_ROOTFS=/path/rootfs.tar.xz \
WUNDER_PACK_ABI=arm64 \
bash builders/build-android-ubuntu-pack.sh

# 把生成的包放进 APK 资产
WUNDER_PACKS_SRC=/path/to/packs bash builders/stage-android-ubuntu.sh
```

脚本会剔除 apt 列表、缓存、日志和设备节点，并执行工具自检。`ffmpeg`/`ffprobe` 使用静态上游构建，避免 Ubuntu 包把 Mesa/LLVM 拉进终端运行时；rootfs 中的 `/usr/share/doc/*/copyright` 随包保留，用于许可证合规。

普通浏览器工具默认使用手机系统 WebView（`browser.provider=android-webview`）：安卓版在应用进程内离屏运行 WebView，不弹出窗口，也不需要“显示在其他应用上层”权限。知识短片这类需要无头浏览器逐帧截图的技能则使用 Playwright 浏览器包：Playwright 1.40 的 arm64 wheels 加 Playwright Chromium 1091，安装到 `/opt/browser/chrome-linux`。发布 APK 会同时带上 common 与 browser 两个包，技能开箱即用；开发构建可以省略 browser 包，WebView 方案仍可用，只是浏览器渲染类技能会提示缺少运行时。

browser 包以 `common-<abi>.tar.xz` 为基线做差量，设备上按“common → 浏览器包”顺序解压，因此不会覆盖常用工具包的文件。构建时必须显式指定与 common 包一致的基线；脚本缺省会找 `android/app/src/main/assets/ubuntu/packs/common.tar.xz`，找不到就失败，避免误按裸 rootfs 打出重复大包。

```bash
# 先构建 common 包，再构建浏览器包（两者默认都在 /tmp/wunder-packs）
bash builders/build-android-ubuntu-pack.sh
WUNDER_UBUNTU_ROOTFS=/path/rootfs.tar.xz \
WUNDER_COMMON_PACK=/path/to/common.tar.xz \
bash builders/build-android-browser-pack.sh

# stage 脚本把两个包都放进 APK 资产；browser 缺失时只告警
WUNDER_PACKS_SRC=/tmp/wunder-packs bash builders/stage-android-ubuntu.sh
```

浏览器包构建脚本会在 qemu chroot 中实际用 Playwright 启动 Chromium 并读取内联页面，同时检查 Playwright 导入、Chromium 版本与动态库依赖。Android 端默认追加 `--no-zygote`、`--no-sandbox`、`--disable-dev-shm-usage`、`--disable-gpu`：proot 的 ptrace 环境无法运行 Chromium 的 zygote 进程模型，渲染进程改为直接启动。browser 包压缩后约 166 MB，APK 与首次安装空间会相应增加。

## 离线 SDK 归档（offline-sdk.tar.gz）

服务端智能体与 Gitea CI 用的是同一份离线 SDK：由 `packaging/gitea/prepare-bundle.py`
从 `Rust-builder/<profile>/offline` 导出 `rust-builder/offline-sdk.tar.gz`（根目录 `offline/`，
只含 `sdk_required` 列出的成员）。动手打一份（不经过 Docker）：

```bash
cd /path/to/Rust-builder/kylin-arm
tar -cf - offline/rust/toolchains offline/cargo-vendor-slint \
  offline/linux-arm64-ubuntu18/root offline/linux-amd64-ubuntu18/root \
  offline/appimage-runtime offline/mingw-i686-windows-gnu offline/web-wasm \
  offline/cargo-home-slint offline/cargo-home-slint-amd64 \
  offline/cargo-home-slint-win7 offline/cargo-home-slint-win32 |
  gzip -1 > offline-sdk.tar.gz
```

入口不自动解包这类数 GB 归档：`config/runtime/<arch>/offline-sdk.tar.gz` 会被
`scripts/docker-rust-entry.sh` 跳过，需要时手动解到容器可读目录。


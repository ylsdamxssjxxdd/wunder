# Linux 补充包打包说明

本目录用于构建 `wunder-desktop` Linux 版配套的补充包（压缩包名 `wunder-supplement-…`），提供：

- `opt/python`：给智能体、本地脚本与 Python 工具调用使用的内置 Python
- `opt/git`：给 `git clone`、`git status`、补丁应用与仓库操作使用的内置 Git
- `opt/rg`：给 `search_content` 与命令行检索使用的内置 ripgrep
- `opt/ffmpeg`：给音视频抽帧、抽音轨与转码使用的内置静态 ffmpeg
- `opt/7zip`：随包附带的 7-Zip 25.01 官方静态命令行版（`bin/7zz`，`bin/7z` 为其符号链接），压缩包归档工具（含 `.7z`/`.rar` 解压）由它提供
- `opt/browser`：Linux amd64 内置 Google Chrome for Testing 130.0.6723.116；Linux arm64 内置 Playwright Chromium 130.0.6723.31（revision 1140）。按 Playwright 的浏览器注册表布局落盘（`chromium-<revision>/chrome-linux/chrome`），运行时导出 `PLAYWRIGHT_BROWSERS_PATH` 指向它，因此 `browser_*` 工具和直接 `playwright.chromium.launch()` 的脚本都离线可用，不会去用户缓存下载。Chromium 128 起才支持 64 KiB 页的 Linux AArch64 内核，旧版 120（revision 1091）在真机上会触发 PartitionAlloc 致命错误并挂死，因此 arm64 不再随包旧版

补充包设计目标与 Win7 版一致：**统一安装到 `WUNDER_HOME/opt`，桌面版与命令行共用一份运行环境**。

- 推荐在桌面版设置中选择“导入补充包”，默认写入 `~/.wunder/opt/`，导入后桌面版新启动的工具立即生效。
- 手动安装时，关闭使用该补充包的进程，将压缩包解压到 `${WUNDER_HOME:-$HOME/.wunder}`，使其下直接出现 `opt/python`、`opt/git`、`opt/rg`、`opt/ffmpeg`、`opt/7zip`，再启动桌面版或命令行。
- `.run` 安装包与 `.portable` 便携包共用这个可写用户目录；新导入始终写入共享 home，不自动搬迁旧文件。

## 安装器打包

先构建桌面版（AppDir 目录归档）和命令行（ELF），再准备补充包 `.tar.gz`，然后执行：

```bash
# 默认自动构建 Desktop、CLI 后组包
bash build.sh pack -a linux-x64
bash build.sh pack -a linux-arm64

# 已有构建产物时只重新组包
bash build.sh pack -a linux-x64 --no-build
bash build.sh pack -a linux-arm64 --no-build
```

安装器默认使用 `wunder-desktop-<版本>-linux-<x64|arm64>.tar.gz`（AppDir 的目录归档）作为桌面载荷：安装时直接解压到 `<安装根>/app/desktop`，**不需要 FUSE、不需要 libfuse2、不需要 /dev/fuse，也不经过 AppImage runtime**，因此 Ubuntu 24.04 这类只带 fuse3 的系统装完即可运行，启动也省掉 squashfs 挂载。免安装场景改用 `build.sh portable` 产出的 `wunder-desktop-<版本>-linux-<x64|arm64>.portable`：单文件、首次启动解压到同一布局，同样不依赖 FUSE。

Windows 上也可以执行 `build.bat pack -a linux-x64`；组包器是 Python 3.6+ 脚本，不需要 Docker、Rust 工具链或网络。Windows 上优先复用离线 SDK 的 `Rust-builder/win7/offline/tools/python/python.exe`（Python 3.8.10 embeddable），宿主未安装 Python 也能离线组包；Linux 宿主使用系统 `python3`。输入默认从 `target/slint/dist/linux-<arch>`、`target/cli/dist/linux-<arch>`、`dist/linux-<arch>`、`target/installer/payload/linux-<arch>` 和 `temp_dir/linux-supplement/dist` 查找，可用 `--desktop-archive`、`--cli`、`--supplement` 覆盖。产物是单文件 `target/installer/dist/linux-<arch>/wunder-desktop-<版本>-linux-<x64|arm64>.run`，同时生成 `.sha256` 与 `.manifest.json`（`desktopFormat` 字段注明实际载荷形态）。

运行 `.run` 后：

- 运行 `.run` 后直接装完，全程没有任何提问：桌面版、命令行与全部补充组件（Python、Git、ripgrep、FFmpeg、7-Zip、内置浏览器、字体）一次装好，并创建应用菜单项与桌面启动图标。有没有终端、有没有 stdin 都一样，`curl … | sh` 之类的方式也能跑通。
- `.run` 内的补充组件以 xz 压缩，体积比旧版 gzip 小约 200 MB；目标系统需要 `xz`（Ubuntu 18.04 及更新版本默认自带，最小化系统请安装 `xz-utils`）。
- 默认安装到 `~/.wunder`；改目录用 `--home=PATH`（或预先设置非空的 `WUNDER_HOME`）。检测到已有安装时原地升级：只替换程序文件与组件目录，配置、会话、工作区保留，不再二次确认。
- 全程只有一行进度：解压安装包、清理旧文件、命令行、桌面版、命令与桌面入口、补充组件都在同一行原地推进（0–100%），最后一行 `100% 安装完成` 后接固定摘要。进度只写 stderr，`> install.log` 之类的重定向不会污染摘要；终端里原地刷新，非终端按 10% 一档换行输出。
- 只有在需要更小体积时才用 `--components=python,git` 只装列出的组件；`--no-desktop-entry`、`--no-desktop-icon` 可分别跳过菜单项与桌面图标；`--no-progress`（或设置 `NO_COLOR`）关闭进度条。`-y`/`--yes`/`--all` 仍然接受但已无作用（安装本来就无交互、默认全选）。
- 安装过程只推进那一行进度，结束时给出一份固定摘要（版本 / 目录 / 桌面版 / 命令行 / 组件 / 卸载）；无法创建链接、菜单项等提示附在摘要之后，不再打断进度。
- 安装根会写入 `.wunder-home`。桌面程序本体解压在 `app/desktop`（AppDir 结构，含 `AppRun`、`usr/bin`、`usr/lib` 与默认 `config`），`bin/wunder-desktop` 启动器会导出 `WUNDER_HOME=<安装根>` 后执行 `app/desktop/AppRun`；直接运行 `AppRun` 或 `bin/wunder-cli` 时，运行时也会通过标记文件识别安装根。显式设置的非空 `WUNDER_HOME` 优先。`bin/wunder` 是 `wunder-cli` 的兼容符号链接。
- 安装器会在 `~/.local/bin` 创建 `wunder-cli`、`wunder-desktop`、`desktop` 和 `wunder` 命令链接；root 安装时还会把 `wunder-cli`、`wunder-desktop`、`wunder` 链接到 `/usr/local/bin`（服务器 root 的 PATH 通常不含 `~/.local/bin`），安装后可直接输入 `wunder-cli` 运行。若 `~/.profile`、`~/.bashrc` 或 `~/.zshrc` 未包含 `~/.local/bin`，会追加一段带标记的 `PATH` 设置。命令行以启动目录作为工作区（`-C` 可覆盖）。
- 默认注册名称为“wunder 桌面版”的应用菜单项，并在 XDG 桌面目录（系统语言为中文时通常是 `~/桌面`，英文为 `~/Desktop`）创建可执行的 `wunder.desktop` 启动图标；`--no-desktop-entry` 和 `--no-desktop-icon` 可分别跳过。重装会先清理上一次安装的入口，卸载时一并移除。
- 配置、会话、工作区、日志和 `opt/` 都在安装根下。选中已存在的组件会先清空对应 `opt/<component>`，用户数据不删除。
- 卸载执行 `<安装根>/uninstall.sh`，保留用户数据；它只移除指向本安装根的命令链接（`~/.local/bin` 与 root 安装时的 `/usr/local/bin`）、安装器追加的 `PATH` 标记块（`.profile`/`.bashrc`/`.zshrc`）、应用菜单项、桌面图标、`bin`、`app/desktop` 和本次选择的组件。

补充包在组包时会从旧归档的 `./opt/...` 规范化为 `opt/...`，保留权限、相对符号链接和同组件内的硬链接；新构建的补充包也已经直接使用 `opt/...`。

## 版本选择

- Python：`3.8.18`（python-build-standalone `20240107` install_only）
  - 与 Win7 补充包同为 Python 3.8，保证智能体生成的 Python 代码在三个平台行为一致。
  - gnu 构建基线为 glibc 2.17，低于 Ubuntu 18.04（glibc 2.27）的发布基线。
  - `20240107` 是 python-build-standalone 最后一个带 CPython 3.8 的版本。
- Git：`2.46.2` 源码编译
  - 与 Win7 版 MinGit 同版本。在 Ubuntu 18.04 容器内编译，
    `NO_GETTEXT/NO_TCLTK/NO_PERL/NO_PYTHON` 精简内嵌树，保留 https clone 能力。
- ripgrep：`14.1.1`
  - amd64 使用静态 musl 构建；arm64 官方未发布 musl 资产，使用 gnu 构建。
- ffmpeg：`4.4.1`（eugeneware/ffmpeg-static `b4.4.1`）
  - 与 Win7 补充包同源同版本，保证三端音视频处理行为一致（对齐 Windows）。
   - 上游为自包含静态单文件构建，Ubuntu 18.04（glibc 2.27）与 arm64 包可直接运行；
     当前仅内置 `ffmpeg`（不含 `ffprobe`），与 Win7 包保持一致。
- 7-Zip：`25.01`（官方静态命令行版 `7zzs`）
  - 官方 Linux 构建同时带动态链接的 `7zz` 与完全静态链接的 `7zzs`；补充包只取
    `7zzs`，归档能力不引入任何 glibc 依赖，Ubuntu 18.04 基线在 amd64/arm64 都成立。
  - 进包时改名为 `bin/7zz` 并建立 `bin/7z` 符号链接：运行时的解压器按 PATH 找 `7z`，
    官方命令名 `7zz` 同时保留；完整解码器覆盖 `7z/zip/tar/gzip/xz` 与 Rar，
    `.7z`/`.rar` 解压离线可用，不再依赖系统 p7zip/unrar。
  - pin 到 `25.01` 还因为该版本修复了处理压缩包内符号链接的安全漏洞
    （CVE-2025-55188），而归档解压工具面对的正是外部来源的压缩包。
- 浏览器：Chrome for Testing `130.0.6723.116`（amd64）/ Playwright Chromium
  `130.0.6723.31`（arm64，revision 1140）
  - Chromium 128 是上游第一个支持 Linux AArch64 64 KiB 页的版本。部分 arm64
    机器的内核页大小为 64 KiB，旧版 Chromium 120 会在 PartitionAlloc 断言失败后
    空转不退出，所以 arm64 至少要用 128，当前取 130。
  - 与 Playwright `1.48.0`（requirements 中的 pin）配对；1.48 是最后一个支持
    Python 3.8 的驱动版本，其 `browsers.json` 指向 revision 1140。
  - amd64 使用 Chrome for Testing 以保留官方编解码能力；Chrome for Testing 没有
    linux-arm64 发布，arm64 使用 Playwright 官方 Chromium 归档。两者 glibc 符号
    上限均为 2.25，兼容 Ubuntu 18.04（glibc 2.27）基线。

## Python 依赖

默认安装 `packaging/python/requirements-linux-common.txt`，与
`requirements-win7-common.txt` 保持同一套版本锁定，例外是 `h5py`
（`2.10.0` 没有 aarch64 wheel，Linux 侧使用 `3.10.0`）、`capstone`
（`5.0.1` 没有 aarch64 wheel，Linux 侧使用 `5.0.2`）和 `playwright`
（Linux 使用 `1.48.0` / Chromium 130；Win7 保持 `1.40.0` / Chrome 109）。
全部走二进制 wheel（`--only-binary=:all:`），已逐一核对 cp38 + amd64/aarch64 +
glibc 2.17 兼容。

## 入口命令

基础组件在 Ubuntu 18.04 容器内构建。amd64 直接构建，
arm64 使用 `--platform linux/arm64`（本地需 binfmt/QEMU，CI 由
`docker/setup-qemu-action` 提供）：

```bash
docker build -f packaging/docker/Dockerfile.ubuntu18-supplement \
  -t wunder-supplement-ubuntu1804-amd64 .

docker run --rm --platform linux/amd64 \
  -v "$(pwd):/app" -w /app \
  -e ARCH=amd64 \
  -e WUNDER_OUTPUT_DIR=/app/temp_dir/linux-supplement/dist \
  wunder-supplement-ubuntu1804-amd64 \
  bash packaging/linux/scripts/build_linux_supplement.sh
```

可用的环境变量：

- `ARCH`：`x86_64|amd64|aarch64|arm64`（默认取宿主机架构）
- `WUNDER_OUTPUT_DIR`：产物输出目录
- `WUNDER_SUPPLEMENT_BUILD_ROOT`：构建根目录（默认 `temp_dir/linux-supplement`）
- `WUNDER_SUPPLEMENT_PYPI_INDEX`：pip 索引（默认清华 Tuna；CI 传官方源）
- `WUNDER_SUPPLEMENT_REQUIREMENTS`：requirements 覆盖

脚本自带 sha256 校验（python-build-standalone 与 ripgrep 取官方 `.sha256`
sidecar，Git 源码包、ffmpeg 单文件构建与 7-Zip 压缩包的哈希固定在 manifest
中；ffmpeg 与 7-Zip 上游未发布 `.sha256` sidecar），下载缓存在构建根目录的
`downloads/` 下，重复执行直接复用。

## 默认输出

- 压缩包：`temp_dir/linux-supplement/dist/wunder-supplement-linux-{amd64,arm64}.tar.gz`

压缩包内部目录结构：

```text
opt/
  python/
  git/
  rg/
  ffmpeg/
  7zip/                    # bin/7zz（官方静态 7zzs）+ bin/7z 符号链接
  browser/                 # chromium-<revision>/chrome-linux/chrome（Playwright 注册表布局）
README-linux-supplement.txt
wunder-linux-supplement.json
```

`<revision>` 取自包内 Playwright 驱动的 `browsers.json`（当前 1.48 → 1140），
构建脚本在暂存后立即校验该路径存在，免得等到用户机器上才发现布局对不上。
运行时也会按宿主页大小过滤：Linux AArch64 且系统页大于 16 KiB 时，
`chromium-<revision>` 小于 1129 的旧包浏览器不再选中，优先使用系统
Chromium/Chrome/Edge；`browser_bridge.py` 自带同样的过滤，直接调用桥接时也生效。
旧版补充包若还是平铺的 `chrome-linux64/chrome`，运行时会在
`opt/python/ms-playwright/` 下补一条指向它的注册表链接，同样不需要下载。

## CI 发布

`.github/workflows/desktop-supplements.yml` 负责三个补充包（Win7 ia32、
Linux amd64、Linux arm64）的构建与发布：

- 缓存键由打包脚本、manifest、requirements、Dockerfile 与字体/matplotlibrc
  的哈希组成；输入不变时直接命中缓存，不再重新构建。
- 触发：`packaging/**` 变更的 push，或手动 `workflow_dispatch`
  （可勾选“忽略缓存强制重建”）。
- 发布：固定 release 标签 `supplement`，三个包原位覆盖上传，下载地址稳定。

# Windows 补充包打包说明

本目录用于构建给 `wunder-desktop` Windows 试包配套的补充包（压缩包名 `wunder-supplement-…`）。两条目标线共用同一套脚本：`win7`（32 位，兼容老设备）与 `win10`（64 位，面向 Windows 10/11 现代设备）。提供：

- `opt/python`：给智能体、本地脚本与 Python 工具调用使用的内置 Python（Win7 为 3.8.10，Win10+ 为 3.13.7）
- `opt/node`：Win10+ 包内的独立 Node.js 26 LTS；Win7 包没有独立 Node，沿用 Playwright 驱动自带的 x86 桥接
- `opt/git`：给 `git clone`、`git status`、补丁应用与仓库操作使用的内置 Git
- `opt/bash`：给写文件的 `.sh` 语法校验使用的 bash 闭包（`bash.exe` + `sh.exe` + `msys-2.0.dll`，约 5.6 MB）；可用 `-SkipBash` 跳过
- `opt/rg`：给 `search_content` 与命令行检索使用的内置 ripgrep
- `opt/ffmpeg`：随包附带的静态 ffmpeg（`opt/ffmpeg/bin` 已由桌面运行时自动接入 `PATH`；Win10+ 同时带 `ffprobe`）
- `opt/7zip`：随包附带的 7-Zip 命令行版（`7z.exe` + `7z.dll`），压缩包归档工具（含 `.7z`/`.rar` 解压）由它提供；Win7 为 25.01，Win10+ 为 26.06；可用 `-SkipSevenZip` 跳过
- `opt/powershell`：随包附带的便携 PowerShell（`pwsh.exe`），是 `执行命令` 工具的默认 shell；Win7 为 7.1.7，Win10+ 为 7.7.0；可用 `-SkipPowerShell` 跳过，详见「版本选择」
- `opt/browser`：仅 Win7 包内置 Supermium 150 win32（基于 Chromium 150，可在 Windows 7 上运行），供 `browser_*` 工具离线开箱使用；Win10/11 包不再内置浏览器，运行时自动回退到系统 Edge（其次 Chrome）；可用 `-SkipBrowser` 跳过，详见「内置浏览器」

补充包设计目标：**统一安装到 `WUNDER_HOME/opt`，桌面版与命令行共用一份运行环境**。

当前约定：

- `build.bat pack -a win7-x86` / `-a win10-x64` 分别生成单文件 `wunder-desktop-<版本>-win7-x86-setup.exe` 与 `wunder-desktop-<版本>-win10-x64-setup.exe`；安装向导把程序本体也作为可勾选项：wunder 桌面版与 wunder 命令行默认勾选，不勾则不安装对应的 `wunder-desktop.exe`/`wunder-cli.exe`，因此可以只装补充组件。补充组件（Python/Node/Git/Bash/ripgrep/FFmpeg/7-Zip/PowerShell，Win7 另含内置浏览器）默认勾选，一次安装即得完整运行环境；不需要的项可逐条取消。勾选桌面版即自动创建开始菜单与桌面快捷方式（不再单列“桌面快捷方式”任务）。组件页分为 wunder 程序和运行环境两组，桌面版、命令行与各工具用两列呈现；单项大小与所选总大小清晰对齐，“全选组件”与“修复已选组件”分别放置，便于扫读与操作。
- 安装向导允许改安装目录，默认 `%USERPROFILE%\.wunder`。安装根会写入 `.wunder-home`，桌面版和命令行启动时以该根作为 `WUNDER_HOME`；显式设置的非空 `WUNDER_HOME` 优先。
- 安装目录同时保存配置、会话、工作区、日志和 `opt/` 补充组件；迁移时复制整个安装根。
- 同架构升级默认跳过未变化的桌面版、命令行和补充组件。旧版没有指纹时，首次升级会重装所选项。只有需要重装的补充组件才会清空对应的 `opt/<component>`。未勾选的组件保留，卸载清单合并新旧记录。Win7 x86 和 Win10 x64 互相覆盖时仍清理旧架构程序和托管组件，保留 `config`、`data`、`workspace`、`logs` 等用户数据。
- **修复安装**默认关闭，独立于“全选”。恢复缺失或损坏的文件时，只勾选受影响的组件并开启修复。修复会整目录替换所选补充组件，其中自行加入的文件也会清除。
- 勾选命令行时，安装完成后 `{安装根}\bin` 会加入当前用户 `PATH`（重复安装不重复追加，卸载时只移除这一项）。新开终端可直接运行 `wunder-cli`；`desktop` 启动桌面版，`wunder-desktop` 也可直接运行。
- 开始菜单使用统一名称：wunder 桌面版与 wunder 命令行；桌面快捷方式随勾选“桌面版”自动创建；卸载入口仍为“卸载心舰”。
- 卸载器移除 `bin`、`.wunder-home`、安装时选择的组件目录和安装器写入的用户 `PATH` 项，保留用户数据。
- 补充包仍可单独导入：在桌面版设置中选择“导入补充包”。导入会整目录替换包内组件，避免遗留旧版 DLL、Python 包和 Playwright 驱动。两端自动识别共享 home 中的 `opt/python`、`opt/node`、`opt/git`、`opt/bash`、`opt/rg`、`opt/ffmpeg`、`opt/7zip`、`opt/powershell` 与 `opt/browser`。

## 安装后的终端命令

```bat
wunder-cli
cd D:\work\demo
wunder-cli
desktop
```

- `wunder-cli` 是命令行；`desktop` 是桌面版的启动器（`wunder-desktop` 等价）。安装器通过用户级 `PATH` 暴露命令，已经打开的终端需要重开，或从系统属性重新加载环境变量。
- 命令行把启动它的目录登记为工作区；需要指定其他目录时使用 `wunder-cli -C <目录>`。工作区数据仍保存在安装根下。

## 静默安装

安装器基于 NSIS，保留原有无人值守参数，脚本化部署示例：

```bat
wunder-desktop-<版本>-win10-x64-setup.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /DIR="D:\wunder"
```

- `/SILENT` 与 `/VERYSILENT` 都执行完全无界面安装；也支持 NSIS 原生的 `/S`。`/SUPPRESSMSGBOXES`、`/NORESTART` 可继续保留在既有部署命令中。
- 安装目录用 `/DIR=` 指定；NSIS 原生形式为 `/D=D:\wunder`（按 NSIS 约定必须放在所有参数最后，且不加引号）。
- 组件用 `/TASKS=` 指定，任务名与向导勾选项一致（`desktop`、`cli`、`python`、`node`、`git`、`bash`、`rg`、`ffmpeg`、`sevenzip`、`powershell`、`browser`），例如 `/TASKS="desktop,cli,powershell,sevenzip"`；不传时按向导默认勾选（桌面版、命令行与全部补充组件）。为兼容既有部署脚本，`7zip` 的任务名仍为 `sevenzip`，安装目录仍是 `opt/7zip`。
- `/REPAIR` 强制重装本次选中的组件，例如 `/S /REPAIR /TASKS=python` 只修复 Python。不传 `/TASKS` 则修复全部默认组件。组件目录被占用等致命错误会中止安装并返回非零退出码。
- 卸载器同样支持静默：`unins000.exe /S`（也兼容 `/VERYSILENT /SUPPRESSMSGBOXES /NORESTART`）。卸载只移除安装内容与安装器写入的 PATH，保留配置、会话、工作区等用户数据。

## 增量安装与耗时定位

- 打包时对桌面版、命令行分别取文件 SHA-256；补充组件按相对路径排序，对每个路径（UTF-8、`/` 分隔、NUL 结尾）和文件 SHA-256 原始字节连续哈希。结果见产物清单的 `inputs[].sha256` 和 `components[].sha256`。
- 安装器核对上次成功安装的记录（`bin/*.exe.sha256` 或 `opt/<component>/.wunder-install.sha256`）、架构和入口文件的大小、修改时间。记录缺失或不符时重新安装。为避免重读上万个文件，不逐个验证本地内容；非入口文件损坏时请使用修复安装。
- 界面按阶段显示结果和耗时。普通、静默安装都在安装根 `logs/installer-timing.log` 记录最近一次安装。`begin` 后是阶段名，结束行给出结果和毫秒数；卡住时看最后一条 `begin`。`inventory`、`path`、`uninstaller`、`registry`、`shortcuts` 分别表示组件记录和启动脚本、用户 PATH、卸载程序、注册表和快捷方式。`total` 从准备安装目录开始，不含启动校验和向导选择。

## 安装器打包

Windows 本机执行：

```bat
build.bat pack -a win7-x86
build.bat pack -a win10-x64
```

Linux x86_64/ARM64 可用统一入口自动构建 Desktop、CLI 并组包：

```bash
bash build.sh pack -a win7-x86
```

已有 PE 产物时加 `--no-build`，只重新组包。

输入默认从 `target/frontend-slint/dist/<target>`（或 `target/slint/dist/<target>`）、`target/cli/dist/<target>`、`dist/<target>`、`target/installer/payload/<target>` 和补充包构建目录查找；也可以用 `-Desktop`、`-Cli`、`-Supplement` 显式指定。产物在 `target/installer/dist/<target>/`，同时生成 `.sha256` 和 `.manifest.json`。`-CoreOnly` 用于快速验证核心安装器。

打包需要 Python 3 与 NSIS 3。可用 `-Makensis` 或 `WUNDER_MAKENSIS` 指定编译器；未指定时依次查找 `$WUNDER_OFFLINE_ROOT/tools/nsis/makensis`、PATH 和 Windows 标准安装目录。`-Compression` 支持 `lzma`（默认，8 MB 字典）、`zlib`、`bzip2`、`none`。使用非固实压缩，包体通常略大，但读取后续组件和卸载器时无需解压已跳过的文件。

Linux x86_64 与 ARM64 直接运行原生 `makensis`，不需要 Wine 或 QEMU。Windows 的 `build_windows_installer.ps1` 与 Linux 共用 `packaging/windows/scripts/build_windows_installer.py`，保证组件清单、产物名、清单和校验和逻辑一致。未传 `--supplement` 时会读取 `$WUNDER_OFFLINE_ROOT/supplement-prebuilt/win7-ia32/` 或 `win10-x64/` 下的缓存包。NSIS 的 `File /r` 会递归收集点目录与点文件，`numpy/.libs`、`scipy/.libs`、`_rels/.rels` 等均随所属组件安装，不再需要额外的通配符补丁。

补充包的版本与下载说明见下文。

## 版本选择（Win10/11 x64 现代线）

- Python：`3.13.7 embeddable package`。3.13.7 是 3.13 线上最后一个带官方 Windows 二进制的版本（之后的 3.13.x 只发源码），解压即用；脚本打开 `python313._pth` 的 `import site` 并接入 `Lib/site-packages`。
- Playwright：`1.65.3` 只保留 Python wheel 与驱动，不再随包下载 Chromium；运行时按系统 Edge、系统 Chrome 的顺序探测可执行文件，并把命中路径发布为 `WUNDER_BROWSER_BIN`。`browser_*` 工具自动使用该路径，技能脚本读取同一变量并显式传给 Playwright。
- Node.js：`26.14.0` 官方 Windows x64 LTS zip，落 `opt/node`；独立节点排在 Playwright 驱动自带 node 之前进入 `PATH`，裸 `node`/`npm` 不再依赖内部目录。
- Git：`MinGit 2.56.1.2`（64 位），同样是精简非交互发行版；剪裁规则与 Win7 包一致（去掉凭据管理器 UI、scalar、tig、vim/perl、Tcl/Tk）。bash 闭包取自同版本 `PortableGit 2.56.1.2`，注意新版目录是 `mingw64` 而非 `mingw32`。
- ripgrep：`16.0.0` 官方 `x86_64-pc-windows-msvc` 构建。
- 7-Zip：`26.06` x64 命令行版。PowerShell：`7.7.0` 自包含 win-x64 zip。
- ffmpeg：ffmpeg-static `b6.1.1` 的 `ffmpeg-win32-x64.gz` 与 `ffprobe-win32-x64.gz`，两条静态二进制一并落 `opt/ffmpeg/bin`。
- 清单：[`win10-supplement-manifest.json`](scripts/win10-supplement-manifest.json)，所有下载项都带 SHA256；Python 依赖见 [`packaging/python/requirements-win10-common.txt`](../python/requirements-win10-common.txt)。

## 版本选择（Win7 x86）

- Python：`3.8.10 embeddable package`
  - Python 官方从 `3.9` 开始要求 Windows `8.1+`，因此 Win7 路线固定使用 `3.8`。
  - 当前脚本使用官方可下载的 embeddable 压缩包，便于安装到共享用户目录。
- Playwright 驱动：Win7 包固定使用 `playwright==1.40.0`，配合 Supermium 150（Chromium 150 win32）补充包。官方 `win32` wheel 内仍带 x64 的 `driver/node.exe`，构建脚本会下载固定 SHA256 的 Node 16.20.2 `win-x86`，替换该文件后再做 i386 PE 门禁。Node 16 不在 Node 官方的 Windows 7 支持矩阵内，桥接会设置 `NODE_SKIP_PLATFORM_CHECK=1`，仍需在真实 ia32 Win7 上验收。
- Git：`MinGit 2.46.2`
  - Git for Windows FAQ 将 `2.46.2` 标为最后支持 Windows `7 / 8 / 8.1` 的版本。
  - `MinGit` 适合嵌入第三方桌面应用，体积比完整安装包更小（不含 Git Bash 与 POSIX 工具链，`git.exe` 位于 `cmd/`）。
  - `MinGit` 默认仍带一批智能体用不到的东西，构建的剪裁阶段会一并移除：Git Credential Manager 的 .NET/Avalonia UI（含 `SkiaSharp`、`Microsoft.Identity.*`、`msalruntime` 等，约 25 MB）、`scalar`、`tig`、`gitk`/`git gui`、vim/perl 与 Tcl/Tk 运行时、各语言文档树。剪裁后 `opt/git` 约 58 MB，保留 `git.exe`、原生依赖 DLL、`usr/bin` 下的 MSYS 运行时（shell 脚本用）和 `mingw32/libexec/git-core` 下的脚本。
  - 剪裁同时把 `etc/gitconfig` 的 `credential.helper` 从 `manager` 改为 `wincred`，并删除 MinGit 原带的、指向本机 `C:/Program Files/Git/etc/gitconfig` 的 `[include]` 段：否则装过 Git for Windows 的机器会重新启用已被删除的凭据管理器。
- Bash：`PortableGit 2.46.2` 的 bash 闭包（`usr/bin/bash.exe`、`usr/bin/sh.exe`、`usr/bin/msys-2.0.dll`，约 5.6 MB）
  - `MinGit` 是“非交互发行版”，设计上就不带 Git Bash：压缩包里根本没有 `bash.exe`，所以 `.sh` 的语法校验在没装 Git for Windows 的机器上只能跳过。
  - 因此从同一版本的 `PortableGit`（Git for Windows 官方发布，同为最后支持 Win7 的 2.46.2）里只抽 bash 闭包：两个可执行文件加 `msys-2.0.dll`，不带第二份 Git 树。
  - 注意取的是 `usr/bin/bash.exe`（2.1 MB，只静态导入 `KERNEL32.dll` 与 `msys-2.0.dll`），不是 `bin/bash.exe`：后者是 48 KB 的启动器，会去 exec `../usr/bin/bash.exe`，单独拷走等于发一个起不来的 shell。
  - 落位到 `opt/bash/bin` 后过三道门禁：`bash.exe` 的 Win7 导入门禁、DLL 闭包检查（非系统导入必须与二进制同目录，`api-ms-win-*`/`ext-ms-*` 除外）、真实 `bash -n` 冒烟（合法脚本必须通过、未闭合 `if` 必须报错），避免“在构建机上能起来、到用户机器上缺 DLL”。
  - `PortableGit` 发布形态是 7z 自解压包，构建机需要 7-Zip（与浏览器、7-Zip 组件同一解析器）；没有 7-Zip 的主机可用 `-BashArchivePath` 指向已解开的 PortableGit 目录，或用 `-SkipBash` 跳过该组件。
- capstone：`5.0.1`
  - `5.0.2` 的 `py3-none-win32` wheel 里 `capstone/lib/capstone.dll` 实际是 x86-64 镜像（上游打包错误，`win32` 与 `win_amd64` 两个 wheel 携带同一个 0x8664 DLL），32 位 Python 无法加载；`5.0.3` 起不再发布 win32 wheel。`5.0.1` 是同系列 API 且带真正的 i386 DLL。
  - 该问题暴露的是「逐个组件自己声明架构」不可靠：补充包在打包前会对 `opt/` 下所有 `exe/dll/pyd/node` 做一次全量 PE 架构门禁，出现与目标架构不符的文件直接构建失败。
- ripgrep：`14.1.0`
  - `14.1.1` 起的官方 Windows 二进制用 Rust 1.78+ 构建，静态导入 `bcryptprimitives.dll`（`ProcessPrng`）和 `api-ms-win-core-synch-l1-2-0.dll`（`WaitOnAddress`），这两个 DLL 从 Windows 8 才提供；在 32 位 Windows 7 上启动即崩溃并报 `Segmentation fault`。
  - `14.1.0` 是最后一个仍能在 Windows 7 运行的官方版本。构建脚本会校验 SHA256、PE 架构和导入表；若以后要升级到 `14.1.1+`，必须用 Rust `<= 1.77.2` 自行重编，否则门禁会直接失败。
  - 代价：`14.1.1` 才修复了正则内层字面量优化可能漏匹配的问题（ripgrep #2884），`14.1.0` 仍带该缺陷；若搜索正确性必须包含该修复，只能用 Rust `<= 1.77.2` 自行重编 `14.1.1`。
- 7-Zip：`25.01`（官方命令行版，`7z.exe` + `7z.dll`）
  - 7-Zip 官方至今支持 Windows 7；pin 到 `25.01` 还因为该版本修复了处理压缩包内符号链接的安全漏洞（CVE-2025-55188），而归档解压工具面对的正是外部来源的压缩包。
  - 固定使用官方安装器资产（本身是 7z SFX），构建机解包后只携带命令行对 `7z.exe` + `7z.dll` 进包；完整版解码器覆盖 `7z/zip/tar/gzip/xz` 与 Rar，`.rar` 无需再装 unrar（`extra` 包里的 `7za.exe` 不含 Rar）。
  - 入包前对两个文件跑与 ripgrep 相同的 PE 门禁：架构必须匹配目标，且不得静态导入 `bcryptprimitives.dll` / `api-ms-win-core-synch-l1-2-0.dll`（Win8+ 专属，25.01 实测干净）。
  - 构建机需要 7-Zip 来解开这个 SFX（与浏览器 mini_installer 解包同一依赖），CI 镜像自带；无 7-Zip 的主机可用 `-SkipSevenZip` 跳过该组件。
- PowerShell：`7.1.7 portable (win-x86 / win-x64 zip)`
  - `7.1.7` 是最后一个能在 Windows 7 上启动的 PowerShell 7：`7.2` 起基于 .NET 6，要求 Windows 8.1+；它也是最后一个提供自包含 win-x86 / win-x64 zip 的版本，清单按目标架构分别 pin 归档。
  - zip 自带 .NET 5 运行时、降级版 API-set shim 与 UCRT，解压即用：不写注册表、不需要管理员权限、不需要重启，这决定它（而不是需要系统级安装的 WMF 5.1）成为补充包的默认选择。
  - 目标机仍需打齐 Universal CRT（`KB2999226`）与 Visual C++ 2015-2019 运行库才能加载 .NET 5 宿主；即便缺失，执行命令工具会在启动探测失败后自动回退系统 Windows PowerShell（Win7 上是 2.0），不会出现整条命令链瘫痪。
  - 运行时按绝对路径优先选择 `opt/powershell/pwsh.exe`（可执行文件名不是 `powershell.exe`，靠 PATH 永远命中不了它），并把路径发布到 `WUNDER_POWERSHELL_EXE`；版本探测与实际启动使用同一个二进制。找不到发布变量时也会按 `WUNDER_HOME`、程序目录和其父目录直接探测补充包，避免未跑 bootstrap 的入口退回系统 shell。
  - 补充包 pwsh 的冷启动探测预算单独放宽到 15 秒（系统候选仍是 3 秒），首次被杀软扫描拖慢时不会让系统 PowerShell 抢先成为默认；若仍启动失败，先以系统 shell 顶替并在稍后自动重试补充包，不再把系统结果永久缓存。
  - 剪裁阶段会移除非 `en-US/zh-Hans/zh-Hant` 的语言资源目录与 `ref/` 引用程序集（约 22 MB），模型侧的工具说明会按 pwsh 7 的差异（无 `Get-WmiObject`、无 `-ComputerName` 参数等）单独下发。

## 入口命令

在仓库根目录执行：

```powershell
# Windows 7 32 位（兼容老设备）
powershell -ExecutionPolicy Bypass -File packaging/windows/scripts/build_windows_desktop_supplement.ps1 -Target win7 -Arch ia32
# Windows 10/11 x64（现代补充包）
powershell -ExecutionPolicy Bypass -File packaging/windows/scripts/build_windows_desktop_supplement.ps1 -Target win10
```

- `-Target` 选择组件清单：`win7` 默认 `ia32`（也支持显式 `-Arch x64`），`win10` 只支持 `x64`。
- 默认入口产出 `common` 档位补充包（当前唯一档位），并默认通过清华 Tuna 简单索引安装对应目标清单里的依赖。

如需重新下载官方压缩包：

```powershell
powershell -ExecutionPolicy Bypass -File packaging/windows/scripts/build_windows_desktop_supplement.ps1 -Target win7 -Arch ia32 -RefreshDownloads
```

如需切回官方 PyPI：

```powershell
powershell -ExecutionPolicy Bypass -File packaging/windows/scripts/build_windows_desktop_supplement.ps1 `
  -Target win7 `
  -Arch ia32 `
  -PythonPackageIndexUrl https://pypi.org/simple
```

如果外网波动导致官方包下载不稳定，也可以先手工准备两个压缩包，再直接喂给脚本：

```powershell
powershell -ExecutionPolicy Bypass -File packaging/windows/scripts/build_windows_desktop_supplement.ps1 `
  -Target win7 `
  -Arch ia32 `
  -PythonArchivePath C:\cache\python-3.8.10-embed-win32.zip `
  -GitArchivePath C:\cache\MinGit-2.46.2-32-bit.zip `
  -RgArchivePath C:\cache\ripgrep-14.1.0-i686-pc-windows-msvc.zip
```

### 剪裁与两步式构建

每次构建都会在打包前跑一次剪裁（`prune-supplement-stage.py`，PS 脚本只是它的调用方）：删除各 wheel 的 `tests`/`testdata`、与目标架构不符的 PE 文件（ia32 包里不允许出现 x64/arm64 的 exe/dll/pyd）、以及 MinGit 里智能体用不到的部分。随后依次执行：

- `git` 冒烟：用包内 `cmd\git.exe` 在临时仓库里 `init` / `commit` / `log`，验证 MSYS 运行时与 shell 脚本仍然可用。
- PE 架构门禁：扫描 `opt/` 下全部 PE 文件，出现一个不符架构的直接失败。
- 压缩打包。

有些构建环境（例如在带批量删除保护的 agent 运行时里执行）会拦截 `python.exe` 子进程的批量删除，剪裁步骤会被拒绝。这类主机用两步式构建：

```powershell
# 第一步：只做落位，跳过剪裁（末尾 PE 门禁会失败并提示下一步）
...build_windows_desktop_supplement.ps1 -Target win7 -Arch ia32 -SkipPrune
# 第二步：仅剪裁 + 冒烟 + 门禁 + 重新打包
...build_windows_desktop_supplement.ps1 -Target win7 -Arch ia32 -PruneOnly
```

`-PruneOnly` 不重新下载、不重装 Python 包，直接用现有 stage，几十秒即可产出干净的压缩包。

## 默认输出目录

- Win7：缓存与展开目录在 `temp_dir/win7-gnu-lab/win7-supplement/`，默认压缩包 `target/installer/payload/win7-x86/wunder-supplement-win7-ia32-common.zip`。
- Win10：缓存与展开目录在 `temp_dir/win10-supplement/`，默认压缩包 `target/installer/payload/win10-x64/wunder-supplement-win10-x64-common.zip`。
- `build.bat pack` 直接检索上述目录；显式传 `-BuildRoot` 时产物留在该构建根的 `dist/` 下。

压缩包内部目录结构是：

```text
opt/
  python/         （Win7 3.8.10 / Win10+ 3.13.7）
  node/           （仅 Win10+：Node.js 26 LTS；可用 `-SkipNode` 跳过）
  git/
  rg/
  ffmpeg/         （Win10+ 同时包含 ffprobe.exe）
  7zip/           （Win7 25.01 / Win10+ 26.06，7z.exe + 7z.dll；可用 `-SkipSevenZip` 跳过）
  powershell/     （Win7 7.1.7 / Win10+ 7.7.0，pwsh.exe；可用 `-SkipPowerShell` 跳过）
  browser/        （仅 Win7：Supermium 150，布局为 browser/chrome-win/chrome.exe；Win10+ 不内置，使用系统 Edge/Chrome；可用 `-SkipBrowser` 跳过）
README-<target>-supplement.txt
wunder-<target>-supplement.json
```

## 内置浏览器

**Win10/11 x64**：清单把 `python.installBrowser` 设为 `false`，补充包不再下载或携带 Chromium。运行时在 launch 模式下探测系统 Edge、系统 Chrome，并把命中的可执行文件写入 `executable_path`；因此 Win10/11 自带的 Edge 即可开箱使用，安装后的磁盘占用不再包含约 740 MB 的浏览器，安装包约缩小 250 MB。若目标机器精简掉了 Edge/Chrome，可后续单独提供浏览器包，或由用户自行安装 Chrome。如果共享目录里仍留有 Win7 的 32 位 Supermium 150，现代版会跳过它并探测系统 Edge/Chrome。

**Win7 x86**：原生 Chrome 在 Windows 7 上止步于 Chrome 109（已停止安全更新）。补充包改用 Supermium 150（`150.0.7871.323`，基于 Chromium 150 的 Windows 7 兼容分支，内核与网页兼容性/性能均优于 Chrome 109）。补充包默认自动准备 Supermium 150 win32 浏览器，导入后桌面版的 `browser_*` 工具和普通 `playwright.chromium.launch()` 脚本都开箱可用。

以下投喂方式针对 Win7 包：

- 布局：浏览器解到补充包的 `opt/browser/chrome-win/`，入口为 `opt/browser/chrome-win/chrome.exe`（Supermium 解出的 `Supermium/` 全部内容，包括其 `150.0.7871.323/` 版本目录，整体落到 `chrome-win/` 下），不再使用带 Playwright 版本号的 `chromium-1091` 目录。运行时通过 `WUNDER_BROWSER_BIN` 和补充包 Python 的 Playwright 适配器指向该可执行文件，桌面版 `browser_*` 工具与普通 `playwright.chromium.launch()` 都会自动使用它。若投喂的压缩包或目录顶层只有一层包裹目录（如 `Supermium/` 或 `chrome-win/`），脚本会保留其结构并重排到 `chrome-win/`；若解开后找不到 `chrome.exe`，会在解包结果中递归定位并重排，仍找不到则报错退出。ia32 档还会校验 `chrome.exe` 的 PE 架构必须是 32 位。
- 浏览器来源优先级：`-BrowserArchivePath` 显式路径、清单 `browser.archivePath`、仓库中已有的 Supermium 缓存；都找不到时，构建脚本自动下载清单中固定版本的 `supermium_150_32_nonsetup.zip` 并校验 SHA-256，再用 `Expand-Archive` 解包。只有遇到旧式 mini_installer（`.exe`/7z SFX）才需要 7-Zip；没有 7-Zip 时可显式传入已解开的浏览器目录。
- 投喂方式（二选一）：
  - 命令行参数（优先级更高）：
    ```powershell
    powershell -ExecutionPolicy Bypass -File packaging/windows/scripts/build_windows_desktop_supplement.ps1 `
      -Target win7 -Arch ia32 `
      -BrowserArchivePath <本地目录>\supermium_150_32_nonsetup.zip
    ```
  - 或在 `packaging/windows/scripts/win7-supplement-manifest.json` 的顶层 `browser.archivePath` 填入压缩包路径。
  - `-BrowserArchivePath` 既接受 `.zip` 压缩包，也接受已解开的浏览器目录；`-SkipBrowser` 可跳过内置浏览器。
- 获取途径：Supermium 官方 GitHub Releases（`win32ss/supermium`，如 `v150-r4` 的 `supermium_150_32_nonsetup.zip`），解压后的 `Supermium/` 目录或原始 zip 可直接投喂。浏览器二进制是否允许再分发由投喂者自行确认，本仓库不替使用者做合规结论。
- CI 构建：`.github/workflows/desktop-supplements.yml` 的 build-win7-ia32 已默认投喂 Supermium 150.0.7871.323 win32（win32ss/supermium 发布页 `v150-r4` 的 `supermium_150_32_nonsetup.zip`，pin 死 URL 并强制 SHA256 校验，浏览器 pin 以字面量并入 win7 缓存键，变更即触发重建）；本地默认构建也使用同一份清单 URL/SHA-256 自动准备浏览器。
- wunder 启动的补充包 Python 会用 `WUNDER_BROWSER_BIN` 补齐 Playwright 的默认 Chromium 路径。Win7 优先使用补充包里的 Supermium 150，Win10/11 没有适配的内置浏览器时依次探测系统 Edge、Chrome。旧版 `chromium-<revision>` 注册表布局仍兼容识别。脚本显式传入的 `executable_path`、`channel` 以及非空 `PLAYWRIGHT_BROWSERS_PATH` 保留原行为。

## 使用方式

推荐在桌面版设置中选择“导入补充包”，导入后新启动的工具立即生效。手动安装步骤：

1. 关闭使用该补充包的桌面版、命令行及工具进程。
2. 将对应目标的补充包（Win7 为 `wunder-supplement-win7-ia32-common.zip`，Win10+ 为 `wunder-supplement-win10-x64-common.zip`）解压到 `WUNDER_HOME`（默认用户主目录的 `.wunder`）。
3. 解压后确认共享 home 下出现：
   - `opt/python`
   - `opt/node`（Win10+ 包）
   - `opt/git`
   - `opt/bash`（若打包时未用 `-SkipBash` 跳过）
   - `opt/rg`
   - `opt/ffmpeg`
   - `opt/7zip`（若打包时未用 `-SkipSevenZip` 跳过）
   - `opt/powershell`（若打包时未用 `-SkipPowerShell` 跳过）
   - `opt/browser`（仅 Win7，或手动投喂浏览器的构建）
4. 重新启动桌面版或命令行。

两端启动时会自动：

- 从共享 home 探测补充包，不受程序安装目录和启动目录影响
- 将共享 home 下的 `opt/python`、`opt/python/Scripts`、`opt/node`、`opt/node/bin`、`opt/git/cmd`、`opt/git/bin`、`opt/bash/bin`、`opt/rg`、`opt/rg/bin`、`opt/ffmpeg/bin`、`opt/7zip`、`opt/powershell` 接入 `PATH`，重复导入不会重复累加
- 把 `opt/python/Lib/site-packages/playwright/driver`（Playwright 自带的 `node.exe`）接入 `PATH`；Win10+ 包另有 `opt/node` 排在它前面，裸 `node` 直接命中现代 Node，`.js`/`.ts` 校验与技能脚本不依赖驱动内部目录
- 把 `opt/powershell/pwsh.exe` 的绝对路径发布为 `WUNDER_POWERSHELL_EXE`，执行命令工具探测成功后即以它为默认 shell
- 发布 `WUNDER_BROWSER_BIN`，供 `browser_*` 和补充包 Python 使用。Windows 7 同时跳过 Playwright 的宿主依赖检查。

这样桥接层与智能体工具调用就能优先命中内置 Python / Git / rg / PowerShell。

## 兼容性提示

- Python 3.8 embeddable package 在 Win7 上建议配合 `KB2533623` 与 Universal CRT 更新使用。
- 便携 PowerShell 7 在 Win7 上依赖 Universal CRT（`KB2999226`）与 Visual C++ 2015-2019 运行库；缺失时执行命令工具自动回退系统 Windows PowerShell，命令不会失败，只是回到旧语法。
- Win7 的 `opt/ffmpeg` 仅内置 `ffmpeg`（eugeneware/ffmpeg-static `b4.4.1`），不含 `ffprobe`；依赖 `WUNDER_FFPROBE_BIN`/`ffprobe` 的音视频探测接口仍需系统或用户侧提供。Win10+ 包同时内置 `ffmpeg` 与 `ffprobe`（6.1.1），无需系统组件。
- Win10+ 包使用标准 `x86_64-pc-windows-msvc`（静态 CRT）构建，产物带现代 Windows 的 Segment Heap、长路径与 PerMonitorV2 DPI 清单；Win7 包仍是自有 `i686-win7-windows-gnu` 目标。
- `common` 档位（当前唯一档位）会额外内置 `pip / setuptools / wheel`，并按 `packaging/python/requirements-win7-common.txt`（Win7）或 `requirements-win10-common.txt`（Win10+）预装办公文档、数据库、图像视频与绘图库。
- 默认 Python 包索引为清华 Tuna：`https://pypi.tuna.tsinghua.edu.cn/simple`；如需切回官方源，可使用 `-PythonPackageIndexUrl https://pypi.org/simple`。
- 两条目标线都优先使用二进制 wheel，避免现场编译依赖；Win7 档位保持 Win7 友好。

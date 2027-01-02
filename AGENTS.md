# 仓库指南

## 品牌与形态命名（统一口径）

- 对外只有一个主品牌：**wunder（心舰）**，泛用型人工智能操作系统（**wunder = 模型 + 拘束器 + 运行环境**，即模型之外的一切）。形态一律用「wunder + 描述性后缀」称呼，不再使用代号隐喻：

| 统一名称 | 英文 | 定位 | 目录/产物 | 旧称（仅用于读旧文档与日志） |
| --- | --- | --- | --- | --- |
| wunder 桌面版 | wunder Desktop | 本地 AI 工作台，个人用户默认入口，主推应用 | `crates/wunder-desktop/`（`frontend/` 为 Slint UI） | 蛹 / Pupa |
| wunder 安卓版 | wunder Android | 桌面版的 Android 形态，复用 Slint 界面 | `crates/wunder-android/` | 茧 / Cocoon |
| wunder 命令行 | wunder CLI | 手工本地操作入口，终端驱动、脚本化、自动化 | `crates/wunder-cli/` | 舵机 / Helm / Servo |
| wunder 云端版 | wunder Cloud | 云端 AI 工作台，随服务端提供，浏览器访问 | `frontend/`（Vue3 + TS） | 蜂巢 / Hive / Beehive |
| wunder 服务端 | wunder Server | 用户与智能体管理平台 | `crates/wunder-server/` | 舰体 / Hull |
| wunder 管理端 | wunder Admin | 服务端自带的治理界面，面向管理员 | `web/`（原生 HTML + JS） | 舰桥 / Bridge |

- 行文中品牌已明确时可简称「桌面版 / 安卓版 / 命令行 / 云端版 / 服务端 / 管理端」。「心舰」保留为 wunder 的中文品牌名（如 3D 展示「眺望心舰」），不再用于指代任何具体形态。
- 代码标识符不改：crate 名、模块/函数/变量名、API 路径、CSS 类名、形态 id（hull/bridge/beehive/pupa/helm）、图片文件名等保持原样；统一只针对用户可见文案与文档。
- `docs/功能迭代.md`、`docs/经验教训.md` 等历史日志保留原文旧称，按上表对照理解；新写入的记录一律使用统一名称。

## 产物命名（构建脚本与 CI）

- 程序名统一：`wunder-desktop`（桌面版可执行文件；包名仍为 `wunder-frontend-slint`，UI 目录为 `crates/wunder-desktop/frontend/`）、`wunder-cli`、`wunder-android`（APK）、`wunder-server`。
- 发布物统一：`wunder-<形态>-<版本>-<os>-<arch>[.<变体>].<扩展名>`；版本取 `config/app_version.json`（不带 v 前缀），os 为 `linux` / `win7` / `win10` / `macos` / `android`，arch 为 `x86` / `x64` / `arm64`。
  - 例：`wunder-desktop-0.4.0-linux-x64.tar.gz`、`wunder-desktop-0.4.0-linux-x64.run`、`wunder-desktop-0.4.0-linux-x64.portable`、`wunder-desktop-0.4.0-win7-x86.exe`、`wunder-desktop-0.4.0-win7-x86-setup.exe`、`wunder-desktop-0.4.0-win10-x64-setup.exe`、`wunder-desktop-0.4.0-macos-arm64.tar.gz`、`wunder-cli-0.4.0-linux-x64`、`wunder-cli-0.4.0-win10-x64.exe`、`wunder-cli-0.4.0-macos-arm64.tar.gz`、`wunder-android-0.4.0-arm64.apk`。
  - Windows 两个版本同名补充包规则：`wunder-supplement-win7-ia32-common.zip`（老设备 32 位）与 `wunder-supplement-win10-x64-common.zip`（Win10/11 64 位现代组件）。
- 更新清单的 `os`/`arch` 字段沿用 Rust `std::env::consts`（`windows`/`linux`、`x86`/`x86_64`/`aarch64`），与发布物文件名解耦；补充包产物名保持 `wunder-supplement-*`（已发布清单按文件名引用），不要改名。
- Docker 镜像名保持不变：x86/x64 为 `wunder-x86`，arm64 为 `wunder-arm`，不要改成 `wunder-server:*`。
- 对外图标统一使用 `images/eva01-head.{svg,png,ico}`：Windows exe/安装器、Linux 桌面图标与安装器、安卓 launcher、托盘/窗口图标、管理端与云端版 favicon 均引用该素材。

## 总则

- wunder (心舰) 是一个面向组织或用户的**泛用型人工智能操作系统**：模型之外的一切都由它提供——**驾驭框架**（模型的拘束器，提供工具与连接外部世界的接口，驱动模型行动、治理权限与上下文）+ **运行环境**（浏览器、命令、文件、Python、文档等预制能力）；也就是 wunder = 模型 + 拘束器 + 运行环境。把目标交给智能体，它拆解任务、调用工具、交付结果。各形态定位见上表。各形态可独立运行或分发，共享同一引擎（wunder-runtime）与核心（wunder-core），桌面版与命令行不依赖服务端。
- 代码分层：`wunder-core`（核心：配置、鉴权、存储契约、执行策略）→ `wunder-runtime`（引擎：orchestrator、线程运行时、工具、渠道、网关）；服务端（server）、桌面版（desktop）、命令行（cli）三种可执行形态都构建在引擎之上，云端版（web）随服务端提供、无独立进程，桌面版与命令行不依赖服务端。
- 核心理念是对开发者来说一切都是接口，对大模型来说一切皆工具，对用户来说一切都是智能体线程
- 桌面版和命令行主要面向 32 位 win7、64 位 win10/11 和 ubuntu18.04：两个 Windows 版本都是正式桌面形态，Win7 保旧设备，Win10+ x64 用现代工具链与补充包（Python 3.13 / Node LTS / PowerShell 7.5+，浏览器复用系统 Edge/Chrome）
- 注意保持优雅的项目结构和模块组成，始终要考虑系统的运行效率，速度要快，内存占用要低
- 不要再往单个巨型代码文件中塞东西了，每个文件最好不要超过1000行，合理设计
- 每次完成任务，将实现内容（极简50字以内，前面一个凝练的标题）写入 `docs/功能迭代.md` 的分类区块，使用 `python scripts/update_feature_log.py --type <类型> --scope <范围> ...`；类型仅限：新增/变更/修复/性能/文档/重构/安全/工程/测试/移除/弃用。
- 不要尝试创建git分支或提交，这些交给用户，你git diff时可能会遇到出现了不是你修改的内容，没关系那是用户自己改的不用管他，你自行继续就可以了
- 当前开发处于原型阶段，老旧的代码和不合适的字段或架构直接移除保持项目干净
- 桌面版默认前端为 `crates/wunder-desktop/frontend/`（Rust + Slint）；Electron、Tauri 前端壳停止日常维护与功能迭代。云端版使用 `frontend/`（Vue3 + TypeScript），管理端为 `web/`（HTML + JS）。
- frontend中有大量的依赖库，搜索时会返回大量内容，一定要做好限制，不要直接搜索frontend的根目录
- 会话轮次拆分为“用户轮次/模型轮次”：用户每发送一条消息记 1 轮用户轮次；模型每执行一次动作（模型调用、工具调用或最终回复）记 1 轮模型轮次；一次会话可包含多轮用户轮次，每轮用户轮次可包含多轮模型轮次。
- 你在开发的过程中，其他开发者也会在修改文件，如果你遇到了不是你修改的文件，不必理会
- 反复出现的问题，值得后续参考的，写为一条简短的经验补充docs\经验教训.md里，避免下次再犯同样的错误，记得带上时间，有的经验早已过时
- 测试、代码、日志和文档记录中不要出现具体业务名称、真实身份、真实密钥、真实路径或暴露场景意图的示例值
- 写文档遵循形态定位基准：wunder=泛用型人工智能操作系统（模型 + 拘束器 + 运行环境），桌面版=本地 AI 工作台，云端版=云端 AI 工作台（web，随服务端提供），命令行=手工本地操作入口，服务端=用户与智能体管理平台；面向用户的文档以桌面版为主线
- 解决问题时应当从源头从后端或深层彻底重构修复，既是为了解决问题也是为了未来发展，不要一直在前端或表层缝缝补补
- 界面设计遵循极致精简：能快速解决问题，而不是凸显复杂的元素。默认路径尽量短，复杂能力按需展开；不堆叠装饰、状态说明与技术细节，技术复杂度留在引擎里
- 智能体线程的系统提示词一旦在该线程首次确定后保持冻结；长期记忆只允许在线程初始化时注入一次，后续轮次不得再次改写线程 system prompt，避免破坏大模型api的提示词缓存。
- 设计工具时，其本身的描述要详细，减少歧义，方便模型调用。返回的结果要精简明确节省上下文。
- 子智能体是主智能体临时创建的新工作单元；蜂群编排（蜂群工具、蜂房、编排态、team run、蜂群包）已全链路移除，不再支持与维护
- 智能体可同时拥有多个独立任务线程；调度、锁与实时状态均按任务线程隔离
- 性能是默认要求：避免无界队列、无界缓存、无分页查询、全量重算、深层 watch、大对象复制和长时间持锁。
- slint能使用官方标准控件的尽量使用，一定先使用skills\slint 技能提高开发效率，尽量保持官方做法
- 一些顽固性的状态问题，请使用skills\statechart技能来找出BUG并根治他
- 形式化证明与状态验证资料统一存放在 `docs/形式化证明/`：总索引和必做清单放根目录，每个主题的模型、配置、映射、反例图、结果摘要与复验说明放对应子目录；不得再分散到技术说明书、设计文档或 `tests/formal/`。复验脚本保留在 `scripts/`，真实代码回归保留在原测试位置，临时 TLC 状态、原始日志和完整运行报告写仓库外，仅将脱敏且有明确用途的证据归档。


## 管理端

- 管理端位于 `web/`，采用原生 HTML + JS 模块。新增业务逻辑放 `web/modules/`，样式放 `web/styles/`，共享小工具放 `web/shared/`。
- `web/app.js` 只做启动、导航和模块装配，不继续堆业务细节。
- 管理端是治理和调试界面，设计应密集、清晰、可扫描；不要做营销化布局或用户侧情绪化装饰。
- 管理端操作默认高风险，必须有清晰状态、错误反馈、确认边界和权限校验。前端确认不能替代后端鉴权。
- 管理端表格、日志和监控面板必须分页、筛选或限量，避免一次性渲染大量 DOM。

## 桌面版与命令行

- 桌面版默认使用 `crates/wunder-desktop/frontend/`，无参数启动即在同一进程通过 `wunder-desktop::NativeDesktop` 原生调用后端，不经本机 HTTP/WebSocket，不拉起 bridge 子进程。桌面版页面新增能力使用强类型 Rust façade；本地能力放 `crates/wunder-desktop/`，执行、工具与存储语义继续复用引擎（wunder-runtime）。独立 bridge 仅为已有兼容客户端保留。不要为了桌面版功能继续维护 Electron 或 Tauri 前端壳，也不要把停止维护前端壳理解为停止维护桌面版后端。
- 桌面版以后端能力、稳定性和性能为首要目标，前端清晰、直观、可用即可。保持原浅色云端版基调，不为追求 TS 端全部视觉效果引入 WebView、浏览器渲染链或重型组件。
- Markdown 采用最低必要能力：纯文本保底，可逐步支持段落、换行、列表和代码块；图片、表格、复杂 HTML、公式、图表及语法高亮不是必需项，可降级为可读文本、链接或占位提示。降级只影响展示，原始消息与复制内容必须完整保留。
- 流式输出的连续性优先于富文本完整性。优先复用后端既有 WebSocket 事件、去重、replay 与补水语义；不以收到完整回复后再做打字动画替代真实流式输出。
- 网络读取、事件处理与较重解析放在后台，UI 线程只应用必要的增量投影。按帧合并 token 增量，初始可采用约 16–33 ms 的刷新节奏并按实测调整；不得每个 token 都重建消息列表、复制全部历史或重新解析整条长消息。事件缓冲必须有界，合并文本增量时不得丢字，完成与错误状态及时落地。
- 长消息按块组织，已完成的块保持稳定，仅更新活动尾块；历史消息使用虚拟列表、限量加载和增量行更新。用户停留在底部时才自动跟随输出，上滚查看历史时保持位置；接收输出期间输入、选择、复制和滚动不能被长任务阻塞。
- 命令行/TUI 能力优先放 `crates/wunder-cli/`，复用引擎的 AppState、配置、工具和存储语义，不另起一套执行链路。
- 桌面版和命令行默认本地 SQLite，必须考虑离线、启动速度、路径权限、配置迁移和本地文件安全。
- 本地 bridge、LAN overlay、系统能力调用要最小权限、显式能力声明、可观测错误，不把系统能力默默暴露给远端。

## 环境工程
- 本地版本 桌面版和命令行 靠补充包预制运行环境，面向32位win7以及64位ubuntu18.04，包含supermium150（Chromium 150）python3.8 rg git ffmpeg等组件

- 服务版本 服务端 靠ubuntu22.04 docker镜像预制运行环境，部分可能频繁更新的组件，如remotion、blender等放置于config\runtime，通过挂载到镜像中使用；blender来自Debian bookworm官方源（与运行镜像同glibc/Python基线，纯CPU渲染），x64与arm64双架构同版本

- 安卓版本 安卓版 把整套运行环境装进 APK 自带：Ubuntu 24.04.1 LTS（noble）aarch64 rootfs 与静态 proot/busybox（operit 版，必须以 so 形式放 jniLibs——Android 拒绝 execve 应用私有目录里的可执行文件）随包分发，首次启动在应用私有目录解压、探测本内核可用的 proot 参数（含 --link2symlink、私有 /dev/shm）并生成 `wunder-shell` 包装器（POSIX `-lc` 契约，引擎只需把 `WUNDER_SHELL_BIN` 指过去）；安装期间全屏展示部署进度，完成后自动进主界面

- 安卓版本 运行环境分三块按需叠加，都随 APK 预置、全程离线：rootfs 之上的常用工具包（common，含 python3.12+pip、git、ripgrep、静态 ffmpeg、curl/wget/unzip/7z/procps/sqlite3/jq/tmux 等，以及图像/文档/短片字体；Python 依赖以 wheelhouse 放 `/opt/wunder/wheels`，设备端 `pip --no-index` 装进系统站点目录）、可选浏览器包（browser，Playwright + arm64 Chromium 放 `/opt/browser/chrome-linux/chrome`，就绪后才发布 `WUNDER_BROWSER_BIN`）；各包用版本 marker 判定，marker 变了才在设备上重解压。三件大资产不入 git，由 builders 脚本构建、`packaging/android/pack-runtime.sh` 打成 `wunder-android-runtime-arm64.tar.gz`，CI 从草稿 release 取；xz 压缩一律不能用 BCJ 过滤器（随包 busybox 1.36 解不了，会在设备上装完才报损坏），minSdk 26、页面按 16 KiB 对齐，仅发布 arm64-v8a（x86_64 仅供模拟器验证）

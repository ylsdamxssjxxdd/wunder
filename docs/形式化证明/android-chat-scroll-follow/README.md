# 安卓版长对话的跟随滚动

长对话里点发送、看模型流式输出、开关键盘、切线程、卡片收起时，屏幕上的“最新一行贴着
下沿”和“我正在读的那一段”是否保持。安卓版的聊天区直接复用桌面版的 `TimelineView`
（`crates/wunder-android/ui/mobile.slint:1299`），所以这里验证的是这条共享组件的意图与
几何，加上手机端自己的两件事：键盘会改可视高、切线程要按线程记位置。
两个模型：`ScrollFollow.tla` 是 HEAD（修复前）的实现；`ScrollFollowFixed.tla` 是工作区
里的最终实现（跟随中行原点补偿到 `tail`、底边变化同步一次基线、历史阅读记住逻辑
位置、按 owner 恢复 `(y, follow)`、手机端不再跑 16 ms 重试）。

## 结论

| 规则（读者的话） | 模型不变式 | HEAD | 最终实现（模型） |
| --- | --- | --- | --- |
| 最后一行下面不会出现空白 | `NoBlankBelow` | 成立 | 成立 |
| 跟着最新时，最新内容不会被推出屏幕 | `TailInSight` | **反例（16px 起）** | 成立 |
| 停在历史里时，被动重排只能钳到最近合法位置，不能改掉阅读位置；内容长回来要回原处 | `ReaderPlaceHeld` | **反例** | 成立 |
| 切到一条线程，落点是它离开时的位置 | `SwitchLandsOnMemory` | **反例** | 成立 |

- HEAD 的三条反例都可以在长对话里看到：跟随中被推出屏幕（发送、输出一段、键盘收放），
  读者停在历史里时被一次卡片收起改写位置且回不去，切线程沿用上一条线程的偏移。
- 最终实现的模型把三条都关掉了。**这只是设计层面的结论**：共享组件与安卓壳都已接线，
  手机上的逐帧行为还要模拟器验证（见“局限”）。
- 第三条特意不写成“读者一像素都不能动”：内容物理变短时钳到最近合法位置是对的，被禁止
  的是把钳制结果当成新的阅读位置（`want` 被改写），那样内容长回来后读者回不到原处。

## 四条规则

一个状态 = 一帧交给合成器的画面；每条规则都是状态谓词。

- `NoBlankBelow == Gap >= 0`：最新一行的下沿不会跑到可视区下沿之上。这是地板规则，
  防止另外三条靠“允许画面撒谎”通过。
- `TailInSight == f => Gap <= Slack`：只要还在跟随，最新内容最多掉到屏幕下沿之外 8px
  （`follow-slack`）。掉 16px 就是读者看得见的一帧。
- `ReaderPlaceHeld == ~f => y = Min(0, Max(want, Tail))`：画面必须正好是“读者的逻辑
  位置 `want` 钳到 `[tail, 0]`”。`want` 只由真实输入（滑动、发送、跳转、切线程恢复）
  改写；几何变化只重算 `y`。所以钳制本身合法，改写 `want` 才会让位置无法恢复。
- `SwitchLandsOnMemory == ~missed`：切线程那一步，落点必须是这条线程自己的
  `(y, follow)`。`missed` 只在切线程那一帧为真。

## 模型口径

- 抽象单位是“行”：`Slack = 1`（8px 重挂容差），`Grow = Shrink = 3`（一次流式提交或一张
  卡片收起 ≈ 24px）。两条线程：甲会流式增长，离开时停在尾部上方 1 行；乙更长，是停在
  尾部离开的。
- 几何事件与锚点写入在同一轮里可见，算同一帧；HEAD 的内容长高与定时器下一次贴底落在
  两个轮次，算两帧。这是“读者看到”的口径，也是 HEAD 反例存在的前提。
- HEAD 的 16 ms 定时器在下一帧补一次底（真实代码最多再补 2 次），模型只记这一次；晚到的
  补偿只会让反例更晚消失，不会掩盖它。
- 读者意图只看手指：`DragUp` 把画面带出 slack（`gap > Slack`）才放弃跟随；布局与几何
  变化既不放弃跟随，也不改 `want`。
- 不含：分屏、加载更早页、滚动条、iOS 回弹、列表虚拟化。切线程只建模“同帧恢复
  `(y, follow)`”这个结果；桌面版 `scroll-restore-*` 的 `restore-pending` 有限次重试没有
  单独建模。

## 代码映射

| 模型动作 | HEAD（修复前） | 最终实现（工作区） |
| --- | --- | --- |
| `Send` | `mobile.slint:1510` 置 `follow-output`，`timeline.slint:1217` 立即 `scroll-to-end()` | `mobile.slint:1528` 同左；共享 `scroll-to-end()`（`timeline.slint:1181`）只同步基线，行原点补偿（`:1389`）让像素不动 |
| `Append` | 内容长高，`timeline.slint:1266` 只重挂一次跟随 | `timeline.slint:1389` 行原点取 `tail`，底边同帧贴住 |
| `Reflow` | 内容变矮，`flickable.rs:940` 把 `content-y` 钳到新尾部，`want` 无处保存 | `mobile-display-y()`（`:1143`）只重算 `clamp(reading-y)`，逻辑位置不动 |
| `Resize` | 键盘/输入卡改可视高，`timeline.slint:1284` 重挂定时器 | `timeline.slint:1154` 底边一变就撤销手势许可、同步一次基线 |
| `SwitchToB/A` | `engine.rs:4067` 整批换行、`:4088` `stream_revision+1`；未接 `scroll-restore-*` | 安卓壳按 owner 记住 `(y, follow)`（`app.rs:4157`），新行进模型后同一 tick 调 `restore-transcript-view`（`:4316`）→ `restore-mobile-view`（`timeline.slint:1146`） |
| `DragUp` | `timeline.slint:1390` 手势帧、`:1301` 超过 slack 才放弃跟随 | 只有原生 `scrolled` 打开 `mobile-input`（`:1439`/`:1450`）；底边一变许可即失效，惯性帧在 `changed viewport-y`（`:1336`）里生效 |
| `DragDown` | 回到 slack 内就重挂并当场贴底 | 同左：`mobile-input-active` 期间同一段判断 |
| `FollowPass` | `timeline.slint:1185` 16 ms 定时器 | 不存在：`follow-timer` 以 `!root.mobile` 为条件（`:1215`–`:1216`） |

HEAD 的行号按 `git show HEAD:` 的版本给；工作区行号是 2026-11-29 的快照，文件仍在并行
改动，行号会推移，定位以符号/函数名为准（HEAD 列不受影响）。`flickable.rs` 的完整路径是
`crates/wunder-desktop/frontend/vendor/i-slint-core-1.19/items/flickable.rs`。

壳层的 owner→`(y, follow)` 记忆有界（`TranscriptViewports::LIMIT = 48`）；没见过的 owner
返回 `(0, true)`，也就是首次打开落尾部；切线程时先记住旧线程，再在新行入模型后的同一个
UI tick 里恢复。

## 反例

图都是 TLC 反例轨迹：绿框是 HEAD 规则被破坏的那一帧（修复模型不再落到它），带
`with the fix` 的蓝框是修复后同一步的去向；框的底色按读者场景分组，含义见各图 Legend。
图内标题里的 `bug N` 是生成那一次运行的轨迹序号，与文件名无关。

### 1. 切到另一条长线程，落点不是这条线程的位置（`SwitchLandsOnMemory`）

[反例图](./switch-to-long-thread.png) · [Mermaid 源文件](./switch-to-long-thread.mmd)

在甲线程跟着最新（最新一行贴着下沿），切到更长的乙线程：HEAD 沿用甲的 `content-y`，乙的
尾部比它低，这一帧最新一行落在下沿之外 16px；`follow-output` 仍是上一条线程的 `true`，
要等下一帧贴底才回来。如果读者当时停在历史里（`follow-output = false`），就一直停在这个
借来的偏移上。最终实现按 owner 恢复 `(y, follow)`，乙线程停在尾部离开就落尾部。

### 2. 键盘或输入卡改变可视高，最新一行被推出屏幕（`TailInSight`）

[反例图](./keyboard-tail-clipped.png) · [Mermaid 源文件](./keyboard-tail-clipped.mmd)

跟着最新时视口变矮 16px：尾部随之上移，`content-y` 不动，最新一行落到下沿之外 16px，
16 ms 后才补回。安卓的输入法动画每 30 ms 推一次可视高（`app.rs` 的 IME follow），发送、
收起键盘时这一帧会反复出现——就是“一直在抖”的直接机制。`Append` 走同一机制，模型里另有
一条内容长高造成的 24px 反例。

### 3. 停在历史里读，一次重排改写了阅读位置（`ReaderPlaceHeld`）

[反例图](./reader-position-rewritten.png) · [Mermaid 源文件](./reader-position-rewritten.mmd)

读者上滑两行（16px）停在历史里，一张思考/工具卡片收起，内容矮 24px，尾部下移越过读者
位置，越界钳制把 `content-y` 钳到新尾部：这一步本身合法。但 HEAD 里 `content-y` 就是
唯一的位置记录，钳制把“读者在哪”写成了底部；键盘再变高时，画面停在离下沿 16px 的地方，
回不到两行上滑留下的那个逻辑位置。最终实现把逻辑位置单独存进 `mobile-reading-y`，钳制只
影响画出来的那一帧；修复框落在 8px，就是同一逻辑位置在更矮视口下的合法落点。

## 结果摘要

TLC 全空间枚举（`--cover` 只影响图，不影响计数）：

| 模型 | 可达状态 | 生成状态 | 结论 |
| --- | --- | --- | --- |
| `ScrollFollow.tla`（HEAD） | 1931 | 11626 | `TailInSight`、`ReaderPlaceHeld`、`SwitchLandsOnMemory` 各报反例；`TypeOK`、`NoBlankBelow` 通过 |
| `ScrollFollowFixed.tla`（最终实现） | 360 | 2077 | 五条规则全部通过 |

两列分别是 TLC 的 `distinct states` 与 `states generated`（只用 `NoBlankBelow` 跑到穷尽，
搜索深度 16 / 12）；逐条规则报反例时 TLC 会在第一个反例停下，所以状态数更小。

图上编号路径有几十条，因为规则逐帧检查：同一类问题在不同偏移、手势窗口、线程下的每一帧
各算一个状态。归档的三张图是每条规则最短的一条。

## 复验

仓库根目录、离线（不自带 TLC，用现成的 `tla2tools.jar` 与 JDK 17）：

```bash
export TLA2TOOLS=/path/to/tla2tools.jar
export JAVA=/usr/bin/java
# 逐条规则跑 TLC（十几秒）+ 出一遍图（约 3–5 分钟）
python3 scripts/check_chat_scroll_formal.py --keep
# 只核验结论，不出图（不到一分钟）
python3 scripts/check_chat_scroll_formal.py --no-png
```

脚本先逐条规则直接跑 TLC（结论明确），再调 statechart 出图与反例路径，并检查没有“没有
代码出处的条件”。等价的手工命令：

```bash
models=docs/形式化证明/android-chat-scroll-follow/models
node skills/statechart/scripts/statechart.mjs from-spec "$models/ScrollFollow.tla" \
  --fixed "$models/ScrollFollowFixed.tla" \
  --expect-broken TailInSight --expect-broken ReaderPlaceHeld \
  --expect-broken SwitchLandsOnMemory \
  --title '安卓版长对话跟随滚动' --cover --png --out "$(mktemp -d)/report"
```

`node` 指向 Playwright 自带的 driver 时，statechart 的画图子进程会挂住；用
`NODE=/usr/local/bin/node` 指定系统 node（脚本会透传）。

### 真实代码侧的旁证

共享 `TimelineView` 的桌面探针可以直接驱动真实组件（Xvfb 下）：

```bash
cd crates/wunder-desktop/frontend
WUNDER_SCROLL_FOLLOW_PROBE=1 WUNDER_SCROLL_FOLLOW_STREAM=1 WUNDER_SCROLL_PROBE_SIZE=1000x760 \
  xvfb-run -a target/debug/wunder-desktop --scroll-probe "$(mktemp -d)"
```

实测（本机 2026-11-29）：打开即在尾部 `y = -24028`（`follow=true`）；滚轮上移 32px 后
`y = -23996`、`follow=false`、返回按钮出现；期间持续推流（每帧 `stream_updates+1`）读者
位置不动；滚回尾部后 `y = -24028`、`follow=true`、按钮消失。也就是说**手势路径本身没有
把读者拖走**，桌面与手机共用同一段逻辑；安卓的差别只有“可视高随键盘变、切线程要恢复
位置、布局时序”，正是模型里 `Resize`、`SwitchTo*` 和“内容/定时器分两帧”的来源。

## 局限与待验证

- **帧口径未上手机逐帧验证**。模型把“一个事件循环轮次写完的属性”算一帧；真实 Slint 可能
  在同一帧里合并多次写入，若合并，反例的那一帧可能不会呈现在屏幕上。最需要在模拟器上
  确认：长对话流式输出时反复开合键盘，逐帧量最新一行到下沿的间距；发送瞬间量是否有两跳。
- 模型不含行高变化的来源（谁让内容长高/变矮），每次变化都当作一次布局提交；“卡片收起”
  取的是手机上 `mobile: true` 的内联卡片。
- 切线程的记忆用常量 `MemAbove = 1` 表示“停在尾部上方一行”，只覆盖“停在尾部/停在历史”
  两种落点，不覆盖任意偏移。
- 模型把每次 `DragUp` 当作真实手指输入。安卓壳用 `mobile-input` / `mobile-input-tail`
  的许可窗口（`timeline.slint:1142`/`:1450`）避免布局与惯性帧被误判成手势；这一层没有
  单独建模，它只会减少伪手势，不在四条规则的覆盖范围。
- 最终实现的 `want` 与 `restore-mobile-view` 按当前设计建模；如果落地时改成别的
  口径（例如只记偏移不记 follow），`SwitchTo*` 与 `ReaderPlaceHeld` 需要同步。
- 桌面探针只覆盖桌面路径；安卓壳的按线程恢复已接线（`app.rs:4157`/`:4316`），但设备上的
  逐帧表现仍未验证。

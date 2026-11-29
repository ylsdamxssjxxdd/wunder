------------------------- MODULE ScrollFollowFixed -------------------------
\* 安卓版长对话的滚动意图与几何：最终实现（设计已在工作区落地，行为待设备验证）。
\*
\* 与 ScrollFollow.tla 同一套事件与规则，口径换成手机端的最终设计：
\*   1) 跟随中“画出来的下沿就是最新”：`rows-column.y = display - content-y`，
\*      display 取 tail（timeline.slint:1389），底边一变，这一帧就贴在屏幕上，
\*      不等定时器。
\*   2) 底边变化时撤销上一手势的许可并同步一次原生基线（timeline.slint:1154
\*      `changed bottom-offset`；`scrolled` 的 mobile-input 分支在 :1450）；手机端
\*      不再跑 16 ms 重试（follow-timer 以 `!root.mobile` 为条件，:1216）。
\*   3) 历史阅读记住“逻辑位置”`want`：几何变化只重算能画出来的位置
\*      `y = clamp(want, tail, 0)`，不改 want；内容长回原高时画面回到原处。
\*      钳制到最近合法位置是允许的，被禁止的是把钳制结果当成新的阅读位置。
\*   4) 切线程时壳层按 owner 记住 (y, follow)，在同一个 UI tick 里恢复
\*      （共享组件 `restore-mobile-view(y, follow)`，timeline.slint:1146；安卓壳
\*      `restore-transcript-view`，app.rs:4157 记、:4316 恢复）：切回停在尾部的
\*      线程就落尾部并恢复跟随，切回停在中间的线程就落回原偏移。
\*
\* 注意：README 只把模型结论当“设计成立”；设备上的逐帧行为仍需模拟器验证。
EXTENDS Naturals

Min(a, b) == IF a <= b THEN a ELSE b
Max(a, b) == IF a >= b THEN a ELSE b

CONSTANTS Slack, VTall, VShort, HA0, HB, MemAbove, Grow, Shrink

VARIABLES thread, hA, v, y, want, f, gest, missed

vars == <<thread, hA, v, y, want, f, gest, missed>>

H == IF thread = "A" THEN hA ELSE HB
V == v
Tail == Min(0, V - H)
Gap == y - Tail
\* 甲线程离开时停在尾部上方 MemAbove 行（内容坐标，随内容一起固定）。
MemA == Min(0, V - hA) + MemAbove

TypeOK ==
    /\ thread \in {"A", "B"}
    /\ hA \in (HA0 - Grow) .. (HA0 + Grow)
    /\ v \in {VShort, VTall}
    /\ y \in (VShort - (HA0 + Grow)) .. 0
    /\ want \in (VShort - (HA0 + Grow)) .. 0
    /\ f \in BOOLEAN
    /\ gest \in 0 .. 2
    /\ missed \in BOOLEAN

Init ==
    /\ thread = "A"
    /\ hA = HA0
    /\ v = VTall
    /\ y = Min(0, VTall - HA0)
    /\ want = y
    /\ f = TRUE
    /\ gest = 0
    /\ missed = FALSE

\* 点发送：读者要求回到最新，意图与画面一起落到当前尾部。
Send ==
    LET t == Tail IN
    /\ ~f
    /\ f' = TRUE
    /\ y' = t
    /\ want' = t
    /\ missed' = FALSE
    /\ UNCHANGED <<thread, hA, v, gest>>

\* 输出一段：跟随中意图就是最新，画面同帧贴住；停历史时意图不动，画面只重算钳制。
Append ==
    LET nh == hA + Grow
        nt == Min(0, v - nh)
        nw == IF f THEN nt ELSE want
    IN
    /\ thread = "A"
    /\ nh <= HA0 + Grow
    /\ hA' = nh
    /\ want' = nw
    /\ y' = Min(0, Max(nw, nt))
    /\ UNCHANGED <<thread, v, f, gest, missed>>

\* 卡片收起：内容变矮，读者位置保留在 want 里，画面钳到最近合法位置。
Reflow ==
    LET nh == hA - Shrink
        nt == Min(0, v - nh)
        nw == IF f THEN nt ELSE want
    IN
    /\ thread = "A"
    /\ nh >= HA0 - Grow
    /\ hA' = nh
    /\ want' = nw
    /\ y' = Min(0, Max(nw, nt))
    /\ UNCHANGED <<thread, v, f, gest, missed>>

\* 键盘/输入卡改可视高：同样的口径。
Resize ==
    LET nv == IF v = VTall THEN VShort ELSE VTall
        nt == Min(0, nv - H)
        nw == IF f THEN nt ELSE want
    IN
    /\ v' = nv
    /\ want' = nw
    /\ y' = Min(0, Max(nw, nt))
    /\ UNCHANGED <<thread, hA, f, gest, missed>>

\* 切到另一条线程：恢复它自己的 (y, follow)——乙线程是停在尾部离开的。
SwitchToB ==
    LET nt == Min(0, v - HB) IN
    /\ thread = "A"
    /\ thread' = "B"
    /\ want' = nt
    /\ y' = nt
    /\ f' = TRUE
    /\ missed' = FALSE
    /\ UNCHANGED <<hA, v, gest>>

\* 切回原线程：恢复甲线程离开时的位置（尾部上方 MemAbove 行，不在跟随）。
SwitchToA ==
    LET nt == Min(0, v - hA)
        nm == Min(0, Max(MemA, nt))
    IN
    /\ thread = "B"
    /\ thread' = "A"
    /\ want' = nm
    /\ y' = nm
    /\ f' = FALSE
    /\ missed' = (nm # MemA)
    /\ UNCHANGED <<hA, v, gest>>

\* 真实输入改意图：手指上滑超过 slack 才把阅读交还给读者。
DragUp ==
    LET ny == y + 1
        nf == IF f /\ ((ny - Tail) > Slack) THEN FALSE ELSE f
    IN
    /\ y < 0
    /\ y' = ny
    /\ want' = ny
    /\ f' = nf
    /\ gest' = 2
    /\ missed' = FALSE
    /\ UNCHANGED <<thread, hA, v>>

\* 手指滑回底部：回到 slack 之内就挂上跟随，意图改成“最新”。
DragDown ==
    LET re == ~f /\ (((y - 1) - Tail) <= Slack)
        ny == IF re THEN Tail ELSE y - 1
    IN
    /\ y > Tail
    /\ y' = ny
    /\ want' = ny
    /\ f' = IF re THEN TRUE ELSE f
    /\ gest' = 2
    /\ missed' = FALSE
    /\ UNCHANGED <<thread, hA, v>>

GestureTick ==
    LET ng == gest - 1 IN
    /\ gest > 0
    /\ gest' = ng
    /\ UNCHANGED <<thread, hA, v, y, want, f, missed>>

\* 手机端没有“下一帧重试”：锚点随几何一次提交。
Next ==
    \/ Send \/ Append \/ Reflow \/ Resize
    \/ SwitchToB \/ SwitchToA
    \/ DragUp \/ DragDown \/ GestureTick

Spec == Init /\ [][Next]_vars

NoBlankBelow == Gap >= 0
TailInSight == f => Gap <= Slack
ReaderPlaceHeld == ~f => y = Min(0, Max(want, Tail))
SwitchLandsOnMemory == ~missed

=============================================================================

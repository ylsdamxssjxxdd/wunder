-------------------------- MODULE ScrollFollow --------------------------
\* 安卓版长对话的滚动意图与几何：HEAD 实现（修复前）。
\*
\* 一个状态 = 一帧交给合成器的画面：同一轮里写完的属性（几何变化、越界钳制、
\* 定时器里的跟随写入）在同一帧可见；而“内容长高”和“定时器下一次贴底”落在两个
\* 轮次，因此是两个状态。规则说的“读者看到”，就是这个状态。
\*
\* 代码依据（crates/wunder-desktop/frontend/ui/timeline.slint，HEAD；
\* 安卓版 crates/wunder-android/ui/mobile.slint:1281 直接复用同一组件）：
\*   tail-y()                            timeline.slint:1133
\*   scroll-to-end()                     timeline.slint:1156（先写 follow-y 再写 content-y）
\*   follow-timer                        timeline.slint:1185（16 ms，最多再补 2 次）
\*   changed follow-output               timeline.slint:1217（立即 scroll-to-end，不看手势）
\*   changed stream-revision / transcript-height / transcript-visible-height
\*                                       timeline.slint:1259 / 1266 / 1284（重挂）
\*   changed viewport-y                  timeline.slint:1301（上移超过 slack 才放弃跟随）
\*   scrolled                            timeline.slint:1390（手势帧内不跟随）
\*   越界钳制                            crates/wunder-desktop/frontend/vendor/i-slint-core-1.19/items/flickable.rs:940
\* 发送：crates/wunder-android/ui/mobile.slint:1510（“发送即回到最新”）
\* 切线程：crates/wunder-android/src/engine.rs:4067 整批换行、:4088 stream_revision+1；
\*         mobile.slint 未接 scroll-restore-*，follow-output 也不在切线程时复位。
\*
\* HEAD 只存一个 content-y：它既是画出来的位置，也是应用记住的“读者位置”。几何
\* 变化把越界的 content-y 钳回尾部，钳制结果就成了新的读者位置——下面第三条规则
\* 说的是这件事：钳到最近的合法位置可以，但不能因此把阅读位置改写掉。
\*
\* 单位是“行”：Grow/Shrink = 3 行（一次输出或一张卡片收起），Slack = 1 行 = 8px。
EXTENDS Naturals

Min(a, b) == IF a <= b THEN a ELSE b
Max(a, b) == IF a >= b THEN a ELSE b

CONSTANTS Slack, VTall, VShort, HA0, HB, MemAbove, Grow, Shrink

VARIABLES thread, hA, v, y, want, f, gest, missed

vars == <<thread, hA, v, y, want, f, gest, missed>>

H == IF thread = "A" THEN hA ELSE HB
V == v
Tail == Min(0, V - H)
\* 画面上的尾部间距：0 表示最新一行贴着可视区下沿。
Gap == y - Tail
\* 读者在甲线程离开时停在尾部上方 MemAbove 行（内容坐标随内容固定）。
MemA == Min(0, V - hA) + MemAbove
\* 合法位置：把意图钳进 [Tail, 0]。
Placed(p) == Min(0, Max(p, Tail))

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

\* 点发送：mobile.slint:1510 置 follow-output，changed follow-output 立即贴底。
Send ==
    LET t == Tail IN
    /\ ~f
    /\ f' = TRUE
    /\ y' = t
    /\ want' = t
    /\ gest' = gest
    /\ missed' = FALSE
    /\ UNCHANGED <<thread, hA, v>>

\* 流式输出一段：layout 不会因为内容长高而移动视口，只重挂一次跟随。
Append ==
    LET nh == hA + Grow IN
    /\ thread = "A"
    /\ nh <= HA0 + Grow
    /\ hA' = nh
    /\ UNCHANGED <<thread, v, y, want, f, gest, missed>>

\* 卡片收起：内容矮 3 行，越界钳制在同一轮把 content-y 钳到新尾部。
Reflow ==
    LET nh == hA - Shrink
        nt == Min(0, v - nh)
        ny == Min(0, Max(y, nt))
    IN
    /\ thread = "A"
    /\ nh >= HA0 - Grow
    /\ hA' = nh
    /\ y' = ny
    /\ UNCHANGED <<thread, v, want, f, gest, missed>>

\* 键盘/输入卡改可视高。
Resize ==
    LET nv == IF v = VTall THEN VShort ELSE VTall
        nt == Min(0, nv - H)
        ny == Min(0, Max(y, nt))
    IN
    /\ v' = nv
    /\ y' = ny
    /\ UNCHANGED <<thread, hA, want, f, gest, missed>>

\* 切到另一条更长的线程：沿用上一条线程的 content-y 与 follow-output。
SwitchToB ==
    LET nt == Min(0, v - HB)
        ny == Min(0, Max(y, nt))
    IN
    /\ thread = "A"
    /\ thread' = "B"
    /\ y' = ny
    /\ want' = ny
    /\ missed' = ((ny - nt) > Slack)
    /\ UNCHANGED <<hA, v, f, gest>>

\* 切回原线程：同样没有记忆，落在乙线程的位置上。
SwitchToA ==
    LET nt == Min(0, v - hA)
        ny == Min(0, Max(y, nt))
    IN
    /\ thread = "B"
    /\ thread' = "A"
    /\ y' = ny
    /\ want' = ny
    /\ missed' = (ny # MemA)
    /\ UNCHANGED <<hA, v, f, gest>>

\* 手指上滑看历史：超过 slack 才放弃跟随（timeline.slint:1390 / :1301）。
DragUp ==
    LET ny == y + 1
        nd == IF f /\ ((ny - Tail) > Slack) THEN FALSE ELSE f
    IN
    /\ y < 0
    /\ y' = ny
    /\ want' = ny
    /\ f' = nd
    /\ gest' = 2
    /\ missed' = FALSE
    /\ UNCHANGED <<thread, hA, v>>

\* 手指滑回底部：回到 slack 之内就挂上跟随并当场贴底。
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

\* 跟随定时器：只要还在跟随、手势窗口已过、又不在尾部，下一帧就贴回去。
FollowPass ==
    LET t == Tail IN
    /\ f
    /\ gest = 0
    /\ y # t
    /\ y' = t
    /\ want' = t
    /\ UNCHANGED <<thread, hA, v, f, gest, missed>>

Next ==
    \/ Send \/ Append \/ Reflow \/ Resize
    \/ SwitchToB \/ SwitchToA
    \/ DragUp \/ DragDown \/ GestureTick \/ FollowPass

Spec == Init /\ [][Next]_vars

NoBlankBelow == Gap >= 0
TailInSight == f => Gap <= Slack
\* 停在历史里时，画面必须是“读者位置钳到最近合法位置”的结果：钳制本身可以，
\* 但读者位置不能被钳制改写；内容长回原高时要回到原处。
ReaderPlaceHeld == ~f => y = Min(0, Max(want, Tail))
SwitchLandsOnMemory == ~missed

=============================================================================

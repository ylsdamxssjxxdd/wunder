// 图上的话只描述读者看得见的事：在哪条线程、追不追最新、最新一行离屏幕
// 下沿多远、切回来有没有落在原处、画面是不是还停在读者自己的位置上。
// 1 个模型单位 = 8px（follow-slack），Grow/Shrink = 3 个单位 = 24px。
// HB 是 cfg 里的常量 14：另一条线程的内容高度。
const HB = 14;

const tail = (v) => Math.min(0, v.v - (v.thread === "A" ? v.hA : HB));
const gap = (v) => v.y - tail(v);
const clamped = (v) => Math.min(0, Math.max(v.want, tail(v)));

export const readerActions = ["Send", "DragUp", "DragDown", "SwitchToB", "SwitchToA"];

export function state(v) {
  const where = v.thread === "A" ? "原线程" : "另一条长线程";
  let text = where + "，" + (v.f ? "跟着最新" : "停在历史里");
  const g = gap(v);
  text += g === 0 ? "，最新一行贴着下沿" : "，最新一行在屏幕下沿之外 " + g * 8 + "px";
  if (v.gest > 0) text += "，手指还在屏幕上";
  if (!v.f && v.y !== clamped(v)) text += "，已经回不到原来的位置";
  // missed 只会由最近一次切换置上：切到乙是“切过来”，切回甲是“切回来”。
  if (v.missed) text += v.thread === "A" ? "，切回来没落在原位" : "，切过来没落在原位";
  return text;
}

export function step(action) {
  return {
    Send: "点发送",
    Append: "模型输出一段，内容长高",
    Reflow: "思考/工具卡片收起，内容变矮",
    Resize: "键盘或输入卡改变高度",
    SwitchToB: "切到另一条长线程",
    SwitchToA: "切回原线程",
    DragUp: "手指上滑看历史",
    DragDown: "手指滑回底部",
    GestureTick: "手势窗口走掉一帧",
    FollowPass: "下一帧对齐到最新",
  }[action];
}

export function group(v) {
  if (v.missed) return "落点不是这条线程的位置";
  if (!v.f && v.y !== clamped(v)) return "阅读位置已被改写";
  if (v.f) return "跟着最新";
  return "停在历史里";
}

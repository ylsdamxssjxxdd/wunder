# -*- coding: utf-8 -*-
# The context window card opened from the composer's model trigger.

ENTRIES = [
    ("cx_title", "脑图", "Mind map"),
    ("cx_estimate", "估算", "Estimated"),
    ("cx_measured", "已计量", "Measured"),
    ("cx_summary", "已用 {} · 剩余 {} · 承载 {} 轮对话", "{} used · {} free · {} turns", ["pct", "free", "turns"]),
    ("cx_free", "剩余", "Free"),
    ("cx_more_items", "另外 {} 项", "{} more", ["count"]),
    ("cx_item_prompt", "提示词", "Prompt"),
    ("cx_item_reminder", "提醒", "Reminders"),
    ("cx_item_tool", "工具定义", "Tool definition"),
    ("cx_image", "图片 ×{}", "Images ×{}", ["count"]),
    ("cx_turn", "第 {} 轮", "Turn {}", ["count"]),
    ("cx_item_other", "内容", "Content"),
    ("cx_part_system", "系统", "System"),
    ("cx_part_tools", "工具", "Tools"),
    ("cx_part_files", "图片", "Images"),
    ("cx_part_results", "结果", "Results"),
    ("cx_part_chat", "会话", "Chat"),
    ("cx_part_compaction", "压缩", "Compaction"),
    # The compaction block inside the map canvas. It names what the compaction
    # folded away (source), what it left behind (summary excerpt), and how far
    # the prompt fell — never a badge, never a share of the map.
    ("cx_compact_title", "上下文压缩", "Context compaction"),
    ("cx_compact_source_line", "来源：{}", "From: {}", ["source"]),
    ("cx_compact_summary_line", "摘要：{}", "Summary: {}", ["preview"]),
    (
        "cx_compact_sources_unknown",
        "来源：这次压缩没有记录折叠了哪些工作",
        "From: the record does not say what this compaction replaced",
    ),
    ("cx_compact_reclaim", "{} → 约 {}", "{} → ~{}", ["before", "after"]),
    (
        "cx_compact_continuation",
        "这次压缩只留下了续接说明，没有摘要正文。",
        "This compaction kept only a continuation note; there is no summary body.",
    ),
    (
        "cx_compact_thread",
        "此线程已手动压缩；最近一次请求还没有压缩记录，所以这里只报线程状态。",
        "This thread was compacted manually. The last request has no compaction record yet, so only the thread state is shown.",
    ),
    (
        "cx_compact_text_released",
        "摘要正文只保留在当前进程内，重启或释放后不可查看。",
        "The summary text lives only in this process; it is gone after a restart or release.",
    ),
    (
        "cx_compact_no_text",
        "摘要正文暂不可读。",
        "The summary text cannot be read right now.",
    ),
    (
        "cx_compact_open_empty",
        "查看上次压缩",
        "View the last compaction",
    ),
    # A row's tool calls: collapsed rows name the call the same way its result
    # row does, and only the open row carries arguments.
    ("cx_calls_title", "工具调用", "Tool calls"),
    ("cx_call_label", "{} #{}", "{} #{}", ["name", "count"]),
    # 一页之后还有调用：点这一行继续取，不把它们丢掉。
    ("cx_calls_more", "另外 {} 次调用", "{} more calls", ["count"]),
    (
        "cx_call_released",
        "参数只保留在当前进程内，重启或释放后不可查看。",
        "Arguments live only in this process; they are gone after a restart or release.",
    ),
    (
        "cx_call_has_result",
        "对应结果 #{} 在本次请求里",
        "Result #{} is in this request",
        ["count"],
    ),
    (
        "cx_call_no_result",
        "本次请求没有这次调用的结果",
        "This request has no result for this call",
    ),
    ("cx_item_summary", "压缩摘要", "Summary"),
    ("cx_item_continuation", "续接", "Continuation"),
    ("cx_item_resumed", "续接工作", "Resumed work"),
    (
        "cx_no_request",
        "本线程还没有发出请求；第一次发送后，这里显示它实际占用的构成。",
        "This thread hasn't sent a request yet. After the first send this shows what it was made of.",
    ),
    ("cx_open", "查看上下文", "Open context"),
    (
        "cx_text_released",
        "正文只保留在当前进程内，重启或释放后不可查看。",
        "Text lives only in this process; it is gone after a restart or release.",
    ),
]

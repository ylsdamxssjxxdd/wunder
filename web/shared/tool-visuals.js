const TOOL_ICON_RULES = [
  { keywords: ["用户世界工具", "user_world", "user world"], icon: "fa-earth-asia" },
  { keywords: ["桌面控制", "desktop_control", "desktop control"], icon: "fa-computer-mouse" },
  { keywords: ["手机控制", "phone_control", "phone control", "mobile_control"], icon: "fa-mobile-screen" },
  { keywords: ["安卓屏幕", "android_screen", "android screen", "screen_capture"], icon: "fa-display" },
  { keywords: ["安卓通知", "android_notifications", "android notifications", "notification_listener"], icon: "fa-bell" },
  { keywords: ["计划面板", "计划看板", "update_plan", "plan board"], icon: "fa-table-columns" },
  { keywords: ["问询面板", "question_panel", "ask_panel", "question panel"], icon: "fa-circle-question" },
  { keywords: ["目标态", "目标工具", "goal", "goal mode"], icon: "fa-bullseye" },
  { keywords: ["浏览器", "browser", "browser"], icon: "fa-window-maximize" },
  { keywords: ["技能调用", "skill_call", "skill_get"], icon: "fa-book-open" },
  { keywords: ["子智能体控制", "subagent_control"], icon: "fa-diagram-project" },
  { keywords: ["会话线程控制", "thread_control", "session_thread"], icon: "fa-code-branch" },
  { keywords: ["网页搜索", "web_search", "web search", "websearch"], icon: "fa-magnifying-glass" },
  { keywords: ["网页抓取", "web_fetch", "web fetch", "webfetch"], icon: "fa-globe" },
  { keywords: ["a2a观察", "a2a_observe"], icon: "fa-glasses" },
  { keywords: ["a2a等待", "a2a_wait"], icon: "fa-clock" },
  { keywords: ["记忆管理", "memory_manager", "memory_manage", "memory manager"], icon: "fa-memory" },
  { keywords: ["a2ui"], icon: "fa-image" },
  { keywords: ["读图工具", "read_image", "read image", "view_image", "view image"], icon: "fa-eye" },
  { keywords: ["听音工具", "read_audio", "read audio"], icon: "fa-ear-listen" },
  { keywords: ["声转文", "语音转文", "transcribe_speech", "transcribe speech", "speech_to_text", "speech to text", "asr", "audio transcription"], icon: "fa-microphone-lines" },
  { keywords: ["文转声", "语音生成", "generate_speech", "speech generation", "text_to_speech", "text to speech", "tts"], icon: "fa-wave-square" },
  { keywords: ["图像生成", "绘图生成", "generate_image", "image generation", "text_to_image", "text to image"], icon: "fa-paintbrush" },
  { keywords: ["视频生成", "generate_video", "video generation", "text_to_video", "text to video"], icon: "fa-film" },
  { keywords: ["渠道工具", "channel_tool", "channel tool", "channel_send", "channel_contacts"], icon: "fa-comments" },
  { keywords: ["列出文件", "list files", "list_file", "list_files"], icon: "fa-folder-open" },
  { keywords: ["读取文件", "read file", "read_file"], icon: "fa-file-lines" },
  { keywords: ["写入文件", "write file", "write_file"], icon: "fa-file-circle-plus" },
  { keywords: ["文本编辑", "text edit", "text_editor", "text editor", "edit_file2"], icon: "fa-file-pen" },
  { keywords: ["应用补丁", "apply patch", "apply_patch"], icon: "fa-pen-to-square" },
  { keywords: ["命令会话", "command_session", "command session", "write_command_stdin"], icon: "fa-terminal" },
  { keywords: ["执行命令", "运行命令", "run command", "execute command", "execute_command", "shell"], icon: "fa-terminal" },
  { keywords: ["定时任务", "计划任务", "cron", "schedule", "scheduled", "timer", "schedule_task"], icon: "fa-clock" },
  { keywords: ["搜索内容", "search_content", "search content"], icon: "fa-magnifying-glass" },
  { keywords: ["知识", "knowledge", "rag", "vector", "embedding", "document", "kb"], icon: "fa-database" },
  { keywords: ["mcp", "connector", "integration", "endpoint"], icon: "fa-plug" },
  { keywords: ["shared", "share"], icon: "fa-wrench" },
  { keywords: ["最终回复", "final answer", "final response", "final_response"], icon: "fa-paper-plane" }
];

const normalizeText = (value) => String(value || "").trim().toLowerCase();
const normalizeMatchKey = (value) => normalizeText(value).replace(/[\s_.\-:/\\@]+/g, "");

// Canonical builtin names that no keyword rule covers, matched by exact name so
// short tokens cannot leak into unrelated tools' descriptions.
const TOOL_NAME_ICON_OVERRIDES = {
  "编辑": "fa-file-pen",
  "str_replace_editor": "fa-file-pen",
  "文件名匹配": "fa-folder-tree",
  "文件名通配匹配": "fa-folder-tree",
  "file glob match": "fa-folder-tree",
  "glob": "fa-folder-tree",
  "glob_files": "fa-folder-tree"
};

const resolveToolNameIconOverride = (input) => {
  const rawName = typeof input === "string" ? input : input && typeof input === "object" ? input.name : "";
  const name = normalizeText(rawName);
  if (!name) return "";
  return TOOL_NAME_ICON_OVERRIDES[name] || "";
};

const buildNameText = (input) => {
  if (!input || typeof input !== "object" || Array.isArray(input)) return "";
  return [input.name, input.runtimeName]
    .map((item) => String(item || "").trim())
    .filter(Boolean)
    .join(" ");
};

const buildSearchText = (input) => {
  if (Array.isArray(input)) return input.map((item) => String(item || "").trim()).filter(Boolean).join(" ");
  if (typeof input === "string") return input;
  if (!input || typeof input !== "object") return "";
  return [input.name, input.runtimeName, input.description, input.hint, input.category, input.group, input.source]
    .map((item) => String(item || "").trim())
    .filter(Boolean)
    .join(" ");
};

const buildCategoryKey = (input) => {
  if (!input || typeof input !== "object" || Array.isArray(input)) return "";
  return [input.category, input.group, input.source]
    .map((item) => normalizeText(item))
    .filter(Boolean)
    .join(":");
};

const matchesKeyword = (text, normalizedText, keyword) => {
  const lowerKeyword = normalizeText(keyword);
  if (!lowerKeyword) return false;
  if (text.includes(lowerKeyword)) return true;
  const normalizedKeyword = normalizeMatchKey(lowerKeyword);
  return Boolean(normalizedKeyword && normalizedText.includes(normalizedKeyword));
};

export const resolveToolIconClass = (input) => {
  const rawText = buildSearchText(input);
  const text = normalizeText(rawText);
  const normalizedText = normalizeMatchKey(rawText);
  const categoryKey = buildCategoryKey(input);
  const categoryParts = categoryKey.split(":").filter(Boolean);
  const hasCategory = (...values) => categoryParts.some((item) => values.includes(item));
  if (!text && !categoryKey) return "fa-toolbox";
  if (hasCategory("mcp", "user_mcp", "user-mcp")) {
    return "fa-plug";
  }
  if (text === "wunder@excute" || text.endsWith("@wunder@excute")) return "fa-dragon";
  if (text === "wunder@doc2md" || text.endsWith("@wunder@doc2md")) return "fa-file-lines";
  const nameIcon = resolveToolNameIconOverride(input);
  if (nameIcon) return nameIcon;
  // 名称优先：网页抓取的描述里会提到 browser，若先按整段文本匹配会被
  // 浏览器规则抢走图标。只有名称没有任何规则命中时才回退到描述。
  const nameText = normalizeText(buildNameText(input));
  const normalizedNameText = normalizeMatchKey(nameText);
  if (nameText) {
    for (const rule of TOOL_ICON_RULES) {
      if (rule.keywords.some((keyword) => matchesKeyword(nameText, normalizedNameText, keyword))) {
        return rule.icon;
      }
    }
  }
  for (const rule of TOOL_ICON_RULES) {
    if (rule.keywords.some((keyword) => matchesKeyword(text, normalizedText, keyword))) {
      return rule.icon;
    }
  }
  if (rawText.includes("@")) return "fa-plug";
  if (hasCategory("knowledge", "user_knowledge", "user-knowledge")) {
    return "fa-database";
  }
  if (hasCategory("skill", "skills", "user_skill", "user-skills")) {
    return "fa-book";
  }
  if (hasCategory("shared", "user")) return "fa-wrench";
  return "fa-toolbox";
};

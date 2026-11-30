//! Engine bridge: owns the in-process `NativeDesktop` and turns its durable
//! thread updates plus the live send stream into the flat models the phone UI
//! renders. All engine calls and markdown projection stay off the UI thread;
//! the UI only copies the latest projection on its 33 ms tick.

use crate::project::{
    self, LiveTurn, RowData, STATUS_DONE, STATUS_FAILED, STATUS_RUNNING, STATUS_STOPPED,
};
use crate::{
    ContextTile, CtxItemRow, CtxPartRow, MobileChannelDraft, MobileCronDraft, MobileCronJob,
    MobileCronRun, MobileKnowledgeDraft, MobileMcpDraft, MobileMemory, MobileMemoryDraft,
    MobileSession, MobileTool, MobileToolFile, MobileToolResource, MobileWorkspace, ModelCard,
    TrajectoryAudit, TrajectoryBar, TrajectoryItem, TrajectorySegment, WorkspaceFile,
};
use serde_json::Value;
#[cfg(target_os = "android")]
use std::sync::atomic::AtomicI32;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::collections::HashMap;
use std::thread;
use std::time::{Duration, Instant};
use wunder_desktop::native::{
    NativeChatCommand, NativeGoal, NativeKnowledgeDraft, NativeMcpServerDraft, NativeToolFile,
    NativeToolFiles, NativeToolResource, ToolResourceKind,
};
use crate::ContextCallRow;
use wunder_desktop::{
    AgentSettingsEdit, ModelEdit, NativeChatEvent, NativeChatInput, NativeChatTurn,
    NativeCronJobEdit, NativeDesktop, NativeStream, NativeThreadUpdate, NativeThreadWatchCancel,
    NativeWorkflowEntry, ToolRecord, WorkspaceEdit, CURRENT_VERSION, DEFAULT_AGENT_ID,
};

/// One tool call of the row the detail panel shows. `text` stays `None` until
/// the row is opened: arguments are read per call, never with the list.
struct CallEntry {
    kind: &'static str,
    before: slint::SharedString,
    key: String,
    name: String,
    count: i64,
    matched: bool,
    text: Option<String>,
}


pub enum Command {
    Select(String),
    NewThread,
    Fork(i32),
    Send(String),
    /// 撤下一条还在本地等待发送的消息（queue id 形如 `waiting-<seq>`）。
    WithdrawWaiting(String),
    /// 编辑一条待发消息：撤下并把文本退回输入框。
    EditWaiting(String),
    /// 插话：不再等这一轮结束，立刻交给引擎并跳到下一个动作边界执行。
    InterjectWaiting(String),
    /// 线程空下来时把最早的一条待发消息发出去。UI 侧按低频兜底调用，
    /// 覆盖停止、失败和后台目标结束这些没有直播流收尾的路径。
    ReleaseWaiting,
    Stop,
    SelectModel(String),
    // 上下文窗口卡片：打开/关闭、部位与条目详情、地图块面点按。
    OpenContextWindow,
    CloseContextWindow,
    ContextLegendOpen(i32),
    ContextCompactionOpen,
    ContextTileOpen(i32, String, String, i64),
    ContextMapResized(f64, f64),
    ContextDetailRowToggle(i32, i32, String, String, i64),
    ContextDetailCallToggle(i32),
    ContextDetailCallsMore,
    ContextDetailDismissed,
    /// 目标横幅的编辑/暂停/恢复/清除，复用斜杠命令管线。
    GoalEdit(String),
    GoalResume,
    GoalPause,
    GoalClear,
    RefreshSessions,
    LoadSettings,
    RefreshPermissions,
    OpenPermission(String),
    CheckAndroidUpdate,
    DownloadAndroidUpdate,
    InstallAndroidUpdate,
    SetUpdateSource(String),
    RenameSession {
        id: String,
        title: String,
    },
    ArchiveSession(String),
    RestoreSession(String),
    DeleteArchivedSession(String),
    RefreshArchived,
    LoadTrajectory {
        id: String,
        title: String,
    },
    TrajectoryFilter(i32),
    /// 导出当前轨迹页所看线程的完整日志（.jsonl），落到手机的「下载」。
    ExportTrajectoryLog,
    LoadPromptPreview,
    LoadWorkspace {
        path: String,
    },
    LoadMoreWorkspace {
        path: String,
        offset: u64,
    },
    RefreshWorkspace,
    RefreshWorkspaces,
    SelectWorkspace(String),
    NewThreadInWorkspace(String),
    CreateWorkspace {
        name: String,
        icon: String,
        color: String,
        /// Empty = create a managed folder under the app workspace root.
        folder: String,
    },
    UpdateWorkspace {
        id: String,
        name: String,
        icon: String,
        color: String,
        /// Empty = keep the current root.
        folder: String,
    },
    DeleteWorkspace(String),
    RenameWorkspaceEntry {
        path: String,
        name: String,
    },
    MoveWorkspaceEntry {
        path: String,
        target_dir: String,
    },
    DeleteWorkspaceEntry {
        path: String,
    },
    OpenWorkspaceFile {
        path: String,
    },
    /// One transcript reference (picture, document card, file chip or link)
    /// the user tapped. The path is whatever the row rendered, so it may be
    /// workspace-relative, an absolute local path, or an external URL.
    OpenResource {
        path: String,
    },
    OpenWorkspaceLocation {
        path: String,
        dir: bool,
    },
    UploadWorkspace {
        dir: String,
        files: Vec<String>,
        /// 从聊天页「上传文件」进来时为真：上传成功后文件挂进输入框，
        /// 随下一条消息一并告知模型；工作目录页的上传只落盘、不挂提示。
        attach: bool,
    },
    /// 拍照：照片先落在应用缓存，这里把它搬进工作区的 temp 目录并挂到
    /// 当前对话上，与「上传文件」同一条提示链路。
    UploadPhoto {
        path: String,
    },
    /// 撤回一条还没随消息发出的待上传文件（输入框上的附件卡）。
    RemoveUpload(usize),
    /// A system share / VIEW payload drained from `IntentBridge`.
    SharedIntent {
        text: String,
        url: String,
        files: Vec<String>,
    },
    DownloadWorkspace {
        path: String,
    },
    /// Remove every entry inside the folder the working-directory page shows.
    ClearWorkspace,
    /// Decode one Markdown image for the transcript. The UI only knows the
    /// source string; the engine owns the workspace boundary and the decoder.
    LoadMarkdownImage {
        source: String,
    },
    /// A decoder worker finished one Markdown image; `None` is a failed load.
    MarkdownImageLoaded {
        source: String,
        image: Option<SharedImage>,
    },
    WorkspaceSaved {
        ok: bool,
        name: String,
    },
    // 手机输入卡不再有语音键；录音与识别链路保留在引擎里，后续若有别的
    // 入口（长按、输入法语音等）可直接复用，因此这些命令暂时没有构造点。
    #[allow(dead_code)]
    VoiceStart,
    #[allow(dead_code)]
    VoiceStop,
    #[allow(dead_code)]
    VoiceCancel,
    #[allow(dead_code)]
    VoiceStarted,
    #[allow(dead_code)]
    VoiceSystemStarted,
    #[allow(dead_code)]
    VoiceCancelled,
    #[allow(dead_code)]
    VoiceFinished {
        path: String,
    },
    #[allow(dead_code)]
    VoiceText {
        text: String,
    },
    #[allow(dead_code)]
    VoiceFailed {
        message: String,
    },
    SavePreferences {
        theme: String,
        font_size: i32,
    },
    SaveLanguage(String),
    OpenModelEditor {
        key: Option<String>,
    },
    CloseModelEditor,
    SaveModel {
        card: ModelCard,
        secret: String,
    },
    ProbeModel {
        card: ModelCard,
        secret: String,
    },
    ProbeModelCandidates {
        model_key: String,
        provider: String,
        base_url: String,
        secret: String,
    },
    ChangeModelProvider(String),
    DeleteModel(String),
    RefreshUbuntu,
    InstallUbuntu,
    SetUbuntuEnabled(bool),
    RefreshCompanion,
    SaveCompanion {
        enabled: bool,
        selected_id: String,
        scale: f32,
        message_hints: bool,
    },
    CompanionPermission,
    InquiryOption {
        row: i32,
        option: i32,
    },
    InquiryNoPreference {
        row: i32,
    },
    InquiryUseRecommended {
        row: i32,
    },
    InquiryOther {
        row: i32,
        text: String,
    },
    InquiryPageMove(i32),
    InquiryExpandToggle,
    InquirySubmit,
    /// 重投影浮层的活动区块。`deep` 为真时（浮层打开）回读一次线程日志里的
    /// 子智能体卡片，与桌面版浮层同一口径；浮层关闭时只用内存里的回合卡片。
    RefreshTasks {
        deep: bool,
    },
    /// 终止一条仍在执行的命令任务（浮层里的后台任务行）。
    TerminateTask(String),
    /// 中断一个仍在运行的子智能体（浮层里的子智能体行）。
    StopSubagent(String),
    // ---- tool manager -------------------------------------------------
    RefreshTools,
    SelectToolServer {
        index: i32,
    },
    SelectToolResource {
        tab: i32,
        index: i32,
    },
    LoadToolDirectory {
        directory: String,
    },
    MoreToolFiles,
    OpenToolFile {
        path: String,
    },
    SaveToolFile {
        path: String,
        content: String,
    },
    CloseToolFile,
    CreateToolFile {
        name: String,
    },
    UploadToolFiles {
        files: Vec<String>,
    },
    DeleteToolResource {
        tab: i32,
        name: String,
    },
    ConnectToolServer {
        name: String,
    },
    ExportSkill {
        name: String,
    },
    ImportSkill {
        path: String,
    },
    SkillImported {
        error: String,
    },
    ToolServerConnected {
        name: String,
        /// 拉回来的工具条数，成功后用于告诉用户“连接到了什么”。
        tools: usize,
        error: String,
    },
    OpenToolEditor {
        kind: i32,
        index: i32,
    },
    CloseToolEditor,
    SaveToolEditor {
        kind: i32,
        mcp: MobileMcpDraft,
        kb: MobileKnowledgeDraft,
    },
    // ---- built-in agent ----------------------------------------------
    RefreshAgent,
    AgentToolSearch(String),
    SaveAgentText {
        description: String,
        system_prompt: String,
    },
    ToggleAgentTool {
        name: String,
        enabled: bool,
        description: String,
        system_prompt: String,
    },
    ToggleAgentToolGroup {
        category: String,
        select: bool,
        description: String,
        system_prompt: String,
    },
    AddAgentQuestion {
        question: String,
        description: String,
        system_prompt: String,
    },
    RemoveAgentQuestion {
        index: i32,
        description: String,
        system_prompt: String,
    },
    SetAgentApprovalMode(String),
    /// Answer a parked local tool approval: `once` / `session` / `deny`.
    DecideChatApproval {
        id: String,
        decision: String,
    },
    // ---- cron jobs ----------------------------------------------------
    RefreshCron,
    ToggleCron {
        id: String,
        enabled: bool,
    },
    DeleteCron {
        id: String,
    },
    RunCronNow {
        id: String,
    },
    OpenCronRuns {
        id: String,
    },
    CloseCronRuns,
    OpenCronEditor {
        id: Option<String>,
    },
    CloseCronEditor,
    SaveCron {
        draft: MobileCronDraft,
    },
    // ---- memory fragments --------------------------------------------
    RefreshMemory,
    MemorySearch(String),
    MemoryCategory(String),
    OpenMemoryEditor {
        index: i32,
    },
    CloseMemoryEditor,
    SaveMemory {
        draft: MobileMemoryDraft,
    },
    DeleteMemory {
        id: String,
    },
    // ---- cloud account / device switch / cloud chat -------------------
    SwitchChatTarget(i32),
    RefreshCloudAccount,
    RefreshUsage,
    RefreshCloudRemote,
    CloudLogin {
        server: String,
        username: String,
        password: String,
    },
    CloudLogout,
    CloudSetSync(bool),
    CloudSetSharing {
        enabled: bool,
        full_shadow: bool,
    },
    RefreshCloudThreads,
    CloudNewThread,
    CloudFork(i32),
    CloudSelectThread(String),
    CloudSend(String),
    CloudStop,
    CloudPoll,
    CloudRename {
        id: String,
        title: String,
    },
    CloudArchive(String),
    RefreshDevices,
    PollApprovals,
    DecideApproval {
        id: String,
        approve: bool,
    },
    // ---- channels ------------------------------------------------------
    RefreshChannels,
    SelectChannelAccount(String),
    OpenChannelEditor(String),
    CloseChannelEditor,
    SaveChannel(MobileChannelDraft),
    ToggleChannel {
        account_id: String,
        enabled: bool,
    },
    DeleteChannel(String),
    OpenChannelLogs(String),
    CloseChannelLogs,
    DeleteChannelBinding(String),
    /// 打开微信机器人扫码登录面板；`force` 丢弃仍有效的缓存二维码。
    StartChannelQr {
        account_id: String,
        force: bool,
    },
    CancelChannelQr,
    /// 把当前二维码另存到手机下载目录（单机扫码时用微信相册扫码）。
    SaveChannelQr,
    // ---- local backup / crash reports ---------------------------------
    RefreshBackup,
    BackupNow,
    RestoreBackup {
        path: String,
    },
    LoadCrashLog,
}

/// Persisted preferences mirrored into the window on every change.
#[derive(Clone)]
pub struct SettingsView {
    pub theme: String,
    pub font_size: i32,
    pub language: String,
    pub workspace_root: String,
    pub update_source: String,
    pub version: String,
}

impl Default for SettingsView {
    fn default() -> Self {
        Self {
            theme: "terracotta".into(),
            font_size: 16,
            language: "zh-CN".into(),
            workspace_root: String::new(),
            update_source: "cloud".into(),
            version: CURRENT_VERSION.into(),
        }
    }
}

/// One row of 设置 → 数据与恢复 → 从已有备份恢复.
///
/// `detail` carries size and file name; `name` is the readable timestamp the
/// row shows, so the list never asks the user to read a millis file name.
#[derive(Clone, Default)]
pub struct BackupEntry {
    pub path: String,
    pub name: String,
    pub detail: String,
}

/// One selectable companion library entry for the settings picker.
#[derive(Clone, Default)]
pub struct CompanionChoice {
    pub id: String,
    pub name: String,
}

/// Settings-page projection of the persisted companion overlay state.
#[derive(Clone, Default)]
pub struct CompanionView {
    pub enabled: bool,
    pub selected_id: String,
    pub scale: f32,
    pub message_hints: bool,
    /// `granted`, `denied` or `unknown` (bridge unavailable / host preview).
    pub permission: String,
    pub companions: Vec<CompanionChoice>,
}

/// One option of a published 问询面板 question, including the user's tick.
#[derive(Clone, Default)]
pub struct InquiryOptionView {
    pub label: String,
    pub description: String,
    pub recommended: bool,
    pub selected: bool,
}

/// One question of the interactive inquiry panel. Selection state lives with
/// the engine so the UI stays a pure projection and paging never loses an
/// answer.
#[derive(Clone, Default)]
pub struct InquiryQuestionView {
    pub question: String,
    pub multiple: bool,
    pub no_preference: bool,
    pub other: String,
    pub options: Vec<InquiryOptionView>,
}

/// A pending `question_panel` payload, bounded to the four questions/four
/// options the tool itself publishes.
#[derive(Clone, Default)]
pub struct InquiryView {
    pub turn_id: String,
    pub questions: Vec<InquiryQuestionView>,
    pub page: usize,
    pub expanded: bool,
}

/// One parked tool approval of a local turn.
///
/// 权限审批 in `suggest` / `auto_edit` stops the turn at the runtime gate until
/// the window answers. The desktop renders an in-chat card; the phone answers
/// through one dialog, and without it the turn would sit at「等待审批」forever.
#[derive(Clone, Default)]
pub struct ChatApprovalView {
    pub id: String,
    pub tool: String,
    /// `exec` / `patch` / `control`, mapped to `I18n.ap_kind_*` by the shell.
    pub kind: String,
    pub summary: String,
}

impl InquiryView {
    fn from_payload(data: &Value) -> Option<Self> {
        if matches!(
            data.get("status").and_then(Value::as_str),
            Some("answered" | "dismissed" | "completed")
        ) {
            return None;
        }
        let questions: Vec<InquiryQuestionView> = data["questions"]
            .as_array()?
            .iter()
            .filter_map(|entry| {
                let options: Vec<InquiryOptionView> = entry["options"]
                    .as_array()?
                    .iter()
                    .filter_map(|option| {
                        let label = option["label"].as_str()?;
                        Some(InquiryOptionView {
                            label: label.to_string(),
                            description: option["description"]
                                .as_str()
                                .unwrap_or_default()
                                .to_string(),
                            recommended: option["recommended"].as_bool().unwrap_or(false),
                            selected: false,
                        })
                    })
                    .take(4)
                    .collect();
                if options.is_empty() {
                    return None;
                }
                Some(InquiryQuestionView {
                    question: entry["question"].as_str()?.to_string(),
                    multiple: entry["multiple"].as_bool().unwrap_or(false),
                    no_preference: false,
                    other: String::new(),
                    options,
                })
            })
            .take(4)
            .collect();
        (!questions.is_empty()).then(|| Self {
            turn_id: data
                .get("turn_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            questions,
            page: 0,
            expanded: false,
        })
    }

    pub(crate) fn current_index(&self) -> usize {
        self.page.min(self.questions.len().saturating_sub(1))
    }

    fn question_index(&self, row: i32) -> usize {
        if self.expanded {
            (row.max(0) as usize).min(self.questions.len().saturating_sub(1))
        } else {
            self.current_index()
        }
    }

    fn is_answered(question: &InquiryQuestionView) -> bool {
        question.no_preference
            || !question.other.trim().is_empty()
            || question.options.iter().any(|option| option.selected)
    }

    /// 面板只要有一题有答案就已经是一条消息：这是云端版输入区的门禁
    /// （`InquiryPanel.vue` 的 `hasAnswer`），也是桌面版现在的同一套语义。
    /// 用户可以只在「输入其他答案」里写自己的说法就提交，其余题记作未作答。
    pub(crate) fn has_answer(&self) -> bool {
        self.questions.iter().any(Self::is_answered)
    }

    /// 每题都答完。只有引导式单选推进需要它，用来判断「最后一题答完即完成」。
    fn all_answered(&self) -> bool {
        !self.questions.is_empty() && self.questions.iter().all(Self::is_answered)
    }

    /// 引导式单选流程：选完一题自动翻到下一题；最后一题答完且全部有答案时，
    /// 返回 true 让调用方提交面板。多选题留在原页，方便用户把组合选完。
    fn advance_after_answer(&mut self, index: usize) -> bool {
        if self
            .questions
            .get(index)
            .is_some_and(|question| question.multiple)
            || !self.questions.get(index).is_some_and(Self::is_answered)
        {
            return false;
        }
        if index + 1 < self.questions.len() {
            self.page = index + 1;
            self.expanded = false;
            return false;
        }
        self.all_answered()
    }

    fn toggle_option(&mut self, index: usize, option: usize) {
        let Some(question) = self.questions.get_mut(index) else {
            return;
        };
        if option >= question.options.len() {
            return;
        }
        question.no_preference = false;
        if question.multiple {
            question.options[option].selected = !question.options[option].selected;
            return;
        }
        let next = !question.options[option].selected;
        for candidate in &mut question.options {
            candidate.selected = false;
        }
        question.options[option].selected = next;
    }

    fn toggle_no_preference(&mut self, index: usize) {
        let Some(question) = self.questions.get_mut(index) else {
            return;
        };
        question.no_preference = !question.no_preference;
        if !question.no_preference {
            return;
        }
        question.other.clear();
        for option in &mut question.options {
            option.selected = false;
        }
    }

    fn use_recommended(&mut self, index: usize) {
        let Some(question) = self.questions.get_mut(index) else {
            return;
        };
        let recommended: Vec<usize> = question
            .options
            .iter()
            .enumerate()
            .filter_map(|(position, option)| option.recommended.then_some(position))
            .collect();
        if recommended.is_empty() {
            return;
        }
        question.no_preference = false;
        question.other.clear();
        for (position, option) in question.options.iter_mut().enumerate() {
            option.selected = if question.multiple {
                recommended.contains(&position)
            } else {
                position == recommended[0]
            };
        }
    }

    fn move_page(&mut self, delta: i32) {
        let last = self.questions.len().saturating_sub(1) as i32;
        self.page = (self.page as i32 + delta).clamp(0, last).max(0) as usize;
    }

    fn reply(&self) -> String {
        let total = self.questions.len();
        let mut lines = vec!["【问询面板选择】".to_string()];
        for (index, question) in self.questions.iter().enumerate() {
            lines.push(if total > 1 {
                format!("问题 {}/{total}：{}", index + 1, question.question)
            } else {
                format!("问题：{}", question.question)
            });
            let answer = if question.no_preference {
                "无偏好".to_string()
            } else {
                let mut parts: Vec<String> = question
                    .options
                    .iter()
                    .filter(|option| option.selected)
                    .map(|option| option.label.clone())
                    .collect();
                let other = question.other.trim();
                if !other.is_empty() {
                    parts.push(other.to_string());
                }
                // 面板可以带着没答的题发出去：它们写「未作答」，不是一条空答案。
                if parts.is_empty() {
                    "未作答".to_string()
                } else {
                    parts.join("、")
                }
            };
            lines.push(format!("答案：{answer}"));
        }
        lines.join("\n")
    }

    fn consumption_key(&self, session: &str) -> String {
        let mut key = format!("{session}:{}", self.turn_id);
        for question in &self.questions {
            key.push('|');
            key.push_str(&question.question);
            for option in &question.options {
                key.push('|');
                key.push_str(&option.label);
            }
        }
        key
    }
}

/// The bundled proot Ubuntu environment as the settings card renders it.
#[derive(Clone, Default)]
pub struct UbuntuView {
    pub state: String,
    pub progress: i32,
    pub stage: String,
    pub version: String,
    pub error: String,
    /// True when `settings.shell_path` points at the generated wrapper.
    pub enabled: bool,
    pub shell_path: String,
}

/// Draft the model editor is bound to. Empty `original_key` means a new model.
pub struct ModelEditor {
    pub original_key: String,
    pub card: ModelCard,
    pub is_default: bool,
    pub error: String,
    pub probe_message: String,
    pub probing: bool,
    pub saving: bool,
    pub candidate_options: Vec<String>,
    pub provider_base_urls: HashMap<String, String>,
}

/// Phone projection of the tool manager. `browse_*` only describes the
/// resource whose file list is on screen; the lists themselves are bounded by
/// the native page size (200 entries).
#[derive(Clone, Default)]
pub struct ToolsView {
    pub servers: Vec<MobileToolResource>,
    pub skills: Vec<MobileToolResource>,
    pub bases: Vec<MobileToolResource>,
    pub server_tools: Vec<MobileTool>,
    pub active_server: String,
    pub browse_tab: i32,
    pub browse_resource: String,
    pub browse_readonly: bool,
    /// False for vector/RAGFlow knowledge bases, which keep their text outside
    /// the file browser.
    pub browse_editable: bool,
    pub directory: String,
    pub files: Vec<MobileToolFile>,
    pub has_more: bool,
    /// 正在连接的 MCP 服务名：对应卡片展开区显示转圈并禁用按钮。
    pub connecting: String,
    pub error: String,
}

/// MCP/knowledge form opened from the tools page. The draft is seeded once
/// per opening; the UI edits it and sends it back on save.
#[derive(Clone, Default)]
pub struct ToolEditorView {
    pub kind: i32,
    pub is_new: bool,
    pub mcp: MobileMcpDraft,
    pub kb: MobileKnowledgeDraft,
    pub error: String,
}

/// One text file opened from a skill or knowledge base browser.
#[derive(Clone, Default)]
pub struct ToolFileView {
    pub path: String,
    pub content: String,
    pub readonly: bool,
    pub error: String,
}

/// Send-friendly copy of one tool group. Slint's `ModelRc` is UI-thread only,
/// so the engine never stores it; the tick converts this on the main thread.
#[derive(Clone, Default)]
pub struct AgentToolGroupView {
    pub category: String,
    pub title: String,
    pub tools: Vec<MobileTool>,
    pub all_selected: bool,
}

/// The single built-in agent as the phone edits it.
#[derive(Clone, Default)]
pub struct AgentView {
    pub name: String,
    pub description: String,
    pub system_prompt: String,
    pub tool_names: Vec<String>,
    pub preset_questions: Vec<String>,
    /// `suggest` / `auto_edit` / `full_auto`; the runtime gate re-reads it on
    /// every turn, exactly like 桌面版's 权限审批 setting.
    pub approval_mode: String,
    pub groups: Vec<AgentToolGroupView>,
    pub tool_count: i32,
    pub search: String,
    /// Bumped when the form should reload description/prompt from storage.
    pub seed: u64,
}

#[derive(Clone, Default)]
pub struct CronWorkspaceRef {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Default)]
pub struct CronView {
    pub jobs: Vec<MobileCronJob>,
    pub workspaces: Vec<CronWorkspaceRef>,
    pub loading: bool,
    pub error: String,
}

#[derive(Clone, Default)]
pub struct CronEditorView {
    pub is_new: bool,
    pub draft: MobileCronDraft,
    pub error: String,
    pub saving: bool,
}

#[derive(Clone, Default)]
pub struct CronRunsView {
    pub open: bool,
    pub loading: bool,
    pub title: String,
    pub runs: Vec<MobileCronRun>,
    pub error: String,
}

#[derive(Clone)]
pub struct MemoryView {
    pub memories: Vec<MobileMemory>,
    pub categories: Vec<String>,
    pub query: String,
    pub category: String,
    pub loading: bool,
    pub error: String,
    /// Bumped when the query should be rebased into the search field.
    pub seed: u64,
}

impl Default for MemoryView {
    fn default() -> Self {
        Self {
            memories: Vec::new(),
            categories: vec!["全部标签".into()],
            query: String::new(),
            category: "全部标签".into(),
            loading: false,
            error: String::new(),
            seed: 0,
        }
    }
}

#[derive(Clone, Default)]
pub struct MemoryEditorView {
    pub is_new: bool,
    pub draft: MobileMemoryDraft,
    pub error: String,
    pub saving: bool,
}

/// One decoded Markdown image, already bounded to display size by the engine
/// worker. A still image has one frame; a GIF keeps every bounded frame and
/// its per-frame delay so the UI can animate it. The UI only wraps the frames
/// into `slint::Image`s.
pub struct SharedImage {
    pub width: u32,
    pub height: u32,
    pub frames: Vec<Vec<u8>>,
    pub delays: Vec<u32>,
}

/// 目标横幅：线程当前目标的只读快照与本地计时。
#[derive(Default, Clone)]
pub struct GoalView {
    pub objective: String,
    /// active | paused | blocked | complete
    pub phase: String,
    /// armed | disarmed
    pub activation: String,
    pub rounds_started: i64,
    pub max_goal_rounds: i64,
    pub seconds: i64,
}

impl GoalView {
    pub(crate) fn active(&self) -> bool {
        self.phase == "active" && self.activation == "armed"
    }

    pub(crate) fn paused(&self) -> bool {
        self.phase == "paused"
    }

    pub(crate) fn visible(&self) -> bool {
        !self.objective.trim().is_empty() && !self.phase.is_empty() && self.phase != "complete"
    }
}

#[derive(Default, Clone, PartialEq)]
pub struct PlanStepView {
    pub step: String,
    pub status: String,
}

/// 计划面板：最近一次计划清单与是否有回合正在执行。
#[derive(Default, Clone)]
pub struct PlanView {
    pub explanation: String,
    pub steps: Vec<PlanStepView>,
    pub running: bool,
}

/// 待落进输入区的程序化草稿（语音转写、分享、撤回待发、发送失败），由 UI
/// tick 追加进当前草稿，晚到的结果不会覆盖正在输入的内容。
#[derive(Clone, Default)]
pub struct PendingDraft {
    pub text: String,
}

/// 发送后等待清空的草稿。
///
/// 发送瞬间就清空的话，输入卡先塌陷、用户行下一帧才进入时间线：对话区会先
/// 因为视口变高往下顿一次，再因为新行往上弹一次。把清空推迟到用户行投影
/// 出来的那一拍，两次布局合并成一次，页面就不动了。`text` 用于确认用户没有
/// 在等待期间接着打字；`*_rev` 是发送时的时间线坐标。
pub struct PendingDraftClear {
    pub text: String,
    pub rows_rev: u64,
    pub live_rev: u64,
    pub cloud_rev: u64,
    pub at: Instant,
}

/// Everything the UI tick reads. Revisions keep the tick cheap: scalar state
/// and the two row segments are copied only when the engine actually changed
/// them, so a streaming token never rebuilds the whole transcript model.
#[derive(Default)]
pub struct Shared {
    pub rev: u64,
    pub rows_rev: u64,
    pub live_rev: u64,
    pub toast_rev: u64,
    pub patch_rev: u64,
    pub patch_row: Option<usize>,
    pub sessions_rev: u64,
    /// 发送后待清空的草稿，见 `PendingDraftClear`。
    pub draft_clear: Option<PendingDraftClear>,
    pub archived_rev: u64,
    pub models_rev: u64,
    pub settings_rev: u64,
    pub editor_rev: u64,
    pub probe_rev: u64,
    pub trajectory_rev: u64,
    pub preset_rev: u64,
    /// Settings-page permission catalog and its last summary.
    pub permissions: Vec<crate::permissions::PermissionItem>,
    pub permission_summary: String,
    pub permissions_rev: u64,
    /// Android online update projection. `update_offer` is the verified
    /// release selected by the check worker; `update_progress_bytes` is shared
    /// with the download worker so the UI tick can read progress lock-free.
    pub update_phase: String,
    pub update_version: String,
    pub update_notes: String,
    pub update_source: String,
    pub update_size_text: String,
    pub update_size_bytes: u64,
    pub update_progress_bytes: Arc<AtomicU64>,
    pub update_error: String,
    pub update_rev: u64,
    pub update_offer: Option<crate::update::UpdateOffer>,
    pub update_path: Option<std::path::PathBuf>,
    pub update_checked_at: Option<Instant>,
    pub durable_rows: Vec<RowData>,
    /// Retained durable turns behind `durable_rows`. The watcher mixes compact
    /// header updates with detailed turn commits, so rows cannot be projected
    /// from a single update without losing either rounds or earlier turns.
    pub durable_turns: Vec<NativeChatTurn>,
    pub live_rows: Vec<RowData>,
    /// Root id of the turn the live stream is building. While the stream is
    /// attached this turn's live rows stay authoritative; the durable watcher
    /// only sees commit boundaries and must not shadow them.
    pub live_root: String,
    /// Session that owns `live_rows`. A stream must never paint its tail into
    /// anything but the thread the user is looking at.
    pub live_session: String,
    /// Id of the stream that currently owns `live_rows`. A queued second send
    /// in the same thread replaces the slot; the older stream keeps receiving
    /// output but may only surface it through the durable projection.
    pub live_stream_id: u64,
    /// Decoded Markdown images keyed by their message source. `None` records a
    /// failed load so a broken reference is not retried on every projection.
    pub images: std::collections::HashMap<String, Option<SharedImage>>,
    /// Sources a decoder worker is currently reading; duplicate requests while
    /// one is in flight are dropped instead of queued.
    pub images_inflight: std::collections::HashSet<String>,
    pub images_rev: u64,
    pub sessions: Vec<MobileSession>,
    pub archived_sessions: Vec<MobileSession>,
    pub archived_total: i64,
    pub preset_questions: Vec<String>,
    pub trajectory_title: String,
    /// 轨迹页当前展示的线程；导出日志按它取，不再回读界面文字。
    pub trajectory_session: String,
    pub trajectory_loading: bool,
    pub trajectory_error: String,
    pub trajectory_items: Vec<TrajectoryItem>,
    pub trajectory_audit: TrajectoryAudit,
    pub trajectory_segments: Vec<TrajectorySegment>,
    pub trajectory_bars: Vec<TrajectoryBar>,
    pub trajectory_filter: i32,
    /// System prompt preview opened by the greeting's eye button.
    pub prompt_preview: String,
    pub prompt_preview_loading: bool,
    pub prompt_preview_error: String,
    pub prompt_preview_rev: u64,
    pub workspace_rev: u64,
    pub workspace_path: String,
    pub workspace_parent_path: String,
    pub workspace_entries: Vec<WorkspaceFile>,
    pub workspace_total: u64,
    pub workspace_loading: bool,
    pub workspace_error: String,
    /// Workspace catalogue as the drawer and picker render it.
    pub workspaces: Vec<MobileWorkspace>,
    pub workspaces_rev: u64,
    /// Workspace new tasks land in and the working-directory page browses.
    /// Follows the opened thread, then the user's explicit pick.
    pub selected_workspace: String,
    pub voice_rev: u64,
    /// 0 idle, 1 recording, 2 transcribing.
    pub voice_phase: i32,
    /// 本次录音的识别路线：1 = 自录 + ASR 模型，2 = 手机自带识别，
    /// 0 = 空闲。决定松手时该停哪条链路、取消时该丢哪一份音频。
    pub voice_route: i32,
    /// 录音开始的时刻，UI 用它在录音条上走计时。
    pub voice_started: Option<Instant>,
    /// 待写回输入区的文本（语音转写、分享、撤回待发、发送失败），由 UI tick
    /// 追加进当前草稿，晚到的结果不会覆盖正在输入的内容。
    pub pending_draft: Option<PendingDraft>,
    /// 已上传进当前工作区、还没随消息发出的文件。它们显示成输入框上的
    /// 附件卡，并在下一条消息里拼成给模型看的文件提示块：模型据此知道
    /// 用户刚放进来什么文件，而不是只能靠猜。
    pub pending_uploads: Vec<UploadedFile>,
    pub uploads_rev: u64,
    pub models: Vec<ModelCard>,
    pub tools_rev: u64,
    pub tools: ToolsView,
    pub tool_editor_rev: u64,
    pub tool_editor: Option<ToolEditorView>,
    pub tool_file_rev: u64,
    pub tool_file: Option<ToolFileView>,
    pub agent_rev: u64,
    pub agent: AgentView,
    /// 转录区顶部的欢迎语。桌面版取内置智能体的问候语（`description`），
    /// 手机沿用同一句话；空串时界面回落到 I18n.chat_greeting。
    pub greeting: String,
    pub greeting_rev: u64,
    /// Catalog behind `agent.groups`; kept so the search box filters locally
    /// instead of re-reading the runtime on every keystroke.
    pub agent_catalog: Vec<ToolRecord>,
    pub cron_rev: u64,
    pub cron: CronView,
    pub cron_editor_rev: u64,
    pub cron_editor: Option<CronEditorView>,
    pub cron_runs_rev: u64,
    pub cron_runs: CronRunsView,
    pub memory_rev: u64,
    pub memory: MemoryView,
    pub memory_editor_rev: u64,
    pub memory_editor: Option<MemoryEditorView>,
    pub usage_rev: u64,
    pub usage_duration: String,
    pub usage_tokens: String,
    pub usage_quota: String,
    pub target: i32,
    pub target_rev: u64,
    pub cloud_rev: u64,
    pub cloud: crate::cloud::CloudView,
    /// 云端线程的欢迎语：与桌面版同源，取该线程所用云智能体的描述。
    pub cloud_greeting: String,
    pub cloud_greeting_rev: u64,
    pub cloud_threads_rev: u64,
    pub cloud_threads: Vec<MobileSession>,
    pub cloud_active_rev: u64,
    pub cloud_active: crate::cloud::CloudActive,
    pub devices_rev: u64,
    pub devices: Vec<crate::cloud::DeviceView>,
    pub approval_rev: u64,
    pub approval: Option<crate::cloud::ApprovalView>,
    pub channels_rev: u64,
    pub channels: crate::channels::ChannelsView,
    pub channel_editor_rev: u64,
    pub channel_editor: Option<crate::channels::ChannelEditorView>,
    /// 微信机器人扫码登录面板：二维码位图已由工作线程解码，UI 只负责包成 Image。
    pub channel_qr_rev: u64,
    pub channel_qr: crate::channels::ChannelQrView,
    pub inquiry: Option<InquiryView>,
    pub inquiry_rev: u64,
    /// Local tool approval waiting for this window (see `ChatApprovalView`).
    pub chat_approval: Option<ChatApprovalView>,
    pub chat_approval_rev: u64,
    /// 目标横幅与计划面板（输入带上沿）。
    pub goal: GoalView,
    pub goal_rev: u64,
    pub plan: PlanView,
    pub plan_rev: u64,
    /// 模型浮层「后台任务 / 子智能体」区块：本线程仍在执行的命令与本线程的
    /// 子智能体。引擎每秒重投影一次（行数与文案都在 Rust 侧定稿）。
    pub activity: crate::activity::ActivityView,
    pub activity_rev: u64,
    /// Consumption keys of panels the user already answered in this process.
    /// A late durable replay of the waiting turn must not reopen them.
    pub consumed_inquiries: std::collections::VecDeque<String>,
    pub settings: SettingsView,
    /// 数据与恢复页：本地备份、待重启的恢复与最近崩溃日志。
    pub backup_rev: u64,
    /// idle / busy / done / error.
    pub backup_phase: String,
    pub backup_message: String,
    pub backup_path: String,
    /// 缓存目录里已有的备份（新→旧），供「从已有备份恢复」直接选。
    pub backups: Vec<BackupEntry>,
    /// The staged restore is applied on the next process start.
    pub backup_restart: bool,
    pub crash_log_title: String,
    pub crash_log_text: String,
    pub companion: CompanionView,
    pub companion_rev: u64,
    /// Live turn phase (`requesting`/`thinking`/`outputting`/`tool`/`waiting`/
    /// `done`/`error`/`stopped`); the floating companion maps it onto sprites.
    pub turn_phase: String,
    /// Local start of the streaming turn. The work-process stopwatch reads it
    /// once per second so the elapsed column moves while tools run, matching
    /// the desktop stopwatch instead of waiting for the settled stats.
    pub turn_started: Option<std::time::Instant>,
    /// Normalized final answer or failure message of the settled turn, shown
    /// as the companion's bubble hint.
    pub turn_hint: String,
    /// Active-thread context gauge: the liquid brain fill in the header chip.
    /// `used`/`capacity` stay optional so a missing runtime event never reads
    /// as an empty context.
    pub context_used: Option<f64>,
    pub context_capacity: Option<f64>,
    pub context_usage: f32,
    /// True once this thread's history is a compaction summary: the brain
    /// gauge paints red from then on, so a compacted thread is obvious.
    pub context_compacted: bool,
    pub context_rev: u64,
    // ---- 上下文窗口卡片（与桌面版同一快照口径） ----------------------
    /// 卡片最近一次读到的快照缓存；切线程时整份丢弃，部位筛选只从它重投影。
    pub ctx_record: Option<wunder_desktop::context_map::Record>,
    pub ctx_parts: Vec<CtxPartRow>,
    pub ctx_tiles: Vec<ContextTile>,
    pub ctx_has_data: bool,
    pub ctx_measured: bool,
    pub ctx_used_text: String,
    pub ctx_capacity_text: String,
    pub ctx_free_text: String,
    pub ctx_pct_text: String,
    pub ctx_model_label: String,
    pub ctx_turns_text: String,
    /// 本次请求上方的压缩信息区（来源 / 摘要 / token 走向）。与地图同一份
    /// 快照推导，未压缩时为空视图，页面据此整块不占位。
    pub ctx_compaction: wunder_desktop::context_map::CompactionView,
    pub ctx_rev: u64,
    pub ctx_tiles_rev: u64,
    // 树图盒子的最近一次像素尺寸；回传后按它重排两级树图。
    pub ctx_map_w: f64,
    pub ctx_map_h: f64,
    // 条目 / 部位详情面板的投影状态。
    pub ctx_detail_open: bool,
    /// 详情开着的时候卡片被要求重读：先记下来，等这片说明看完再刷新，
    /// 免得后台落定的一轮把图块在用户眼前重排。
    pub ctx_refresh_pending: bool,
    pub ctx_detail_kind: String,
    pub ctx_detail_slot: i32,
    pub ctx_detail_tag: String,
    pub ctx_detail_name: String,
    pub ctx_detail_count: i64,
    pub ctx_detail_value: String,
    pub ctx_detail_pct: String,
    pub ctx_detail_rows: Vec<CtxItemRow>,
    pub ctx_detail_text: String,
    // 部位详情里当前原位展开的条目序号与它的正文。
    pub ctx_detail_row_open: i32,
    pub ctx_detail_row_text: String,
    // 条目详情里的工具调用：默认只带标签，展开哪一行才带哪一行的参数。
    // 列表按页显示（`call_window`），一页之外的调用用「另外 N 次」继续取。
    pub ctx_detail_calls: Vec<ContextCallRow>,
    pub ctx_detail_calls_hidden: i32,
    pub ctx_calls: Vec<CallEntry>,
    pub ctx_open_call: i32,
    pub ctx_call_page: usize,
    pub ctx_detail_rev: u64,
    pub ubuntu: UbuntuView,
    pub ubuntu_rev: u64,
    /// 用户在本进程内跳过了首装引导（仅失败态可达），避免每次刷新都重新弹出。
    pub env_setup_dismissed: bool,
    pub editor: Option<ModelEditor>,
    pub probe_message: String,
    pub probed_context: String,
    pub session_id: String,
    /// Durable workspace record the active thread is bound to.
    pub workspace_id: String,
    pub title: String,
    pub subtitle: String,
    pub workspace: String,
    pub model_name: String,
    pub model_key: String,
    /// True when the active thread explicitly picked `model_key`. An unpinned
    /// thread follows the conversational default, so a default change or a
    /// deleted model must move the composer label with it.
    pub model_pinned: bool,
    pub send_key: String,
    pub generating: bool,
    pub stopping: bool,
    pub loading: bool,
    /// 运行中键入、还没交给引擎的消息（见 `WaitingTurn`），按提交顺序排列。
    /// 它们只属于各自线程，因此输入框上沿的待发条只投影当前线程的几条。
    pub waiting_turns: Vec<WaitingTurn>,
    pub waiting_rev: u64,
    /// 生成待发条行 id 的单调计数，撤回时用它精确命中一行。
    pub waiting_seq: u64,
    pub toast: String,
    /// 最近一次 toast 抬起的时刻。引擎是进程级的，新窗口可能接在旧窗口
    /// 之后；没有这个时间戳，重新打开的窗口会把上一条提示再显示一遍。
    pub toast_at: Option<Instant>,
    pub stream_revision: i32,
}

/// 输入区附件卡的缩略图。引擎线程解码并降到卡片尺寸，UI 只负责包成
/// `slint::Image`；不把 `slint::Image` 放进 `Shared`，避免跨线程约束。
#[derive(Clone, PartialEq)]
pub struct UploadPreview {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// 上传进工作区、还没随消息发出的一个文件。
///
/// `path` 是相对工作区根目录的路径（如 `screenshots/a.png`），也就是模型在
/// 工具里能直接用的那个路径；`name` 只用于输入框上的附件卡，`preview`
/// 让截图/图片显示成缩略图，非图片保持文件卡片。
#[derive(Clone, PartialEq)]
pub struct UploadedFile {
    pub name: String,
    pub path: String,
    pub preview: Option<UploadPreview>,
}

/// 运行中键入的消息：先在本地持有，等这一轮结束再交给引擎。
///
/// 桌面版就是这样做的（`WaitingTurn`）：直接提交会让引擎把消息排进线程
/// 队列，对话里随之出现第二条气泡和用户没要求的「排队中」状态。安卓版沿用
/// 同一形式——消息先出现在输入框上沿的待发条里，当前回合落定后才真正发出。
#[derive(Clone)]
pub struct WaitingTurn {
    /// 待发条行的 id（`waiting-<seq>`），也是撤回时唯一的匹配键。
    pub queue_id: String,
    /// 交给引擎时携带的消息 id。插话要靠它找回引擎刚建的那条队列行，
    /// 所以本地持有阶段就先生成好，而不是等发送时再临时编号。
    pub client_message_id: String,
    pub session: String,
    pub text: String,
    /// 回答问询面板的消息要带着原回合 id，释放时才能落到同一轮次上。
    pub inquiry_turn_id: Option<String>,
}

impl Shared {
    pub(crate) fn touch(&mut self) {
        self.rev = self.rev.wrapping_add(1);
    }

    pub(crate) fn notify(&mut self, message: impl Into<String>) {
        self.toast = message.into();
        self.toast_at = Some(Instant::now());
        self.toast_rev = self.toast_rev.wrapping_add(1);
    }

    /// Advance the live work-process stopwatch in the already-published rows.
    /// Returns whether a value changed, so the tick only invalidates the
    /// transcript when the label actually moved to the next second.
    pub(crate) fn set_live_duration(&mut self, label: &str) -> bool {
        let mut changed = false;
        for row in &mut self.live_rows {
            if row.kind == crate::project::KIND_PROCESS && row.duration != label {
                row.duration = label.to_owned();
                changed = true;
            }
        }
        changed
    }
}

/// The process-wide engine. Android can destroy and recreate the activity for
/// reasons unrelated to the agent (recents, "don't keep activities", a theme
/// change, the system reclaiming the window). Reusing one engine keeps an
/// in-flight turn streaming while no window exists and lets the next activity
/// attach to the current transcript instead of starting a second engine.
pub struct EngineHandle {
    pub shared: Arc<Mutex<Shared>>,
    commands: Mutex<Sender<Command>>,
}

impl EngineHandle {
    pub fn command_sender(&self) -> Sender<Command> {
        self.commands
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }
}

pub fn acquire() -> &'static EngineHandle {
    static ENGINE: OnceLock<EngineHandle> = OnceLock::new();
    ENGINE.get_or_init(|| {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let sender = start(shared.clone());
        EngineHandle {
            shared,
            commands: Mutex::new(sender),
        }
    })
}

fn start(shared: Arc<Mutex<Shared>>) -> Sender<Command> {
    let (sender, receiver) = mpsc::channel::<Command>();
    let worker_sender = sender.clone();
    thread::Builder::new()
        .name("wunder-android-engine".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            if let Err(error) = run(shared.clone(), receiver, worker_sender) {
                log::error!("local engine failed: {error:#}");
                if let Ok(mut state) = shared.lock() {
                    state.notify(format!("本地引擎启动失败：{error:#}"));
                    state.loading = false;
                    state.touch();
                }
            }
        })
        .expect("spawn the Android engine thread");
    sender
}

fn run(
    shared: Arc<Mutex<Shared>>,
    commands: mpsc::Receiver<Command>,
    sender: Sender<Command>,
) -> anyhow::Result<()> {
    wunder_desktop::install_local_home_env();
    // The phone-control host must exist before the first turn freezes its tool
    // surface; installing it after the engine starts would hide the tool from
    // every thread created earlier in this process.
    #[cfg(target_os = "android")]
    crate::phone::install();
    // Screen capture and notification access are Android-only hosts. Install
    // them before the first turn freezes the tool surface.
    #[cfg(target_os = "android")]
    crate::screen::install();
    #[cfg(target_os = "android")]
    crate::notifications::install();
    // Same rule for the browser: swap the builtin Playwright provider for the
    // phone's system WebView before the first thread captures the tool list.
    #[cfg(target_os = "android")]
    crate::webview::install();
    // The cloud device label must be set before any login registers it.
    #[cfg(target_os = "android")]
    if let Some(name) = crate::android_host::device_name() {
        std::env::set_var("WUNDER_DEVICE_NAME", name);
    }
    // A staged restore replaces config and databases before SQLite opens them;
    // applying it while the engine runs would race the live connections.
    #[cfg(target_os = "android")]
    crate::backup::apply_pending();
    let desktop = Arc::new(NativeDesktop::start()?);
    // Register as an Android node, not a second desktop, so the cloud and the
    // device directory can tell phones and desktops apart.
    #[cfg(target_os = "android")]
    desktop.set_cloud_client_kind("android");
    // Detect a previously installed Ubuntu rootfs before the first settings
    // card render. The environment itself is optional; a missing one must not
    // hold up the engine.
    #[cfg(target_os = "android")]
    crate::ubuntu::bind();
    // The floating companion is process-scoped like the engine: it keeps
    // animating while the activity is gone and the UI tick is suspended.
    #[cfg(target_os = "android")]
    crate::companion::install(desktop.clone(), shared.clone());
    #[cfg(target_os = "android")]
    configure_browser_runtime();
    {
        let mut state = shared.lock().unwrap();
        state.loading = true;
        state.touch();
    }

    refresh_sessions(&desktop, &shared, None);
    refresh_archived(&desktop, &shared);
    refresh_preset_questions(&desktop, &shared);
    refresh_greeting(&desktop, &shared);
    refresh_ubuntu(&desktop, &shared);
    refresh_permissions(&shared);
    refresh_companion(&desktop, &shared);
    // The bundled runtime is part of the install experience: the first launch
    // after an APK install extracts it in the background instead of waiting for
    // the user to find the settings switch.
    #[cfg(target_os = "android")]
    maybe_auto_install_ubuntu(&desktop, &shared);

    let initial = shared
        .lock()
        .unwrap()
        .sessions
        .first()
        .map(|session| session.id.clone());
    let session = match initial {
        Some(id) => id.to_string(),
        None => {
            let workspace = shared.lock().unwrap().selected_workspace.clone();
            let created = desktop
                .create_session((!workspace.trim().is_empty()).then_some(workspace.as_str()))?;
            refresh_sessions(&desktop, &shared, Some(&created.id));
            created.id
        }
    };

    let generation = Arc::new(AtomicU64::new(1));
    let mut watch_cancel: Option<NativeThreadWatchCancel> = None;
    if let Err(error) = select_session(&desktop, &shared, &session, &generation, &mut watch_cancel) {
        let mut state = shared.lock().unwrap();
        state.loading = false;
        state.notify(format!("无法打开会话：{error}"));
        state.touch();
    }

    for command in commands {
        match command {
            Command::Select(id) => {
                if let Err(error) = select_session(
                    &desktop,
                    &shared,
                    &id,
                    &generation,
                    &mut watch_cancel,
                ) {
                    notify(&shared, format!("无法打开会话：{error}"));
                }
            }
            Command::NewThread => {
                if let Err(error) = open_thread_in_workspace(
                    &desktop,
                    &shared,
                    &generation,
                    &mut watch_cancel,
                    None,
                ) {
                    notify(&shared, format!("无法新建会话：{error}"));
                }
            }
            Command::Fork(round) => {
                let session = shared.lock().unwrap().session_id.clone();
                match desktop.fork_session(&session, round as i64) {
                    Ok(created) => {
                        refresh_sessions(&desktop, &shared, Some(&created.id));
                        if let Err(error) = select_session(
                            &desktop,
                            &shared,
                            &created.id,
                            &generation,
                            &mut watch_cancel,
                        ) {
                            notify(&shared, format!("无法打开分叉会话：{error}"));
                        } else {
                            notify(&shared, "已创建分叉线程");
                        }
                    }
                    Err(error) => notify(&shared, format!("无法分叉会话：{error}")),
                }
            }
            Command::NewThreadInWorkspace(id) => {
                if let Err(error) = open_thread_in_workspace(
                    &desktop,
                    &shared,
                    &generation,
                    &mut watch_cancel,
                    Some(&id),
                ) {
                    notify(&shared, format!("无法在该工作区新建会话：{error}"));
                }
            }
            Command::RenameSession { id, title } => match desktop.rename_session(&id, &title) {
                Ok(()) => {
                    let active = shared.lock().unwrap().session_id.clone();
                    refresh_sessions(&desktop, &shared, Some(&active));
                    notify(&shared, "会话已重命名");
                }
                Err(error) => notify(&shared, format!("无法重命名会话：{error}")),
            },
            Command::ArchiveSession(id) => match desktop.archive_session(&id) {
                Ok(()) => {
                    let current = shared.lock().unwrap().session_id.clone();
                    refresh_archived(&desktop, &shared);
                    if current == id {
                        // The archived thread can no longer be selected; fall
                        // back to the newest remaining thread in the same
                        // workspace, or a fresh one there.
                        let workspace = shared
                            .lock()
                            .map(|state| state.selected_workspace.clone())
                            .unwrap_or_default();
                        let workspace_arg =
                            (!workspace.trim().is_empty()).then_some(workspace.as_str());
                        let next = desktop
                            .list_sessions(workspace_arg)
                            .ok()
                            .and_then(|list| list.first().map(|session| session.id.clone()));
                        let next = match next {
                            Some(id) => Some(id),
                            None => {
                                let workspace = shared.lock().unwrap().selected_workspace.clone();
                                desktop
                                    .create_session(
                                        (!workspace.trim().is_empty())
                                            .then_some(workspace.as_str()),
                                    )
                                    .ok()
                                    .map(|session| session.id)
                            }
                        };
                        match next {
                            Some(next) => {
                                if let Err(error) = select_session(
                                    &desktop,
                                    &shared,
                                    &next,
                                    &generation,
                                    &mut watch_cancel,
                                ) {
                                    notify(&shared, format!("无法打开会话：{error}"));
                                }
                            }
                            None => notify(&shared, "会话已归档，但没有可用会话"),
                        }
                    } else {
                        refresh_sessions(&desktop, &shared, Some(&current));
                    }
                    notify(&shared, "会话已归档");
                }
                Err(error) => notify(&shared, format!("无法归档会话：{error}")),
            },
            Command::RestoreSession(id) => match desktop.restore_session(&id, None) {
                Ok(restored) => {
                    let active = shared.lock().unwrap().session_id.clone();
                    refresh_sessions(&desktop, &shared, Some(&active));
                    refresh_archived(&desktop, &shared);
                    if restored.rebound {
                        notify(
                            &shared,
                            format!("会话已恢复并放入「{}」", restored.workspace_name),
                        );
                    } else {
                        notify(&shared, "会话已恢复");
                    }
                }
                Err(error) => notify(&shared, format!("无法恢复会话：{error}")),
            },
            Command::DeleteArchivedSession(id) => match desktop.delete_archived_session(&id) {
                Ok(()) => {
                    refresh_archived(&desktop, &shared);
                    notify(&shared, "归档会话已永久删除");
                }
                Err(error) => notify(&shared, format!("无法删除归档会话：{error}")),
            },
            Command::RefreshArchived => refresh_archived(&desktop, &shared),
            Command::LoadTrajectory { id, title } => {
                load_trajectory(&desktop, &shared, &id, &title);
            }
            Command::TrajectoryFilter(filter) => {
                let mut state = shared.lock().unwrap();
                state.trajectory_filter = filter.clamp(0, 3);
                state.trajectory_rev = state.trajectory_rev.wrapping_add(1);
                state.touch();
            }
            Command::ExportTrajectoryLog => {
                #[cfg(target_os = "android")]
                export_trajectory_log(&desktop, &shared);
            }
            Command::LoadPromptPreview => load_prompt_preview(&desktop, &shared),
            Command::OpenContextWindow => {
                let session = shared.lock().unwrap().session_id.clone();
                refresh_context_window(&desktop, &shared, &session);
            }
            Command::CloseContextWindow => {
                let pending = if let Ok(mut state) = shared.lock() {
                    clear_context_detail_locked(&mut state);
                    state.ctx_detail_rev = state.ctx_detail_rev.wrapping_add(1);
                    std::mem::take(&mut state.ctx_refresh_pending)
                } else {
                    false
                };
                if pending {
                    let session = shared
                        .lock()
                        .map(|state| state.session_id.clone())
                        .unwrap_or_default();
                    refresh_context_window(&desktop, &shared, &session);
                }
            }
            Command::ContextLegendOpen(slot) => {
                if slot == wunder_desktop::context_map::COMPACTION_SLOT {
                    // 压缩图例与压缩块打开同一份详情。
                    open_context_compaction(&desktop, &shared);
                } else {
                    open_context_part_detail(&shared, slot);
                }
            }
            Command::ContextCompactionOpen => {
                open_context_compaction(&desktop, &shared);
            }
            Command::ContextTileOpen(slot, tag, name, count) => {
                if slot == wunder_desktop::context_map::COMPACTION_SLOT {
                    open_context_compaction(&desktop, &shared);
                } else {
                    open_context_item_detail(&desktop, &shared, slot, &tag, &name, count);
                }
            }
            Command::ContextMapResized(w, h) => {
                if w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0 {
                    if let Ok(mut state) = shared.lock() {
                        if (state.ctx_map_w - w).abs() >= 0.5 || (state.ctx_map_h - h).abs() >= 0.5 {
                            state.ctx_map_w = w;
                            state.ctx_map_h = h;
                            project_context_tiles_locked(&mut state);
                        }
                    }
                }
            }
            Command::ContextDetailRowToggle(index, slot, tag, name, count) => {
                toggle_context_detail_row(&desktop, &shared, index, slot, &tag, &name, count);
            }
            Command::ContextDetailCallsMore => {
                context_detail_calls_more(&shared);
            }
            Command::ContextDetailCallToggle(index) => {
                toggle_context_detail_call(&desktop, &shared, index);
            }
            Command::ContextDetailDismissed => {
                // 这一片看完了：期间攒下的那次刷新现在补上。
                let pending = if let Ok(mut state) = shared.lock() {
                    clear_context_detail_locked(&mut state);
                    state.ctx_detail_rev = state.ctx_detail_rev.wrapping_add(1);
                    std::mem::take(&mut state.ctx_refresh_pending)
                } else {
                    false
                };
                if pending {
                    let session = shared
                        .lock()
                        .map(|state| state.session_id.clone())
                        .unwrap_or_default();
                    refresh_context_window(&desktop, &shared, &session);
                }
            }
            Command::LoadWorkspace { path } => load_workspace(&desktop, &shared, &path),
            Command::LoadMoreWorkspace { path, offset } => {
                load_workspace_page(&desktop, &shared, &path, offset, true);
            }
            Command::RefreshWorkspace => {
                let path = shared.lock().unwrap().workspace_path.clone();
                load_workspace(&desktop, &shared, &path);
            }
            Command::RenameWorkspaceEntry { path, name } => {
                rename_workspace_entry(&desktop, &shared, &path, &name);
            }
            Command::MoveWorkspaceEntry { path, target_dir } => {
                move_workspace_entry(&desktop, &shared, &path, &target_dir);
            }
            Command::DeleteWorkspaceEntry { path } => {
                delete_workspace_entry(&desktop, &shared, &path);
            }
            Command::OpenWorkspaceFile { path } => {
                open_workspace_entry(&desktop, &shared, &path);
            }
            Command::OpenResource { path } => {
                open_transcript_resource(&desktop, &shared, &path);
            }
            Command::OpenWorkspaceLocation { path, dir } => {
                open_workspace_location(&desktop, &shared, &path, dir);
            }
            Command::RefreshWorkspaces => {
                if let Err(error) = refresh_workspaces(&desktop, &shared) {
                    notify(&shared, format!("无法读取工作区：{error}"));
                }
            }
            Command::SelectWorkspace(id) => {
                match select_workspace(&desktop, &shared, &id) {
                    Ok(()) => {
                        let name = shared
                            .lock()
                            .map(|state| state.workspace.clone())
                            .unwrap_or_default();
                        // The phone header carries no thread title, so a
                        // selection that only moved the new-task target would
                        // look like the open thread moved with it. Open the
                        // workspace's newest thread instead; an empty
                        // workspace gets a fresh one.
                        let (current, target) = shared
                            .lock()
                            .map(|state| {
                                (state.workspace_id.clone(), state.selected_workspace.clone())
                            })
                            .unwrap_or_default();
                        if current != target {
                            let next = desktop.list_sessions(Some(target.as_str())).ok().and_then(
                                |sessions| sessions.first().map(|session| session.id.clone()),
                            );
                            let outcome = match next {
                                Some(session) => select_session(
                                    &desktop,
                                    &shared,
                                    &session,
                                    &generation,
                                    &mut watch_cancel,
                                ),
                                None => open_thread_in_workspace(
                                    &desktop,
                                    &shared,
                                    &generation,
                                    &mut watch_cancel,
                                    Some(target.as_str()),
                                ),
                            };
                            if let Err(error) = outcome {
                                notify(&shared, format!("无法打开该工作区的会话：{error}"));
                            }
                        }
                        if !name.is_empty() {
                            notify(&shared, format!("已切换到工作区「{name}」"));
                        }
                    }
                    Err(error) => notify(&shared, format!("无法切换工作区：{error}")),
                }
            }
            Command::CreateWorkspace {
                name,
                icon,
                color,
                folder,
            } => {
                if let Some(id) = create_workspace(&desktop, &shared, &name, &icon, &color, &folder)
                {
                    // A new workspace starts a thread so the drawer (filtered
                    // to the active workspace) is never left with no target
                    // while the previously open thread belongs elsewhere.
                    if let Err(error) = open_thread_in_workspace(
                        &desktop,
                        &shared,
                        &generation,
                        &mut watch_cancel,
                        Some(&id),
                    ) {
                        notify(&shared, format!("无法在该工作区新建会话：{error}"));
                    }
                }
            }
            Command::UpdateWorkspace {
                id,
                name,
                icon,
                color,
                folder,
            } => update_workspace(&desktop, &shared, &id, &name, &icon, &color, &folder),
            Command::DeleteWorkspace(id) => {
                delete_workspace(&desktop, &shared, &id, &generation, &mut watch_cancel);
            }
            Command::UploadWorkspace { dir, files, attach } => {
                upload_workspace(&desktop, &shared, &dir, &files, attach);
            }
            Command::UploadPhoto { path } => upload_photo(&desktop, &shared, &path),
            Command::RemoveUpload(index) => forget_upload(&shared, index),
            Command::SharedIntent { text, url, files } => {
                let has_text = !text.trim().is_empty();
                let has_url = !url.trim().is_empty();
                // Text/link shares land in the composer draft; nothing is
                // sent automatically. A file share carries an optional caption.
                let draft = if has_url {
                    Some(url)
                } else if has_text {
                    Some(text)
                } else {
                    None
                };
                if let Some(draft) = draft {
                    if let Ok(mut state) = shared.lock() {
                        state.pending_draft = Some(PendingDraft {
                            text: draft,
                        });
                        state.touch();
                    }
                }
                if files.is_empty() {
                    if has_text {
                        notify(&shared, "已把分享文本填入输入框，确认后发送");
                    } else if has_url {
                        notify(&shared, "已把分享链接填入输入框，确认后发送");
                    }
                } else {
                    notify(
                        &shared,
                        format!("收到 {} 个分享文件，正在加入当前工作区…", files.len()),
                    );
                    upload_workspace(&desktop, &shared, "", &files, true);
                }
            }
            Command::DownloadWorkspace { path } => download_workspace(&desktop, &shared, &path),
            Command::ClearWorkspace => clear_workspace(&desktop, &shared),
            Command::LoadMarkdownImage { source } => {
                start_markdown_image(&desktop, &shared, &sender, source)
            }
            Command::MarkdownImageLoaded { source, image } => {
                if let Ok(mut state) = shared.lock() {
                    state.images_inflight.remove(&source);
                    let incoming = image.as_ref().map(shared_image_bytes).unwrap_or(0);
                    let held: usize = state
                        .images
                        .values()
                        .flatten()
                        .map(shared_image_bytes)
                        .sum();
                    if state.images.len() >= IMAGE_CACHE_LIMIT
                        || held.saturating_add(incoming) > IMAGE_CACHE_BUDGET
                    {
                        state.images.clear();
                    }
                    state.images.insert(source, image);
                    state.images_rev = state.images_rev.wrapping_add(1);
                    state.touch();
                }
            }
            Command::WorkspaceSaved { ok, name } => {
                if ok {
                    notify(&shared, format!("已保存 {name}"));
                } else {
                    notify(&shared, format!("保存 {name} 失败"));
                }
            }
            Command::VoiceStart => start_voice(&desktop, &shared),
            Command::VoiceStop => end_voice(&shared),
            Command::VoiceCancel => cancel_voice(&shared),
            Command::VoiceStarted => begin_voice(&shared, 1),
            Command::VoiceSystemStarted => begin_voice(&shared, 2),
            Command::VoiceCancelled => reset_voice(&shared),
            Command::VoiceFinished { path } => finish_voice(&desktop, &shared, path),
            Command::VoiceText { text } => finish_system_voice(&shared, text),
            Command::VoiceFailed { message } => {
                reset_voice(&shared);
                notify(&shared, message);
            }
            Command::Send(text) => {
                // Slash commands are local UI/engine commands, not model
                // messages. NativeDesktop::send_chat rejects them on purpose,
                // so route them here before opening a stream.
                if let Some(command) = NativeChatCommand::parse(&text) {
                    match command {
                        NativeChatCommand::Help => {
                            notify(
                                &shared,
                                "/new 新建线程 · /stop 停止生成 · /goal 目标 · /goal resume 继续 · /goal pause 暂停 · /goal clear 清除 · /compact 压缩上下文",
                            );
                        }
                        NativeChatCommand::New => {
                            if let Err(error) = open_thread_in_workspace(
                                &desktop,
                                &shared,
                                &generation,
                                &mut watch_cancel,
                                None,
                            ) {
                                notify(&shared, format!("无法新建会话：{error}"));
                            }
                        }
                        NativeChatCommand::Stop => stop_generation(&desktop, &shared),
                        compact @ NativeChatCommand::Compact => {
                            let busy = shared.lock().map(|state| state.generating).unwrap_or(false);
                            if busy {
                                notify(&shared, "请先停止当前任务再压缩上下文");
                            } else {
                                run_chat_command(desktop.clone(), shared.clone(), compact);
                            }
                        }
                        other => {
                            run_chat_command(desktop.clone(), shared.clone(), other);
                        }
                    }
                    continue;
                }
                let session = shared.lock().unwrap().session_id.clone();
                if session.is_empty() {
                    notify(&shared, "会话尚未就绪");
                    continue;
                }
                // 刚上传进工作区的文件随这条消息一并告知模型：云端版把工作区
                // 文件引用拼成提示块随正文发出，安卓版走同一条约定，否则模型
                // 只看到一句「看看这张图」，根本不知道用户放了什么。
                let draft = append_upload_notice(&shared, text);
                // 输入框发送与问询面板的关系，与桌面版一致：面板答完了它就是
                // 这条消息的主体（草稿作为「用户补充」跟在后面）；面板还没答完
                // 就原样留在屏幕上，只发用户自己打的字。用户直接打字就说明他
                // 不想逐条点选，这条消息既不能被一张没答的面板拦下，也不能替
                // 他把面板悄悄消掉。
                let (reply, inquiry_turn_id) = match take_inquiry_answer(&shared, &session, false) {
                    Some((reply, turn_id)) => (reply, turn_id),
                    None => (String::new(), None),
                };
                let text = composer_content(&reply, &draft);
                submit_or_hold(
                    desktop.clone(),
                    shared.clone(),
                    session,
                    text,
                    inquiry_turn_id,
                );
            }
            Command::Stop => stop_generation(&desktop, &shared),
            Command::GoalEdit(text) => {
                run_chat_command(
                    desktop.clone(),
                    shared.clone(),
                    NativeChatCommand::GoalEdit(text),
                );
            }
            Command::GoalResume => {
                run_chat_command(
                    desktop.clone(),
                    shared.clone(),
                    NativeChatCommand::GoalResume,
                );
            }
            Command::GoalPause => {
                run_chat_command(
                    desktop.clone(),
                    shared.clone(),
                    NativeChatCommand::GoalPause,
                );
            }
            Command::GoalClear => {
                run_chat_command(
                    desktop.clone(),
                    shared.clone(),
                    NativeChatCommand::GoalClear,
                );
            }
            Command::SelectModel(key) => {
                let session = shared.lock().unwrap().session_id.clone();
                let pinned = !key.trim().is_empty();
                match desktop.set_session_model(&session, &key) {
                    Ok(()) => {
                        {
                            let mut state = shared.lock().unwrap();
                            state.model_key = key.clone();
                            state.model_name = key;
                            state.model_pinned = pinned;
                            state.touch();
                        }
                        // The new model may have a different context window;
                        // drop the old capacity before re-reading the gauge.
                        reset_context_usage(&shared);
                        refresh_context_usage(&desktop, &shared, &session);
                        refresh_context_window(&desktop, &shared, &session);
                    }
                    Err(error) => notify(&shared, format!("切换模型失败：{error}")),
                }
            }
            Command::RefreshSessions => {
                let active = shared.lock().unwrap().session_id.clone();
                refresh_sessions(&desktop, &shared, Some(&active));
                refresh_ubuntu(&desktop, &shared);
            }
            Command::LoadSettings => {
                let active = shared.lock().unwrap().session_id.clone();
                refresh_sessions(&desktop, &shared, Some(&active));
                refresh_ubuntu(&desktop, &shared);
                // The settings index shows agent/tool counts before either
                // page is opened, so load both projections with the sheet.
                refresh_agent(&desktop, &shared);
                refresh_tools(&desktop, &shared);
                refresh_cron(&desktop, &shared);
                refresh_memory(&desktop, &shared, true);
                crate::cloud::refresh_account(&desktop, &shared);
                crate::cloud::refresh_devices(&desktop, &shared);
                crate::channels::refresh(&desktop, &shared);
                refresh_permissions(&shared);
                refresh_backup(&shared);
            }
            Command::RefreshPermissions => refresh_permissions(&shared),
            Command::OpenPermission(id) => crate::permissions::open(&id),
            Command::CheckAndroidUpdate => start_update_check(desktop.clone(), shared.clone()),
            Command::DownloadAndroidUpdate => {
                start_update_download(desktop.clone(), shared.clone())
            }
            Command::InstallAndroidUpdate => install_update(&shared),
            Command::SetUpdateSource(source) => {
                let source = if source == "github" {
                    "github"
                } else {
                    "cloud"
                };
                match desktop.get_desktop_settings() {
                    Ok(settings) => match desktop.save_preferences(
                        &settings.theme,
                        &settings.send_key,
                        settings.font_size,
                        source,
                    ) {
                        Ok(_) => {
                            let active = shared.lock().unwrap().session_id.clone();
                            refresh_sessions(&desktop, &shared, Some(&active));
                            if let Ok(mut state) = shared.lock() {
                                // A source switch is an explicit request; do not
                                // reuse a check result from the previous source.
                                state.update_checked_at = None;
                            }
                            start_update_check(desktop.clone(), shared.clone());
                        }
                        Err(error) => notify(&shared, format!("切换更新源失败：{error}")),
                    },
                    Err(error) => notify(&shared, format!("读取更新源设置失败：{error}")),
                }
            }
            Command::RefreshTasks { deep } => refresh_activity(&desktop, &shared, deep),
            Command::TerminateTask(id) => {
                let session = shared
                    .lock()
                    .map(|state| state.session_id.clone())
                    .unwrap_or_default();
                if desktop.terminate_command_task(&session, &id) {
                    notify(&shared, "已终止后台任务");
                }
                refresh_activity(&desktop, &shared, true);
            }
            Command::StopSubagent(id) => {
                let session = shared
                    .lock()
                    .map(|state| state.session_id.clone())
                    .unwrap_or_default();
                match desktop.subagent_control(&session, "interrupt", &id) {
                    Ok(()) => notify(&shared, "已请求终止子智能体"),
                    Err(error) => notify(&shared, format!("终止子智能体失败：{error}")),
                }
                refresh_activity(&desktop, &shared, true);
            }
            Command::RefreshUbuntu => refresh_ubuntu(&desktop, &shared),
            Command::InstallUbuntu => {
                if crate::ubuntu::snapshot()
                    .map(|s| s.installing())
                    .unwrap_or(false)
                {
                    notify(&shared, "Ubuntu 正在安装中");
                } else {
                    start_ubuntu_install(desktop.clone(), shared.clone());
                }
            }
            Command::SetUbuntuEnabled(enabled) => {
                let installed = crate::ubuntu::snapshot()
                    .map(|snapshot| snapshot.installed())
                    .unwrap_or(false);
                if enabled && !installed {
                    notify(&shared, "请先安装 Ubuntu 运行环境");
                    continue;
                }
                let shell = if enabled {
                    crate::ubuntu::shell_path()
                } else {
                    String::new()
                };
                match save_shell_path(&desktop, &shell) {
                    Ok(()) => {
                        refresh_ubuntu(&desktop, &shared);
                        notify(
                            &shared,
                            if enabled {
                                "命令将运行在 Ubuntu 中"
                            } else {
                                "命令已切回系统环境"
                            },
                        );
                    }
                    Err(error) => notify(&shared, format!("切换运行环境失败：{error}")),
                }
            }
            Command::RefreshCompanion => refresh_companion(&desktop, &shared),
            Command::SaveCompanion {
                enabled,
                selected_id,
                scale,
                message_hints,
            } => {
                let mut selected = selected_id.trim().to_string();
                if enabled && selected.is_empty() {
                    // 首次开启还没有形象：选库里的第一个，让开关即刻生效。
                    selected = desktop
                        .list_companions()
                        .ok()
                        .and_then(|list| list.first().map(|companion| companion.id.clone()))
                        .unwrap_or_default();
                }
                match desktop.save_companion_settings(enabled, &selected, scale, message_hints) {
                    Ok(_) => {
                        refresh_companion(&desktop, &shared);
                        if enabled && selected.is_empty() {
                            notify(&shared, "伙伴库为空，请先导入伙伴包");
                        }
                        #[cfg(target_os = "android")]
                        if enabled
                            && !selected.is_empty()
                            && crate::companion::permission_status() != "granted"
                        {
                            crate::companion::request_permission();
                        }
                    }
                    Err(error) => notify(&shared, format!("保存伙伴设置失败：{error}")),
                }
            }
            Command::CompanionPermission => {
                #[cfg(target_os = "android")]
                crate::companion::request_permission();
            }
            Command::InquiryOption { row, option } => {
                let session = shared.lock().unwrap().session_id.clone();
                let submit = mutate_inquiry(&shared, &session, |panel| {
                    let index = panel.question_index(row);
                    panel.toggle_option(index, option.max(0) as usize);
                    panel.advance_after_answer(index)
                });
                if submit == Some(true) {
                    submit_inquiry(&desktop, &shared, &session);
                }
            }
            Command::InquiryNoPreference { row } => {
                let session = shared.lock().unwrap().session_id.clone();
                let submit = mutate_inquiry(&shared, &session, |panel| {
                    let index = panel.question_index(row);
                    panel.toggle_no_preference(index);
                    panel.advance_after_answer(index)
                });
                if submit == Some(true) {
                    submit_inquiry(&desktop, &shared, &session);
                }
            }
            Command::InquiryUseRecommended { row } => {
                let session = shared.lock().unwrap().session_id.clone();
                let submit = mutate_inquiry(&shared, &session, |panel| {
                    let index = panel.question_index(row);
                    panel.use_recommended(index);
                    panel.advance_after_answer(index)
                });
                if submit == Some(true) {
                    submit_inquiry(&desktop, &shared, &session);
                }
            }
            Command::InquiryOther { row, text } => {
                let session = shared.lock().unwrap().session_id.clone();
                // Free text lands without a model republish: the TextInput
                // keeps the caret and the next selection change carries it.
                if let Ok(mut state) = shared.lock() {
                    if state.session_id != session {
                        continue;
                    }
                    let Some(panel) = state.inquiry.as_mut() else {
                        continue;
                    };
                    let index = panel.question_index(row);
                    if let Some(question) = panel.questions.get_mut(index) {
                        question.other = text;
                        if !question.other.trim().is_empty() {
                            question.no_preference = false;
                        }
                    }
                    state.touch();
                }
            }
            Command::InquiryPageMove(delta) => {
                let session = shared.lock().unwrap().session_id.clone();
                mutate_inquiry(&shared, &session, |panel| panel.move_page(delta));
            }
            Command::InquiryExpandToggle => {
                let session = shared.lock().unwrap().session_id.clone();
                mutate_inquiry(&shared, &session, |panel| {
                    panel.expanded = !panel.expanded;
                });
            }
            Command::InquirySubmit => {
                let session = shared.lock().unwrap().session_id.clone();
                submit_inquiry(&desktop, &shared, &session);
            }
            Command::WithdrawWaiting(queue_id) => withdraw_waiting(&shared, &queue_id, false),
            Command::EditWaiting(queue_id) => withdraw_waiting(&shared, &queue_id, true),
            Command::InterjectWaiting(queue_id) => interject_waiting(&desktop, &shared, &queue_id),
            Command::ReleaseWaiting => {
                let session = shared.lock().unwrap().session_id.clone();
                release_next_waiting(&desktop, &shared, &session);
            }
            Command::SavePreferences { theme, font_size } => {
                // 手机不提供「发送键」设置：沿用配置里已存的值，只更新外观项。
                let settings = desktop.get_desktop_settings().ok();
                let update_source = settings
                    .as_ref()
                    .map(|settings| settings.update_source.clone())
                    .unwrap_or_else(|| "cloud".into());
                let send_key = settings
                    .map(|settings| settings.send_key)
                    .unwrap_or_else(|| "enter".into());
                match desktop.save_preferences(&theme, &send_key, font_size, &update_source) {
                    Ok(_) => {
                        let active = shared.lock().unwrap().session_id.clone();
                        refresh_sessions(&desktop, &shared, Some(&active));
                    }
                    Err(error) => notify(&shared, format!("保存外观设置失败：{error}")),
                }
            }
            Command::SaveLanguage(language) => match desktop.get_desktop_settings() {
                Ok(settings) => match desktop.save_runtime(
                    &settings.workspace_root,
                    &language,
                    &runtime_tool_paths(&settings),
                ) {
                    Ok(_) => {
                        let active = shared.lock().unwrap().session_id.clone();
                        refresh_sessions(&desktop, &shared, Some(&active));
                        notify(&shared, "语言已更新");
                    }
                    Err(error) => notify(&shared, format!("保存语言失败：{error}")),
                },
                Err(error) => notify(&shared, format!("读取配置失败：{error}")),
            },
            Command::OpenModelEditor { key } => {
                open_model_editor(&desktop, &shared, key.as_deref());
            }
            // ---- tool manager -----------------------------------------
            Command::RefreshTools => refresh_tools(&desktop, &shared),
            Command::SelectToolServer { index } => {
                select_tool_server(&desktop, &shared, index);
            }
            Command::SelectToolResource { tab, index } => {
                select_tool_resource(&desktop, &shared, tab, index);
            }
            Command::LoadToolDirectory { directory } => {
                load_tool_directory(&desktop, &shared, &directory);
            }
            Command::MoreToolFiles => more_tool_files(&desktop, &shared),
            Command::OpenToolFile { path } => open_tool_file(&desktop, &shared, &path),
            Command::SaveToolFile { path, content } => {
                save_tool_file(&desktop, &shared, &path, &content);
            }
            Command::CloseToolFile => close_tool_file(&shared),
            Command::CreateToolFile { name } => create_tool_file(&desktop, &shared, &name),
            Command::UploadToolFiles { files } => upload_tool_files(&desktop, &shared, &files),
            Command::DeleteToolResource { tab, name } => {
                delete_tool_resource(&desktop, &shared, tab, &name);
            }
            Command::ConnectToolServer { name } => {
                // 连接要真的去拉远端工具列表：先把“正在连接”投影到工具页，
                // 否则拉取期间界面只有按钮变灰，看起来像没响应。
                set_tools_connecting(&shared, &name);
                let sender = sender.clone();
                let api = desktop.clone();
                thread::spawn(move || {
                    let outcome = api.connect_tool_server(&name);
                    let (tools, error) = match outcome {
                        Ok(count) => (count, String::new()),
                        Err(error) => (0, format!("{error}")),
                    };
                    let _ = sender.send(Command::ToolServerConnected { name, tools, error });
                });
            }
            Command::ToolServerConnected { name, tools, error } => {
                set_tools_connecting(&shared, "");
                if error.is_empty() {
                    notify(
                        &shared,
                        if tools > 0 {
                            format!("已连接 MCP 服务器，共 {tools} 个工具")
                        } else {
                            "已连接 MCP 服务器，未返回工具".to_string()
                        },
                    );
                    refresh_tools(&desktop, &shared);
                    load_server_tools(&desktop, &shared, &name);
                } else {
                    notify(&shared, format!("连接失败：{error}"));
                }
            }
            Command::ExportSkill { name } => export_skill(&desktop, &shared, &name),
            Command::ImportSkill { path } => {
                let sender = sender.clone();
                let api = desktop.clone();
                thread::spawn(move || {
                    let error = api
                        .import_tool_resource(ToolResourceKind::Skill, &path)
                        .err()
                        .map(|error| format!("{error}"))
                        .unwrap_or_default();
                    let _ = sender.send(Command::SkillImported { error });
                });
            }
            Command::SkillImported { error } => {
                if error.is_empty() {
                    notify(&shared, "技能已导入");
                    refresh_tools(&desktop, &shared);
                } else {
                    notify(&shared, format!("导入技能失败：{error}"));
                }
            }
            Command::OpenToolEditor { kind, index } => {
                open_tool_editor(&desktop, &shared, kind, index);
            }
            Command::CloseToolEditor => close_tool_editor(&shared),
            Command::SaveToolEditor { kind, mcp, kb } => {
                save_tool_editor(&desktop, &shared, kind, mcp, kb);
            }
            // ---- built-in agent ---------------------------------------
            Command::RefreshAgent => refresh_agent(&desktop, &shared),
            Command::AgentToolSearch(query) => search_agent_tools(&shared, &query),
            Command::SaveAgentText {
                description,
                system_prompt,
            } => {
                let (tools, questions) = agent_selection(&shared);
                persist_agent(
                    &desktop,
                    &shared,
                    description,
                    system_prompt,
                    tools,
                    questions,
                    None,
                    "智能体设置已保存",
                );
            }
            Command::ToggleAgentTool {
                name,
                enabled,
                description,
                system_prompt,
            } => {
                let (mut tools, questions) = agent_selection(&shared);
                tools.retain(|tool| tool != &name);
                if enabled {
                    tools.push(name);
                }
                persist_agent(
                    &desktop,
                    &shared,
                    description,
                    system_prompt,
                    tools,
                    questions,
                    None,
                    "工具已更新",
                );
            }
            Command::ToggleAgentToolGroup {
                category,
                select,
                description,
                system_prompt,
            } => {
                let (mut tools, questions) = agent_selection(&shared);
                // Slint 回传的是分组身份（category），标题只用于展示。
                match desktop.list_tools() {
                    Ok(catalog) => {
                        let names = catalog
                            .iter()
                            .filter(|tool| tool.category == category)
                            .map(|tool| tool.name.clone())
                            .collect::<Vec<_>>();
                        tools.retain(|tool| !names.contains(tool));
                        if select {
                            tools.extend(names);
                        }
                        persist_agent(
                            &desktop,
                            &shared,
                            description,
                            system_prompt,
                            tools,
                            questions,
                            None,
                            "工具已更新",
                        );
                    }
                    Err(_) => notify(&shared, "无法读取工具列表"),
                }
            }
            Command::AddAgentQuestion {
                question,
                description,
                system_prompt,
            } => {
                let (tools, mut questions) = agent_selection(&shared);
                let question = question.trim().to_string();
                if !question.is_empty()
                    && questions.len() < 12
                    && !questions.iter().any(|existing| existing == &question)
                {
                    questions.push(question);
                    persist_agent(
                        &desktop,
                        &shared,
                        description,
                        system_prompt,
                        tools,
                        questions,
                        None,
                        "预设问题已添加",
                    );
                }
            }
            Command::RemoveAgentQuestion {
                index,
                description,
                system_prompt,
            } => {
                let (tools, mut questions) = agent_selection(&shared);
                let index = index.max(0) as usize;
                if index < questions.len() {
                    questions.remove(index);
                    persist_agent(
                        &desktop,
                        &shared,
                        description,
                        system_prompt,
                        tools,
                        questions,
                        None,
                        "预设问题已删除",
                    );
                }
            }
            Command::SetAgentApprovalMode(mode) => {
                set_agent_approval_mode(&desktop, &shared, &mode);
            }
            Command::DecideChatApproval { id, decision } => {
                let session = shared
                    .lock()
                    .map(|state| state.session_id.clone())
                    .unwrap_or_default();
                match desktop.decide_chat_approval(&session, &id, &decision) {
                    Ok(()) => clear_chat_approval(&shared, &session),
                    Err(error) => notify(&shared, format!("审批未生效：{error}")),
                }
            }
            // ---- cron jobs --------------------------------------------
            Command::RefreshCron => refresh_cron(&desktop, &shared),
            Command::ToggleCron { id, enabled } => match desktop.toggle_cron_job(&id, enabled) {
                Ok(()) => {
                    refresh_cron(&desktop, &shared);
                    notify(
                        &shared,
                        if enabled {
                            "定时任务已启用"
                        } else {
                            "定时任务已停用"
                        },
                    );
                }
                Err(error) => {
                    // The switch moved before the command reached us; reload
                    // the list so the row reflects the persisted state.
                    refresh_cron(&desktop, &shared);
                    notify(&shared, format!("无法更新定时任务：{error}"));
                }
            },
            Command::DeleteCron { id } => match desktop.delete_cron_job(&id) {
                Ok(()) => {
                    if let Ok(mut state) = shared.lock() {
                        state.cron_editor = None;
                        state.cron_editor_rev = state.cron_editor_rev.wrapping_add(1);
                        state.cron_runs = CronRunsView::default();
                        state.cron_runs_rev = state.cron_runs_rev.wrapping_add(1);
                    }
                    refresh_cron(&desktop, &shared);
                    notify(&shared, "定时任务已删除");
                }
                Err(error) => notify(&shared, format!("无法删除定时任务：{error}")),
            },
            Command::RunCronNow { id } => match desktop.run_cron_job_now(&id) {
                Ok(status) => {
                    notify(
                        &shared,
                        if status == "running" {
                            "任务正在运行中，未重复排队"
                        } else {
                            "已加入立即执行队列"
                        },
                    );
                    refresh_cron(&desktop, &shared);
                }
                Err(error) => notify(&shared, format!("无法立即运行任务：{error}")),
            },
            Command::OpenCronRuns { id } => open_cron_runs(&desktop, &shared, &id),
            Command::CloseCronRuns => close_cron_runs(&shared),
            Command::OpenCronEditor { id } => {
                open_cron_editor(&desktop, &shared, id.as_deref());
            }
            Command::CloseCronEditor => close_cron_editor(&shared),
            Command::SaveCron { draft } => save_cron(&desktop, &shared, draft),
            // ---- memory fragments -------------------------------------
            Command::RefreshMemory => refresh_memory(&desktop, &shared, true),
            Command::MemorySearch(query) => {
                if let Ok(mut state) = shared.lock() {
                    state.memory.query = query;
                }
                refresh_memory(&desktop, &shared, false);
            }
            Command::MemoryCategory(category) => {
                if let Ok(mut state) = shared.lock() {
                    state.memory.category = category;
                }
                refresh_memory(&desktop, &shared, false);
            }
            Command::OpenMemoryEditor { index } => {
                open_memory_editor(&shared, index);
            }
            Command::CloseMemoryEditor => close_memory_editor(&shared),
            Command::SaveMemory { draft } => save_memory(&desktop, &shared, draft),
            Command::DeleteMemory { id } => delete_memory(&desktop, &shared, &id),
            // ---- cloud account / device switch / cloud chat -----------
            Command::SwitchChatTarget(target) => {
                crate::cloud::switch_target(&desktop, &shared, target);
                // 云端线程有它自己的远端工作区，本机文件不该跟过去。
                if target == 1 {
                    if let Ok(mut state) = shared.lock() {
                        if !state.pending_uploads.is_empty() {
                            state.pending_uploads.clear();
                            state.uploads_rev = state.uploads_rev.wrapping_add(1);
                            state.touch();
                        }
                    }
                }
            }
            Command::RefreshCloudAccount => crate::cloud::refresh_account(&desktop, &shared),
            Command::RefreshUsage => refresh_usage(&desktop, &shared),
            Command::RefreshCloudRemote => {
                crate::cloud::refresh_remote_account(&desktop, &shared);
            }
            Command::CloudLogin {
                server,
                username,
                password,
            } => crate::cloud::login(&desktop, &shared, &server, &username, &password),
            Command::CloudLogout => crate::cloud::logout(&desktop, &shared),
            Command::CloudSetSync(enabled) => {
                crate::cloud::set_sync(&desktop, &shared, enabled);
            }
            Command::CloudSetSharing {
                enabled,
                full_shadow,
            } => crate::cloud::set_sharing(&desktop, &shared, enabled, full_shadow),
            Command::RefreshCloudThreads => crate::cloud::refresh_threads(&desktop, &shared),
            Command::CloudNewThread => crate::cloud::new_thread(&desktop, &shared),
            Command::CloudFork(round) => crate::cloud::fork(&desktop, &shared, round),
            Command::CloudSelectThread(id) => {
                crate::cloud::select_thread(&desktop, &shared, &id);
            }
            Command::CloudSend(text) => {
                if let Some(command) = NativeChatCommand::parse(&text) {
                    match command {
                        NativeChatCommand::Help => notify(
                            &shared,
                            "云端模式：/new 新建会话 · /stop 停止生成；/goal、/compact 请切到本机会话使用",
                        ),
                        NativeChatCommand::New => crate::cloud::new_thread(&desktop, &shared),
                        NativeChatCommand::Stop => crate::cloud::stop(&desktop, &shared),
                        _ => notify(&shared, "云端模式暂不支持该命令，请切到本机会话使用"),
                    }
                    continue;
                }
                crate::cloud::send(&desktop, &shared, text)
            }
            Command::CloudStop => crate::cloud::stop(&desktop, &shared),
            Command::CloudPoll => crate::cloud::poll(&desktop, &shared),
            Command::CloudRename { id, title } => {
                crate::cloud::rename(&desktop, &shared, &id, &title);
            }
            Command::CloudArchive(id) => crate::cloud::archive(&desktop, &shared, &id),
            Command::RefreshDevices => crate::cloud::refresh_devices(&desktop, &shared),
            Command::PollApprovals => crate::cloud::poll_approvals(&desktop, &shared),
            Command::DecideApproval { id, approve } => {
                crate::cloud::decide_approval(&desktop, &shared, &id, approve);
            }
            Command::RefreshChannels => crate::channels::refresh(&desktop, &shared),
            Command::SelectChannelAccount(id) => {
                crate::channels::select(&desktop, &shared, &id);
            }
            Command::OpenChannelEditor(id) => {
                crate::channels::open_editor(&desktop, &shared, &id);
            }
            Command::CloseChannelEditor => crate::channels::close_editor(&shared),
            Command::SaveChannel(draft) => crate::channels::save(&desktop, &shared, draft),
            Command::ToggleChannel {
                account_id,
                enabled,
            } => crate::channels::toggle(&desktop, &shared, &account_id, enabled),
            Command::DeleteChannel(id) => crate::channels::delete(&desktop, &shared, &id),
            Command::OpenChannelLogs(id) => crate::channels::open_logs(&desktop, &shared, &id),
            Command::CloseChannelLogs => crate::channels::close_logs(&shared),
            Command::DeleteChannelBinding(id) => {
                crate::channels::delete_binding(&desktop, &shared, &id);
            }
            Command::StartChannelQr { account_id, force } => {
                crate::channels::start_qr_login(&desktop, &shared, &account_id, force);
            }
            Command::CancelChannelQr => crate::channels::cancel_qr(&shared),
            Command::SaveChannelQr => crate::channels::save_qr_image(&shared),
            Command::CloseModelEditor => {
                if let Ok(mut state) = shared.lock() {
                    state.editor = None;
                    state.editor_rev = state.editor_rev.wrapping_add(1);
                    state.touch();
                }
            }
            Command::SaveModel { card, secret } => {
                // Every save rewrites the config file under a process lock.
                // Mark the editor busy for the whole write so the UI disables
                // the save button and shows progress until this lands.
                let original_key = if let Ok(mut state) = shared.lock() {
                    let original_key = state
                        .editor
                        .as_ref()
                        .map(|editor| editor.original_key.clone())
                        .unwrap_or_default();
                    if let Some(editor) = state.editor.as_mut() {
                        editor.saving = true;
                        editor.error.clear();
                    }
                    state.editor_rev = state.editor_rev.wrapping_add(1);
                    state.touch();
                    original_key
                } else {
                    String::new()
                };
                let edit = model_edit(&card, &secret, &original_key);
                let renamed = (!original_key.is_empty() && original_key != card.key.as_str())
                    .then_some((original_key.as_str(), card.key.as_str()));
                match desktop.save_model(edit) {
                    Ok(mut settings) => {
                        // The editor switch is applied in the same save, but
                        // only when the seat actually moves. Re-asserting an
                        // already-default model rewrote the config a second
                        // time and made every ordinary save needlessly slow.
                        let saved_default = settings
                            .models
                            .iter()
                            .find(|model| model.key == card.key.as_str())
                            .map(|model| model.is_default)
                            .unwrap_or(false);
                        let default_error = if card.is_default && !saved_default {
                            match desktop.set_default_model(card.key.as_str()) {
                                Ok(updated) => {
                                    settings = updated;
                                    None
                                }
                                Err(error) => Some(format!("{error}")),
                            }
                        } else {
                            None
                        };
                        let actual_default = settings
                            .models
                            .iter()
                            .find(|model| model.key == card.key.as_str())
                            .map(|model| model.is_default)
                            .unwrap_or(false);
                        // Stay in the editor after saving: the user can keep
                        // tuning or set the default without losing the page.
                        {
                            let mut state = shared.lock().unwrap();
                            if let Some(editor) = state.editor.as_mut() {
                                editor.original_key = card.key.to_string();
                                let mut saved_card = card.clone();
                                saved_card.is_default = actual_default;
                                editor.card = saved_card;
                                editor.is_default = actual_default;
                                editor.error.clear();
                                editor.probing = false;
                                editor.saving = false;
                            }
                            state.editor_rev = state.editor_rev.wrapping_add(1);
                            state.notify(match &default_error {
                                Some(error) => format!("模型已保存，但设为默认失败：{error}"),
                                // 设默认是本页保存时一并完成的动作，提示里要
                                // 明确说清楚，用户不必再回头看开关状态。
                                None if card.is_default && actual_default => {
                                    "模型已保存，并已设为默认".to_string()
                                }
                                None => "模型已保存".to_string(),
                            });
                            state.touch();
                        }
                        // The save only moved the model catalogue; the thread
                        // and workspace lists are unrelated work that made the
                        // save tap wait on the database.
                        apply_model_settings(&settings, &shared, renamed);
                    }
                    Err(error) => {
                        if let Ok(mut state) = shared.lock() {
                            if let Some(editor) = state.editor.as_mut() {
                                editor.error = format!("{error:#}");
                                editor.saving = false;
                            }
                            state.editor_rev = state.editor_rev.wrapping_add(1);
                            state.touch();
                        }
                    }
                }
            }
            Command::ProbeModel { card, secret } => {
                let original_key = shared
                    .lock()
                    .ok()
                    .and_then(|state| {
                        state
                            .editor
                            .as_ref()
                            .map(|editor| editor.original_key.clone())
                    })
                    .unwrap_or_default();
                if let Ok(mut state) = shared.lock() {
                    if let Some(editor) = state.editor.as_mut() {
                        editor.probing = true;
                        editor.probe_message.clear();
                    }
                    state.editor_rev = state.editor_rev.wrapping_add(1);
                    state.touch();
                }
                probe_model(desktop.clone(), shared.clone(), card, secret, original_key);
            }
            Command::ProbeModelCandidates {
                model_key,
                provider,
                base_url,
                secret,
            } => {
                probe_model_candidates(
                    desktop.clone(), shared.clone(), model_key, provider, base_url, secret,
                );
            }
            Command::ChangeModelProvider(provider) => {
                change_model_provider(shared.clone(), provider);
            }
            Command::DeleteModel(key) => match desktop.delete_model(&key) {
                Ok(settings) => {
                    if let Ok(mut state) = shared.lock() {
                        if state
                            .editor
                            .as_ref()
                            .map(|editor| editor.original_key.as_str())
                            == Some(key.as_str())
                        {
                            state.editor = None;
                            state.editor_rev = state.editor_rev.wrapping_add(1);
                        }
                        state.notify("模型已删除");
                        state.touch();
                    }
                    // The returned catalogue already carries the promoted
                    // default; rebuilding the thread/workspace lists here only
                    // slowed the delete down.
                    apply_model_settings(&settings, &shared, None);
                }
                Err(error) => notify(&shared, format!("删除模型失败：{error}")),
            },
            Command::RefreshBackup => refresh_backup(&shared),
            Command::BackupNow => start_backup(&shared),
            Command::RestoreBackup { path } => start_restore(&shared, path),
            Command::LoadCrashLog => load_crash_log(&shared),
        }
    }
    if let Some(cancel) = watch_cancel.take() {
        cancel.cancel();
    }
    Ok(())
}

fn notify(shared: &Arc<Mutex<Shared>>, message: impl Into<String>) {
    if let Ok(mut state) = shared.lock() {
        state.notify(message);
        state.touch();
    }
}

fn stop_generation(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>) {
    let session = shared.lock().unwrap().session_id.clone();
    if session.is_empty() {
        notify(shared, "会话尚未就绪");
        return;
    }
    if let Err(error) = desktop.cancel_chat(&session) {
        notify(shared, format!("停止失败：{error}"));
    }
    if let Ok(mut state) = shared.lock() {
        state.stopping = true;
        state.touch();
    }
}

/// Goal/compaction commands do real engine work, so they run on a worker
/// thread and report their outcome through the existing toast surface.
fn run_chat_command(
    desktop: Arc<NativeDesktop>,
    shared: Arc<Mutex<Shared>>,
    command: NativeChatCommand,
) {
    let session = shared.lock().unwrap().session_id.clone();
    if session.is_empty() {
        notify(&shared, "请先进入一个会话后再使用命令");
        return;
    }
    let spawned = thread::Builder::new()
        .name("wunder-android-command".into())
        .spawn(move || {
            match desktop.execute_chat_command(&session, command) {
                Ok(message) => notify(&shared, message),
                Err(error) => notify(&shared, format!("命令执行失败：{error}")),
            }
            let active = session;
            refresh_sessions(&desktop, &shared, Some(&active));
        });
    if let Err(error) = spawned {
        log::error!("spawn android chat command failed: {error}");
    }
}

fn mutate_inquiry<R>(
    shared: &Arc<Mutex<Shared>>,
    session: &str,
    change: impl FnOnce(&mut InquiryView) -> R,
) -> Option<R> {
    let Ok(mut state) = shared.lock() else {
        return None;
    };
    if state.session_id != session {
        return None;
    }
    let Some(panel) = state.inquiry.as_mut() else {
        return None;
    };
    let result = change(panel);
    state.inquiry_rev = state.inquiry_rev.wrapping_add(1);
    state.touch();
    Some(result)
}

/// 提交当前面板的答案。显式「提交」键与引导推进（最后一题答完）共用这一处：
/// 面板一条答案都没有时由 `take_inquiry_answer` 统一提示，推进路径不会走到那里。
fn submit_inquiry(desktop: &Arc<NativeDesktop>, shared: &Arc<Mutex<Shared>>, session: &str) {
    if session.is_empty() {
        notify(shared, "会话尚未就绪");
        return;
    }
    let answer = take_inquiry_answer(shared, session, true);
    if let Some((text, turn_id)) = answer {
        submit_or_hold(
            desktop.clone(),
            shared.clone(),
            session.to_string(),
            text,
            turn_id,
        );
    }
}

fn remember_consumed_inquiry(state: &mut Shared, key: String) {
    if key.is_empty() || state.consumed_inquiries.iter().any(|item| item == &key) {
        return;
    }
    state.consumed_inquiries.push_back(key);
    while state.consumed_inquiries.len() > 64 {
        state.consumed_inquiries.pop_front();
    }
}

/// Remove the panel from the window and return the reply plus the waiting
/// execution identity.
///
/// 只有答完的面板才会被取走。`explain_unanswered` 只决定「没答完时要不要出声」：
/// 面板自带的提交键按它报一句「请先回答任一问题」，输入框发送只是把面板留在
/// 原处（用户直接打字就是他的回答，不必先点选）。两种情况都不会把一张没答完
/// 的面板当成已回答取走——那会把等待回合的身份一起带进提交，运行时按「问询
/// 已不再等待」拒掉整条消息。
fn take_inquiry_answer(
    shared: &Arc<Mutex<Shared>>,
    session: &str,
    explain_unanswered: bool,
) -> Option<(String, Option<String>)> {
    let Ok(mut state) = shared.lock() else {
        return None;
    };
    if state.session_id != session {
        return None;
    }
    let Some(panel) = state.inquiry.take() else {
        return None;
    };
    if !panel.has_answer() {
        state.inquiry = Some(panel);
        if explain_unanswered {
            state.notify("请先回答任一问题");
        }
        return None;
    }
    let key = panel.consumption_key(session);
    remember_consumed_inquiry(&mut state, key);
    state.inquiry_rev = state.inquiry_rev.wrapping_add(1);
    state.touch();
    let turn_id = (!panel.turn_id.trim().is_empty()).then(|| panel.turn_id.clone());
    Some((panel.reply(), turn_id))
}

fn restore_pending_inquiry(state: &mut Shared, session: &str) {
    if state.session_id != session || state.inquiry.is_some() {
        return;
    }
    let panel = pending_inquiry(&state.durable_turns, session, &state.consumed_inquiries);
    if let Some(panel) = panel {
        state.inquiry = Some(panel);
        state.inquiry_rev = state.inquiry_rev.wrapping_add(1);
        state.touch();
    }
}

fn pending_inquiry(
    turns: &[NativeChatTurn],
    session: &str,
    consumed: &std::collections::VecDeque<String>,
) -> Option<InquiryView> {
    let panel = turns
        .iter()
        .rev()
        .find_map(|turn| turn.question_panel.as_ref())?;
    let mut view = InquiryView::from_payload(panel)?;
    if view.turn_id.is_empty() {
        view.turn_id = panel
            .get("turn_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
    }
    let key = view.consumption_key(session);
    (!consumed.iter().any(|item| item == &key)).then_some(view)
}

/// Publish a live `question_panel` / `question_panel_clear` frame. The event
/// envelope holds the waiting execution id outside the panel payload.
fn apply_inquiry_event(shared: &Arc<Mutex<Shared>>, value: &Value, session: &str) {
    let raw = value
        .get("event")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let envelope = value.get("data").unwrap_or(value);
    match raw {
        "question_panel" => {
            let data = envelope.get("data").unwrap_or(envelope);
            let Some(mut panel) = InquiryView::from_payload(data) else {
                return;
            };
            if panel.turn_id.is_empty() {
                panel.turn_id = envelope
                    .get("turn_id")
                    .and_then(Value::as_str)
                    .or_else(|| data.get("turn_id").and_then(Value::as_str))
                    .unwrap_or_default()
                    .to_string();
            }
            let Ok(mut state) = shared.lock() else {
                return;
            };
            if state.session_id != session {
                return;
            }
            let key = panel.consumption_key(session);
            if state.consumed_inquiries.iter().any(|item| item == &key) {
                return;
            }
            state.inquiry = Some(panel);
            state.inquiry_rev = state.inquiry_rev.wrapping_add(1);
            state.touch();
        }
        "question_panel_clear" => {
            let Ok(mut state) = shared.lock() else {
                return;
            };
            if state.session_id != session || state.inquiry.is_none() {
                return;
            }
            state.inquiry = None;
            state.inquiry_rev = state.inquiry_rev.wrapping_add(1);
            state.touch();
        }
        _ => {}
    }
}

/// Park a local tool approval so the phone can answer it.
///
/// The runtime emits `approval_request` and then blocks the turn until the
/// response channel answers; the id is the only handle, so an empty or foreign
/// request is dropped instead of parking a wait nothing can resolve.
fn apply_chat_approval(shared: &Arc<Mutex<Shared>>, value: &Value, session: &str) {
    let envelope = value.get("data").unwrap_or(value);
    let data = envelope.get("data").unwrap_or(envelope);
    let id = data
        .get("approval_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if id.is_empty() {
        return;
    }
    let view = ChatApprovalView {
        id,
        tool: data
            .get("tool")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        kind: data
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        summary: data
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    };
    let Ok(mut state) = shared.lock() else {
        return;
    };
    if state.session_id != session {
        return;
    }
    state.chat_approval = Some(view);
    state.chat_approval_rev = state.chat_approval_rev.wrapping_add(1);
    state.touch();
}

/// Drop a parked approval once it was answered or its turn settled, so a stale
/// dialog cannot answer a request that no longer exists.
fn clear_chat_approval(shared: &Arc<Mutex<Shared>>, session: &str) {
    let Ok(mut state) = shared.lock() else {
        return;
    };
    if state.session_id != session || state.chat_approval.is_none() {
        return;
    }
    state.chat_approval = None;
    state.chat_approval_rev = state.chat_approval_rev.wrapping_add(1);
    state.touch();
}

/// Read the Android snapshot into the shared view. `enabled` is derived from the
/// persisted shell path rather than a separate flag, so the toggle always
/// reflects what the command tool would actually spawn.
fn refresh_ubuntu(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>) {
    let snapshot = crate::ubuntu::snapshot();
    let shell_path = crate::ubuntu::shell_path();
    let settings = desktop.get_desktop_settings().ok();
    let Ok(mut state) = shared.lock() else {
        return;
    };
    match snapshot {
        Some(snapshot) => {
            state.ubuntu.state = snapshot.state;
            state.ubuntu.progress = snapshot.progress;
            state.ubuntu.stage = snapshot.stage;
            state.ubuntu.version = snapshot.version;
            state.ubuntu.error = snapshot.error;
        }
        None => {
            state.ubuntu.state = "unsupported".into();
            state.ubuntu.stage = "当前构建不支持 Ubuntu 运行环境".into();
        }
    }
    state.ubuntu.shell_path = shell_path;
    state.ubuntu.enabled = settings
        .as_ref()
        .map(|settings| {
            let configured = settings.shell_path.trim();
            !configured.is_empty() && configured == state.ubuntu.shell_path
        })
        .unwrap_or(false);
    state.ubuntu_rev = state.ubuntu_rev.wrapping_add(1);
    state.touch();
}

/// Refresh the settings page's permission catalog from the Android host.
fn refresh_permissions(shared: &Arc<Mutex<Shared>>) {
    let items = crate::permissions::snapshot();
    let summary = crate::permissions::summary(&items);
    if let Ok(mut state) = shared.lock() {
        state.permission_summary = summary;
        state.permissions = items;
        state.permissions_rev = state.permissions_rev.wrapping_add(1);
        state.touch();
    }
}

/// Refresh the local archives shown by 设置 → 数据与恢复.
#[cfg(target_os = "android")]
fn refresh_backup(shared: &Arc<Mutex<Shared>>) {
    let backups = backup_entries();
    let latest = backups
        .first()
        .map(|entry| entry.path.clone())
        .unwrap_or_default();
    if let Ok(mut state) = shared.lock() {
        if state.backup_path != latest || !same_backup_paths(&state.backups, &backups) {
            state.backup_path = latest;
            state.backups = backups;
            state.backup_rev = state.backup_rev.wrapping_add(1);
            state.touch();
        }
    }
}

#[cfg(not(target_os = "android"))]
fn refresh_backup(_shared: &Arc<Mutex<Shared>>) {}

/// Project the cache directory's archives into selectable rows, newest first.
#[cfg(target_os = "android")]
fn backup_entries() -> Vec<BackupEntry> {
    crate::backup::list_backups()
        .iter()
        .map(|path| backup_entry(path))
        .collect()
}

#[cfg(target_os = "android")]
fn backup_entry(path: &std::path::Path) -> BackupEntry {
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let meta = std::fs::metadata(path).ok();
    let stamp = file_name
        .strip_prefix("wunder-backup-")
        .and_then(|rest| rest.strip_suffix(".zip"))
        .and_then(|millis| millis.parse::<i64>().ok())
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|utc| utc.with_timezone(&chrono::Local))
        .or_else(|| {
            let modified = meta.as_ref()?.modified().ok()?;
            Some(chrono::DateTime::<chrono::Local>::from(modified))
        });
    let name = stamp
        .map(|stamp| {
            let today = chrono::Local::now().date_naive();
            let day = stamp.date_naive();
            match (today - day).num_days() {
                0 => format!("今天 {}", stamp.format("%H:%M")),
                1 => format!("昨天 {}", stamp.format("%H:%M")),
                _ => stamp.format("%Y-%m-%d %H:%M").to_string(),
            }
        })
        .unwrap_or_else(|| file_name.clone());
    let detail = match meta {
        Some(meta) => format!("{} · {file_name}", format_backup_size(meta.len())),
        None => file_name,
    };
    BackupEntry {
        path: path.to_string_lossy().into_owned(),
        name,
        detail,
    }
}

#[cfg(target_os = "android")]
fn format_backup_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    let bytes = bytes as f64;
    if bytes >= MB {
        format!("{:.1} MB", bytes / MB)
    } else if bytes >= KB {
        format!("{:.0} KB", bytes / KB)
    } else {
        format!("{} B", bytes as u64)
    }
}

#[cfg(target_os = "android")]
fn same_backup_paths(left: &[BackupEntry], right: &[BackupEntry]) -> bool {
    left.len() == right.len() && left.iter().zip(right).all(|(a, b)| a.path == b.path)
}

/// Package config and databases on a worker; the engine loop keeps serving.
#[cfg(target_os = "android")]
fn start_backup(shared: &Arc<Mutex<Shared>>) {
    {
        let Ok(mut state) = shared.lock() else {
            return;
        };
        if state.backup_phase == "busy" {
            state.notify("备份或恢复正在进行…");
            state.touch();
            return;
        }
        state.backup_phase = "busy".into();
        state.backup_message = "正在打包 config 与本地数据…".into();
        state.backup_rev = state.backup_rev.wrapping_add(1);
        state.touch();
    }
    let worker_shared = shared.clone();
    let spawned = thread::Builder::new()
        .name("wunder-android-backup".into())
        .spawn(move || {
            let result = crate::backup::backup();
            // Listing touches the JVM and the cache directory: do it before the
            // lock so the engine loop never waits on it.
            let listed = backup_entries();
            if let Ok(mut state) = worker_shared.lock() {
                match result {
                    Ok(path) => {
                        let path = path.to_string_lossy().into_owned();
                        state.backup_phase = "done".into();
                        state.backup_message = format!("已备份到 {path}");
                        state.backup_path = path;
                        // The new archive is the newest row of the restore list.
                        state.backups = listed;
                        state.notify("本地备份已完成");
                    }
                    Err(error) => {
                        state.backup_phase = "error".into();
                        state.backup_message = format!("备份失败：{error:#}");
                        state.notify(format!("备份失败：{error}"));
                    }
                }
                state.backup_rev = state.backup_rev.wrapping_add(1);
                state.touch();
            }
        });
    if let Err(error) = spawned {
        log::warn!("start the backup worker: {error}");
        if let Ok(mut state) = shared.lock() {
            state.backup_phase = "error".into();
            state.backup_message = format!("无法启动备份：{error}");
            state.backup_rev = state.backup_rev.wrapping_add(1);
            state.touch();
        }
    }
}

#[cfg(not(target_os = "android"))]
fn start_backup(shared: &Arc<Mutex<Shared>>) {
    notify(shared, "当前构建不支持本地备份");
}

/// Validate and stage an archive; the engine applies it on the next start.
#[cfg(target_os = "android")]
fn start_restore(shared: &Arc<Mutex<Shared>>, path: String) {
    if path.trim().is_empty() {
        notify(shared, "请先指定备份文件路径");
        return;
    }
    {
        let Ok(mut state) = shared.lock() else {
            return;
        };
        if state.backup_phase == "busy" {
            state.notify("备份或恢复正在进行…");
            state.touch();
            return;
        }
        state.backup_phase = "busy".into();
        state.backup_message = "正在校验并解包备份…".into();
        state.backup_rev = state.backup_rev.wrapping_add(1);
        state.touch();
    }
    let worker_shared = shared.clone();
    let spawned = thread::Builder::new()
        .name("wunder-android-restore".into())
        .spawn(move || {
            let result = crate::backup::restore(&path);
            if let Ok(mut state) = worker_shared.lock() {
                match result {
                    Ok(crate::backup::RestoreOutcome::Restart) => {
                        state.backup_phase = "done".into();
                        state.backup_restart = true;
                        state.backup_message = "恢复已就绪，重启应用后生效".into();
                        state.notify("恢复已就绪，请重启应用");
                    }
                    Err(error) => {
                        state.backup_phase = "error".into();
                        state.backup_message = format!("恢复失败：{error:#}");
                        state.notify(format!("恢复失败：{error}"));
                    }
                }
                state.backup_rev = state.backup_rev.wrapping_add(1);
                state.touch();
            }
        });
    if let Err(error) = spawned {
        log::warn!("start the restore worker: {error}");
        if let Ok(mut state) = shared.lock() {
            state.backup_phase = "error".into();
            state.backup_message = format!("无法启动恢复：{error}");
            state.backup_rev = state.backup_rev.wrapping_add(1);
            state.touch();
        }
    }
}

#[cfg(not(target_os = "android"))]
fn start_restore(shared: &Arc<Mutex<Shared>>, _path: String) {
    notify(shared, "当前构建不支持本地恢复");
}

/// Read the newest Java or Rust crash report for the settings page.
#[cfg(target_os = "android")]
fn load_crash_log(shared: &Arc<Mutex<Shared>>) {
    match crate::crash::latest_report() {
        Some(report) => {
            if let Ok(mut state) = shared.lock() {
                state.crash_log_title = report.name;
                state.crash_log_text = report.text;
                state.backup_rev = state.backup_rev.wrapping_add(1);
                state.touch();
            }
        }
        None => notify(shared, "没有找到崩溃日志"),
    }
}

#[cfg(not(target_os = "android"))]
fn load_crash_log(shared: &Arc<Mutex<Shared>>) {
    notify(shared, "当前构建不支持查看崩溃日志");
}

fn start_update_check(desktop: Arc<NativeDesktop>, shared: Arc<Mutex<Shared>>) {
    let channel = {
        let Ok(mut state) = shared.lock() else {
            return;
        };
        if matches!(
            state.update_phase.as_str(),
            "checking" | "downloading" | "installing"
        ) {
            return;
        }
        if state
            .update_checked_at
            .is_some_and(|checked| checked.elapsed() < Duration::from_secs(5))
        {
            return;
        }
        state.update_phase = "checking".into();
        state.update_error.clear();
        state.update_checked_at = Some(Instant::now());
        state.update_rev = state.update_rev.wrapping_add(1);
        state.touch();
        if state.settings.update_source == "github" {
            "github".to_string()
        } else {
            "cloud".to_string()
        }
    };
    let worker_shared = shared.clone();
    let check_channel = channel.clone();
    let spawned = thread::Builder::new()
        .name("wunder-android-update-check".into())
        .spawn(move || {
            let outcome = crate::update::check_offer(&desktop, &check_channel);
            if let Ok(mut state) = worker_shared.lock() {
                match outcome {
                    Ok(crate::update::CheckOutcome::Available(offer)) => {
                        state.update_phase = "available".into();
                        state.update_version = offer.release.version.clone();
                        state.update_notes = offer.notes.clone();
                        state.update_source = offer.source.clone();
                        state.update_size_text = offer.size_text.clone();
                        state.update_size_bytes = offer.release.size;
                        state.update_progress_bytes.store(0, Ordering::Relaxed);
                        state.update_error.clear();
                        state.update_offer = Some(offer);
                        state.update_path = None;
                    }
                    Ok(crate::update::CheckOutcome::UpToDate) => {
                        state.update_phase = "up_to_date".into();
                        state.update_version.clear();
                        state.update_notes.clear();
                        state.update_source = crate::update::source_label(&check_channel);
                        state.update_size_text.clear();
                        state.update_size_bytes = 0;
                        state.update_progress_bytes.store(0, Ordering::Relaxed);
                        state.update_error.clear();
                        state.update_offer = None;
                        state.update_path = None;
                    }
                    Ok(crate::update::CheckOutcome::NoAsset) => {
                        state.update_phase = "no_asset".into();
                        state.update_version.clear();
                        state.update_notes.clear();
                        state.update_source = crate::update::source_label(&check_channel);
                        state.update_size_text.clear();
                        state.update_size_bytes = 0;
                        state.update_progress_bytes.store(0, Ordering::Relaxed);
                        state.update_error.clear();
                        state.update_offer = None;
                        state.update_path = None;
                    }
                    Err(error) => {
                        state.update_phase = "failed".into();
                        state.update_version.clear();
                        state.update_notes.clear();
                        state.update_source = crate::update::source_label(&check_channel);
                        state.update_size_text.clear();
                        state.update_size_bytes = 0;
                        state.update_error = format!("{error:#}");
                        state.update_offer = None;
                        state.update_path = None;
                    }
                }
                state.update_rev = state.update_rev.wrapping_add(1);
                state.touch();
            }
        });
    if let Err(error) = spawned {
        log::error!("spawn android update check failed: {error}");
        if let Ok(mut state) = shared.lock() {
            state.update_phase = "failed".into();
            state.update_error = "无法启动更新检查".into();
            state.update_rev = state.update_rev.wrapping_add(1);
            state.touch();
        }
    }
}

fn start_update_download(desktop: Arc<NativeDesktop>, shared: Arc<Mutex<Shared>>) {
    let offer = {
        let Ok(mut state) = shared.lock() else {
            return;
        };
        if matches!(
            state.update_phase.as_str(),
            "checking" | "downloading" | "installing" | "ready"
        ) {
            return;
        }
        let Some(offer) = state.update_offer.clone() else {
            return;
        };
        state.update_phase = "downloading".into();
        state.update_error.clear();
        state.update_progress_bytes.store(0, Ordering::Relaxed);
        state.update_path = None;
        state.update_rev = state.update_rev.wrapping_add(1);
        state.touch();
        offer
    };
    let progress = {
        let Ok(state) = shared.lock() else {
            return;
        };
        state.update_progress_bytes.clone()
    };
    let worker_shared = shared.clone();
    let spawned = thread::Builder::new()
        .name("wunder-android-update-download".into())
        .spawn(move || {
            let result = crate::update::download_offer(&desktop, &offer, &progress);
            if let Ok(mut state) = worker_shared.lock() {
                match result {
                    Ok(path) => {
                        state.update_phase = "ready".into();
                        state.update_path = Some(path);
                        state
                            .update_progress_bytes
                            .store(state.update_size_bytes, Ordering::Relaxed);
                        state.update_error.clear();
                    }
                    Err(error) => {
                        state.update_phase = "failed".into();
                        state.update_path = None;
                        state.update_error = format!("{error:#}");
                    }
                }
                state.update_rev = state.update_rev.wrapping_add(1);
                state.touch();
            }
        });
    if let Err(error) = spawned {
        log::error!("spawn android update download failed: {error}");
        if let Ok(mut state) = shared.lock() {
            state.update_phase = "failed".into();
            state.update_error = "无法启动更新下载".into();
            state.update_rev = state.update_rev.wrapping_add(1);
            state.touch();
        }
    }
}

fn install_update(shared: &Arc<Mutex<Shared>>) {
    let path = {
        let Ok(mut state) = shared.lock() else {
            return;
        };
        if state.update_phase != "ready" && state.update_phase != "needs_install_permission" {
            return;
        }
        let Some(path) = state.update_path.clone() else {
            state.update_phase = "failed".into();
            state.update_error = "更新包不存在，请重新下载".into();
            state.update_rev = state.update_rev.wrapping_add(1);
            state.touch();
            return;
        };
        state.update_phase = "installing".into();
        state.update_error.clear();
        state.update_rev = state.update_rev.wrapping_add(1);
        state.touch();
        path
    };
    let outcome = crate::update::install(&path);
    if let Ok(mut state) = shared.lock() {
        match outcome {
            Ok(status) if status == "permission" => {
                state.update_phase = "needs_install_permission".into();
                state.update_error = "请允许 wunder 安装应用，返回后再次点击安装".into();
            }
            Ok(status) if status == "started" => {
                state.update_phase = "installing".into();
                state.update_error.clear();
            }
            Ok(status) => {
                state.update_phase = "failed".into();
                state.update_error = status
                    .strip_prefix("failed:")
                    .unwrap_or(&status)
                    .to_string();
            }
            Err(error) => {
                state.update_phase = "failed".into();
                state.update_error = format!("{error:#}");
            }
        }
        state.update_rev = state.update_rev.wrapping_add(1);
        state.touch();
    }
}

/// Project the persisted companion overlay state plus the library list into
/// the settings page. The floating controller reads the same projection.
fn refresh_companion(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>) {
    let overlay = desktop.companion_overlay_state();
    let companions = desktop.list_companions().unwrap_or_default();
    #[cfg(target_os = "android")]
    let permission = crate::companion::permission_status();
    #[cfg(not(target_os = "android"))]
    let permission = "unknown".to_string();
    let Ok(mut state) = shared.lock() else {
        return;
    };
    state.companion = CompanionView {
        // 未选形象的开启态在设置页读作关闭，避免「开着却没有伙伴」。
        enabled: overlay.enabled && !overlay.selected_id.is_empty(),
        selected_id: overlay.selected_id,
        scale: overlay.scale,
        message_hints: overlay.message_hints,
        permission,
        companions: companions
            .into_iter()
            .map(|companion| CompanionChoice {
                id: companion.id,
                name: companion.display_name,
            })
            .collect(),
    };
    state.companion_rev = state.companion_rev.wrapping_add(1);
    state.touch();
}

/// Runtime tool paths as stored in the settings; `save_runtime` takes them as
/// one form value so a partial save cannot reset the other fields.
fn runtime_tool_paths(
    settings: &wunder_desktop::DesktopSettings,
) -> wunder_desktop::RuntimeToolPaths {
    wunder_desktop::RuntimeToolPaths {
        python: settings.python_path.clone(),
        git: settings.git_path.clone(),
        rg: settings.rg_path.clone(),
        ffmpeg: settings.ffmpeg_path.clone(),
        browser: settings.browser_path.clone(),
        node: settings.node_path.clone(),
        bash: settings.bash_path.clone(),
        shell: settings.shell_path.clone(),
    }
}

/// Persist only the shell override; every other runtime path stays as the
/// user configured it.
fn save_shell_path(desktop: &NativeDesktop, shell_path: &str) -> anyhow::Result<()> {
    let settings = desktop.get_desktop_settings()?;
    let mut tools = runtime_tool_paths(&settings);
    tools.shell = shell_path.trim().to_string();
    desktop.save_runtime(&settings.workspace_root, &settings.language, &tools)?;
    Ok(())
}

/// Publish the interpreter and browser the bridge must use. The bridge runs
/// from the Android host process, where neither exists; both live inside the
/// bundled rootfs and are reached through the generated proot wrappers.
#[cfg(target_os = "android")]
fn configure_browser_runtime() {
    let python = crate::ubuntu::python_path();
    if python.trim().is_empty() {
        std::env::remove_var("WUNDER_BROWSER_PYTHON");
    } else {
        std::env::set_var("WUNDER_BROWSER_PYTHON", python);
    }
    if crate::ubuntu::browser_installed() {
        let executable = crate::ubuntu::browser_executable();
        if !executable.trim().is_empty() {
            std::env::set_var("WUNDER_BROWSER_BIN", executable);
        }
    } else {
        std::env::remove_var("WUNDER_BROWSER_BIN");
    }
}

/// First launch after an install extracts the bundled runtime without waiting
/// for the settings card. Failures stay visible there and are retried only by
/// an explicit tap, so a broken install does not loop on every launch.
#[cfg(target_os = "android")]
fn maybe_auto_install_ubuntu(desktop: &Arc<NativeDesktop>, shared: &Arc<Mutex<Shared>>) {
    let Some(snapshot) = crate::ubuntu::snapshot() else {
        return;
    };
    if snapshot.state != "missing" {
        return;
    }
    log::info!("ubuntu runtime missing; starting first-launch extraction");
    start_ubuntu_install(desktop.clone(), shared.clone());
}

/// Extraction can take minutes on a phone. Run it off the engine loop and keep
/// the foreground service active meanwhile; the engine only publishes progress.
fn start_ubuntu_install(desktop: Arc<NativeDesktop>, shared: Arc<Mutex<Shared>>) {
    #[cfg(not(target_os = "android"))]
    {
        let _ = (desktop, shared);
    }
    #[cfg(target_os = "android")]
    let spawned = {
        let shared = shared.clone();
        thread::Builder::new()
            .name("wunder-ubuntu-install".into())
            .spawn(move || {
                let _install = InstallGuard::start();
                crate::ubuntu::install();
                let mut last_state = String::new();
                loop {
                    thread::sleep(std::time::Duration::from_millis(600));
                    let Some(snapshot) = crate::ubuntu::snapshot() else {
                        break;
                    };
                    last_state = snapshot.state.clone();
                    if let Ok(mut state) = shared.lock() {
                        state.ubuntu.state = snapshot.state.clone();
                        state.ubuntu.progress = snapshot.progress;
                        state.ubuntu.stage = snapshot.stage.clone();
                        state.ubuntu.version = snapshot.version.clone();
                        state.ubuntu.error = snapshot.error.clone();
                        state.ubuntu.shell_path = crate::ubuntu::shell_path();
                        state.ubuntu_rev = state.ubuntu_rev.wrapping_add(1);
                        state.touch();
                    }
                    if !snapshot.installing() {
                        break;
                    }
                }
                match last_state.as_str() {
                    "installed" => {
                        let settings = desktop.get_desktop_settings();
                        let needs_enable = settings
                            .as_ref()
                            .map(|settings| settings.shell_path.trim().is_empty())
                            .unwrap_or(false);
                        if needs_enable {
                            let shell = crate::ubuntu::shell_path();
                            if let Err(error) = save_shell_path(&desktop, &shell) {
                                log::warn!("enable ubuntu shell failed: {error:#}");
                            }
                        }
                        refresh_ubuntu(&desktop, &shared);
                        configure_browser_runtime();
                        notify(&shared, "Ubuntu 运行环境已就绪，命令工具将使用 Ubuntu");
                    }
                    "error" => {
                        let detail = crate::ubuntu::snapshot()
                            .map(|snapshot| snapshot.error)
                            .unwrap_or_default();
                        refresh_ubuntu(&desktop, &shared);
                        notify(
                            &shared,
                            if detail.is_empty() {
                                "Ubuntu 安装失败".to_string()
                            } else {
                                format!("Ubuntu 安装失败：{detail}")
                            },
                        );
                    }
                    _ => refresh_ubuntu(&desktop, &shared),
                }
            })
    };
    #[cfg(target_os = "android")]
    if let Err(error) = spawned {
        log::error!("spawn ubuntu installer failed: {error}");
        notify(&shared, "无法启动 Ubuntu 安装");
    }
}

fn reset_context_usage(shared: &Arc<Mutex<Shared>>) {
    if let Ok(mut state) = shared.lock() {
        state.context_used = None;
        state.context_capacity = None;
        state.context_usage = 0.0;
        state.context_compacted = false;
        state.context_rev = state.context_rev.wrapping_add(1);
    }
}

fn apply_context_usage(shared: &Arc<Mutex<Shared>>, usage: wunder_desktop::NativeContextUsage) {
    let Ok(mut state) = shared.lock() else {
        return;
    };
    apply_context_usage_locked(&mut state, usage);
}

fn apply_context_usage_locked(state: &mut Shared, usage: wunder_desktop::NativeContextUsage) {
    // Compaction is sticky per thread and is applied before the occupancy
    // guard: a just-compacted thread has no fresh token numbers yet but must
    // still paint red.
    if usage.compacted && !state.context_compacted {
        state.context_compacted = true;
        state.context_rev = state.context_rev.wrapping_add(1);
    }
    if usage.used.is_none() && usage.capacity.is_none() {
        return;
    }
    if let Some(used) = usage.used {
        state.context_used = Some(used.max(0.0));
    }
    if let Some(capacity) = usage.capacity {
        if capacity > 0.0 {
            state.context_capacity = Some(capacity);
        }
    }
    let used = state.context_used.unwrap_or(0.0);
    let capacity = state.context_capacity.unwrap_or(0.0);
    let known = state.context_used.is_some() && capacity > 0.0;
    state.context_usage = if known {
        (used / capacity).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    state.context_rev = state.context_rev.wrapping_add(1);
}

fn refresh_context_usage(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, session: &str) {
    if session.trim().is_empty() {
        return;
    }
    // A stream or watcher of a thread the user already left must not paint
    // its occupancy over the thread on screen.
    if !shared
        .lock()
        .map(|state| state.session_id == session)
        .unwrap_or(false)
    {
        return;
    }
    match desktop.context_usage(session) {
        Ok(usage) => apply_context_usage(shared, usage),
        Err(error) => log::warn!("refresh context usage failed: {error:#}"),
    }
}

/// 切线程时丢弃上一线程的卡片投影与详情，避免新线程先看到旧构成。
fn reset_context_window(shared: &Arc<Mutex<Shared>>) {
    if let Ok(mut state) = shared.lock() {
        state.ctx_record = None;
        state.ctx_parts.clear();
        state.ctx_tiles.clear();
        state.ctx_tiles_rev = state.ctx_tiles_rev.wrapping_add(1);
        state.ctx_has_data = false;
        state.ctx_measured = false;
        state.ctx_used_text = "—".into();
        state.ctx_capacity_text = "—".into();
        state.ctx_free_text = "—".into();
        state.ctx_pct_text.clear();
        state.ctx_model_label.clear();
        state.ctx_turns_text.clear();
        state.ctx_compaction = wunder_desktop::context_map::CompactionView::default();
        clear_context_detail_locked(&mut state);
        state.ctx_refresh_pending = false;
        state.ctx_rev = state.ctx_rev.wrapping_add(1);
        state.ctx_detail_rev = state.ctx_detail_rev.wrapping_add(1);
    }
}

fn clear_context_detail_locked(state: &mut Shared) {
    state.ctx_detail_open = false;
    state.ctx_detail_kind.clear();
    state.ctx_detail_slot = 0;
    state.ctx_detail_tag.clear();
    state.ctx_detail_name.clear();
    state.ctx_detail_count = 0;
    state.ctx_detail_value.clear();
    state.ctx_detail_pct.clear();
    state.ctx_detail_rows.clear();
    state.ctx_detail_text.clear();
    state.ctx_detail_calls.clear();
    state.ctx_detail_calls_hidden = 0;
    state.ctx_calls.clear();
    state.ctx_open_call = -1;
    state.ctx_call_page = 1;
    state.ctx_detail_row_open = -1;
    state.ctx_detail_row_text.clear();
}

fn project_context_window_locked(state: &mut Shared) {
    let Some(record) = state.ctx_record.as_ref() else {
        return;
    };
    let summary = crate::context_window::summary(record);
    state.ctx_has_data = record.has_data();
    state.ctx_measured = record.measured;
    state.ctx_used_text = summary.used_text;
    state.ctx_capacity_text = summary.capacity_text;
    state.ctx_free_text = summary.free_text;
    state.ctx_pct_text = summary.pct_text;
    state.ctx_model_label = summary.model_label;
    state.ctx_turns_text = summary.turns_text;
    state.ctx_compaction =
        wunder_desktop::context_map::CompactionView::of(record);
    state.ctx_parts = if record.has_data() {
        crate::context_window::part_rows(record)
    } else {
        Vec::new()
    };
    project_context_tiles_locked(state);
}

fn project_context_tiles_locked(state: &mut Shared) {
    let Some(record) = state.ctx_record.as_ref() else {
        return;
    };
    let (w, h) = if state.ctx_map_w > 0.0 && state.ctx_map_h > 0.0 {
        (state.ctx_map_w, state.ctx_map_h)
    } else {
        crate::context_window::DEFAULT_MAP_BOX
    };
    state.ctx_tiles = crate::context_window::tiles(record, w, h);
    state.ctx_tiles_rev = state.ctx_tiles_rev.wrapping_add(1);
}

/// 打开卡片、回合落定或切换模型后重读一次引擎记录的构成。
fn refresh_context_window(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, session: &str) {
    if session.trim().is_empty() {
        return;
    }
    // 流或观察器属于已经离开的线程时，不把它的构成盖到当前线程上。
    let detail_open = match shared.lock() {
        Ok(mut state) => {
            if state.session_id != session {
                return;
            }
            if state.ctx_detail_open {
                // 用户正在读某一块的详情：这一屏先不动，等详情收起再刷新。
                state.ctx_refresh_pending = true;
            }
            state.ctx_detail_open
        }
        Err(_) => return,
    };
    if detail_open {
        return;
    }
    let native = match desktop.context_window(session) {
        Ok(native) => native,
        Err(error) => {
            log::warn!("refresh context window failed: {error:#}");
            return;
        }
    };
    let record = {
        let compacted = shared
            .lock()
            .map(|state| state.context_compacted)
            .unwrap_or(false);
        // 手动压缩后线程旗标先变；用同一份快照把「最近一次请求还没有压缩
        // 记录」如实说出来，而不是把上一张图当成压缩结果。
        wunder_desktop::context_map::Record::from_native_with(native, compacted)
    };
    if let Ok(mut state) = shared.lock() {
        if state.session_id != session {
            return;
        }
        state.ctx_record = Some(record);
        project_context_window_locked(&mut state);
        state.ctx_rev = state.ctx_rev.wrapping_add(1);
    }
}

fn open_context_item_detail(
    desktop: &NativeDesktop,
    shared: &Arc<Mutex<Shared>>,
    slot: i32,
    tag: &str,
    name: &str,
    count: i64,
) {
    let session = shared
        .lock()
        .map(|state| state.session_id.clone())
        .unwrap_or_default();
    // 一次读取：这一行自己的正文 + 它发起的工具调用（只有标签，不带参数）。
    // 一次读取：这一行自己的正文 + 它发起的工具调用（只有标签，不带参数）。
    // 引擎描述不了这一行时，只用这一行仍留着的正文顶住，并且不列任何调用
    // ——绝不从一段旧文本里拼出调用列表。
    let (detail_text, detail_calls) =
        match desktop.context_item_detail(&session, slot, tag, name, count) {
            Some(detail) => { let (calls, tail) = detail.into_chronology(); (tail, calls) },
            None => (
                desktop
                    .context_text(&session, slot, tag, name, count)
                    .unwrap_or_default(),
                Vec::new(),
            ),
        };
    let Ok(mut state) = shared.lock() else {
        return;
    };
    let Some(record) = state.ctx_record.as_ref() else {
        return;
    };
    if state.session_id != session {
        return;
    }
    let Some(tokens) = crate::context_window::find_item(record, slot, tag, name, count) else {
        return;
    };
    let pct = crate::context_window::percent(tokens, record.tokens);
    clear_context_detail_locked(&mut state);
    state.ctx_detail_open = true;
    state.ctx_detail_kind = "item".into();
    state.ctx_detail_slot = slot;
    state.ctx_detail_tag = tag.into();
    state.ctx_detail_name = name.into();
    state.ctx_detail_count = count;
    state.ctx_detail_value = crate::context_window::format_k(tokens);
    state.ctx_detail_pct = pct;
    state.ctx_detail_text = detail_text;
    state.ctx_calls = detail_calls
        .into_iter()
        .map(|(before,call)| CallEntry {
            kind: call.kind.as_str(),
            before: before.into(),
            key: call.key,
            name: call.name,
            count: call.count,
            matched: call.matched,
            text: None,
        })
        .collect();
    state.ctx_call_page = 1;
    state.ctx_open_call = -1;
    publish_call_rows(&mut state);
    state.ctx_detail_rev = state.ctx_detail_rev.wrapping_add(1);
}

/// 面板要画的调用行：只画当前这一页，只有展开的那一行带正文；剩下的数量
/// 交给「另外 N 次调用」那一行，后面的一次都不丢。
fn publish_call_rows(state: &mut Shared) {
    let (shown, hidden) = wunder_desktop::context_map::call_window(state.ctx_calls.len(), state.ctx_call_page);
    let open = state.ctx_open_call;
    let rows: Vec<ContextCallRow> = state
        .ctx_calls
        .iter()
        .take(shown)
        .enumerate()
        .map(|(index, call)| {
            let here = open == index as i32;
            ContextCallRow {
                kind: call.kind.into(),
                    before: call.before.clone(),
                key: call.key.as_str().into(),
                name: call.name.as_str().into(),
                count: call.count.clamp(0, i32::MAX as i64) as i32,
                matched: call.matched,
                open: here,
                text: if here {
                    call.text.clone().unwrap_or_default()
                } else {
                    String::new()
                }
                .into(),
            }
        })
        .collect();
    state.ctx_detail_calls = rows;
    state.ctx_detail_calls_hidden = hidden.min(i32::MAX as usize) as i32;
}

/// 展开/收起一次调用：展开时才按 key 读这一次的参数，收起立刻丢掉正文。
/// 读不到时留空，由面板说明参数已随进程释放，绝不用旧文本顶替。同一时刻
/// 只留一份参数：换开另一条之前先释放上一条。
fn toggle_context_detail_call(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, index: i32) {
    let index = index.max(-1) as usize;
    let session = shared
        .lock()
        .map(|state| state.session_id.clone())
        .unwrap_or_default();
    let key = {
        let Ok(state) = shared.lock() else {
            return;
        };
        if index >= state.ctx_calls.len() {
            return;
        }
        if state.ctx_open_call == index as i32 {
            None
        } else {
            Some(state.ctx_calls[index].key.clone())
        }
    };
    let Some(key) = key else {
        // 再点一次收起：正文立即从壳层释放。
        if let Ok(mut state) = shared.lock() {
            state.ctx_open_call = -1;
            if let Some(entry) = state.ctx_calls.get_mut(index) {
                entry.text = None;
            }
            publish_call_rows(&mut state);
            state.ctx_detail_rev = state.ctx_detail_rev.wrapping_add(1);
        }
        return;
    };
    if let Ok(mut state) = shared.lock() {
        for entry in state.ctx_calls.iter_mut() {
            entry.text = None;
        }
    }
    let text = desktop.context_call_text(&session, &key).unwrap_or_default();
    let Ok(mut state) = shared.lock() else {
        return;
    };
    if index >= state.ctx_calls.len() {
        return;
    }
    state.ctx_calls[index].text = Some(text);
    state.ctx_open_call = index as i32;
    publish_call_rows(&mut state);
    state.ctx_detail_rev = state.ctx_detail_rev.wrapping_add(1);
}

/// 一页之外还有调用：取下一页继续画，而不是把后面的调用丢掉。
fn context_detail_calls_more(shared: &Arc<Mutex<Shared>>) {
    let Ok(mut state) = shared.lock() else {
        return;
    };
    state.ctx_call_page = state.ctx_call_page.saturating_add(1);
    publish_call_rows(&mut state);
    state.ctx_detail_rev = state.ctx_detail_rev.wrapping_add(1);
}

/// 压缩信息区被点开：只有真正的摘要才进详情。全文按需读一次，读不到就
/// 照实说明，绝不用别的面板冒充摘要；续接-only 与线程级状态不给入口。
fn open_context_compaction(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>) {
    let session = shared
        .lock()
        .map(|state| state.session_id.clone())
        .unwrap_or_default();
    let (block, snapshot_item, used) = {
        let Ok(state) = shared.lock() else {
            return;
        };
        let Some(record) = state.ctx_record.as_ref() else {
            return;
        };
        let Some(block) = record.compaction.clone() else {
            return;
        };
        let item = record
            .compaction_summary()
            .map(|item| (item.tag.clone(), item.name.clone(), item.count));
        (block, item, record.tokens)
    };
    if block.mode != wunder_desktop::context_map::CompactionMode::Summary || !block.openable {
        // 没有摘要正文可读：这次请求自带检查点行就列它们，否则（空态）只把
        // 记录自己知道的事说清楚。
        let has_part = shared
            .lock()
            .map(|state| {
                state
                    .ctx_record
                    .as_ref()
                    .is_some_and(|record| record.part(wunder_desktop::context_map::COMPACTION_SLOT).is_some())
            })
            .unwrap_or(false);
        if has_part {
            open_context_part_detail(shared, wunder_desktop::context_map::COMPACTION_SLOT);
        } else {
            let Ok(mut state) = shared.lock() else {
                return;
            };
            clear_context_detail_locked(&mut state);
            state.ctx_detail_open = true;
            state.ctx_detail_kind = "compaction".into();
            state.ctx_detail_slot = wunder_desktop::context_map::COMPACTION_SLOT;
            state.ctx_detail_rev = state.ctx_detail_rev.wrapping_add(1);
        }
        return;
    }
    let snapshot_text = || {
        snapshot_item.as_ref().and_then(|(tag, name, count)| {
            desktop.context_text(
                &session,
                wunder_desktop::context_map::COMPACTION_SLOT,
                tag,
                name,
                *count,
            )
        })
    };
    let text = if block.from_snapshot {
        snapshot_text()
    } else {
        desktop
            .compaction_summary_text(&session)
            .or_else(snapshot_text)
    };
    let Ok(mut state) = shared.lock() else {
        return;
    };
    if state.session_id != session {
        return;
    }
    clear_context_detail_locked(&mut state);
    state.ctx_detail_open = true;
    state.ctx_detail_kind = "compaction".into();
    state.ctx_detail_slot = wunder_desktop::context_map::COMPACTION_SLOT;
    state.ctx_detail_value = crate::context_window::format_k(block.part_tokens);
    state.ctx_detail_pct = crate::context_window::percent(block.part_tokens, used);
    state.ctx_detail_text = text.unwrap_or_default();
    state.ctx_detail_rev = state.ctx_detail_rev.wrapping_add(1);
}

fn open_context_part_detail(shared: &Arc<Mutex<Shared>>, slot: i32) {
    let Ok(mut state) = shared.lock() else {
        return;
    };
    let Some(record) = state.ctx_record.as_ref() else {
        return;
    };
    let Some(part) = record.part(slot).filter(|part| part.tokens > 0) else {
        return;
    };
    let tokens = part.tokens;
    let rows = crate::context_window::part_detail_rows(record, slot);
    let pct = crate::context_window::percent(tokens, record.tokens);
    clear_context_detail_locked(&mut state);
    state.ctx_detail_open = true;
    state.ctx_detail_kind = "part".into();
    state.ctx_detail_slot = slot;
    state.ctx_detail_rows = rows;
    state.ctx_detail_value = crate::context_window::format_k(tokens);
    state.ctx_detail_pct = pct;
    state.ctx_detail_rev = state.ctx_detail_rev.wrapping_add(1);
}


/// 部位详情里原位展开 / 收起一条目；正文只从引擎内存缓存读。
fn toggle_context_detail_row(
    desktop: &NativeDesktop,
    shared: &Arc<Mutex<Shared>>,
    index: i32,
    slot: i32,
    tag: &str,
    name: &str,
    count: i64,
) {
    let session = shared
        .lock()
        .map(|state| state.session_id.clone())
        .unwrap_or_default();
    let collapsing = shared
        .lock()
        .map(|state| state.ctx_detail_row_open == index)
        .unwrap_or(false);
    if collapsing {
        if let Ok(mut state) = shared.lock() {
            state.ctx_detail_row_open = -1;
            state.ctx_detail_row_text.clear();
            // 收起这一行：它的调用列表、参数与页码一起丢掉。
            clear_detail_calls_locked(&mut state);
            state.ctx_detail_rev = state.ctx_detail_rev.wrapping_add(1);
        }
        return;
    }
    // 这一行的正文与它发起的调用一次读出：从部位里展开一行也要能点开每次
    // 调用的参数，不能只剩一段没有调用的正文。
    let (text, calls) = match desktop.context_item_detail(&session, slot, tag, name, count) {
        Some(detail) => { let (calls, tail) = detail.into_chronology(); (tail, calls) },
        None => (
            desktop
                .context_text(&session, slot, tag, name, count)
                .unwrap_or_default(),
            Vec::new(),
        ),
    };
    let Ok(mut state) = shared.lock() else {
        return;
    };
    if state.session_id != session {
        return;
    }
    state.ctx_detail_row_open = index;
    state.ctx_detail_row_text = text;
    state.ctx_calls = calls
        .into_iter()
        .map(|(before,call)| CallEntry {
            kind: call.kind.as_str(),
            before: before.into(),
            key: call.key,
            name: call.name,
            count: call.count,
            matched: call.matched,
            text: None,
        })
        .collect();
    state.ctx_call_page = 1;
    state.ctx_open_call = -1;
    publish_call_rows(&mut state);
    state.ctx_detail_rev = state.ctx_detail_rev.wrapping_add(1);
}

/// 收起一条位置：调用列表、展开的参数与页码都回到初始，下一条从头开始。
fn clear_detail_calls_locked(state: &mut Shared) {
    state.ctx_detail_calls.clear();
    state.ctx_detail_calls_hidden = 0;
    state.ctx_calls.clear();
    state.ctx_open_call = -1;
    state.ctx_call_page = 1;
}

fn select_session(
    desktop: &Arc<NativeDesktop>,
    shared: &Arc<Mutex<Shared>>,
    session: &str,
    generation: &Arc<AtomicU64>,
    watch_cancel: &mut Option<NativeThreadWatchCancel>,
) -> anyhow::Result<()> {
    // A recreated window shares the engine and its observer. Re-selecting the
    // same thread must keep the live tail, pending approval and attachments.
    if watch_cancel
        .as_ref()
        .is_some_and(|watch| !watch.is_cancelled())
        && shared.lock().unwrap().session_id == session
    {
        return Ok(());
    }
    let snapshot = desktop.read_chat_snapshot(session)?;
    // The compact thread-open snapshot deliberately carries no rounds, so it
    // cannot feed the inline work-process rows the phone renders. Seed the
    // transcript from the detailed projection and keep the compact copy only
    // as a fallback for an empty/unreadable detail read.
    let initial_turns = desktop
        .load_chat_turns(session)
        .ok()
        .filter(|turns| !turns.is_empty())
        .unwrap_or(snapshot.turns);
    let running_tasks = desktop.running_command_tasks(session);
    let activity = crate::activity::project(
        &running_tasks,
        &initial_turns,
        crate::activity::now_epoch_seconds(),
    );
    if let Some(cancel) = watch_cancel.take() {
        cancel.cancel();
    }
    let epoch = generation.fetch_add(1, Ordering::SeqCst) + 1;
    reset_context_usage(shared);
    reset_context_window(shared);
    {
        let mut state = shared.lock().unwrap();
        state.session_id = snapshot.session.id.clone();
        // 审批请求只属于它那一轮。换线程后旧卡片已经无法回答（请求挂在上一个
        // 线程的通道上），留着只会挡住新线程的界面。
        if state.chat_approval.take().is_some() {
            state.chat_approval_rev = state.chat_approval_rev.wrapping_add(1);
        }
        // 待上传文件属于某一条消息、某一个线程：换线程就不该再挂在新对话的
        // 输入框上，否则模型会被带去读上一个线程的文件。
        state.pending_uploads.clear();
        state.uploads_rev = state.uploads_rev.wrapping_add(1);
        state.title = if snapshot.session.title.trim().is_empty() {
            "新会话".into()
        } else {
            snapshot.session.title.clone()
        };
        state.workspace = snapshot.session.workspace_name.clone();
        state.workspace_id = snapshot.session.workspace_id.clone().unwrap_or_default();
        // Opening a thread focuses its workspace, so a later new-task lands in
        // the same one. An explicit pick made before the open is replaced,
        // matching the desktop sidebar.
        state.selected_workspace = state.workspace_id.clone();
        state.subtitle = status_subtitle(
            snapshot.session.workspace_name.as_str(),
            &snapshot.session.runtime_status,
        );
        state.model_key = snapshot
            .session
            .session_model_name
            .clone()
            .unwrap_or_default();
        state.model_name = state.model_key.clone();
        // Without a pin the label follows the agent/default chain, which
        // `refresh_sessions` below resolves.
        state.model_pinned = !state.model_key.trim().is_empty();
        state.durable_rows = project_turns(&initial_turns);
        state.durable_turns = initial_turns.clone();
        // 目标随线程恢复；计时从 0 重新开始。
        state.goal = GoalView {
            objective: snapshot.session.goal.objective.clone(),
            phase: snapshot.session.goal.phase.clone(),
            activation: snapshot.session.goal.activation.clone(),
            rounds_started: snapshot.session.goal.rounds_started,
            max_goal_rounds: snapshot.session.goal.max_goal_rounds,
            seconds: 0,
        };
        state.goal_rev = state.goal_rev.wrapping_add(1);
        state.inquiry = pending_inquiry(&initial_turns, session, &state.consumed_inquiries);
        state.inquiry_rev = state.inquiry_rev.wrapping_add(1);
        state.live_rows.clear();
        state.live_root.clear();
        state.turn_started = None;
        state.activity = activity;
        state.activity_rev = state.activity_rev.wrapping_add(1);
        state.rows_rev = state.rows_rev.wrapping_add(1);
        state.live_rev = state.live_rev.wrapping_add(1);
        state.stream_revision = state.stream_revision.wrapping_add(1);
        state.loading = false;
        state.generating = matches!(
            snapshot.session.runtime_status.as_str(),
            "running" | "queued" | "pending"
        );
        state.stopping = false;
        state.turn_phase = if state.generating {
            "running".into()
        } else {
            String::new()
        };
        state.turn_hint.clear();
        // 计划面板恢复该线程最后一次发布的清单。
        let (plan_explanation, plan_steps) = plan_from_turns(&state.durable_turns);
        let plan_running = state.generating;
        set_plan(&mut state, plan_explanation, plan_steps, plan_running);
        state.touch();
    }
    refresh_context_usage(desktop, shared, session);
    refresh_context_window(desktop, shared, session);
    let active = shared.lock().unwrap().session_id.clone();
    refresh_sessions(desktop, shared, Some(&active));

    // 用户切回一个有等待消息、而引擎已空闲的线程：这些消息不该再等下去。
    release_next_waiting(desktop, shared, session);

    let desktop = desktop.clone();
    let shared = shared.clone();
    let session = session.to_owned();
    let generation = generation.clone();
    let watch = desktop.watch_chat_with_initial_cursor(
        &session,
        Some(initial_turns),
        Some(snapshot.change_cursor),
    );
    *watch_cancel = Some(watch.cancel_handle());
    thread::Builder::new()
        .name("wunder-android-watch".into())
        .spawn(move || {
            let mut watch = watch;
            loop {
                if generation.load(Ordering::SeqCst) != epoch {
                    break;
                }
                match watch.blocking_recv() {
                    Some(NativeThreadUpdate::Reset(turns))
                    | Some(NativeThreadUpdate::Turns(turns)) => {
                        if generation.load(Ordering::SeqCst) != epoch {
                            break;
                        }
                        publish_durable(&desktop, &shared, &session, turns);
                    }
                    Some(NativeThreadUpdate::Goal(goal)) => {
                        update_goal(&shared, &session, &goal);
                    }
                    // Same source as 桌面版's observer: the runtime publishes
                    // context occupancy at every model admission and response,
                    // independent of the turn stream. Dropping it left the
                    // brain gauge frozen until the turn settled.
                    Some(NativeThreadUpdate::Context(usage)) => {
                        if let Ok(mut state) = shared.lock() {
                            if state.session_id == session {
                                apply_context_usage_locked(&mut state, usage);
                            }
                        }
                    }
                    Some(NativeThreadUpdate::Failed(message)) => {
                        notify(&shared, message);
                    }
                    Some(_) => {}
                    None => break,
                }
            }
        })
        .ok();
    Ok(())
}

/// 目标更新：objective 变化或从非活跃变为活跃时重置本地计时。
fn update_goal(shared: &Arc<Mutex<Shared>>, session: &str, goal: &NativeGoal) {
    let Ok(mut state) = shared.lock() else {
        return;
    };
    if state.session_id != session {
        return;
    }
    let objective_changed = state.goal.objective != goal.objective;
    let was_active = state.goal.active();
    state.goal.objective = goal.objective.clone();
    state.goal.phase = goal.phase.clone();
    state.goal.activation = goal.activation.clone();
    state.goal.rounds_started = goal.rounds_started;
    state.goal.max_goal_rounds = goal.max_goal_rounds;
    if objective_changed || (state.goal.active() && !was_active) {
        state.goal.seconds = 0;
    }
    state.goal_rev = state.goal_rev.wrapping_add(1);
    state.touch();
}

/// 计划步骤状态的唯一口径。运行时工具会归一一次，但落库的旧计划、外部写入
/// 的计划和模拟数据都可能带着 `done` / `已完成` 之类的别名；只认字面
/// `completed` 会让「全部完成」永远算不出来，胶囊就一直转。
fn plan_status(raw: &str) -> String {
    let normalized = raw.trim().to_lowercase().replace(['-', ' '], "_");
    match normalized.as_str() {
        "completed" | "complete" | "done" | "finished" | "已完成" | "完成" | "已结束" => {
            "completed".to_string()
        }
        "in_progress" | "inprogress" | "doing" | "active" | "进行中" | "正在做" => {
            "in_progress".to_string()
        }
        _ => "pending".to_string(),
    }
}

/// 计划是否全部走完。没有计划不算完成：胶囊此时本来就不显示。
pub(crate) fn plan_all_complete(steps: &[PlanStepView]) -> bool {
    !steps.is_empty() && steps.iter().all(|step| step.status == "completed")
}

/// 取最近一轮带计划的回合（桌面语义一致），供锁外计算、锁内写入。
fn plan_from_turns(turns: &[NativeChatTurn]) -> (String, Vec<PlanStepView>) {
    turns
        .iter()
        .rev()
        .find_map(|turn| turn.plan.as_ref())
        .map(plan_of_view)
        .unwrap_or_default()
}

/// 把一份落库计划投影成安卓的计划行，状态统一归一。
fn plan_of_view(plan: &wunder_desktop::NativePlanView) -> (String, Vec<PlanStepView>) {
    let steps = plan
        .steps
        .iter()
        .take(32)
        .map(|step| PlanStepView {
            step: step.step.clone(),
            status: plan_status(&step.status),
        })
        .collect();
    (plan.explanation.clone(), steps)
}

fn set_plan(state: &mut Shared, explanation: String, steps: Vec<PlanStepView>, running: bool) {
    if state.plan.explanation == explanation
        && state.plan.steps == steps
        && state.plan.running == running
    {
        return;
    }
    state.plan = PlanView {
        explanation,
        steps,
        running,
    };
    state.plan_rev = state.plan_rev.wrapping_add(1);
    state.touch();
}

/// 生成结束后停掉计划胶囊的转轮。清单与当前步骤保留（与桌面版一致），
/// 只是不再表示“还在跑”。
fn settle_plan_spinner(state: &mut Shared) {
    if !state.plan.running {
        return;
    }
    state.plan.running = false;
    state.plan_rev = state.plan_rev.wrapping_add(1);
}

/// 回合正常结束后收尾计划面板：
///
/// 1. 转轮一定停住，即使中途没有收到「计划全完成」的发布；
/// 2. 模型偶尔会忘记在最后一次 `update_plan` 里把**最后一步**标成
///    `completed`（工具契约要求它标，但模型不总遵守）。回合成功结束、
///    清单里只剩最后一步是 `in_progress`、其余全完成时，这一步实际上已经
///    做完了，只是面板没收到收尾发布。不修的话胶囊会一直停在“进行中”：
///    转轮虽停，却永远等不到「已完成」。
///
/// 只要还有 `pending`（后面还有活）或回合被停止/失败，就不猜，保持原样。
fn finish_plan_after_turn(state: &mut Shared, turn_ok: bool) {
    let mut changed = false;
    if turn_ok {
        let last = state.plan.steps.len().checked_sub(1);
        let trailing = last.filter(|index| {
            state.plan.steps[*index].status == "in_progress"
                && state
                    .plan
                    .steps
                    .iter()
                    .take(*index)
                    .all(|step| step.status == "completed")
        });
        if let Some(index) = trailing {
            state.plan.steps[index].status = "completed".into();
            changed = true;
        }
    }
    if state.plan.running {
        state.plan.running = false;
        changed = true;
    }
    if changed {
        state.plan_rev = state.plan_rev.wrapping_add(1);
        state.touch();
    }
}

/// 流内的计划事件：工具每次发布整份清单，整体替换；最多保留 32 步。
/// 只写当前线程：用户切走后旧线程的迟到帧不能改写屏幕上的计划。
fn apply_plan_event(shared: &Arc<Mutex<Shared>>, session: &str, value: &serde_json::Value) -> bool {
    let envelope = value.get("data").unwrap_or(value);
    let data = envelope.get("data").unwrap_or(envelope);
    let explanation = data
        .get("explanation")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    let steps: Vec<PlanStepView> = data
        .get("plan")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .take(32)
                .filter_map(|entry| {
                    Some(PlanStepView {
                        step: entry.get("step")?.as_str()?.to_string(),
                        status: plan_status(
                            entry
                                .get("status")
                                .and_then(serde_json::Value::as_str)
                                .unwrap_or("pending"),
                        ),
                    })
                })
                .collect()
        })
        // 计划工具每次发布整份清单；没有 plan 数组的帧（回执、被压缩的
        // 传输帧）不能当成「计划被清空」，否则会把屏幕上的清单擦掉。
        .unwrap_or_default();
    if steps.is_empty() {
        return false;
    }
    let Ok(mut state) = shared.lock() else {
        return false;
    };
    if state.session_id != session {
        return false;
    }
    // A late plan frame arriving after the turn settled must not restart
    // the capsule spinner; the plan itself stays published.
    let running = state.generating;
    set_plan(&mut state, explanation, steps, running);
    true
}

/// 重投影模型浮层的活动区块：本线程仍在执行的命令 + 已加载回合里的子智能体。
///
/// 命令表来自运行时命令会话（内存投影，按秒轮询没有代价）；子智能体卡片在
/// 浮层打开时回读线程日志、关闭时用内存里的回合卡片。列表内容不变时不写回
/// `Shared`，Slint 侧也就不会每秒重建模型。
fn refresh_activity(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, deep: bool) {
    let session = match shared.lock() {
        Ok(state) => state.session_id.clone(),
        Err(_) => return,
    };
    if session.trim().is_empty() {
        return;
    }
    let tasks = desktop.running_command_tasks(&session);
    // 浮层打开时回读线程日志：正在跑的与已结束的子智能体都在这里，跨回合不漏；
    // 浮层关着时退回内存里的回合卡片，不产生多余存储读取。
    let cards = if deep {
        desktop.subagent_cards(&session).ok()
    } else {
        None
    };
    let Ok(mut state) = shared.lock() else {
        return;
    };
    if state.session_id != session {
        return;
    }
    let now = crate::activity::now_epoch_seconds();
    let activity = match &cards {
        Some(cards) => {
            let refs: Vec<&wunder_desktop::NativeSubagentCard> = cards.iter().collect();
            crate::activity::project_cards(&tasks, &refs, now)
        }
        None => crate::activity::project(&tasks, &state.durable_turns, now),
    };
    if state.activity != activity {
        state.activity = activity;
        state.activity_rev = state.activity_rev.wrapping_add(1);
        state.touch();
    }
}

fn project_turns(turns: &[wunder_desktop::NativeChatTurn]) -> Vec<RowData> {
    let mut rows = Vec::new();
    for turn in turns {
        rows.extend(project::project_turn(turn));
    }
    // `payload` reaches the fold callback, and the UI routes it back into the
    // flat durable row list. It must be the absolute row index, not the index
    // inside the turn: a per-turn index folds the wrong row (or nothing) from
    // the second turn onward. Process children pack their owning bar and their
    // position into the same value, so no side table has to stay in sync.
    for (index, row) in rows.iter_mut().enumerate() {
        let bar = index as i32;
        row.payload = bar;
        for (child_index, child) in row.process_children.iter_mut().enumerate() {
            child.payload = project::PROCESS_CHILD_BASE
                .wrapping_add(bar.wrapping_shl(project::PROCESS_CHILD_SHIFT))
                .wrapping_add(child_index as i32);
        }
    }
    rows
}

/// Re-project with the user's fold state carried forward. Row ids are stable
/// across watcher updates; a plain re-projection would collapse every open
/// work-process entry each time a turn commits.
fn project_turns_preserving(turns: &[NativeChatTurn], previous: &[RowData]) -> Vec<RowData> {
    let mut rows = project_turns(turns);
    let opens: std::collections::HashMap<&str, bool> = previous
        .iter()
        .filter(|row| row.foldable)
        .map(|row| (row.id.as_str(), row.open))
        .collect();
    let child_opens: std::collections::HashMap<&str, bool> = previous
        .iter()
        .flat_map(|row| row.process_children.iter())
        .map(|child| (child.id.as_str(), child.open))
        .collect();
    let child_manual: std::collections::HashMap<&str, bool> = previous
        .iter()
        .flat_map(|row| row.process_children.iter())
        .map(|child| (child.id.as_str(), child.manual))
        .collect();
    for row in &mut rows {
        if let Some(open) = opens.get(row.id.as_str()) {
            row.open = *open;
        }
        for child in &mut row.process_children {
            // 用户点过的条目沿用他的选择；没点过的按最新状态重算（命令输出
            // 运行中展开、结束后收起），不被上一次的自动状态粘住。
            if !child_manual
                .get(child.id.as_str())
                .copied()
                .unwrap_or(false)
            {
                continue;
            }
            child.manual = true;
            if let Some(open) = child_opens.get(child.id.as_str()) {
                child.open = *open;
            }
        }
    }
    rows
}

/// Merge one watcher batch into the retained turn list. The observer mixes
/// full header resets with detailed per-root commits, so a batch must never
/// replace the whole transcript: that drops earlier turns, and a compact
/// header must not erase rounds the detailed projection already loaded.
fn merge_turns(retained: &mut Vec<NativeChatTurn>, incoming: Vec<NativeChatTurn>) {
    for turn in incoming {
        match retained.iter_mut().find(|old| old.root_id == turn.root_id) {
            Some(old) => {
                let mut next = turn;
                if next.rounds.is_empty() && !old.rounds.is_empty() {
                    next.rounds = std::mem::take(&mut old.rounds);
                    next.process_steps = next.process_steps.max(old.process_steps);
                }
                if next.assistant.text.trim().is_empty() && !old.assistant.text.trim().is_empty() {
                    next.assistant.text = old.assistant.text.clone();
                }
                if next.failure.is_none() {
                    next.failure = old.failure.clone();
                }
                if next.plan.is_none() {
                    next.plan = old.plan.clone();
                }
                if next.question_panel.is_none() {
                    next.question_panel = old.question_panel.clone();
                }
                if next.subagents.is_empty() {
                    next.subagents = old.subagents.clone();
                }
                *old = next;
            }
            None => retained.push(turn),
        }
    }
    retained.sort_by_key(|turn| turn.user.user_round);
}

/// Whether the newest durable turn still owes work. A cancelled/failed/
/// completed turn reads as stopped even when a stale local `generating` flag
/// has not caught up yet — that is what kept the plan capsule spinning after a
/// stop.
fn durable_turn_running(state: &Shared) -> bool {
    let Some(turn) = state.durable_turns.last() else {
        return true;
    };
    if turn.assistant.state.trim().is_empty() {
        return true;
    }
    project::status_kind(&turn.assistant.state) == project::STATUS_RUNNING
}

/// Whether two projections would paint the same transcript.
///
/// `RowData::signature` covers every field the row renders (including fold
/// state), so id + signature is the cheapest faithful identity for a row.
fn same_rows(left: &[RowData], right: &[RowData]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(a, b)| a.id == b.id && a.signature() == b.signature())
}

/// Publish a durable projection, and bump the transcript revisions only when
/// the visible rows actually changed.
///
/// The thread watcher re-emits commit boundaries and the post-stream reload
/// re-reads the same turns; publishing those identical batches used to bump
/// `rows_rev`/`stream_revision`, which made the shell rebuild the whole Slint
/// model and re-arm follow for no visible change. Once the transcript
/// overflowed that surfaced as an up/down shake. Returns whether it changed.
fn publish_durable_rows(state: &mut Shared, rows: Vec<RowData>) -> bool {
    if same_rows(&state.durable_rows, &rows) {
        return false;
    }
    state.durable_rows = rows;
    state.rows_rev = state.rows_rev.wrapping_add(1);
    state.stream_revision = state.stream_revision.wrapping_add(1);
    true
}

fn publish_durable(
    desktop: &NativeDesktop,
    shared: &Arc<Mutex<Shared>>,
    session: &str,
    turns: Vec<NativeChatTurn>,
) {
    let candidates: Vec<String> = turns
        .iter()
        .filter(|turn| turn.rounds.is_empty() && turn.process_steps > 0)
        .map(|turn| turn.root_id.clone())
        .collect();
    let need_detail = {
        let Ok(mut state) = shared.lock() else {
            return;
        };
        if state.session_id != session {
            return;
        }
        // While the local stream owns this turn its live rows are the truth;
        // commit boundaries only advance the retained durable copy. Skip the
        // whole-history re-projection here so a long chat cannot block the UI
        // tick behind the shared lock during generation.
        let live_owned = state.generating
            && state.live_session == session
            && !state.live_root.is_empty()
            && state.live_root != "live"
            && !turns.is_empty()
            && turns.iter().all(|turn| turn.root_id == state.live_root);
        merge_turns(&mut state.durable_turns, turns);
        if live_owned {
            restore_pending_inquiry(&mut state, session);
            false
        } else {
            let need_detail = candidates.iter().any(|root| {
                state
                    .durable_turns
                    .iter()
                    .find(|turn| &turn.root_id == root)
                    .is_some_and(|turn| turn.rounds.is_empty())
            });
            let rows = project_turns_preserving(&state.durable_turns, &state.durable_rows);
            let changed = publish_durable_rows(&mut state, rows);
            restore_pending_inquiry(&mut state, session);
            // 落库是权威时同步计划面板；实时流期间由 plan_update 事件接管。
            let (plan_explanation, plan_steps) = plan_from_turns(&state.durable_turns);
            let plan_running = state.generating && durable_turn_running(&state);
            set_plan(&mut state, plan_explanation, plan_steps, plan_running);
            if changed {
                state.touch();
            }
            need_detail
        }
    };
    if !need_detail {
        return;
    }
    // A compact reset introduced a turn whose work process is not loaded yet.
    // Backfill from the detailed projection; commit batches already carry
    // rounds, so this path only runs for genuinely header-only turns.
    let Ok(detailed) = desktop.load_chat_turns(session) else {
        return;
    };
    if let Ok(mut state) = shared.lock() {
        if state.session_id != session {
            return;
        }
        merge_turns(&mut state.durable_turns, detailed);
        let rows = project_turns_preserving(&state.durable_turns, &state.durable_rows);
        let changed = publish_durable_rows(&mut state, rows);
        restore_pending_inquiry(&mut state, session);
        let (plan_explanation, plan_steps) = plan_from_turns(&state.durable_turns);
        let plan_running = state.generating && durable_turn_running(&state);
        set_plan(&mut state, plan_explanation, plan_steps, plan_running);
        if changed {
            state.touch();
        }
    }
}

fn is_llm_card(model: &ModelCard) -> bool {
    model.model_type.eq_ignore_ascii_case("llm")
}

/// Conversational default among the projected cards. Per-type defaults live in
/// separate config slots, so the general `is_default` flag alone could pick an
/// embedding/ASR entry the composer must never show.
fn default_llm_key(models: &[ModelCard]) -> Option<String> {
    models
        .iter()
        .find(|model| model.is_default && !model.disabled && is_llm_card(model))
        .map(|model| model.key.to_string())
}

/// Keep the composer label in step with the catalogue. A thread that picked a
/// model keeps it while the key still exists; an unpinned thread follows the
/// conversational default, so the first real model taking the default seat and
/// a deleted current model both land here. Renames move the same pin instead of
/// sliding back to the default.
fn reconcile_model_selection(
    state: &mut Shared,
    models: &[ModelCard],
    renamed: Option<(&str, &str)>,
) {
    if let Some((old, new)) = renamed {
        if state.model_key == old {
            state.model_key = new.to_string();
            state.model_name = new.to_string();
        }
    }
    // A thread pin is only honoured for a conversational model; a key that
    // survived as an embedding/ASR entry must slide back to the default.
    let present = models
        .iter()
        .any(|model| model.key == state.model_key && !model.disabled && is_llm_card(model));
    if state.model_pinned && present {
        return;
    }
    let next = default_llm_key(models).unwrap_or_default();
    if state.model_key == next && state.model_name == next && !state.model_pinned {
        return;
    }
    state.model_key = next.clone();
    state.model_name = next;
    state.model_pinned = false;
    state.touch();
}

/// Apply a settings snapshot returned by a model save/delete. Those commands
/// only move the model catalogue; re-reading every thread and workspace (the
/// old `refresh_sessions` path) made a save tap wait on unrelated DB work.
fn apply_model_settings(
    settings: &wunder_desktop::DesktopSettings,
    shared: &Arc<Mutex<Shared>>,
    renamed: Option<(&str, &str)>,
) {
    let models = settings.models.iter().map(model_card).collect::<Vec<_>>();
    let Ok(mut state) = shared.lock() else {
        return;
    };
    // A save/delete that did not move the catalogue must not re-publish it:
    // replacing the identical Slint list resets the model sheet for nothing.
    if state.models != models {
        reconcile_model_selection(&mut state, &models, renamed);
        state.models = models;
        state.models_rev = state.models_rev.wrapping_add(1);
    }
    state.touch();
}

fn refresh_sessions(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, active: Option<&str>) {
    // The drawer mirrors the desktop sidebar: one workspace at a time. Fall
    // back to the opened thread's workspace before the catalogue arrives.
    let workspace = shared
        .lock()
        .map(|state| {
            if state.selected_workspace.trim().is_empty() {
                state.workspace_id.clone()
            } else {
                state.selected_workspace.clone()
            }
        })
        .unwrap_or_default();
    let workspace_arg = (!workspace.trim().is_empty()).then_some(workspace.as_str());
    let Ok(list) = desktop.list_sessions(workspace_arg) else {
        return;
    };
    let settings = desktop.get_desktop_settings().ok();
    let sessions = session_cards(&list, active);
    let models = settings
        .as_ref()
        .map(|settings| settings.models.iter().map(model_card).collect::<Vec<_>>());
    if let Ok(mut state) = shared.lock() {
        // Refresh calls arrive on drawer open, thread switches, renames and
        // after every turn. Replacing an identical list rebuilt the Slint
        // ListView (and the model sheet) for no visible change, which reset
        // their scroll position while the user was browsing.
        if state.sessions != sessions {
            state.sessions = sessions;
            state.sessions_rev = state.sessions_rev.wrapping_add(1);
        }
        if let Some(models) = models {
            // A failed settings read must keep the last known catalogue: an
            // empty replacement would blank the model chip and the list.
            if state.models != models {
                reconcile_model_selection(&mut state, &models, None);
                state.models = models;
                state.models_rev = state.models_rev.wrapping_add(1);
            }
        }
        if let Some(settings) = &settings {
            state.send_key = settings.send_key.clone();
            state.settings = SettingsView {
                theme: settings.theme.clone(),
                font_size: settings.font_size,
                language: settings.language.clone(),
                workspace_root: settings.workspace_root.clone(),
                update_source: settings.update_source.clone(),
                version: CURRENT_VERSION.into(),
            };
            state.settings_rev = state.settings_rev.wrapping_add(1);
        }
        state.touch();
    }
    // Keep the workspace catalogue's thread counts and active row in step with
    // the session projection (a new thread, an archive or a rename all land
    // here). Failures stay in the log: this is a background refresher, not a
    // user action that needs a toast.
    if let Err(error) = refresh_workspaces(desktop, shared) {
        log::warn!("refresh workspace catalogue failed: {error:#}");
    }
}

fn session_cards(
    list: &[wunder_desktop::NativeSession],
    active: Option<&str>,
) -> Vec<MobileSession> {
    list.iter()
        .map(|session| MobileSession {
            id: session.id.as_str().into(),
            title: if session.title.trim().is_empty() {
                "新会话".into()
            } else {
                session.title.clone()
            }
            .into(),
            workspace: session.workspace_name.as_str().into(),
            time: project::session_time(session.updated_at).into(),
            status: session.runtime_status.as_str().into(),
            active: active == Some(session.id.as_str()),
        })
        .collect()
}

fn refresh_archived(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>) {
    let Ok((list, total)) = desktop.list_archived_sessions(0, 100) else {
        return;
    };
    let archived = session_cards(&list, None);
    if let Ok(mut state) = shared.lock() {
        state.archived_sessions = archived;
        state.archived_total = total;
        state.archived_rev = state.archived_rev.wrapping_add(1);
        state.touch();
    }
}

fn refresh_preset_questions(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>) {
    let Ok(agent) = desktop.default_agent() else {
        return;
    };
    if let Ok(mut state) = shared.lock() {
        state.preset_questions = agent
            .preset_questions
            .into_iter()
            .map(|question| question.trim().to_string())
            .filter(|question| !question.is_empty())
            .take(12)
            .collect();
        state.preset_rev = state.preset_rev.wrapping_add(1);
        state.touch();
    }
}

// ---- tool manager -----------------------------------------------------

fn tool_kind(tab: i32) -> Option<ToolResourceKind> {
    match tab {
        1 => Some(ToolResourceKind::Mcp),
        2 => Some(ToolResourceKind::Skill),
        3 => Some(ToolResourceKind::Knowledge),
        _ => None,
    }
}

fn mobile_tool(tool: &ToolRecord, enabled: bool) -> MobileTool {
    // Same icon and badge tone as the desktop agent/tools page: the shared
    // resolver keeps per-tool glyphs (terminal, file, search, …) instead of one
    // category glyph for every builtin.
    let visual =
        wunder_desktop::tool_icons::tool_card_visual(&tool.name, &tool.description, &tool.category);
    MobileTool {
        name: tool.name.as_str().into(),
        title: tool.title.as_str().into(),
        description: tool.description.as_str().into(),
        category: tool.category.as_str().into(),
        enabled,
        icon: visual.icon.into(),
        tone: visual.tone.into(),
    }
}

fn mobile_resource(resource: NativeToolResource) -> MobileToolResource {
    MobileToolResource {
        name: resource.name.into(),
        description: resource.description.into(),
        detail: resource.detail.into(),
        readonly: resource.readonly,
    }
}

fn mobile_file(file: NativeToolFile) -> MobileToolFile {
    MobileToolFile {
        name: file.name.into(),
        path: file.path.into(),
        directory: file.directory,
        size: human_size(file.size).into(),
    }
}

fn join_tool_path(directory: &str, name: &str) -> String {
    if directory.is_empty() {
        name.to_string()
    } else {
        format!("{directory}/{name}")
    }
}

fn dedup_text(values: Vec<String>, limit: usize) -> Vec<String> {
    let mut result = Vec::new();
    for value in values {
        let value = value.trim().to_string();
        if value.is_empty() || result.contains(&value) {
            continue;
        }
        result.push(value);
        if result.len() >= limit {
            break;
        }
    }
    result
}

/// 智能体设置里的工具分组标题。身份仍是 `category`，标题只做展示。
fn agent_group_title(category: &str, zh: bool) -> String {
    match (category, zh) {
        ("内置工具", true) => "内置工具".to_string(),
        ("内置工具", false) => "Built-in tools".to_string(),
        ("MCP 工具", true) => "MCP 工具".to_string(),
        ("MCP 工具", false) => "MCP tools".to_string(),
        ("A2A 工具", true) => "A2A 工具".to_string(),
        ("A2A 工具", false) => "A2A tools".to_string(),
        ("技能", true) => "技能工具".to_string(),
        ("技能", false) => "Skill tools".to_string(),
        ("知识库", true) => "知识库工具".to_string(),
        ("知识库", false) => "Knowledge tools".to_string(),
        ("用户工具", true) => "自定义工具".to_string(),
        ("用户工具", false) => "Custom tools".to_string(),
        ("共享工具", true) => "共享工具".to_string(),
        ("共享工具", false) => "Shared tools".to_string(),
        (other, _) => other.to_string(),
    }
}

fn ui_zh(shared: &Arc<Mutex<Shared>>) -> bool {
    shared
        .lock()
        .map(|state| !state.settings.language.starts_with("en"))
        .unwrap_or(true)
}

fn agent_groups(
    catalog: &[ToolRecord],
    tool_names: &[String],
    query: &str,
    zh: bool,
) -> Vec<AgentToolGroupView> {
    let query = query.trim().to_lowercase();
    let mut groups = Vec::new();
    for category in [
        "内置工具",
        "MCP 工具",
        "A2A 工具",
        "技能",
        "知识库",
        "用户工具",
    ] {
        let tools = catalog
            .iter()
            .filter(|tool| tool.category == category)
            .filter(|tool| {
                query.is_empty()
                    || tool.name.to_lowercase().contains(&query)
                    || tool.title.to_lowercase().contains(&query)
                    || tool.description.to_lowercase().contains(&query)
            })
            .map(|tool| mobile_tool(tool, tool_names.iter().any(|name| name == &tool.name)))
            .collect::<Vec<_>>();
        if tools.is_empty() {
            continue;
        }
        let all_selected = tools.iter().all(|tool| tool.enabled);
        groups.push(AgentToolGroupView {
            category: category.into(),
            title: agent_group_title(category, zh).into(),
            tools,
            all_selected,
        });
    }
    groups
}

fn agent_selection(shared: &Arc<Mutex<Shared>>) -> (Vec<String>, Vec<String>) {
    shared
        .lock()
        .map(|state| {
            (
                state.agent.tool_names.clone(),
                state.agent.preset_questions.clone(),
            )
        })
        .unwrap_or_default()
}

fn refresh_tools(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>) {
    let manager = match desktop.tool_manager() {
        Ok(manager) => manager,
        Err(error) => {
            set_tools_error(shared, format!("无法读取工具资源：{error}"));
            return;
        }
    };
    let mut tools = ToolsView {
        servers: manager.servers.into_iter().map(mobile_resource).collect(),
        skills: manager.skills.into_iter().map(mobile_resource).collect(),
        bases: manager.bases.into_iter().map(mobile_resource).collect(),
        ..ToolsView::default()
    };
    if let Ok(mut state) = shared.lock() {
        // 重读资源列表不该抹掉正在进行中的连接：连接成功后刷新时，
        // 由 ToolServerConnected 自己清掉这一项。
        tools.connecting = state.tools.connecting.clone();
        state.tools = tools;
        state.tools_rev = state.tools_rev.wrapping_add(1);
        state.touch();
    }
}

/// 投影工具页的“正在连接”状态。传空串即收起转圈；失败路径也必须清掉，
/// 否则卡片会一直停在连接中。
fn set_tools_connecting(shared: &Arc<Mutex<Shared>>, name: &str) {
    if let Ok(mut state) = shared.lock() {
        if state.tools.connecting == name {
            return;
        }
        state.tools.connecting = name.to_string();
        state.tools_rev = state.tools_rev.wrapping_add(1);
        state.touch();
    }
}

fn set_tools_error(shared: &Arc<Mutex<Shared>>, message: String) {
    if let Ok(mut state) = shared.lock() {
        state.tools.error = message.clone();
        state.tools_rev = state.tools_rev.wrapping_add(1);
        state.touch();
    }
    notify(shared, message);
}

fn apply_tool_files(
    shared: &Arc<Mutex<Shared>>,
    tab: i32,
    resource: &str,
    readonly: bool,
    directory: &str,
    files: NativeToolFiles,
    append: bool,
) {
    let Ok(mut state) = shared.lock() else {
        return;
    };
    let entries = files
        .entries
        .into_iter()
        .map(mobile_file)
        .collect::<Vec<_>>();
    state.tools.browse_tab = tab;
    state.tools.browse_resource = resource.to_string();
    state.tools.browse_readonly = readonly;
    state.tools.directory = directory.to_string();
    if append {
        state.tools.files.extend(entries);
    } else {
        state.tools.files = entries;
    }
    state.tools.has_more = files.has_more && state.tools.files.len() < 2000;
    state.tools.error.clear();
    state.tools_rev = state.tools_rev.wrapping_add(1);
    state.touch();
}

fn select_tool_server(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, index: i32) {
    let name = shared
        .lock()
        .ok()
        .and_then(|state| {
            state
                .tools
                .servers
                .get(index.max(0) as usize)
                .map(|server| server.name.to_string())
        })
        .unwrap_or_default();
    if name.is_empty() {
        return;
    }
    load_server_tools(desktop, shared, &name);
}

fn load_server_tools(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, name: &str) {
    match desktop.tool_server_tools(name) {
        Ok(list) => {
            if let Ok(mut state) = shared.lock() {
                state.tools.active_server = name.to_string();
                state.tools.server_tools =
                    list.iter().map(|tool| mobile_tool(tool, false)).collect();
                state.tools_rev = state.tools_rev.wrapping_add(1);
                state.touch();
            }
        }
        Err(error) => notify(shared, format!("无法读取 MCP 工具：{error}")),
    }
}

fn select_tool_resource(
    desktop: &NativeDesktop,
    shared: &Arc<Mutex<Shared>>,
    tab: i32,
    index: i32,
) {
    let (name, readonly) = match shared.lock() {
        Ok(state) => {
            let list = if tab == 2 {
                &state.tools.skills
            } else {
                &state.tools.bases
            };
            match list.get(index.max(0) as usize) {
                Some(item) => (item.name.to_string(), item.readonly),
                None => return,
            }
        }
        Err(_) => return,
    };
    let Some(kind) = tool_kind(tab) else {
        return;
    };
    let editable = if kind == ToolResourceKind::Knowledge {
        desktop
            .tool_manager()
            .ok()
            .and_then(|manager| {
                manager
                    .base_configs
                    .into_iter()
                    .find(|config| config.name == name)
            })
            .map(|config| config.base_type == "literal")
            .unwrap_or(false)
    } else {
        !readonly
    };
    match desktop.tool_resource_files(kind, &name, "", 0) {
        Ok(files) => {
            if let Ok(mut state) = shared.lock() {
                state.tools.active_server.clear();
                state.tools.server_tools.clear();
                state.tools.browse_editable = editable;
            }
            apply_tool_files(shared, tab, &name, readonly, "", files, false);
        }
        Err(error) => notify(shared, format!("无法读取资源目录：{error}")),
    }
}

fn load_tool_directory(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, directory: &str) {
    let (tab, resource, current, readonly) = match shared.lock() {
        Ok(state) => (
            state.tools.browse_tab,
            state.tools.browse_resource.to_string(),
            state.tools.directory.to_string(),
            state.tools.browse_readonly,
        ),
        Err(_) => return,
    };
    if resource.is_empty() {
        return;
    }
    let directory = if directory == ".." {
        current
            .rsplit_once('/')
            .map(|(parent, _)| parent.to_string())
            .unwrap_or_default()
    } else {
        directory.to_string()
    };
    let Some(kind) = tool_kind(tab) else {
        return;
    };
    match desktop.tool_resource_files(kind, &resource, &directory, 0) {
        Ok(files) => apply_tool_files(shared, tab, &resource, readonly, &directory, files, false),
        Err(error) => notify(shared, format!("无法打开目录：{error}")),
    }
}

fn more_tool_files(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>) {
    let (tab, resource, directory, readonly, offset) = match shared.lock() {
        Ok(state) => (
            state.tools.browse_tab,
            state.tools.browse_resource.to_string(),
            state.tools.directory.to_string(),
            state.tools.browse_readonly,
            state.tools.files.len(),
        ),
        Err(_) => return,
    };
    let Some(kind) = tool_kind(tab) else {
        return;
    };
    match desktop.tool_resource_files(kind, &resource, &directory, offset) {
        Ok(files) => apply_tool_files(shared, tab, &resource, readonly, &directory, files, true),
        Err(error) => notify(shared, format!("无法加载更多：{error}")),
    }
}

fn reload_tool_files(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>) {
    let (tab, resource, directory, readonly) = match shared.lock() {
        Ok(state) => (
            state.tools.browse_tab,
            state.tools.browse_resource.to_string(),
            state.tools.directory.to_string(),
            state.tools.browse_readonly,
        ),
        Err(_) => return,
    };
    if resource.is_empty() {
        return;
    }
    let Some(kind) = tool_kind(tab) else {
        return;
    };
    if let Ok(files) = desktop.tool_resource_files(kind, &resource, &directory, 0) {
        apply_tool_files(shared, tab, &resource, readonly, &directory, files, false);
    }
}

fn open_tool_file(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, path: &str) {
    let (tab, resource, readonly) = match shared.lock() {
        Ok(state) => (
            state.tools.browse_tab,
            state.tools.browse_resource.to_string(),
            state.tools.browse_readonly,
        ),
        Err(_) => return,
    };
    let Some(kind) = tool_kind(tab) else {
        return;
    };
    match desktop.read_tool_resource(kind, &resource, path) {
        Ok(content) => {
            if let Ok(mut state) = shared.lock() {
                state.tool_file = Some(ToolFileView {
                    path: path.to_string(),
                    content,
                    readonly,
                    error: String::new(),
                });
                state.tool_file_rev = state.tool_file_rev.wrapping_add(1);
                state.touch();
            }
        }
        Err(error) => notify(shared, format!("无法打开文件：{error}")),
    }
}

fn save_tool_file(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, path: &str, content: &str) {
    let (tab, resource, readonly, editable) = match shared.lock() {
        Ok(state) => (
            state.tools.browse_tab,
            state.tools.browse_resource.to_string(),
            state.tools.browse_readonly,
            state.tools.browse_editable,
        ),
        Err(_) => return,
    };
    if readonly {
        notify(shared, "全局技能只读");
        return;
    }
    if !editable {
        notify(shared, "该知识库类型不支持文本文件编辑");
        return;
    }
    let Some(kind) = tool_kind(tab) else {
        return;
    };
    match desktop.save_tool_resource(kind, &resource, path, content, false) {
        Ok(()) => {
            if let Ok(mut state) = shared.lock() {
                if let Some(file) = state.tool_file.as_mut() {
                    file.content = content.to_string();
                    file.error.clear();
                }
                state.tool_file_rev = state.tool_file_rev.wrapping_add(1);
                state.touch();
            }
            reload_tool_files(desktop, shared);
            notify(shared, "文件已保存");
        }
        Err(error) => {
            let message = format!("保存失败：{error}");
            if let Ok(mut state) = shared.lock() {
                if let Some(file) = state.tool_file.as_mut() {
                    file.error = message.clone();
                }
                state.tool_file_rev = state.tool_file_rev.wrapping_add(1);
                state.touch();
            }
            notify(shared, message);
        }
    }
}

fn close_tool_file(shared: &Arc<Mutex<Shared>>) {
    if let Ok(mut state) = shared.lock() {
        state.tool_file = None;
        state.tool_file_rev = state.tool_file_rev.wrapping_add(1);
        state.touch();
    }
}

fn create_tool_file(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, name: &str) {
    let name = name.trim();
    if name.is_empty() {
        notify(shared, "请输入文件名");
        return;
    }
    let (tab, resource, directory, readonly, editable) = match shared.lock() {
        Ok(state) => (
            state.tools.browse_tab,
            state.tools.browse_resource.to_string(),
            state.tools.directory.to_string(),
            state.tools.browse_readonly,
            state.tools.browse_editable,
        ),
        Err(_) => return,
    };
    if readonly {
        notify(shared, "全局技能只读");
        return;
    }
    if !editable {
        notify(shared, "该知识库类型不支持文本文件编辑");
        return;
    }
    let Some(kind) = tool_kind(tab) else {
        return;
    };
    let target = join_tool_path(&directory, name);
    match desktop.save_tool_resource(kind, &resource, &target, "", true) {
        Ok(()) => {
            reload_tool_files(desktop, shared);
            notify(shared, "文件已创建");
        }
        Err(error) => notify(shared, format!("无法创建文件：{error}")),
    }
}

fn upload_tool_files(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, files: &[String]) {
    let (tab, resource, directory, readonly, editable) = match shared.lock() {
        Ok(state) => (
            state.tools.browse_tab,
            state.tools.browse_resource.to_string(),
            state.tools.directory.to_string(),
            state.tools.browse_readonly,
            state.tools.browse_editable,
        ),
        Err(_) => return,
    };
    if readonly {
        notify(shared, "全局技能只读");
        return;
    }
    if !editable {
        notify(shared, "该知识库类型不支持文本文件编辑");
        return;
    }
    let Some(kind) = tool_kind(tab) else {
        return;
    };
    let mut saved = 0;
    let mut skipped = 0;
    for path in files {
        let source = std::path::Path::new(path);
        let size = std::fs::metadata(source)
            .map(|meta| meta.len())
            .unwrap_or(0);
        let Some(name) = source.file_name().and_then(|name| name.to_str()) else {
            skipped += 1;
            continue;
        };
        if size > 2 * 1024 * 1024 {
            skipped += 1;
            continue;
        }
        let Ok(text) = std::fs::read_to_string(source) else {
            skipped += 1;
            continue;
        };
        let target = join_tool_path(&directory, name);
        if desktop
            .save_tool_resource(kind, &resource, &target, &text, true)
            .is_ok()
        {
            saved += 1;
        } else {
            skipped += 1;
        }
    }
    reload_tool_files(desktop, shared);
    notify(
        shared,
        if skipped == 0 {
            format!("已上传 {saved} 个文件")
        } else {
            format!("已上传 {saved} 个文件，跳过 {skipped} 个（非文本或过大）")
        },
    );
}

fn delete_tool_resource(
    desktop: &NativeDesktop,
    shared: &Arc<Mutex<Shared>>,
    tab: i32,
    name: &str,
) {
    let Some(kind) = tool_kind(tab) else {
        return;
    };
    match desktop.delete_tool_resource(kind, name) {
        Ok(()) => {
            if let Ok(mut state) = shared.lock() {
                state.tool_file = None;
                state.tool_file_rev = state.tool_file_rev.wrapping_add(1);
            }
            refresh_tools(desktop, shared);
            notify(shared, "已删除");
        }
        Err(error) => notify(shared, format!("删除失败：{error}")),
    }
}

fn export_skill(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, name: &str) {
    let target = std::env::temp_dir().join(format!("{name}.zip"));
    let target_text = target.to_string_lossy().to_string();
    match desktop.export_tool_skill(name, &target_text) {
        Ok(()) => {
            #[cfg(target_os = "android")]
            {
                let status =
                    crate::android_host::save_file_to_phone(&target_text, &format!("{name}.zip"));
                if let Some(reason) = status.strip_prefix("failed:") {
                    notify(shared, format!("导出失败：{reason}"));
                } else {
                    notify(shared, "正在导出技能…");
                }
            }
            #[cfg(not(target_os = "android"))]
            notify(shared, format!("技能已导出到 {}", target.display()));
        }
        Err(error) => notify(shared, format!("导出技能失败：{error}")),
    }
}

fn open_tool_editor(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, kind: i32, index: i32) {
    let manager = match desktop.tool_manager() {
        Ok(manager) => manager,
        Err(error) => {
            notify(shared, format!("无法读取工具配置：{error}"));
            return;
        }
    };
    let (mcp, kb, is_new) = match kind {
        1 => {
            let config = if index >= 0 {
                manager.server_configs.get(index as usize)
            } else {
                None
            };
            if index >= 0 && config.is_none() {
                return;
            }
            let mcp = config
                .map(|config| MobileMcpDraft {
                    previous: config.name.as_str().into(),
                    name: config.name.as_str().into(),
                    display_name: config.display_name.as_str().into(),
                    endpoint: config.endpoint.as_str().into(),
                    transport: {
                        let transport = if config.transport.trim().is_empty() {
                            "auto"
                        } else {
                            config.transport.as_str()
                        };
                        transport.into()
                    },
                    description: config.description.as_str().into(),
                    headers: config.headers.as_str().into(),
                })
                .unwrap_or_else(|| MobileMcpDraft {
                    transport: "auto".into(),
                    ..MobileMcpDraft::default()
                });
            (mcp, MobileKnowledgeDraft::default(), index < 0)
        }
        2 => {
            let config = if index >= 0 {
                manager.base_configs.get(index as usize)
            } else {
                None
            };
            if index >= 0 && config.is_none() {
                return;
            }
            let kb = config
                .map(|config| MobileKnowledgeDraft {
                    previous: config.name.as_str().into(),
                    name: config.name.as_str().into(),
                    description: config.description.as_str().into(),
                    base_type: config.base_type.as_str().into(),
                    embedding_model: config.embedding_model.as_str().into(),
                    chunk_size: config.chunk_size.as_str().into(),
                    chunk_overlap: config.chunk_overlap.as_str().into(),
                    dataset_id: config.ragflow_dataset_id.as_str().into(),
                })
                .unwrap_or_else(|| MobileKnowledgeDraft {
                    base_type: "vector".into(),
                    ..MobileKnowledgeDraft::default()
                });
            (MobileMcpDraft::default(), kb, index < 0)
        }
        _ => return,
    };
    if let Ok(mut state) = shared.lock() {
        state.tool_editor = Some(ToolEditorView {
            kind,
            is_new,
            mcp,
            kb,
            error: String::new(),
        });
        state.tool_editor_rev = state.tool_editor_rev.wrapping_add(1);
        state.touch();
    }
}

fn close_tool_editor(shared: &Arc<Mutex<Shared>>) {
    if let Ok(mut state) = shared.lock() {
        state.tool_editor = None;
        state.tool_editor_rev = state.tool_editor_rev.wrapping_add(1);
        state.touch();
    }
}

fn save_tool_editor(
    desktop: &NativeDesktop,
    shared: &Arc<Mutex<Shared>>,
    kind: i32,
    mcp: MobileMcpDraft,
    kb: MobileKnowledgeDraft,
) {
    let result = match kind {
        1 => desktop.save_mcp_server(&NativeMcpServerDraft {
            previous: mcp.previous.to_string(),
            name: mcp.name.to_string(),
            display_name: mcp.display_name.to_string(),
            endpoint: mcp.endpoint.to_string(),
            transport: mcp.transport.to_string(),
            description: mcp.description.to_string(),
            headers: mcp.headers.to_string(),
        }),
        2 => desktop.save_knowledge_base(&NativeKnowledgeDraft {
            previous: kb.previous.to_string(),
            name: kb.name.to_string(),
            description: kb.description.to_string(),
            base_type: kb.base_type.to_string(),
            embedding_model: kb.embedding_model.to_string(),
            chunk_size: kb.chunk_size.to_string(),
            chunk_overlap: kb.chunk_overlap.to_string(),
            ragflow_dataset_id: kb.dataset_id.to_string(),
        }),
        _ => return,
    };
    match result {
        Ok(()) => {
            if let Ok(mut state) = shared.lock() {
                state.tool_editor = None;
                state.tool_editor_rev = state.tool_editor_rev.wrapping_add(1);
                state.touch();
            }
            refresh_tools(desktop, shared);
            notify(
                shared,
                if kind == 1 {
                    "MCP 服务器已保存"
                } else {
                    "知识库已保存"
                },
            );
        }
        Err(error) => {
            let message = format!("保存失败：{error}");
            if let Ok(mut state) = shared.lock() {
                if let Some(editor) = state.tool_editor.as_mut() {
                    editor.error = message.clone();
                }
                state.tool_editor_rev = state.tool_editor_rev.wrapping_add(1);
                state.touch();
            }
            notify(shared, message);
        }
    }
}

// ---- built-in agent ---------------------------------------------------

fn refresh_agent(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>) {
    let agent = match desktop.default_agent() {
        Ok(agent) => agent,
        Err(error) => {
            notify(shared, format!("无法读取智能体设置：{error}"));
            return;
        }
    };
    let catalog = desktop.list_tools().unwrap_or_default();
    // A fresh load always starts unfiltered; the tick pushes the empty search
    // back so the field and the list never disagree.
    let query = String::new();
    let groups = agent_groups(&catalog, &agent.tool_names, &query, ui_zh(shared));
    let preset_questions = dedup_text(agent.preset_questions.clone(), 12);
    if let Ok(mut state) = shared.lock() {
        let seed = state.agent.seed.wrapping_add(1);
        state.agent = AgentView {
            name: agent.name.clone(),
            description: agent.description.clone(),
            system_prompt: agent.system_prompt.clone(),
            tool_names: agent.tool_names.clone(),
            preset_questions: preset_questions.clone(),
            approval_mode: normalize_approval_mode(&agent.approval_mode).to_string(),
            groups,
            tool_count: agent.tool_names.len() as i32,
            search: query,
            seed,
        };
        state.agent_catalog = catalog;
        state.preset_questions = preset_questions;
        state.preset_rev = state.preset_rev.wrapping_add(1);
        state.agent_rev = state.agent_rev.wrapping_add(1);
        state.touch();
    }
    set_greeting(shared, &agent.description);
}

/// 首屏欢迎语与桌面版同源：内置智能体的问候语。只读一条配置，启动时就能
/// 拿到，不必等用户打开设置页把它读进来。
fn refresh_greeting(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>) {
    let Ok(agent) = desktop.default_agent() else {
        return;
    };
    set_greeting(shared, &agent.description);
}

/// 欢迎语只在真正变了的时候推进修订号，避免每帧把同一句话推回界面。
fn set_greeting(shared: &Arc<Mutex<Shared>>, description: &str) {
    let greeting = description.trim().to_string();
    if let Ok(mut state) = shared.lock() {
        if state.greeting == greeting {
            return;
        }
        state.greeting = greeting;
        state.greeting_rev = state.greeting_rev.wrapping_add(1);
        state.touch();
    }
}

fn search_agent_tools(shared: &Arc<Mutex<Shared>>, query: &str) {
    let (catalog, tool_names) = match shared.lock() {
        Ok(state) => (state.agent_catalog.clone(), state.agent.tool_names.clone()),
        Err(_) => return,
    };
    let zh = shared
        .lock()
        .map(|state| !state.settings.language.starts_with("en"))
        .unwrap_or(true);
    let groups = agent_groups(&catalog, &tool_names, query, zh);
    if let Ok(mut state) = shared.lock() {
        state.agent.search = query.to_string();
        state.agent.groups = groups;
        state.agent_rev = state.agent_rev.wrapping_add(1);
        state.touch();
    }
}

/// Persist the fields the phone can edit and project the stored record back.
///
/// `approval_mode` is `None` for every edit that does not touch 权限审批, so
/// toggling a tool or a preset question never silently resets the mode.
fn persist_agent(
    desktop: &NativeDesktop,
    shared: &Arc<Mutex<Shared>>,
    description: String,
    system_prompt: String,
    tool_names: Vec<String>,
    preset_questions: Vec<String>,
    approval_mode: Option<String>,
    note: &str,
) {
    let current = match desktop.default_agent() {
        Ok(agent) => agent,
        Err(error) => {
            notify(shared, format!("无法读取智能体设置：{error}"));
            return;
        }
    };
    let icon = {
        let payload = current.icon_config.to_payload();
        if payload.trim().is_empty() {
            None
        } else {
            Some(payload)
        }
    };
    let edit = AgentSettingsEdit {
        name: current.name.clone(),
        description: description.trim().to_string(),
        system_prompt,
        model_name: current.model.clone(),
        icon_name: current.icon_name.clone(),
        icon_color: current.icon_color.clone(),
        icon,
        tool_names: dedup_text(tool_names, usize::MAX),
        preset_questions: dedup_text(preset_questions, 12),
        approval_mode: approval_mode
            .as_deref()
            .map(normalize_approval_mode)
            .unwrap_or_else(|| normalize_approval_mode(&current.approval_mode))
            .to_string(),
        preview_skill: current.preview_skill,
        silent: current.silent,
        prefer_mother: current.prefer_mother,
    };
    match desktop.update_agent_settings(DEFAULT_AGENT_ID, edit) {
        Ok(updated) => {
            let catalog = desktop.list_tools().unwrap_or_default();
            let preset_questions = dedup_text(updated.preset_questions.clone(), 12);
            if let Ok(mut state) = shared.lock() {
                let query = state.agent.search.clone();
                let seed = state.agent.seed;
                let zh = !state.settings.language.starts_with("en");
                let groups = agent_groups(&catalog, &updated.tool_names, &query, zh);
                state.agent = AgentView {
                    name: updated.name.clone(),
                    description: updated.description.clone(),
                    system_prompt: updated.system_prompt.clone(),
                    tool_names: updated.tool_names.clone(),
                    preset_questions: preset_questions.clone(),
                    approval_mode: normalize_approval_mode(&updated.approval_mode).to_string(),
                    groups,
                    tool_count: updated.tool_names.len() as i32,
                    search: query,
                    seed,
                };
                state.agent_catalog = catalog;
                state.preset_questions = preset_questions;
                state.preset_rev = state.preset_rev.wrapping_add(1);
                state.agent_rev = state.agent_rev.wrapping_add(1);
                state.notify(note);
                state.touch();
            }
            // 问候语就是这段描述：编辑保存后，首屏那句话要跟着变。
            set_greeting(shared, &updated.description);
        }
        Err(error) => notify(shared, format!("保存智能体设置失败：{error}")),
    }
}

/// `suggest` / `auto_edit` / `full_auto`; anything else falls back to full auto,
/// which is the runtime's own default. Named after the stored `approval_mode` so
/// the phone and 桌面版 read the same three values.
fn normalize_approval_mode(raw: &str) -> &'static str {
    match raw.trim() {
        "suggest" => "suggest",
        "auto_edit" => "auto_edit",
        _ => "full_auto",
    }
}

/// Toast text for a freshly chosen mode; the labels mirror `I18n.ag_permission_*`.
fn approval_mode_note(mode: &str) -> &'static str {
    match mode {
        "suggest" => "权限审批：先征询再动手",
        "auto_edit" => "权限审批：修改自动放行",
        _ => "权限审批：完全自动",
    }
}

/// Save 权限审批 for the default agent. The runtime gate re-reads the stored
/// mode on every turn, so this is the only place the phone has to write.
fn set_agent_approval_mode(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, mode: &str) {
    let mode = normalize_approval_mode(mode);
    let Some((description, system_prompt, tools, questions, stored)) =
        shared.lock().ok().map(|state| {
            (
                state.agent.description.clone(),
                state.agent.system_prompt.clone(),
                state.agent.tool_names.clone(),
                state.agent.preset_questions.clone(),
                state.agent.approval_mode.clone(),
            )
        })
    else {
        return;
    };
    if stored == mode {
        return;
    }
    persist_agent(
        desktop,
        shared,
        description,
        system_prompt,
        tools,
        questions,
        Some(mode.to_string()),
        approval_mode_note(mode),
    );
}

// ---- cron jobs --------------------------------------------------------

/// RFC3339 or raw stored time rendered as local "YYYY-MM-DD HH:MM".
fn format_local_at(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        return parsed
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M")
            .to_string();
    }
    trimmed.to_string()
}

/// Cron run timestamps arrive as RFC3339 with the server offset; render them
/// in the phone's local zone like the rest of the settings surfaces.
fn cron_run_time(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        return parsed
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M")
            .to_string();
    }
    trimmed.to_string()
}

fn format_memory_time(updated_at: f64) -> String {
    chrono::DateTime::from_timestamp(updated_at as i64, 0)
        .map(|value| {
            value
                .with_timezone(&chrono::Local)
                .format("%Y/%m/%d %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

/// CronRecord.schedule is the raw backend summary (RFC3339 for one-shot
/// jobs); the phone renders the same facts as terse local text.
fn cron_schedule_text(job: &wunder_desktop::CronRecord) -> String {
    match job.schedule_kind.as_str() {
        "every" => {
            let seconds = job.every_s.max(0);
            if seconds >= 86_400 && seconds % 86_400 == 0 {
                format!("每 {} 天", seconds / 86_400)
            } else if seconds >= 3_600 && seconds % 3_600 == 0 {
                format!("每 {} 小时", seconds / 3_600)
            } else if seconds >= 60 && seconds % 60 == 0 {
                format!("每 {} 分钟", seconds / 60)
            } else {
                format!("每 {seconds} 秒")
            }
        }
        "cron" => {
            let expression = job.cron_expr.trim();
            let timezone = job.timezone.trim();
            if timezone.is_empty() {
                format!("Cron {expression}")
            } else {
                format!("Cron {expression} · {timezone}")
            }
        }
        _ => {
            let at = format_local_at(&job.schedule_at);
            if at.is_empty() {
                "定时一次".to_string()
            } else {
                format!("定时一次 {at}")
            }
        }
    }
}

/// `next_run` is formatted in UTC by the native façade; show it in the
/// phone's local zone like every other timestamp in settings.
fn cron_next_run_text(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "未计划" || trimmed == "未知" {
        return String::new();
    }
    if let Ok(parsed) = chrono::NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M") {
        return parsed
            .and_utc()
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M")
            .to_string();
    }
    trimmed.to_string()
}

fn refresh_cron(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>) {
    match desktop.list_cron_jobs() {
        Ok(jobs) => {
            let jobs = jobs
                .into_iter()
                .map(|job| {
                    let schedule = cron_schedule_text(&job);
                    let next_run = cron_next_run_text(&job.next_run);
                    MobileCronJob {
                        id: job.id.into(),
                        name: job.name.into(),
                        enabled: job.enabled,
                        schedule: schedule.into(),
                        next_run: next_run.into(),
                        workspace_name: job.workspace_name.into(),
                        message: job.message.into(),
                        last_status: job.last_status.into(),
                        last_error: job.last_error.into(),
                    }
                })
                .collect::<Vec<_>>();
            let workspaces = desktop
                .list_workspaces()
                .unwrap_or_default()
                .into_iter()
                .map(|workspace| CronWorkspaceRef {
                    id: workspace.workspace_id.into(),
                    name: workspace.name.into(),
                })
                .collect::<Vec<_>>();
            if let Ok(mut state) = shared.lock() {
                state.cron.jobs = jobs;
                state.cron.workspaces = workspaces;
                state.cron.loading = false;
                state.cron.error.clear();
                state.cron_rev = state.cron_rev.wrapping_add(1);
                state.touch();
            }
        }
        Err(error) => {
            if let Ok(mut state) = shared.lock() {
                state.cron.loading = false;
                state.cron.error = format!("无法读取定时任务：{error}");
                state.cron_rev = state.cron_rev.wrapping_add(1);
                state.touch();
            }
        }
    }
}

fn set_cron_editor_error(shared: &Arc<Mutex<Shared>>, message: String) {
    if let Ok(mut state) = shared.lock() {
        if let Some(editor) = state.cron_editor.as_mut() {
            editor.error = message;
            editor.saving = false;
        }
        state.cron_editor_rev = state.cron_editor_rev.wrapping_add(1);
        state.touch();
    }
}

fn open_cron_editor(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, id: Option<&str>) {
    let workspaces = match desktop.list_workspaces() {
        Ok(workspaces) => workspaces,
        Err(error) => {
            notify(shared, format!("无法读取工作区列表：{error}"));
            return;
        }
    };
    let current_workspace = shared
        .lock()
        .map(|state| state.workspace_id.clone())
        .unwrap_or_default();
    let default_workspace = workspaces
        .iter()
        .find(|workspace| workspace.workspace_id == current_workspace)
        .or_else(|| workspaces.first())
        .map(|workspace| workspace.name.clone())
        .unwrap_or_default();
    let (draft, is_new) = match id {
        Some(id) if !id.trim().is_empty() => match desktop.get_cron_job(id) {
            Ok(job) => {
                let (every_text, interval_unit) =
                    if job.every_s >= 86400 && job.every_s % 86400 == 0 {
                        ((job.every_s / 86400).to_string(), "day")
                    } else if job.every_s >= 3600 && job.every_s % 3600 == 0 {
                        ((job.every_s / 3600).to_string(), "hour")
                    } else if job.every_s > 0 && job.every_s % 60 == 0 {
                        ((job.every_s / 60).to_string(), "minute")
                    } else if job.every_s > 0 {
                        (job.every_s.to_string(), "second")
                    } else {
                        ("5".to_string(), "minute")
                    };
                (
                    MobileCronDraft {
                        id: job.id.clone().into(),
                        name: job.name.clone().into(),
                        schedule_kind: job.schedule_kind.clone().into(),
                        schedule_at: format_local_at(&job.schedule_at).into(),
                        every: every_text.into(),
                        interval_unit: interval_unit.into(),
                        cron_expr: job.cron_expr.clone().into(),
                        timezone: job.timezone.clone().into(),
                        message: job.message.clone().into(),
                        workspace_name: if job.workspace_name.trim().is_empty() {
                            default_workspace.as_str().into()
                        } else {
                            job.workspace_name.as_str().into()
                        },
                        delete_after: job.delete_after_run,
                        enabled: job.enabled,
                    },
                    false,
                )
            }
            Err(error) => {
                notify(shared, format!("无法读取定时任务：{error}"));
                return;
            }
        },
        _ => (
            MobileCronDraft {
                schedule_kind: "at".into(),
                schedule_at: (chrono::Local::now() + chrono::Duration::minutes(5))
                    .format("%Y-%m-%d %H:%M")
                    .to_string()
                    .into(),
                every: "5".into(),
                interval_unit: "minute".into(),
                workspace_name: default_workspace.as_str().into(),
                enabled: true,
                ..MobileCronDraft::default()
            },
            true,
        ),
    };
    if let Ok(mut state) = shared.lock() {
        state.cron.workspaces = workspaces
            .into_iter()
            .map(|workspace| CronWorkspaceRef {
                id: workspace.workspace_id.into(),
                name: workspace.name.into(),
            })
            .collect();
        state.cron_editor = Some(CronEditorView {
            is_new,
            draft,
            error: String::new(),
            saving: false,
        });
        state.cron_editor_rev = state.cron_editor_rev.wrapping_add(1);
        state.touch();
    }
}

fn close_cron_editor(shared: &Arc<Mutex<Shared>>) {
    if let Ok(mut state) = shared.lock() {
        state.cron_editor = None;
        state.cron_editor_rev = state.cron_editor_rev.wrapping_add(1);
        state.touch();
    }
}

fn save_cron(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, draft: MobileCronDraft) {
    let message = draft.message.trim().to_string();
    if message.is_empty() {
        set_cron_editor_error(shared, "执行消息不能为空".into());
        return;
    }
    let name = {
        let trimmed = draft.name.trim();
        if trimmed.is_empty() {
            message.chars().take(40).collect::<String>()
        } else {
            trimmed.to_string()
        }
    };
    let interval_unit = draft.interval_unit.as_str();
    let unit_seconds = match interval_unit {
        "hour" => 3600,
        "day" => 86400,
        "second" => 1,
        _ => 60,
    };
    let every_s = draft
        .every
        .trim()
        .parse::<i64>()
        .unwrap_or(0)
        .checked_mul(unit_seconds)
        .unwrap_or(0);
    let schedule_kind = draft.schedule_kind.to_string();
    if schedule_kind == "every" && !(1..=86_400).contains(&every_s) {
        set_cron_editor_error(shared, "重复周期必须为正整数，且不超过 1 天".into());
        return;
    }
    let cron_expr = draft.cron_expr.trim().to_string();
    if schedule_kind == "cron" && cron_expr.is_empty() {
        set_cron_editor_error(shared, "Cron 表达式不能为空".into());
        return;
    }
    let workspace_id = shared
        .lock()
        .ok()
        .and_then(|state| {
            state
                .cron
                .workspaces
                .iter()
                .find(|workspace| workspace.name == draft.workspace_name.as_str())
                .map(|workspace| workspace.id.to_string())
        })
        .unwrap_or_default();
    if workspace_id.is_empty() {
        set_cron_editor_error(shared, "请选择工作区".into());
        return;
    }
    let edit = NativeCronJobEdit {
        job_id: draft.id.trim().to_string(),
        name,
        schedule_kind,
        schedule_at: draft.schedule_at.trim().to_string(),
        every_s,
        cron_expr,
        timezone: draft.timezone.trim().to_string(),
        message,
        workspace_id,
        delete_after_run: draft.delete_after,
        enabled: draft.enabled,
    };
    match desktop.save_cron_job(&edit) {
        Ok(job) => {
            if let Ok(mut state) = shared.lock() {
                state.cron_editor = None;
                state.cron_editor_rev = state.cron_editor_rev.wrapping_add(1);
                state.touch();
            }
            refresh_cron(desktop, shared);
            notify(shared, format!("定时任务「{}」已保存", job.name));
        }
        Err(error) => set_cron_editor_error(shared, format!("保存失败：{error}")),
    }
}

fn open_cron_runs(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, id: &str) {
    let title = shared
        .lock()
        .ok()
        .and_then(|state| {
            state
                .cron
                .jobs
                .iter()
                .find(|job| job.id == id)
                .map(|job| job.name.to_string())
        })
        .unwrap_or_else(|| id.to_string());
    if let Ok(mut state) = shared.lock() {
        state.cron_runs = CronRunsView {
            open: true,
            loading: true,
            title,
            runs: Vec::new(),
            error: String::new(),
        };
        state.cron_runs_rev = state.cron_runs_rev.wrapping_add(1);
        state.touch();
    }
    match desktop.list_cron_job_runs(id) {
        Ok(runs) => {
            let runs = runs
                .into_iter()
                .map(|run| MobileCronRun {
                    status: run.status.into(),
                    trigger: run.trigger.into(),
                    summary: truncate_chars(run.summary, 160).into(),
                    error: truncate_chars(run.error, 160).into(),
                    duration: format_duration(run.duration_ms as f64 / 1000.0).into(),
                    created_at: cron_run_time(&run.created_at).into(),
                })
                .collect();
            if let Ok(mut state) = shared.lock() {
                state.cron_runs.loading = false;
                state.cron_runs.runs = runs;
                state.cron_runs_rev = state.cron_runs_rev.wrapping_add(1);
                state.touch();
            }
        }
        Err(error) => {
            if let Ok(mut state) = shared.lock() {
                state.cron_runs.loading = false;
                state.cron_runs.error = format!("无法读取运行记录：{error}");
                state.cron_runs_rev = state.cron_runs_rev.wrapping_add(1);
                state.touch();
            }
        }
    }
}

fn close_cron_runs(shared: &Arc<Mutex<Shared>>) {
    if let Ok(mut state) = shared.lock() {
        state.cron_runs = CronRunsView::default();
        state.cron_runs_rev = state.cron_runs_rev.wrapping_add(1);
        state.touch();
    }
}

// ---- memory fragments -------------------------------------------------

fn refresh_memory(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, reset_filters: bool) {
    let (query, category, all) = if reset_filters {
        if let Ok(mut state) = shared.lock() {
            state.memory.query.clear();
            state.memory.category = "全部标签".into();
            state.memory.seed = state.memory.seed.wrapping_add(1);
        }
        (String::new(), "全部标签".to_string(), true)
    } else {
        shared
            .lock()
            .map(|state| {
                (
                    state.memory.query.clone(),
                    state.memory.category.clone(),
                    state.memory.category == "全部标签",
                )
            })
            .unwrap_or((String::new(), "全部标签".to_string(), true))
    };
    let filter_category = if all { "" } else { category.as_str() };
    match desktop.expert_memories(DEFAULT_AGENT_ID, &query, filter_category) {
        Ok(rows) => {
            let mut categories = vec!["全部标签".to_string()];
            if all {
                for row in &rows {
                    if !row.category.is_empty()
                        && !categories.iter().any(|item| item == &row.category)
                    {
                        categories.push(row.category.clone());
                    }
                }
            }
            let memories = rows
                .into_iter()
                .map(|row| MobileMemory {
                    id: row.id.into(),
                    title: row.title.into(),
                    content: row.content.into(),
                    category: row.category.into(),
                    source: if row.source == "manual" {
                        "手动写入".into()
                    } else {
                        "模型写入".into()
                    },
                    time: format_memory_time(row.updated_at).into(),
                })
                .collect::<Vec<_>>();
            if let Ok(mut state) = shared.lock() {
                state.memory.memories = memories;
                if all {
                    state.memory.categories = categories;
                }
                state.memory.loading = false;
                state.memory.error.clear();
                state.memory_rev = state.memory_rev.wrapping_add(1);
                state.touch();
            }
        }
        Err(error) => {
            if let Ok(mut state) = shared.lock() {
                state.memory.loading = false;
                state.memory.error = format!("无法读取记忆碎片：{error}");
                state.memory_rev = state.memory_rev.wrapping_add(1);
                state.touch();
            }
        }
    }
}

/// Local runtime usage for the account page, mirroring 桌面版's three tiles
/// (runtime / consumed tokens / quota used). Reads the same engine summary the
/// desktop expert page uses; independent of cloud sign-in.
fn refresh_usage(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>) {
    let Ok(value) = desktop.expert_runtime(DEFAULT_AGENT_ID, None) else {
        return;
    };
    let summary = &value["data"]["summary"];
    let seconds = summary["runtime_seconds"].as_f64().unwrap_or(0.0) as u64;
    let duration = format!("{}h {}m", seconds / 3600, seconds % 3600 / 60);
    let tokens = compact_usage(summary["consumed_tokens"].as_f64().unwrap_or(0.0));
    let quota = compact_usage(summary["quota_consumed"].as_f64().unwrap_or(0.0));
    if let Ok(mut state) = shared.lock() {
        state.usage_duration = duration;
        state.usage_tokens = tokens;
        state.usage_quota = quota;
        state.usage_rev = state.usage_rev.wrapping_add(1);
        state.touch();
    }
}

fn compact_usage(value: f64) -> String {
    if value >= 1_000_000.0 {
        format!("{:.2}M", value / 1_000_000.0)
    } else if value >= 1_000.0 {
        format!("{:.1}K", value / 1_000.0)
    } else {
        format!("{value:.0}")
    }
}

fn open_memory_editor(shared: &Arc<Mutex<Shared>>, index: i32) {
    let row = if index >= 0 {
        shared
            .lock()
            .ok()
            .and_then(|state| state.memory.memories.get(index as usize).cloned())
    } else {
        None
    };
    let (draft, is_new) = match row {
        Some(memory) => {
            let category = if memory.category.trim().is_empty() {
                "session_summary".into()
            } else {
                memory.category
            };
            (
                MobileMemoryDraft {
                    id: memory.id,
                    title: memory.title,
                    content: memory.content,
                    category,
                },
                false,
            )
        }
        None if index < 0 => (
            MobileMemoryDraft {
                category: "session_summary".into(),
                ..MobileMemoryDraft::default()
            },
            true,
        ),
        None => return,
    };
    if let Ok(mut state) = shared.lock() {
        state.memory_editor = Some(MemoryEditorView {
            is_new,
            draft,
            error: String::new(),
            saving: false,
        });
        state.memory_editor_rev = state.memory_editor_rev.wrapping_add(1);
        state.touch();
    }
}

fn close_memory_editor(shared: &Arc<Mutex<Shared>>) {
    if let Ok(mut state) = shared.lock() {
        state.memory_editor = None;
        state.memory_editor_rev = state.memory_editor_rev.wrapping_add(1);
        state.touch();
    }
}

fn save_memory(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, draft: MobileMemoryDraft) {
    let title = draft.title.trim().to_string();
    let content = draft.content.trim().to_string();
    if title.is_empty() || content.is_empty() {
        if let Ok(mut state) = shared.lock() {
            if let Some(editor) = state.memory_editor.as_mut() {
                editor.error = "标题和内容不能为空".into();
            }
            state.memory_editor_rev = state.memory_editor_rev.wrapping_add(1);
            state.touch();
        }
        return;
    }
    let category = draft.category.trim().to_string();
    match desktop.save_expert_memory(
        DEFAULT_AGENT_ID,
        draft.id.trim(),
        &title,
        &content,
        &category,
    ) {
        Ok(()) => {
            if let Ok(mut state) = shared.lock() {
                state.memory_editor = None;
                state.memory_editor_rev = state.memory_editor_rev.wrapping_add(1);
                state.touch();
            }
            refresh_memory(desktop, shared, false);
            notify(shared, "记忆碎片已保存");
        }
        Err(error) => {
            if let Ok(mut state) = shared.lock() {
                if let Some(editor) = state.memory_editor.as_mut() {
                    editor.error = format!("保存失败：{error}");
                }
                state.memory_editor_rev = state.memory_editor_rev.wrapping_add(1);
                state.touch();
            }
        }
    }
}

fn delete_memory(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, id: &str) {
    match desktop.delete_expert_memory(DEFAULT_AGENT_ID, id) {
        Ok(()) => {
            if let Ok(mut state) = shared.lock() {
                state.memory_editor = None;
                state.memory_editor_rev = state.memory_editor_rev.wrapping_add(1);
                state.touch();
            }
            refresh_memory(desktop, shared, false);
            notify(shared, "记忆碎片已删除");
        }
        Err(error) => {
            if let Ok(mut state) = shared.lock() {
                if let Some(editor) = state.memory_editor.as_mut() {
                    editor.error = format!("删除失败：{error}");
                }
                state.memory_editor_rev = state.memory_editor_rev.wrapping_add(1);
                state.touch();
            }
        }
    }
}

/// Read one directory of the workspace. The listing itself is bounded (200
/// entries per page) and cheap enough for the engine thread; uploads use the
/// same path so both entries land in the directory the user is looking at.
/// Project one durable workspace record onto the phone row. The catalogue is
/// bounded by the store's own workspace count (users create a handful), so the
/// full clone on the 33 ms tick stays cheap.
fn mobile_workspace(record: &wunder_desktop::NativeWorkspace, active: bool) -> MobileWorkspace {
    MobileWorkspace {
        id: record.workspace_id.as_str().into(),
        name: record.name.as_str().into(),
        icon: record.icon.as_str().into(),
        color: record.color.as_str().into(),
        root: record.root_path.as_str().into(),
        thread_count: record.thread_count.min(i32::MAX as i64) as i32,
        active,
    }
}

/// Reload the catalogue and keep the current selection when it still exists.
/// The opened thread's workspace wins over a stale selection the first time
/// this runs after startup.
fn refresh_workspaces(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>) -> anyhow::Result<()> {
    let list = desktop.list_workspaces()?;
    // The system DocumentsProvider is read-only and mirrors this catalogue;
    // push it before the UI lock so Binder readers never wait on the engine.
    #[cfg(target_os = "android")]
    crate::workspace_docs::publish(&list);
    let Ok(mut state) = shared.lock() else {
        return Ok(());
    };
    let preferred = if state.selected_workspace.trim().is_empty() {
        state.workspace_id.clone()
    } else {
        state.selected_workspace.clone()
    };
    let selected = list
        .iter()
        .find(|workspace| workspace.workspace_id == preferred)
        .or_else(|| list.first())
        .map(|workspace| workspace.workspace_id.clone())
        .unwrap_or_default();
    state.workspaces = list
        .iter()
        .map(|workspace| mobile_workspace(workspace, workspace.workspace_id == selected))
        .collect();
    state.selected_workspace = selected;
    if let Some(active) = state.workspaces.iter().find(|workspace| workspace.active) {
        state.workspace = active.name.to_string();
    }
    state.workspaces_rev = state.workspaces_rev.wrapping_add(1);
    state.touch();
    Ok(())
}

/// Make one workspace the target for new tasks and for 工作目录.
fn select_workspace(
    desktop: &NativeDesktop,
    shared: &Arc<Mutex<Shared>>,
    id: &str,
) -> anyhow::Result<()> {
    let list = desktop.list_workspaces()?;
    let cleaned = id.trim();
    let target = list
        .iter()
        .find(|workspace| workspace.workspace_id == cleaned)
        .ok_or_else(|| anyhow::anyhow!("工作区不存在"))?;
    let cards = list
        .iter()
        .map(|workspace| mobile_workspace(workspace, workspace.workspace_id == cleaned))
        .collect::<Vec<_>>();
    let Ok(mut state) = shared.lock() else {
        return Ok(());
    };
    state.workspaces = cards;
    state.selected_workspace = target.workspace_id.clone();
    // The composer chip follows the selected workspace, matching the desktop
    // shell; the thread subtitle keeps its own workspace.
    state.workspace = target.name.clone();
    state.workspaces_rev = state.workspaces_rev.wrapping_add(1);
    state.touch();
    Ok(())
}

/// Create a workspace folder under the app's managed workspace root and bind a
/// durable record to it. 安卓版 has no host folder chooser that proot could
/// reach, so the folder name is derived from the display name and kept unique.
fn managed_workspace_base(desktop: &NativeDesktop) -> anyhow::Result<std::path::PathBuf> {
    let settings = desktop.get_desktop_settings()?;
    Ok(std::path::PathBuf::from(settings.workspace_root)
        .join(desktop.user_id())
        .join("workspaces"))
}

fn managed_workspace_slug(name: &str, base: &std::path::Path) -> String {
    let mut cleaned = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            cleaned.push('-');
        } else {
            cleaned.push(ch);
        }
    }
    let cleaned = cleaned.trim().trim_matches('.').trim();
    let stem: String = if cleaned.is_empty() {
        "workspace".to_string()
    } else {
        cleaned.chars().take(40).collect()
    };
    let mut candidate = stem.clone();
    let mut suffix = 2;
    while base.join(&candidate).exists() {
        candidate = format!("{stem}-{suffix}");
        suffix += 1;
    }
    candidate
}

fn create_managed_workspace(
    desktop: &NativeDesktop,
    name: &str,
    icon: &str,
    color: &str,
    folder: &str,
) -> anyhow::Result<wunder_desktop::NativeWorkspace> {
    let name = name.trim();
    if name.is_empty() {
        anyhow::bail!("请输入工作区名称");
    }
    if name.chars().count() > 40 {
        anyhow::bail!("工作区名称不能超过 40 个字符");
    }
    if name.chars().any(char::is_control) {
        anyhow::bail!("工作区名称无效");
    }
    let chosen = folder.trim();
    // A picked folder is used as-is; an empty choice keeps the managed
    // app-private folder so quick creation still needs no storage access.
    let (root, managed) = if chosen.is_empty() {
        let base = managed_workspace_base(desktop)?;
        std::fs::create_dir_all(&base)?;
        (base.join(managed_workspace_slug(name, &base)), true)
    } else {
        (std::path::PathBuf::from(chosen), false)
    };
    if managed {
        std::fs::create_dir_all(&root)?;
    }
    match desktop.create_workspace(name, root.to_string_lossy().as_ref(), icon, color) {
        Ok(workspace) => Ok(workspace),
        Err(error) => {
            // Leave no orphan managed folder behind when the record write is
            // rejected. A user-picked folder is never removed.
            if managed {
                let _ = std::fs::remove_dir(&root);
            }
            Err(error)
        }
    }
}

fn create_workspace(
    desktop: &NativeDesktop,
    shared: &Arc<Mutex<Shared>>,
    name: &str,
    icon: &str,
    color: &str,
    folder: &str,
) -> Option<String> {
    match create_managed_workspace(desktop, name, icon, color, folder) {
        Ok(workspace) => {
            if let Err(error) = select_workspace(desktop, shared, &workspace.workspace_id) {
                log::warn!("select the new workspace failed: {error:#}");
            }
            notify(shared, format!("已创建工作区「{}」", workspace.name));
            Some(workspace.workspace_id)
        }
        Err(error) => {
            notify(shared, format!("无法创建工作区：{error}"));
            None
        }
    }
}

fn update_workspace(
    desktop: &NativeDesktop,
    shared: &Arc<Mutex<Shared>>,
    id: &str,
    name: &str,
    icon: &str,
    color: &str,
    folder: &str,
) {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 40 || name.chars().any(char::is_control) {
        notify(shared, "工作区名称无效");
        return;
    }
    let current = match desktop.get_workspace(id) {
        Ok(workspace) => workspace,
        Err(error) => {
            notify(shared, format!("无法读取工作区：{error}"));
            return;
        }
    };
    let chosen = folder.trim();
    let edit = WorkspaceEdit {
        workspace_id: current.workspace_id.clone(),
        name: name.to_string(),
        root_path: if chosen.is_empty() {
            current.root_path.clone()
        } else {
            chosen.to_string()
        },
        icon: icon.to_string(),
        color: color.to_string(),
    };
    match desktop.update_workspace(&edit) {
        Ok(_) => {
            if let Err(error) = refresh_workspaces(desktop, shared) {
                log::warn!("refresh workspace catalogue failed: {error:#}");
            }
            let active = shared
                .lock()
                .map(|state| state.session_id.clone())
                .unwrap_or_default();
            refresh_sessions(desktop, shared, Some(&active));
            notify(shared, "工作区已更新");
        }
        Err(error) => notify(shared, format!("无法更新工作区：{error}")),
    }
}

/// Delete a workspace binding. Threads are archived (the desktop dialog's
/// recommended default); its folder and files stay on disk. When the open
/// thread lived in the deleted workspace, the phone moves to the newest thread
/// of the next workspace or opens a fresh one there.
fn delete_workspace(
    desktop: &Arc<NativeDesktop>,
    shared: &Arc<Mutex<Shared>>,
    id: &str,
    generation: &Arc<AtomicU64>,
    watch_cancel: &mut Option<NativeThreadWatchCancel>,
) {
    let id = id.trim();
    if id.is_empty() {
        return;
    }
    let list = match desktop.list_workspaces() {
        Ok(list) => list,
        Err(error) => {
            notify(shared, format!("无法读取工作区：{error}"));
            return;
        }
    };
    if list.len() <= 1 {
        notify(shared, "至少保留一个工作区");
        return;
    }
    let name = list
        .iter()
        .find(|workspace| workspace.workspace_id == id)
        .map(|workspace| workspace.name.clone())
        .unwrap_or_default();
    let current_inside = shared
        .lock()
        .map(|state| state.workspace_id == id)
        .unwrap_or(false);
    match desktop.delete_workspace(id, false) {
        Ok(_) => {
            if let Err(error) = refresh_workspaces(desktop, shared) {
                log::warn!("refresh workspace catalogue failed: {error:#}");
            }
            if current_inside {
                let next_workspace = shared
                    .lock()
                    .map(|state| state.selected_workspace.clone())
                    .unwrap_or_default();
                let next_session = desktop
                    .list_sessions(Some(next_workspace.as_str()))
                    .ok()
                    .and_then(|sessions| sessions.first().map(|session| session.id.clone()));
                if let Some(session) = next_session {
                    let active = shared.lock().unwrap().session_id.clone();
                    refresh_sessions(desktop, shared, Some(&active));
                    if let Err(error) =
                        select_session(desktop, shared, &session, generation, watch_cancel)
                    {
                        notify(shared, format!("无法打开会话：{error}"));
                    }
                } else if let Err(error) = open_thread_in_workspace(
                    desktop,
                    shared,
                    generation,
                    watch_cancel,
                    Some(&next_workspace),
                ) {
                    notify(shared, format!("无法新建会话：{error}"));
                }
            } else {
                let active = shared.lock().unwrap().session_id.clone();
                refresh_sessions(desktop, shared, Some(&active));
            }
            notify(shared, format!("已删除工作区「{name}」"));
        }
        Err(error) => notify(shared, format!("无法删除工作区：{error}")),
    }
}

/// Open the workspace's untouched draft thread, or create a new thread when
/// there is none. Mirrors the desktop `new-thread` rule: selecting a workspace
/// and pressing new-task never stacks empty sessions.
fn open_thread_in_workspace(
    desktop: &Arc<NativeDesktop>,
    shared: &Arc<Mutex<Shared>>,
    generation: &Arc<AtomicU64>,
    watch_cancel: &mut Option<NativeThreadWatchCancel>,
    workspace: Option<&str>,
) -> anyhow::Result<()> {
    let workspace = match workspace.map(str::trim).filter(|id| !id.is_empty()) {
        Some(id) => {
            select_workspace(desktop, shared, id)?;
            id.to_string()
        }
        None => shared
            .lock()
            .map(|state| {
                if state.selected_workspace.trim().is_empty() {
                    state.workspace_id.clone()
                } else {
                    state.selected_workspace.clone()
                }
            })
            .unwrap_or_default(),
    };
    let workspace_arg = (!workspace.trim().is_empty()).then_some(workspace.as_str());
    let draft = desktop
        .list_sessions(workspace_arg)
        .ok()
        .and_then(|sessions| {
            sessions
                .into_iter()
                .find(|session| {
                    session.draft
                        && !matches!(
                            session.runtime_status.as_str(),
                            "running" | "queued" | "pending"
                        )
                })
                .map(|session| session.id)
        });
    let target = match draft {
        Some(id) => id,
        None => desktop.create_session(workspace_arg)?.id,
    };
    refresh_sessions(desktop, shared, Some(&target));
    select_session(desktop, shared, &target, generation, watch_cancel)
}

/// The browsing root for the phone's 工作目录. Prefer the workspace the user
/// selected (or the opened thread focuses); a thread is bound to one durable
/// workspace record, so its root is the fallback when the selection is stale.
fn active_workspace_root(
    desktop: &NativeDesktop,
    shared: &Arc<Mutex<Shared>>,
) -> Result<String, String> {
    let (selected, thread_workspace) = shared
        .lock()
        .map(|state| (state.selected_workspace.clone(), state.workspace_id.clone()))
        .unwrap_or_default();
    for workspace_id in [selected, thread_workspace] {
        if workspace_id.trim().is_empty() {
            continue;
        }
        if let Ok(workspace) = desktop.get_workspace(&workspace_id) {
            if !workspace.root_path.trim().is_empty() {
                return Ok(workspace.root_path);
            }
        }
    }
    if let Ok(workspaces) = desktop.list_workspaces() {
        if let Some(workspace) = workspaces
            .into_iter()
            .find(|workspace| !workspace.root_path.trim().is_empty())
        {
            return Ok(workspace.root_path);
        }
    }
    log::warn!("no workspace record is available; falling back to the container root");
    if let Ok(roots) = desktop.container_roots() {
        if let Some((_, root)) = roots
            .into_iter()
            .find(|(container_id, _)| *container_id == 0)
        {
            if !root.trim().is_empty() {
                return Ok(root);
            }
        }
    }
    desktop
        .get_desktop_settings()
        .map(|settings| settings.workspace_root)
        .map_err(|error| error.to_string())
}

/// Decoded transcript images kept in the shared slot. Entries are bounded
/// thumbnails, but GIFs hold every frame, so the cache also enforces a total
/// RGBA budget instead of trusting the entry count alone.
const IMAGE_CACHE_LIMIT: usize = 48;
const IMAGE_CACHE_BUDGET: usize = 64 * 1024 * 1024;

fn shared_image_bytes(image: &SharedImage) -> usize {
    image.frames.iter().map(Vec::len).sum()
}

/// Candidate workspace roots for one image source. The active workspace goes
/// first, then every known workspace: a message may reference an absolute path
/// in the workspace it was produced in while the user reads another thread.
fn markdown_image_roots(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>) -> Vec<String> {
    let mut roots = Vec::new();
    if let Ok(root) = active_workspace_root(desktop, shared) {
        roots.push(root);
    }
    if let Ok(list) = desktop.list_workspaces() {
        for workspace in list {
            if !workspace.root_path.trim().is_empty() && !roots.contains(&workspace.root_path) {
                roots.push(workspace.root_path);
            }
        }
    }
    if let Ok(containers) = desktop.container_roots() {
        for (_, root) in containers {
            if !root.trim().is_empty() && !roots.contains(&root) {
                roots.push(root);
            }
        }
    }
    roots
}

/// Read and decode one image, trying each root in order. Every attempt still
/// goes through the workspace boundary check.
fn read_markdown_image(
    desktop: &NativeDesktop,
    roots: &[String],
    source: &str,
) -> Option<SharedImage> {
    for root in roots {
        let Ok(bytes) = desktop.workspace_image_bytes(root, source) else {
            continue;
        };
        let image = crate::md::decode_image(&bytes).map(|decoded| SharedImage {
            width: decoded.width,
            height: decoded.height,
            frames: decoded.frames,
            delays: decoded.delays,
        });
        if image.is_some() {
            return image;
        }
    }
    None
}

/// Queue one image decode on a worker. The engine loop stays free for stop,
/// send and settings commands while a large JPEG decodes.
fn start_markdown_image(
    desktop: &Arc<NativeDesktop>,
    shared: &Arc<Mutex<Shared>>,
    sender: &Sender<Command>,
    source: String,
) {
    let source = source.trim().to_owned();
    if source.is_empty() {
        return;
    }
    let roots = match shared.lock() {
        Ok(mut state) => {
            if state.images.contains_key(&source) || !state.images_inflight.insert(source.clone()) {
                return;
            }
            drop(state);
            markdown_image_roots(desktop, shared)
        }
        Err(_) => return,
    };
    let api = desktop.clone();
    let sender = sender.clone();
    let failed_source = source.clone();
    let spawned = thread::Builder::new()
        .name("wunder-android-image".into())
        .spawn(move || {
            let image = read_markdown_image(&api, &roots, &source);
            let _ = sender.send(Command::MarkdownImageLoaded { source, image });
        });
    if spawned.is_err() {
        if let Ok(mut state) = shared.lock() {
            state.images_inflight.remove(&failed_source);
        }
    }
}

fn load_workspace(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, path: &str) {
    load_workspace_page(desktop, shared, path, 0, false);
}

/// `append` continues the current directory after the 200-entry page limit.
/// A failed append keeps the rows already on screen and only raises a toast.
fn load_workspace_page(
    desktop: &NativeDesktop,
    shared: &Arc<Mutex<Shared>>,
    path: &str,
    offset: u64,
    append: bool,
) {
    let root = match active_workspace_root(desktop, shared) {
        Ok(root) => root,
        Err(error) => {
            if let Ok(mut state) = shared.lock() {
                state.workspace_loading = false;
                state.workspace_error = format!("无法读取工作区设置：{error}");
                state.workspace_rev = state.workspace_rev.wrapping_add(1);
                state.touch();
            }
            return;
        }
    };
    if !append {
        let Ok(mut state) = shared.lock() else {
            return;
        };
        state.workspace_loading = true;
        state.workspace_error.clear();
        state.workspace_path = path.to_string();
        if offset == 0 {
            state.workspace_entries.clear();
            state.workspace_total = 0;
        }
        state.workspace_rev = state.workspace_rev.wrapping_add(1);
        state.touch();
    }
    match desktop.workspace_local_listing(&root, path, offset) {
        Ok(listing) => {
            let entries: Vec<WorkspaceFile> = listing
                .entries
                .into_iter()
                .map(|entry| {
                    let dir = entry.kind == "dir";
                    let kind = workspace_kind(&entry.path, dir);
                    WorkspaceFile {
                        name: entry.name.into(),
                        path: entry.path.into(),
                        dir,
                        kind,
                        size_text: if dir {
                            "文件夹".into()
                        } else {
                            human_size(entry.size).into()
                        },
                    }
                })
                .collect();
            let Ok(mut state) = shared.lock() else {
                return;
            };
            state.workspace_path = listing.path.clone();
            state.workspace_parent_path = parent_workspace_path(&listing.path);
            if append {
                state.workspace_entries.extend(entries);
            } else {
                state.workspace_entries = entries;
            }
            state.workspace_total = listing.total;
            state.workspace_loading = false;
            state.workspace_error.clear();
            state.workspace_rev = state.workspace_rev.wrapping_add(1);
            state.touch();
        }
        Err(error) if append => {
            notify(shared, format!("无法加载更多：{error}"));
        }
        Err(error) => {
            let Ok(mut state) = shared.lock() else {
                return;
            };
            state.workspace_loading = false;
            state.workspace_path = path.to_string();
            state.workspace_parent_path = parent_workspace_path(path);
            state.workspace_entries.clear();
            state.workspace_total = 0;
            state.workspace_error = format!("无法读取工作目录：{error}");
            state.workspace_rev = state.workspace_rev.wrapping_add(1);
            state.touch();
        }
    }
}

/// Reload the directory that is currently on screen after a mutation. The
/// operation always targets a child of that directory, so the same path stays
/// valid; a failed reload leaves the old rows on screen.
fn refresh_workspace_after_mutation(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>) {
    let path = shared
        .lock()
        .map(|state| state.workspace_path.clone())
        .unwrap_or_default();
    load_workspace(desktop, shared, &path);
}

fn rename_workspace_entry(
    desktop: &NativeDesktop,
    shared: &Arc<Mutex<Shared>>,
    path: &str,
    name: &str,
) {
    let root = match active_workspace_root(desktop, shared) {
        Ok(root) => root,
        Err(error) => {
            notify(shared, format!("无法读取工作区设置：{error}"));
            return;
        }
    };
    match desktop.workspace_local_rename(&root, path, name) {
        Ok(()) => {
            notify(shared, "已重命名");
            refresh_workspace_after_mutation(desktop, shared);
        }
        Err(error) => notify(shared, format!("重命名失败：{error:#}")),
    }
}

fn move_workspace_entry(
    desktop: &NativeDesktop,
    shared: &Arc<Mutex<Shared>>,
    path: &str,
    target_dir: &str,
) {
    let root = match active_workspace_root(desktop, shared) {
        Ok(root) => root,
        Err(error) => {
            notify(shared, format!("无法读取工作区设置：{error}"));
            return;
        }
    };
    match desktop.workspace_local_move(&root, path, target_dir) {
        Ok(()) => {
            notify(shared, "已移动");
            refresh_workspace_after_mutation(desktop, shared);
        }
        Err(error) => notify(shared, format!("移动失败：{error:#}")),
    }
}

fn delete_workspace_entry(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, path: &str) {
    let root = match active_workspace_root(desktop, shared) {
        Ok(root) => root,
        Err(error) => {
            notify(shared, format!("无法读取工作区设置：{error}"));
            return;
        }
    };
    match desktop.workspace_local_delete(&root, path) {
        Ok(()) => {
            notify(shared, "已删除");
            refresh_workspace_after_mutation(desktop, shared);
        }
        Err(error) => notify(shared, format!("删除失败：{error:#}")),
    }
}

/// Empty the folder currently on screen. The folder itself survives; every
/// file and subfolder inside it is removed with the same boundary checks as
/// the single-entry delete.
fn clear_workspace(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>) {
    let root = match active_workspace_root(desktop, shared) {
        Ok(root) => root,
        Err(error) => {
            notify(shared, format!("无法读取工作区设置：{error}"));
            return;
        }
    };
    let path = shared
        .lock()
        .map(|state| state.workspace_path.clone())
        .unwrap_or_default();
    match desktop.workspace_local_clear(&root, &path) {
        Ok(0) => notify(shared, "目录已经是空的"),
        Ok(count) => {
            notify(shared, format!("已清空 {count} 项"));
            refresh_workspace_after_mutation(desktop, shared);
        }
        Err(error) => notify(shared, format!("清空失败：{error:#}")),
    }
}

/// Active workspace id and root for system hand-offs. Unlike the listing
/// fallback, this never invents a root: the document provider needs a
/// registered workspace id.
fn active_workspace_identity(
    desktop: &NativeDesktop,
    shared: &Arc<Mutex<Shared>>,
) -> Result<(String, String), String> {
    let (selected, thread_workspace) = shared
        .lock()
        .map(|state| (state.selected_workspace.clone(), state.workspace_id.clone()))
        .unwrap_or_default();
    for id in [selected, thread_workspace] {
        if id.trim().is_empty() {
            continue;
        }
        if let Ok(workspace) = desktop.get_workspace(&id) {
            if !workspace.root_path.trim().is_empty() {
                return Ok((workspace.workspace_id, workspace.root_path));
            }
        }
    }
    if let Ok(workspaces) = desktop.list_workspaces() {
        if let Some(workspace) = workspaces
            .into_iter()
            .find(|workspace| !workspace.root_path.trim().is_empty())
        {
            return Ok((workspace.workspace_id, workspace.root_path));
        }
    }
    Err("没有可用的工作区".into())
}

fn open_workspace_entry(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, path: &str) {
    #[cfg(target_os = "android")]
    {
        match active_workspace_identity(desktop, shared) {
            Ok((workspace_id, _root)) => {
                if !crate::android_host::open_workspace_file(&workspace_id, path) {
                    notify(shared, "没有可打开此文件的应用");
                }
            }
            Err(error) => notify(shared, error),
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (desktop, shared, path);
        notify(shared, "仅安卓版支持用系统应用打开文件");
    }
}

/// One transcript reference the reader tapped: a Markdown picture, a document
/// card, a process row's file chip or a plain link.
///
/// Cards resolve through the same rules the renderer used to paint them. A file
/// inside a workspace uses the read-only workspace provider, exactly like a tap
/// in the workspace drawer; an attachment, temp artifact or any other local
/// file the row displayed falls back to a one-shot read grant, so the click
/// opens the file the reader sees instead of refusing it. Links leave the app
/// for the system browser instead of being mistaken for workspace paths.
fn open_transcript_resource(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, source: &str) {
    let source = source.trim();
    if source.is_empty() {
        return;
    }
    if is_external_transcript_link(source) {
        #[cfg(target_os = "android")]
        {
            if !crate::android_host::open_external_url(source) {
                notify(shared, "没有可打开此链接的应用");
            }
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = desktop;
            notify(shared, "仅安卓版支持在系统应用里打开链接");
        }
        return;
    }
    let mut last_error = None;
    for root in markdown_image_roots(desktop, shared) {
        let target = match desktop.chat_resource_target(&root, source) {
            Ok(target) => target,
            Err(error) => {
                last_error = Some(error.to_string());
                continue;
            }
        };
        #[cfg(target_os = "android")]
        {
            if let Some((workspace_id, relative)) = desktop.workspace_document_for(&target) {
                if crate::android_host::open_workspace_file(&workspace_id, &relative) {
                    return;
                }
            }
            // Workspace files keep the provider route above; everything the
            // provider cannot address gets a temporary read grant for exactly
            // this file.
            if crate::android_host::open_local_file(&target.to_string_lossy()) {
                return;
            }
            notify(shared, "没有可打开此文件的应用");
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = &target;
            notify(shared, "仅安卓版支持用系统应用打开文件");
        }
        return;
    }
    notify(
        shared,
        match last_error {
            Some(error) => "无法打开：".to_string() + error.as_str(),
            None => "无法打开：没有可用的工作区".to_string(),
        },
    );
}

/// Only http(s) targets leave the app; everything else goes through the
/// workspace/document-provider route above.
fn is_external_transcript_link(source: &str) -> bool {
    let lower = source.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

fn open_workspace_location(
    desktop: &NativeDesktop,
    shared: &Arc<Mutex<Shared>>,
    path: &str,
    dir: bool,
) {
    let relative = if dir {
        path.to_string()
    } else {
        parent_workspace_path(path)
    };
    #[cfg(target_os = "android")]
    {
        match active_workspace_identity(desktop, shared) {
            Ok((workspace_id, _root)) => {
                if !crate::android_host::open_workspace_location(&workspace_id, &relative) {
                    notify(shared, "没有可打开文件管理器的应用");
                }
            }
            Err(error) => notify(shared, error),
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (desktop, shared, relative);
        notify(shared, "仅安卓版支持打开系统文件管理器");
    }
}

/// Copy staged picker files into the workspace, keeping existing files by
/// numbering the incoming name. Staged copies and their per-pick directory are
/// removed once handled, whether they succeeded or not.
fn upload_workspace(
    desktop: &NativeDesktop,
    shared: &Arc<Mutex<Shared>>,
    dir: &str,
    files: &[String],
    attach: bool,
) {
    upload_workspace_at(desktop, shared, dir, files, attach, true, "个文件");
}

/// 相机照片的落地目录。与运行时共享的中间产物约定同源
/// (`wunder_runtime::services::workspace_temp::CHAT_MEDIA_SOURCE`)：聊天里
/// 收进来的图片素材都落在工作区的 temp 下，不进用户自己的目录。
pub const CHAT_MEDIA_SOURCE: &str = "temp/chat_media/source";

/// 拍照回来的那张照片：先保证 `temp/chat_media/source` 存在，再走与上传
/// 完全相同的「搬进工作区 + 挂到输入框」链路。不刷新工作目录页——用户正在
/// 浏览的目录不该因为拍了一张照被切走。
fn upload_photo(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, path: &str) {
    let root = match active_workspace_root(desktop, shared) {
        Ok(root) => root,
        Err(error) => {
            notify(shared, format!("无法读取工作区设置：{error}"));
            let _ = std::fs::remove_file(path);
            return;
        }
    };
    if let Err(error) = std::fs::create_dir_all(std::path::Path::new(&root).join(CHAT_MEDIA_SOURCE))
    {
        notify(shared, format!("无法创建 temp 目录：{error}"));
        let _ = std::fs::remove_file(path);
        return;
    }
    upload_workspace_at(
        desktop,
        shared,
        CHAT_MEDIA_SOURCE,
        &[path.to_string()],
        true,
        false,
        "张照片",
    );
}

/// Shared body of the two upload paths. `reload` keeps the working-directory
/// page in sync for picker uploads; `noun` only shapes the toast.
fn upload_workspace_at(
    desktop: &NativeDesktop,
    shared: &Arc<Mutex<Shared>>,
    dir: &str,
    files: &[String],
    attach: bool,
    reload: bool,
    noun: &str,
) {
    if files.is_empty() {
        return;
    }
    let root = match active_workspace_root(desktop, shared) {
        Ok(root) => root,
        Err(error) => {
            notify(shared, format!("无法读取工作区设置：{error}"));
            return;
        }
    };
    // 目标目录可能是第一次用到：相机照片落在 temp/chat_media/source，工作区
    // 里原本没有这几层目录时，workspace_local_upload_to 会以「目标目录不存在」
    // 直接失败，用户看到的就是「上传失败」。先按工作区边界把它建出来。
    if !dir.is_empty() {
        if let Err(error) = desktop.workspace_local_mkdir(&root, dir) {
            log::warn!("prepare the upload directory {dir}: {error}");
        }
    }
    let mut existing: std::collections::HashSet<String> = desktop
        .workspace_local_listing(&root, dir, 0)
        .map(|listing| {
            listing
                .entries
                .into_iter()
                .map(|entry| entry.name)
                .collect()
        })
        .unwrap_or_default();
    let mut uploaded = 0usize;
    let mut failed = 0usize;
    for file in files {
        let source = std::path::Path::new(file);
        let Some(name) = source
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
        else {
            failed += 1;
            let _ = std::fs::remove_file(source);
            continue;
        };
        let unique = unique_upload_name(&existing, &name);
        let mut staged = source.to_path_buf();
        if unique != name {
            let renamed = source.with_file_name(&unique);
            match std::fs::rename(source, &renamed) {
                Ok(()) => staged = renamed,
                Err(error) => {
                    failed += 1;
                    log::warn!("rename a staged upload {name}: {error}");
                    let _ = std::fs::remove_file(source);
                    continue;
                }
            }
        }
        // 缩略图要在文件被搬走前从暂存副本读取；只有挂进输入区的上传
        // 才值得解码，工作目录里的普通上传等用户真要发送时再说。
        let preview = if attach {
            upload_preview(&staged)
        } else {
            None
        };
        match desktop.workspace_local_upload_to(&root, dir, &staged) {
            Ok(relative) => {
                uploaded += 1;
                existing.insert(unique);
                // `attach` 只来自聊天页与系统分享：这些文件接下来会被用户
                // 当作「这条消息的材料」，所以要挂进输入框等发送时告知模型。
                if attach {
                    remember_upload(shared, &relative, preview);
                }
            }
            Err(error) => {
                failed += 1;
                log::warn!("upload {name} into the workspace: {error}");
            }
        }
        let _ = std::fs::remove_file(&staged);
        if let Some(parent) = staged.parent() {
            let _ = std::fs::remove_dir(parent);
        }
    }
    if reload {
        load_workspace(desktop, shared, dir);
    }
    // `noun` 是「量词 + 名词」：中文里「1 个文件」和「1 张照片」量词不同，
    // 这里由调用方给整段，避免再分叉一套文案。
    if failed == 0 {
        if attach && uploaded > 0 {
            notify(
                shared,
                format!("已上传 {uploaded} {noun}，发送消息时会一并告知模型"),
            );
        } else {
            notify(shared, format!("已上传 {uploaded} {noun}"));
        }
    } else if uploaded == 0 {
        notify(shared, format!("上传失败（{failed} {noun}）"));
    } else {
        notify(
            shared,
            format!("已上传 {uploaded} {noun}，还有 {failed} 个失败"),
        );
    }
}

/// 输入框上一排附件卡的上限。它们只是一句提示的素材，超过就丢最早的，
/// 免得一次批量上传把提示块和输入区都撑爆。
const PENDING_UPLOAD_LIMIT: usize = 20;

/// 附件卡缩略图的长边。手机上的卡片只有几十像素，留一倍余量足够清晰，
/// 也把一张大照片的常驻内存压到百 KB 级。
const UPLOAD_PREVIEW_MAX_EDGE: u32 = 240;

/// 给能解码的位图生成一张小预览；PDF、文本等不是图片，返回 `None`，
/// 输入区继续显示文件图标与文件名。
fn upload_preview(path: &std::path::Path) -> Option<UploadPreview> {
    let mut reader = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let image = reader
        .decode()
        .ok()?
        .thumbnail(UPLOAD_PREVIEW_MAX_EDGE, UPLOAD_PREVIEW_MAX_EDGE)
        .to_rgba8();
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    Some(UploadPreview {
        width,
        height,
        rgba: image.into_raw(),
    })
}

/// 把刚上传的文件挂进输入框，等发送时随消息一起告知模型。
fn remember_upload(shared: &Arc<Mutex<Shared>>, path: &str, preview: Option<UploadPreview>) {
    let path = path.trim().trim_start_matches('/').to_string();
    if path.is_empty() {
        return;
    }
    let name = path.rsplit('/').next().unwrap_or(&path).to_string();
    let Ok(mut state) = shared.lock() else { return };
    if state.pending_uploads.iter().any(|file| file.path == path) {
        return;
    }
    if state.pending_uploads.len() >= PENDING_UPLOAD_LIMIT {
        state.pending_uploads.remove(0);
    }
    state.pending_uploads.push(UploadedFile {
        name,
        path,
        preview,
    });
    state.uploads_rev = state.uploads_rev.wrapping_add(1);
    state.touch();
}

/// 撤回一张附件卡（`index` 是 UI 侧的行号）。
fn forget_upload(shared: &Arc<Mutex<Shared>>, index: usize) {
    let Ok(mut state) = shared.lock() else { return };
    if index >= state.pending_uploads.len() {
        return;
    }
    state.pending_uploads.remove(index);
    state.uploads_rev = state.uploads_rev.wrapping_add(1);
    state.touch();
}

/// 把待告知的文件拼成提示块并清空它们。
///
/// 措辞与云端版一致：只说明「新文件在哪里」，读不读由模型按任务自行判断，
/// 避免模型把一句「新文件已放入」误当成必须逐个打开的命令。
fn append_upload_notice(shared: &Arc<Mutex<Shared>>, text: String) -> String {
    let files = {
        let Ok(mut state) = shared.lock() else {
            return text;
        };
        if state.pending_uploads.is_empty() {
            return text;
        }
        let files = std::mem::take(&mut state.pending_uploads);
        state.uploads_rev = state.uploads_rev.wrapping_add(1);
        state.touch();
        files
    };
    let mut lines = vec![format!("有 {} 个新文件已放入当前工作目录：", files.len())];
    for (index, file) in files.iter().enumerate() {
        lines.push(format!("{}. {}", index + 1, file.path));
    }
    lines.push("这些只是新文件信息，请根据任务需要自行决定是否读取或处理。".to_string());
    let notice = lines.join("\n");
    let text = text.trim_end();
    if text.is_empty() {
        notice
    } else {
        format!("{text}\n\n{notice}")
    }
}

fn unique_upload_name(existing: &std::collections::HashSet<String>, name: &str) -> String {
    if !existing.contains(name) {
        return name.to_string();
    }
    let path = std::path::Path::new(name);
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or(name);
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| format!(".{value}"))
        .unwrap_or_default();
    // A serial-named upload (`photo_1.jpg`, `screenshot_3.png`) continues the
    // destination's numbering instead of becoming `photo_1 (2).jpg`: the
    // camera starts each capture at 1, and the workspace is where they
    // accumulate.
    if let Some(base) = strip_upload_serial(stem) {
        let head = format!("{base}_");
        let mut max = 0u32;
        for candidate in existing {
            let Some(rest) = candidate.strip_prefix(head.as_str()) else {
                continue;
            };
            let Some(serial) = rest.strip_suffix(extension.as_str()) else {
                continue;
            };
            if let Ok(index) = serial.parse::<u32>() {
                max = max.max(index);
            }
        }
        for index in max.saturating_add(1)..max.saturating_add(1000) {
            let candidate = format!("{base}_{index}{extension}");
            if !existing.contains(&candidate) {
                return candidate;
            }
        }
    }
    for index in 2..1000 {
        let candidate = format!("{stem} ({index}){extension}");
        if !existing.contains(&candidate) {
            return candidate;
        }
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    format!("{stem}-{stamp}{extension}")
}

/// `photo_12` -> `photo`; `IMG_2026` stays whole because a camera's year is
/// not one of our serials.
fn strip_upload_serial(stem: &str) -> Option<&str> {
    let (base, tail) = stem.rsplit_once('_')?;
    if tail.is_empty() || !tail.chars().all(|ch| ch.is_ascii_digit()) {
        return None;
    }
    let base = base.trim_end_matches('_');
    if base.is_empty() {
        return None;
    }
    let runtime_stem = ["screenshot", "clipboard", "photo", "image", "audio"]
        .iter()
        .any(|known| base.eq_ignore_ascii_case(known));
    if !runtime_stem {
        match tail.parse::<u32>() {
            Ok(serial) if serial <= 999 => {}
            _ => return None,
        }
    }
    Some(base)
}

/// Resolve one workspace file and hand it to the Android save flow.
#[cfg(target_os = "android")]
fn host_start_voice() -> String {
    crate::android_host::start_voice()
}

#[cfg(not(target_os = "android"))]
fn host_start_voice() -> String {
    "failed:unsupported".into()
}

#[cfg(target_os = "android")]
fn host_stop_voice() -> String {
    crate::android_host::stop_voice()
}

#[cfg(not(target_os = "android"))]
fn host_stop_voice() -> String {
    "failed:unsupported".into()
}

#[cfg(target_os = "android")]
fn host_cancel_voice() -> String {
    crate::android_host::cancel_voice()
}

#[cfg(not(target_os = "android"))]
fn host_cancel_voice() -> String {
    "failed:unsupported".into()
}

/// 设备自带识别能否兜底（没有配置 ASR 模型时才用）。
#[cfg(target_os = "android")]
fn host_system_voice_available() -> bool {
    crate::android_host::system_voice_available()
}

#[cfg(not(target_os = "android"))]
fn host_system_voice_available() -> bool {
    false
}

#[cfg(target_os = "android")]
fn host_start_system_voice() -> String {
    crate::android_host::start_system_voice()
}

#[cfg(not(target_os = "android"))]
fn host_start_system_voice() -> String {
    "failed:unsupported".into()
}

#[cfg(target_os = "android")]
fn host_stop_system_voice() -> String {
    crate::android_host::stop_system_voice()
}

#[cfg(not(target_os = "android"))]
fn host_stop_system_voice() -> String {
    "failed:unsupported".into()
}

#[cfg(target_os = "android")]
fn host_cancel_system_voice() -> String {
    crate::android_host::cancel_system_voice()
}

#[cfg(not(target_os = "android"))]
fn host_cancel_system_voice() -> String {
    "failed:unsupported".into()
}

fn set_voice_phase(shared: &Arc<Mutex<Shared>>, phase: i32) {
    if let Ok(mut state) = shared.lock() {
        if state.voice_phase == phase {
            return;
        }
        state.voice_phase = phase;
        state.voice_rev = state.voice_rev.wrapping_add(1);
        state.touch();
    }
}

/// 开始录音。优先自录 + 已配置的 ASR 模型（质量稳定、音频可复用）；没有
/// 模型时退回设备自带识别（免配置，但只给文本）。两条都不可用就明确提示。
fn start_voice(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>) {
    let phase = shared.lock().map(|state| state.voice_phase).unwrap_or(0);
    if phase != 0 {
        return;
    }
    if desktop.has_asr_model() {
        match host_start_voice().as_str() {
            "recording" => begin_voice(shared, 1),
            "permission" => notify(shared, "请在系统提示中允许录音权限"),
            status => notify(shared, format!("无法开始录音：{status}")),
        }
        return;
    }
    if host_system_voice_available() {
        match host_start_system_voice().as_str() {
            "listening" => {
                begin_voice(shared, 2);
                notify(shared, "未配置语音识别模型，本次用手机自带识别");
            }
            "permission" => notify(shared, "请在系统提示中允许录音权限"),
            status => notify(shared, format!("系统识别不可用：{status}")),
        }
        return;
    }
    notify(
        shared,
        "这台设备没有系统识别服务：请在「设置 → 模型」里添加一个语音识别（ASR）模型",
    );
}

fn begin_voice(shared: &Arc<Mutex<Shared>>, route: i32) {
    if let Ok(mut state) = shared.lock() {
        // 权限放行后 Java 会再报一次“已开始”，不能把计时器重置回 0。
        if state.voice_phase == 1 {
            return;
        }
        state.voice_phase = 1;
        state.voice_route = route;
        state.voice_started = Some(Instant::now());
        state.voice_rev = state.voice_rev.wrapping_add(1);
        state.touch();
    }
}

/// 松手停止：自录路线等 Java 写完 WAV 再转写；系统识别路线等它回文本。
fn end_voice(shared: &Arc<Mutex<Shared>>) {
    let (phase, route) = shared
        .lock()
        .map(|state| (state.voice_phase, state.voice_route))
        .unwrap_or((0, 0));
    if phase != 1 {
        return;
    }
    let status = if route == 2 {
        host_stop_system_voice()
    } else {
        host_stop_voice()
    };
    if let Some(error) = status.strip_prefix("failed:") {
        // 录音到 120 秒会自行收尾、系统识别也可能先一步结束：这两种
        // "not recording / not listening" 都属于松手晚了一拍的正常竞态，
        // 结果会随后续事件落地，不再弹一条让人以为出事了的提示。
        let racing = error == "not recording" || error == "not listening";
        reset_voice(shared);
        if !racing {
            notify(shared, format!("停止录音失败：{error}"));
        }
        return;
    }
    set_voice_phase(shared, 2);
}

/// 上滑取消：不写文件、不转写，直接把状态收回去。
fn cancel_voice(shared: &Arc<Mutex<Shared>>) {
    let route = shared.lock().map(|state| state.voice_route).unwrap_or(0);
    match route {
        2 => {
            let _ = host_cancel_system_voice();
        }
        1 => {
            let _ = host_cancel_voice();
        }
        _ => {}
    }
    reset_voice(shared);
}

fn reset_voice(shared: &Arc<Mutex<Shared>>) {
    if let Ok(mut state) = shared.lock() {
        let changed = state.voice_phase != 0;
        state.voice_phase = 0;
        state.voice_route = 0;
        state.voice_started = None;
        if changed {
            state.voice_rev = state.voice_rev.wrapping_add(1);
            state.touch();
        }
    }
}

/// 系统识别兜底拿到了文本：与模型转写走同一条「填进输入区」的落地。
fn finish_system_voice(shared: &Arc<Mutex<Shared>>, text: String) {
    if let Ok(mut state) = shared.lock() {
        state.voice_phase = 0;
        state.voice_route = 0;
        state.voice_started = None;
        state.voice_rev = state.voice_rev.wrapping_add(1);
        if text.trim().is_empty() {
            state.notify("语音识别没有返回文字");
        } else {
            state.pending_draft = Some(PendingDraft {
                text,
            });
            state.notify("语音已转写到输入区，可编辑后发送");
        }
        state.touch();
    }
}
fn finish_voice(desktop: &Arc<NativeDesktop>, shared: &Arc<Mutex<Shared>>, path: String) {
    // 用户在上滑取消之后，捕获线程仍可能把已经写完的 WAV 报上来；路线
    // 已被清空就说明这段录音不要了，删掉文件、不要转写。
    if shared
        .lock()
        .map(|state| state.voice_route != 1)
        .unwrap_or(true)
    {
        let _ = std::fs::remove_file(&path);
        return;
    }
    set_voice_phase(shared, 2);
    let desktop = Arc::clone(desktop);
    let worker_shared = shared.clone();
    let spawned = thread::Builder::new()
        .name("wunder-android-asr".into())
        .spawn(move || {
            let result = std::fs::read(&path)
                .map_err(|error| format!("读取录音失败：{error}"))
                .and_then(|bytes| {
                    desktop
                        .transcribe_audio(
                            "wunder-voice.wav".to_string(),
                            "audio/wav".to_string(),
                            bytes,
                        )
                        .map_err(|error| error.to_string())
                });
            let _ = std::fs::remove_file(&path);
            let Ok(mut state) = worker_shared.lock() else {
                return;
            };
            state.voice_phase = 0;
            state.voice_route = 0;
            state.voice_started = None;
            state.voice_rev = state.voice_rev.wrapping_add(1);
            match result {
                Ok(text) if !text.trim().is_empty() => {
                    state.pending_draft = Some(PendingDraft {
                        text,
                    });
                    state.notify("语音已转写到输入区，可编辑后发送");
                }
                Ok(_) => state.notify("语音识别没有返回文字"),
                Err(error) => state.notify(format!("语音识别失败：{error}")),
            }
            state.touch();
        });
    if let Err(error) = spawned {
        log::warn!("start the asr worker: {error}");
        set_voice_phase(shared, 0);
        notify(shared, "无法启动语音识别");
    }
}

fn download_workspace(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, relative: &str) {
    let root = match active_workspace_root(desktop, shared) {
        Ok(root) => root,
        Err(error) => {
            notify(shared, format!("无法读取工作区设置：{error}"));
            return;
        }
    };
    let target = match desktop.workspace_local_resolve(&root, relative) {
        Ok(target) => target,
        Err(error) => {
            notify(shared, format!("无法读取文件：{error}"));
            return;
        }
    };
    let name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    #[cfg(target_os = "android")]
    let status = {
        let source = target.to_string_lossy().into_owned();
        crate::android_host::save_file_to_phone(&source, &name)
    };
    #[cfg(not(target_os = "android"))]
    let status = "failed:preview".to_string();
    if status == "saved" {
        notify(shared, format!("已保存 {name} 到手机的下载目录"));
    } else if status == "pending" {
        notify(shared, "请在系统对话框中选择保存位置");
    } else {
        notify(shared, format!("保存 {name} 失败"));
    }
}

fn parent_workspace_path(path: &str) -> String {
    path.rsplit_once('/')
        .map(|(parent, _)| parent.to_string())
        .unwrap_or_default()
}

fn workspace_kind(path: &str, dir: bool) -> i32 {
    if dir {
        return 0;
    }
    let extension = std::path::Path::new(path)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "heic" | "heif" => 1,
        "mp4" | "mov" | "mkv" | "webm" | "avi" | "mp3" | "wav" | "m4a" | "flac" | "ogg" => 2,
        "zip" | "rar" | "7z" | "tar" | "gz" | "xz" | "bz2" | "zst" => 3,
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "md" | "json"
        | "toml" | "yaml" | "yml" | "csv" | "xml" | "html" | "css" | "js" | "ts" | "rs" | "py"
        | "java" | "kt" | "c" | "h" | "cpp" | "hpp" | "sh" | "sql" => 4,
        _ => 5,
    }
}

fn human_size(bytes: u64) -> String {
    let mut amount = bytes as f64;
    for unit in ["B", "KB", "MB", "GB"] {
        if amount < 1024.0 {
            if unit == "B" {
                return format!("{bytes} B");
            }
            return if amount < 10.0 {
                format!("{amount:.1} {unit}")
            } else {
                format!("{amount:.0} {unit}")
            };
        }
        amount /= 1024.0;
    }
    format!("{amount:.0} TB")
}

/// 导出轨迹页当前线程的完整日志（.jsonl），落到手机的「下载」。
///
/// 导出器与桌面版相同（存储层逐轮写出，不受轨迹页 160 行窗口的限制）；
/// 手机端只负责把结果交给系统：Android 10+ 直接写 MediaStore，旧版仍走
/// 保存对话框，结果由渲染 tick 的 `take_save_results` 送达。
#[cfg(target_os = "android")]
fn export_trajectory_log(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>) {
    let session = shared
        .lock()
        .map(|state| state.trajectory_session.clone())
        .unwrap_or_default();
    if session.is_empty() {
        notify(shared, "没有可导出的线程");
        return;
    }
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or_default();
    let name = format!("wunder-thread-log-{millis}.jsonl");
    // 应用私有缓存做中转：系统只允许从可读路径复制，导出后再删。
    let dir = std::env::temp_dir().join("wunder-export");
    if let Err(error) = std::fs::create_dir_all(&dir) {
        notify(shared, format!("导出线程日志失败：{error}"));
        return;
    }
    let path = dir.join(&name);
    if let Err(error) = desktop.export_thread_log(&session, &path) {
        notify(shared, format!("导出线程日志失败：{error:#}"));
        return;
    }
    let result = crate::android_host::save_file_to_phone(&path.to_string_lossy(), &name);
    if let Some(reason) = result.strip_prefix("failed:") {
        notify(shared, format!("导出线程日志失败：{reason}"));
    } else if result == "saved" {
        notify(shared, format!("线程日志已导出到「下载」：{name}"));
        // 旧版保存对话框在用户选完目录后才复制，文件必须留到那之后。
        let _ = std::fs::remove_file(&path);
    }
}

/// Read the trajectory without disturbing a running turn or its lease.
fn load_trajectory(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, id: &str, title: &str) {
    {
        let Ok(mut state) = shared.lock() else {
            return;
        };
        state.trajectory_title = title.to_string();
        state.trajectory_session = id.to_string();
        state.trajectory_loading = true;
        state.trajectory_error.clear();
        state.trajectory_items.clear();
        state.trajectory_audit = TrajectoryAudit::default();
        state.trajectory_segments.clear();
        state.trajectory_bars.clear();
        state.trajectory_filter = 0;
        state.trajectory_rev = state.trajectory_rev.wrapping_add(1);
        state.touch();
    }
    let result = desktop.read_thread_trajectory_page(id, None, None, 160);
    let Ok(mut state) = shared.lock() else {
        return;
    };
    state.trajectory_loading = false;
    match result {
        Ok(page) => {
            let projection = trajectory_projection(&page);
            state.trajectory_items = projection.items;
            state.trajectory_audit = projection.audit;
            state.trajectory_segments = projection.segments;
            state.trajectory_bars = projection.bars;
        }
        Err(error) => {
            state.trajectory_error = format!("无法读取线程轨迹：{error:#}");
        }
    }
    state.trajectory_rev = state.trajectory_rev.wrapping_add(1);
    state.touch();
}

/// The greeting's eye button asks for the frozen prompt of the open thread.
/// Building it can run agent/tool preparation, so keep it off the engine
/// command loop the same way the desktop shell does.
fn load_prompt_preview(desktop: &Arc<NativeDesktop>, shared: &Arc<Mutex<Shared>>) {
    let (session, cloud, cloud_thread) = match shared.lock() {
        Ok(state) => (
            state.session_id.clone(),
            state.target == 1,
            state.cloud_active.id.clone(),
        ),
        Err(_) => return,
    };
    {
        let Ok(mut state) = shared.lock() else {
            return;
        };
        state.prompt_preview.clear();
        state.prompt_preview_error.clear();
        state.prompt_preview_loading = true;
        state.prompt_preview_rev = state.prompt_preview_rev.wrapping_add(1);
        state.touch();
    }
    let desktop = desktop.clone();
    let shared = shared.clone();
    thread::Builder::new()
        .name("wunder-android-prompt-preview".into())
        .spawn(move || {
            let result = if cloud {
                if cloud_thread.trim().is_empty() {
                    Err(anyhow::anyhow!("云端线程尚未选择"))
                } else {
                    desktop.cloud_thread_system_prompt(&cloud_thread)
                }
            } else {
                let session = (!session.trim().is_empty()).then_some(session.as_str());
                desktop.preview_thread_system_prompt(session, Some(DEFAULT_AGENT_ID))
            };
            let Ok(mut state) = shared.lock() else {
                return;
            };
            // A result for a thread the user already left must not replace the
            // current preview.
            if cloud != (state.target == 1)
                || (cloud && state.cloud_active.id != cloud_thread)
                || (!cloud && state.session_id != session)
            {
                return;
            }
            state.prompt_preview_loading = false;
            match result {
                Ok(prompt) => state.prompt_preview = prompt,
                Err(error) => state.prompt_preview_error = format!("无法读取系统提示词：{error}"),
            }
            state.prompt_preview_rev = state.prompt_preview_rev.wrapping_add(1);
            state.touch();
        })
        .ok();
}

pub(crate) struct TrajectoryProjection {
    pub(crate) items: Vec<TrajectoryItem>,
    pub(crate) audit: TrajectoryAudit,
    pub(crate) segments: Vec<TrajectorySegment>,
    pub(crate) bars: Vec<TrajectoryBar>,
}

/// One timed row before it is normalized into a timeline span and a duration
/// bar. `title` labels the bar when the user taps it.
struct TrajectorySpanPoint {
    start: f64,
    duration: f64,
    kind: i32,
    lane: i32,
    boundary: bool,
    failed: bool,
    time: String,
    title: String,
}

/// Mirror the desktop three-lane timeline: input, model, tool/subagent.
fn trajectory_lane(kind: i32) -> i32 {
    match kind {
        1 | 4 => 1,
        2 | 3 => 2,
        _ => 0,
    }
}

/// Approximate the wrapped line count of a detail dump at the detail font.
/// ASCII glyphs count one cell and wide glyphs two; 52 cells matches the
/// phone's detail panel with a safety margin. The cap keeps a malformed
/// payload from asking for an unbounded panel.
fn detail_line_estimate(text: &str) -> i32 {
    const CELLS_PER_LINE: usize = 52;
    let mut lines = 0usize;
    for line in text.lines() {
        let cells: usize = line
            .chars()
            .map(|ch| if ch.is_ascii() { 1 } else { 2 })
            .sum();
        lines += cells.div_ceil(CELLS_PER_LINE).max(1);
    }
    lines.clamp(1, 60) as i32
}

/// Project the bounded trajectory page into single-line rows plus the
/// page-level audit facts (span, consumption, failures) the top strip shows.
pub(crate) fn trajectory_projection(page: &serde_json::Value) -> TrajectoryProjection {
    let rows = page
        .get("trajectory")
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut items = Vec::with_capacity(rows.len());
    let mut current_turn = i64::MIN;
    let mut span_start = f64::INFINITY;
    let mut span_end = f64::NEG_INFINITY;
    let mut spans: Vec<TrajectorySpanPoint> = Vec::with_capacity(rows.len());
    let mut tokens = 0i64;
    let mut tools = 0i32;
    let mut runs = 0i32;
    let mut failed_count = 0i32;
    let mut turns = std::collections::BTreeSet::new();
    for row in &rows {
        let raw_kind = row
            .get("kind")
            .and_then(|value| value.as_str())
            .unwrap_or("context");
        let (kind, title) = trajectory_kind(raw_kind);
        let tool = row
            .get("tool_name")
            .and_then(|value| value.as_str())
            .unwrap_or("");
        let title = if tool.is_empty() {
            title.to_string()
        } else {
            format!("{title} · {tool}")
        };
        let summary = row
            .get("summary")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let mut detail = String::new();
        if let Some(args) = row.get("args_preview").and_then(|value| value.as_str()) {
            if !args.trim().is_empty() {
                detail.push_str("参数\n");
                detail.push_str(args.trim());
            }
        }
        if let Some(result) = row.get("result_preview").and_then(|value| value.as_str()) {
            if !result.trim().is_empty() {
                if !detail.is_empty() {
                    detail.push_str("\n\n");
                }
                detail.push_str("结果\n");
                detail.push_str(result.trim());
            }
        }
        let raw_status = row
            .get("status")
            .and_then(|value| value.as_str())
            .unwrap_or("");
        let detail = truncate_chars(detail, 900);
        let failed = matches!(raw_status, "failed" | "error" | "rejected");
        let status = match raw_status {
            "completed" | "complete" | "ok" => "完成",
            "failed" | "error" | "rejected" => "失败",
            "running" | "streaming" => "运行中",
            "queued" | "pending" => "排队中",
            "cancelled" | "canceled" | "stopped" => "已停止",
            other => other,
        }
        .to_string();
        let turn = row
            .get("user_round")
            .and_then(|value| value.as_i64())
            .unwrap_or(0);
        let group = if turn != current_turn {
            current_turn = turn;
            if turn > 0 {
                format!("第 {turn} 轮")
            } else {
                "会话准备".to_string()
            }
        } else {
            String::new()
        };
        let started = row
            .get("started_at")
            .and_then(|value| value.as_f64())
            .unwrap_or(0.0);
        let duration = row
            .get("completed_at")
            .and_then(|value| value.as_f64())
            .filter(|end| *end > started)
            .map(|end| end - started)
            .or_else(|| row_duration(row))
            .unwrap_or(0.0);
        let consumed = row_tokens(row);
        let time = format_clock(started);
        let duration_text = format_duration(duration);
        let mut meta = Vec::new();
        if !time.is_empty() {
            meta.push(format!("开始 {time}"));
        }
        if !duration_text.is_empty() {
            meta.push(format!("耗时 {duration_text}"));
        }
        if consumed > 0 {
            meta.push(format!("消耗 {}", format_tokens(consumed)));
        }
        if !status.is_empty() {
            meta.push(format!("状态 {status}"));
        }
        let boundary = !group.is_empty() && turn > 0;
        let detail_lines = detail_line_estimate(&detail);
        items.push(TrajectoryItem {
            group: group.into(),
            kind,
            title: title.into(),
            summary: summary.into(),
            detail: detail.into(),
            detail_lines,
            status: status.into(),
            time: time.into(),
            failed,
            meta: meta.join(" · ").into(),
            round: turn.clamp(0, i64::from(i32::MAX)) as i32,
        });

        if failed {
            failed_count = failed_count.saturating_add(1);
        }
        match kind {
            2 => tools = tools.saturating_add(1),
            1 => runs = runs.saturating_add(1),
            _ => {}
        }
        if turn > 0 {
            turns.insert(turn);
        }
        tokens = tokens.saturating_add(consumed);
        if started.is_finite() && started > 0.0 {
            span_start = span_start.min(started);
            span_end = span_end.max(started + duration.max(0.0));
            let (time, title) = items
                .last()
                .map(|item| (item.time.to_string(), item.title.to_string()))
                .unwrap_or_default();
            spans.push(TrajectorySpanPoint {
                start: started,
                duration: duration.max(0.0),
                kind,
                lane: trajectory_lane(kind),
                boundary,
                failed,
                time,
                title,
            });
        }
    }

    if spans.is_empty() || !span_start.is_finite() || !span_end.is_finite() {
        return TrajectoryProjection {
            items,
            audit: TrajectoryAudit::default(),
            segments: Vec::new(),
            bars: Vec::new(),
        };
    }
    let span = (span_end - span_start).max(0.0);
    let domain = if span > 0.0 { span } else { 1.0 };
    let segments = spans
        .iter()
        .map(|point| TrajectorySegment {
            offset: ((point.start - span_start) / domain).clamp(0.0, 1.0) as f32,
            width: (point.duration / domain).clamp(0.0, 1.0) as f32,
            kind: point.kind,
            lane: point.lane,
            boundary: point.boundary,
            failed: point.failed,
        })
        .collect();
    // Per-step duration histogram. Only model / tool / subagent work consumes
    // time in a way the chart is meant to compare; prompts and system rows
    // stay on the timeline but get no bar.
    let max_duration = spans
        .iter()
        .filter(|point| matches!(point.kind, 1 | 2 | 3))
        .map(|point| point.duration)
        .fold(0.0, f64::max);
    let bars = spans
        .iter()
        .filter(|point| matches!(point.kind, 1 | 2 | 3))
        .map(|point| {
            let reported = point.duration > 0.0;
            let mut label = Vec::new();
            if !point.time.is_empty() {
                label.push(point.time.clone());
            }
            label.push(point.title.clone());
            label.push(if reported {
                format_duration(point.duration)
            } else {
                "耗时未知".to_string()
            });
            TrajectoryBar {
                ratio: if reported && max_duration > 0.0 {
                    (point.duration / max_duration).clamp(0.0, 1.0) as f32
                } else {
                    0.0
                },
                kind: point.kind,
                failed: point.failed,
                reported,
                peak: reported && point.duration >= max_duration,
                label: label.join(" · ").into(),
            }
        })
        .collect();
    let mut summary = Vec::new();
    if tokens > 0 {
        summary.push(format!("消耗 {}", format_tokens(tokens)));
    }
    summary.push(format!("工具 {tools}"));
    if runs > 0 {
        summary.push(format!("模型 {runs}"));
    }
    if !turns.is_empty() {
        summary.push(format!("{} 轮", turns.len()));
    }
    TrajectoryProjection {
        items,
        audit: TrajectoryAudit {
            enabled: true,
            start: format_clock(span_start).into(),
            end: format_clock(span_end).into(),
            span: format_duration(span).into(),
            peak: if max_duration > 0.0 {
                format_duration(max_duration)
            } else {
                String::new()
            }
            .into(),
            summary: summary.join(" · ").into(),
            failed: failed_count,
        },
        segments,
        bars,
    }
}

/// Token usage carried on the trajectory row's bounded `stats` projection.
/// Tool rows have no stats; assistant rows carry one request each.
fn row_tokens(row: &serde_json::Value) -> i64 {
    let stats = row.get("stats");
    stat_number(stats, "request_consumed_tokens")
        .or_else(|| stat_number(stats, "consumed_tokens"))
        .or_else(|| usage_number(stats, "total_tokens"))
        .unwrap_or(0.0)
        .round()
        .clamp(0.0, i32::MAX as f64) as i64
}

/// Own-step duration when the row has no explicit start/end pair. Provider
/// messages persist prefill/decode separately; tool rows carry none.
fn row_duration(row: &serde_json::Value) -> Option<f64> {
    let stats = row.get("stats");
    if let Some(value) = stat_number(stats, "interaction_duration_s") {
        return Some(value);
    }
    let prefill = stat_number(stats, "prefill_duration_s").unwrap_or(0.0);
    let decode = stat_number(stats, "decode_duration_s").unwrap_or(0.0);
    if prefill + decode > 0.0 {
        return Some(prefill + decode);
    }
    stat_number(stats, "duration_s")
}

fn stat_number(stats: Option<&serde_json::Value>, key: &str) -> Option<f64> {
    json_number(stats?.get(key)?)
}

fn usage_number(stats: Option<&serde_json::Value>, key: &str) -> Option<f64> {
    let stats = stats?;
    ["usage", "round_usage", "roundUsage"]
        .iter()
        .find_map(|usage| json_number(stats.get(*usage)?.get(key)?))
}

fn json_number(value: &serde_json::Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse::<f64>().ok())
        .filter(|number| number.is_finite() && *number >= 0.0)
}

fn format_duration(seconds: f64) -> String {
    if !seconds.is_finite() || seconds <= 0.0 {
        return String::new();
    }
    if seconds < 1.0 {
        return format!("{}ms", (seconds * 1000.0).round().max(1.0) as i64);
    }
    if seconds < 60.0 {
        return format!("{seconds:.1}s");
    }
    let total = seconds.round() as i64;
    if total < 3600 {
        return format!("{}m {:02}s", total / 60, total % 60);
    }
    format!("{}h {:02}m", total / 3600, total % 3600 / 60)
}

fn format_tokens(tokens: i64) -> String {
    if tokens >= 1_000_000 {
        return format!("{:.1}M", tokens as f64 / 1_000_000.0);
    }
    if tokens >= 10_000 {
        return format!("{:.0}k", tokens as f64 / 1_000.0);
    }
    if tokens >= 1_000 {
        return format!("{:.1}k", tokens as f64 / 1_000.0);
    }
    tokens.to_string()
}

fn trajectory_kind(raw: &str) -> (i32, &'static str) {
    match raw {
        "user_message" | "user" => (0, "用户消息"),
        "assistant_message" | "assistant" => (1, "模型回复"),
        "tool_call" | "tool_result" | "tool_message" | "tool" => (2, "工具调用"),
        "subagent" | "subagent_run" | "subagent_message" => (3, "子智能体"),
        "compaction" | "compacted" | "compaction_summary" => (4, "上下文压缩"),
        "system_message" | "system" => (5, "系统提示"),
        _ => (6, "上下文"),
    }
}

fn truncate_chars(mut text: String, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text;
    }
    text = text.chars().take(limit).collect();
    text.push('…');
    text
}

fn format_clock(seconds: f64) -> String {
    let millis = (seconds * 1000.0).round() as i64;
    if millis <= 0 {
        return String::new();
    }
    let Some(time) =
        chrono::DateTime::from_timestamp(millis / 1000, ((millis % 1000) * 1_000_000) as u32)
    else {
        return String::new();
    };
    let local = time.with_timezone(&chrono::Local);
    if local.date_naive() == chrono::Local::now().date_naive() {
        local.format("%H:%M:%S").to_string()
    } else {
        local.format("%m-%d %H:%M").to_string()
    }
}

fn open_model_editor(desktop: &NativeDesktop, shared: &Arc<Mutex<Shared>>, key: Option<&str>) {
    let settings = desktop.get_desktop_settings();
    let editor = match key {
        Some(key) => {
            let found = settings
                .as_ref()
                .ok()
                .and_then(|settings| settings.models.iter().find(|model| model.key == key));
            let Some(record) = found else {
                notify(shared, "模型不存在");
                return;
            };
            ModelEditor {
                original_key: record.key.clone(),
                card: model_card(record),
                is_default: record.is_default,
                error: String::new(),
                probe_message: String::new(),
                probing: false,
                saving: false,
                candidate_options: Vec::new(),
                provider_base_urls: HashMap::from([(record.provider.clone(), record.base_url.clone())]),
            }
        }
        None => ModelEditor {
            original_key: String::new(),
            card: new_model_card(),
            is_default: false,
            error: String::new(),
            probe_message: String::new(),
            probing: false,
            saving: false,
            candidate_options: Vec::new(),
            provider_base_urls: HashMap::new(),
        },
    };
    if let Ok(mut state) = shared.lock() {
        state.editor = Some(editor);
        state.probe_message.clear();
        state.probed_context.clear();
        state.editor_rev = state.editor_rev.wrapping_add(1);
        state.touch();
    }
}

fn probe_model(
    desktop: Arc<NativeDesktop>,
    shared: Arc<Mutex<Shared>>,
    card: ModelCard,
    secret: String,
    original_key: String,
) {
    let provider = card.provider.to_string();
    let model = card.model.to_string();
    let base_url = card.base_url.to_string();
    thread::Builder::new()
        .name("wunder-android-probe".into())
        .spawn(move || {
            let api_key = if secret.trim().is_empty() {
                None
            } else {
                Some(secret.as_str())
            };
            // A blank key means "keep the stored secret"; the key-based probe
            // is the only path that can read it, because secrets never enter
            // the UI projection.
            let outcome = if api_key.is_none() && !original_key.is_empty() {
                desktop.probe_model_context_window(&original_key, None)
            } else {
                desktop.probe_model_window(&provider, &model, &base_url, api_key)
            };
            let (message, context) = match outcome {
                Ok(outcome) => (
                    outcome.message,
                    outcome.max_context.map(|value| value.to_string()),
                ),
                Err(error) => (format!("探测失败：{error:#}"), None),
            };
            if let Ok(mut state) = shared.lock() {
                if let Some(editor) = state.editor.as_mut() {
                    editor.probing = false;
                    editor.probe_message = message.clone();
                    if let Some(value) = &context {
                        editor.card.max_context = value.as_str().into();
                    }
                }
                state.probe_message = message;
                state.probed_context = context.unwrap_or_default();
                state.probe_rev = state.probe_rev.wrapping_add(1);
                state.editor_rev = state.editor_rev.wrapping_add(1);
                state.touch();
            }
        })
        .ok();
}

fn change_model_provider(shared: Arc<Mutex<Shared>>, provider: String) {
    let Ok(mut state) = shared.lock() else { return };
    let Some(editor) = state.editor.as_mut() else { return };
    let previous = editor.card.provider.to_string();
    let current_url = editor.card.base_url.to_string();
    editor.provider_base_urls.insert(previous, current_url);
    editor.card.provider = provider.clone().into();
    editor.card.base_url = editor
        .provider_base_urls
        .get(&provider)
        .cloned()
        .unwrap_or_else(|| model_preset_base_url(&provider).to_string())
        .into();
    state.editor_rev = state.editor_rev.wrapping_add(1);
    state.touch();
}

fn model_preset_base_url(provider: &str) -> &'static str {
    match provider {
        "openai" => "https://api.openai.com/v1",
        "anthropic" => "https://api.anthropic.com/v1",
        "google" => "https://generativelanguage.googleapis.com/v1beta/openai",
        "openrouter" => "https://openrouter.ai/api/v1",
        "deepseek" => "https://api.deepseek.com",
        "qwen" => "https://dashscope.aliyuncs.com/compatible-mode/v1",
        "moonshot" => "https://api.moonshot.ai/v1",
        "groq" => "https://api.groq.com/openai/v1",
        "mistral" => "https://api.mistral.ai/v1",
        "together" => "https://api.together.xyz/v1",
        "zai" => "https://api.z.ai/api/paas/v4",
        "minimax" => "https://api.minimax.io/v1",
        "xai" => "https://api.x.ai/v1",
        "cerebras" => "https://api.cerebras.ai/v1",
        "deepinfra" => "https://api.deepinfra.com/v1/openai",
        "fireworks" => "https://api.fireworks.ai/inference/v1",
        "nvidia" => "https://integrate.api.nvidia.com/v1",
        "perplexity" => "https://api.perplexity.ai",
        "ollama" => "http://127.0.0.1:11434/v1",
        "lmstudio" => "http://127.0.0.1:1234/v1",
        _ => "",
    }
}

fn probe_model_candidates(
    desktop: Arc<NativeDesktop>,
    shared: Arc<Mutex<Shared>>,
    model_key: String,
    provider: String,
    base_url: String,
    secret: String,
) {
    if let Ok(mut state) = shared.lock() {
        if let Some(editor) = state.editor.as_mut() {
            editor.probing = true;
            editor.probe_message.clear();
        }
        state.editor_rev = state.editor_rev.wrapping_add(1);
        state.touch();
    }
    thread::Builder::new()
        .name("wunder-android-model-candidates".into())
        .spawn(move || {
            let token = (!secret.trim().is_empty()).then_some(secret.as_str());
            let result = desktop.probe_model_candidates_for_model(
                Some(&model_key),
                &provider,
                &base_url,
                token,
            );
            if let Ok(mut state) = shared.lock() {
                if let Some(editor) = state.editor.as_mut() {
                    editor.probing = false;
                    match result {
                        Ok(candidates) => {
                            let current = editor.card.model.to_string();
                            if let Some(candidate) = candidates.iter().find(|candidate| {
                                candidate.model.eq_ignore_ascii_case(current.trim())
                            }) {
                                editor.card.api_mode = candidate.api_mode.clone().into();
                                editor.card.tool_call_mode = candidate.tool_call_mode.clone().into();
                            }
                            editor.candidate_options = candidates.into_iter().map(|candidate| candidate.model).collect();
                            editor.probe_message = "已获取模型候选".into();
                        }
                        Err(error) => {
                            editor.candidate_options.clear();
                            editor.probe_message = format!("获取模型候选失败：{error:#}");
                        }
                    }
                }
                state.editor_rev = state.editor_rev.wrapping_add(1);
                state.touch();
            }
        })
        .ok();
}

fn model_edit<'a>(card: &'a ModelCard, secret: &'a str, original_key: &'a str) -> ModelEdit<'a> {
    ModelEdit {
        key: card.key.as_str(),
        original_key,
        provider: card.provider.as_str(),
        model: card.model.as_str(),
        base_url: card.base_url.as_str(),
        api_key: secret,
        model_type: card.model_type.as_str(),
        temperature: card.temperature.as_str(),
        timeout_s: card.timeout_s.as_str(),
        max_output: card.max_output.as_str(),
        thinking_token_budget: card.thinking_token_budget.as_str(),
        max_rounds: card.max_rounds.as_str(),
        max_context: card.max_context.as_str(),
        history_compaction_ratio: card.history_compaction_ratio.as_str(),
        reasoning_effort: card.reasoning_effort.as_str(),
        simulation_speed: card.simulation_speed.as_str(),
        support_vision: card.support_vision,
        support_hearing: card.support_hearing,
        stream_include_usage: card.stream_include_usage,
        api_mode: card.api_mode.as_str(),
        tool_call_mode: if card.api_mode.eq_ignore_ascii_case("responses") {
            "freeform_call"
        } else {
            "function_call"
        },
        tts_voice: card.tts_voice.as_str(),
        tts_response_format: card.tts_response_format.as_str(),
        tts_speed: card.tts_speed.as_str(),
        tts_instructions: card.tts_instructions.as_str(),
        asr_language: card.asr_language.as_str(),
        asr_response_format: card.asr_response_format.as_str(),
        asr_temperature: card.asr_temperature.as_str(),
        asr_prompt: card.asr_prompt.as_str(),
        image_default_size: card.image_default_size.as_str(),
        image_max_size: card.image_max_size.as_str(),
        image_output_format: card.image_output_format.as_str(),
        image_steps: card.image_steps.as_str(),
        image_guidance_scale: card.image_guidance_scale.as_str(),
        image_negative_prompt: card.image_negative_prompt.as_str(),
        video_size: card.video_size.as_str(),
        video_seconds: card.video_seconds.as_str(),
        video_fps: card.video_fps.as_str(),
        video_num_frames: card.video_num_frames.as_str(),
        video_negative_prompt: card.video_negative_prompt.as_str(),
        video_steps: card.video_steps.as_str(),
        video_guidance_scale: card.video_guidance_scale.as_str(),
        video_guidance_scale_2: card.video_guidance_scale_2.as_str(),
        video_boundary_ratio: card.video_boundary_ratio.as_str(),
        video_flow_shift: card.video_flow_shift.as_str(),
        video_frame_interpolation: card.video_frame_interpolation,
        video_sync_mode: card.video_sync_mode,
        // 子智能体能力块只属于 LLM：非 LLM 不写启用、并发留空（原生侧按
        // 缺省 4 落库、能力块置 None），避免切换类型后残留一个假开启。
        subagent_enabled: card.subagent_enabled && card.model_type == "llm",
        subagent_max_concurrent: if card.model_type == "llm" {
            card.subagent_max_concurrent.as_str()
        } else {
            ""
        },
    }
}

fn new_model_card() -> ModelCard {
    ModelCard {
        key: "".into(),
        provider: "openai_compatible".into(),
        vendor: "".into(),
        model: "".into(),
        base_url: "".into(),
        model_type: "llm".into(),
        is_default: false,
        is_cloud: false,
        disabled: false,
        temperature: "0.7".into(),
        timeout_s: "120".into(),
        max_output: "32768".into(),
        thinking_token_budget: "32768".into(),
        max_rounds: "1000".into(),
        max_context: "262144".into(),
        history_compaction_ratio: "0.9".into(),
        reasoning_effort: "".into(),
        simulation_speed: "fast".into(),
        support_vision: true,
        support_hearing: false,
        stream_include_usage: true,
        api_mode: "chat_completions".into(),
        tool_call_mode: "function_call".into(),
        tts_voice: "".into(),
        tts_response_format: "".into(),
        tts_speed: "1".into(),
        tts_instructions: "".into(),
        asr_language: "".into(),
        asr_response_format: "".into(),
        asr_temperature: "0".into(),
        asr_prompt: "".into(),
        image_default_size: "".into(),
        image_max_size: "1440x1440".into(),
        image_output_format: "".into(),
        image_steps: "30".into(),
        image_guidance_scale: "7.5".into(),
        image_negative_prompt: "".into(),
        video_size: "".into(),
        video_seconds: "4".into(),
        video_fps: "24".into(),
        video_num_frames: "".into(),
        video_negative_prompt: "".into(),
        video_steps: "".into(),
        video_guidance_scale: "".into(),
        video_guidance_scale_2: "".into(),
        video_boundary_ratio: "".into(),
        video_flow_shift: "".into(),
        video_frame_interpolation: false,
        video_sync_mode: false,
        // 新建模型按「未勾选默认子智能体、并发 4」起步，与旧配置读出来的
        // 缺省投影一致（`DEFAULT_SUBAGENT_MAX_CONCURRENT`）。
        subagent_enabled: false,
        subagent_max_concurrent: "4".into(),
    }
}

fn model_card(record: &wunder_desktop::ModelRecord) -> ModelCard {
    ModelCard {
        key: record.key.as_str().into(),
        provider: record.provider.as_str().into(),
        vendor: record.vendor.as_str().into(),
        model: record.model.as_str().into(),
        base_url: record.base_url.as_str().into(),
        model_type: record.model_type.as_str().into(),
        is_default: record.is_default,
        is_cloud: false,
        disabled: !record.enabled,
        temperature: record.temperature.as_str().into(),
        timeout_s: record.timeout_s.as_str().into(),
        max_output: record.max_output.as_str().into(),
        thinking_token_budget: record.thinking_token_budget.as_str().into(),
        max_rounds: record.max_rounds.as_str().into(),
        max_context: record.max_context.as_str().into(),
        history_compaction_ratio: record.history_compaction_ratio.as_str().into(),
        reasoning_effort: record.reasoning_effort.as_str().into(),
        simulation_speed: record.simulation_speed.as_str().into(),
        support_vision: record.support_vision,
        support_hearing: record.support_hearing,
        stream_include_usage: record.stream_include_usage,
        api_mode: record.api_mode.as_str().into(),
        tool_call_mode: if record.api_mode.eq_ignore_ascii_case("responses") {
            "freeform_call".into()
        } else {
            "function_call".into()
        },
        tts_voice: record.tts_voice.as_str().into(),
        tts_response_format: record.tts_response_format.as_str().into(),
        tts_speed: record.tts_speed.as_str().into(),
        tts_instructions: record.tts_instructions.as_str().into(),
        asr_language: record.asr_language.as_str().into(),
        asr_response_format: record.asr_response_format.as_str().into(),
        asr_temperature: record.asr_temperature.as_str().into(),
        asr_prompt: record.asr_prompt.as_str().into(),
        image_default_size: record.image_default_size.as_str().into(),
        image_max_size: record.image_max_size.as_str().into(),
        image_output_format: record.image_output_format.as_str().into(),
        image_steps: record.image_steps.as_str().into(),
        image_guidance_scale: record.image_guidance_scale.as_str().into(),
        image_negative_prompt: record.image_negative_prompt.as_str().into(),
        video_size: record.video_size.as_str().into(),
        video_seconds: record.video_seconds.as_str().into(),
        video_fps: record.video_fps.as_str().into(),
        video_num_frames: record.video_num_frames.as_str().into(),
        video_negative_prompt: record.video_negative_prompt.as_str().into(),
        video_steps: record.video_steps.as_str().into(),
        video_guidance_scale: record.video_guidance_scale.as_str().into(),
        video_guidance_scale_2: record.video_guidance_scale_2.as_str().into(),
        video_boundary_ratio: record.video_boundary_ratio.as_str().into(),
        video_flow_shift: record.video_flow_shift.as_str().into(),
        video_frame_interpolation: record.video_frame_interpolation,
        video_sync_mode: record.video_sync_mode,
        subagent_enabled: record.subagent_enabled,
        subagent_max_concurrent: record.subagent_max_concurrent.as_str().into(),
    }
}

/// Stream threads currently executing in this process. The notification mirrors
/// 桌面版's "运行中 N 线程" title instead of phase detail.
#[cfg(target_os = "android")]
static RUNNING_TURNS: AtomicI32 = AtomicI32::new(0);

/// Releases the foreground notification and wake lock on every exit path of a
/// stream thread, including an unwind. The count stays authoritative when
/// another thread is still running.
#[cfg(target_os = "android")]
struct BusyGuard;

#[cfg(target_os = "android")]
impl BusyGuard {
    fn start() -> Self {
        let running = RUNNING_TURNS.fetch_add(1, Ordering::SeqCst) + 1;
        crate::android_host::set_busy(true);
        crate::android_host::set_running_threads(running);
        Self
    }
}

#[cfg(target_os = "android")]
impl Drop for BusyGuard {
    fn drop(&mut self) {
        let running = RUNNING_TURNS
            .fetch_sub(1, Ordering::SeqCst)
            .saturating_sub(1);
        if running > 0 {
            crate::android_host::set_running_threads(running);
        } else {
            crate::android_host::set_busy(false);
        }
    }
}

/// Keeps the foreground service and wake lock alive for the Ubuntu install
/// without counting as an agent thread, so the notification reads "正在安装
/// 运行环境…" instead of "运行中 1 线程". Released on every exit path.
#[cfg(target_os = "android")]
struct InstallGuard;

#[cfg(target_os = "android")]
impl InstallGuard {
    fn start() -> Self {
        crate::android_host::set_installing(true);
        Self
    }
}

#[cfg(target_os = "android")]
impl Drop for InstallGuard {
    fn drop(&mut self) {
        crate::android_host::set_installing(false);
    }
}

/// Coalesce model deltas into at most one published live frame per UI tick.
/// Structural or phase changes still publish immediately so 请求中/模型输出中,
/// tool admissions and question panels never wait for the frame budget.
const LIVE_PUBLISH_FRAME: Duration = Duration::from_millis(33);

/// 待发条最多列出并保存几条消息；再多就提示用户先撤下几条。与桌面版
/// `QueueStrip` 的行数上限一致，避免一条看不见的等待队列无限增长。
const WAITING_LIMIT: usize = 5;

/// 当前线程是否还有一轮正在执行。
///
/// `generating` 由本机直播流和打开线程时的快照共同维护，覆盖「刚提交」
/// 「正在流式输出」两种前台情形；目标在跑时即使没有直播流也还会自己续跑，
/// 所以一并算作忙，新消息不能插队。
fn thread_busy(shared: &Arc<Mutex<Shared>>, session: &str) -> bool {
    let state = shared.lock().unwrap();
    state.session_id == session && (state.generating || state.goal.active())
}

/// 组合一条从输入框发出的正文：面板答案在前，用户自己打的字作为补充。
/// 与桌面版 `native_chat.rs` 拼接「面板回复 + 用户补充」的形态一致。
fn composer_content(reply: &str, draft: &str) -> String {
    let reply = reply.trim();
    let draft = draft.trim();
    match (reply.is_empty(), draft.is_empty()) {
        (true, _) => draft.to_string(),
        (false, true) => reply.to_string(),
        (false, false) => {
            let mut content = reply.to_string();
            content.push_str("\n\n用户补充：");
            content.push_str(draft);
            content
        }
    }
}

/// 把一条消息交给引擎；线程正在运行时改为本地持有。
///
/// 这是安卓版对桌面版 `hold_locally` 那段的等价实现：运行中提交会被引擎排
/// 进线程队列，对话里随之多出一条「排队中」气泡和用户没要求的排队状态。消息
/// 先留在输入框上沿的待发条里，等当前回合落定后按普通发送发出。
fn submit_or_hold(
    desktop: Arc<NativeDesktop>,
    shared: Arc<Mutex<Shared>>,
    session: String,
    text: String,
    inquiry_turn_id: Option<String>,
) {
    if !thread_busy(&shared, &session) {
        start_stream(desktop, shared, session, text, inquiry_turn_id);
        return;
    }
    let mut state = shared.lock().unwrap();
    let held = state
        .waiting_turns
        .iter()
        .filter(|turn| turn.session == session)
        .count();
    if held >= WAITING_LIMIT {
        drop(state);
        notify(&shared, "等待发送的消息已满，请先撤下几条或稍候");
        return;
    }
    state.waiting_seq = state.waiting_seq.wrapping_add(1);
    let seq = state.waiting_seq;
    state.waiting_turns.push(WaitingTurn {
        queue_id: format!("waiting-{seq}"),
        client_message_id: format!("native-send-android-{seq}"),
        session,
        text,
        inquiry_turn_id,
    });
    state.waiting_rev = state.waiting_rev.wrapping_add(1);
    state.touch();
}

/// 从待发条取走一条消息。所有等待行的离开都走这里，保证 id 匹配与
/// 修订号自增只有一份实现。
fn take_waiting(shared: &Arc<Mutex<Shared>>, queue_id: &str) -> Option<WaitingTurn> {
    let mut state = shared.lock().unwrap();
    let index = state
        .waiting_turns
        .iter()
        .position(|turn| turn.queue_id == queue_id)?;
    let turn = state.waiting_turns.remove(index);
    state.waiting_rev = state.waiting_rev.wrapping_add(1);
    state.touch();
    Some(turn)
}

/// 撤下一条还没发出的消息。`refill` 为真时把文本退回输入框（编辑），
/// 否则直接丢弃（删除）。
fn withdraw_waiting(shared: &Arc<Mutex<Shared>>, queue_id: &str, refill: bool) {
    let Some(turn) = take_waiting(shared, queue_id) else {
        return;
    };
    if !refill {
        return;
    }
    let mut state = shared.lock().unwrap();
    if state.session_id == turn.session {
        state.pending_draft = Some(PendingDraft {
            text: turn.text,
        });
        state.touch();
    }
}

/// 插话：用户不再等这一轮结束。消息立刻交给引擎，并在引擎的队列行上提到
/// 下一个动作边界——与桌面版 `interject_waiting_turn` 同一语义。真正的提升
/// 发生在 `NativeChatEvent::Queued`，因为队列行要等引擎受理后才存在。
fn interject_waiting(desktop: &Arc<NativeDesktop>, shared: &Arc<Mutex<Shared>>, queue_id: &str) {
    let Some(turn) = take_waiting(shared, queue_id) else {
        return;
    };
    start_stream_with_id(
        desktop.clone(),
        shared.clone(),
        turn.session,
        turn.text,
        turn.inquiry_turn_id,
        Some(turn.client_message_id),
        true,
    );
}

/// 线程空闲下来时，把最早的一条待发消息真正发出去。
///
/// 只在消息所属线程就是当前线程时释放：窗口只有一个直播槽位，替用户没在看
/// 的线程启动回合会盖掉正在显示的这一屏。那条消息会等用户切回去时再发。
fn release_next_waiting(desktop: &Arc<NativeDesktop>, shared: &Arc<Mutex<Shared>>, session: &str) {
    let next = {
        let mut state = shared.lock().unwrap();
        if state.session_id != session || state.generating || state.goal.active() {
            return;
        }
        let Some(index) = state
            .waiting_turns
            .iter()
            .position(|turn| turn.session == session)
        else {
            return;
        };
        let turn = state.waiting_turns.remove(index);
        state.waiting_rev = state.waiting_rev.wrapping_add(1);
        state.touch();
        turn
    };
    start_stream_with_id(
        desktop.clone(),
        shared.clone(),
        session.to_string(),
        next.text,
        next.inquiry_turn_id,
        Some(next.client_message_id),
        false,
    );
}

fn start_stream(
    desktop: Arc<NativeDesktop>,
    shared: Arc<Mutex<Shared>>,
    session: String,
    text: String,
    inquiry_turn_id: Option<String>,
) {
    start_stream_with_id(desktop, shared, session, text, inquiry_turn_id, None, false);
}

/// 打开一次聊天流；带问询身份时失败就退回普通发送。
///
/// 用户一边在输入框里打字，一边让问询面板开着是很常见的：他把话直接说出来，
/// 而不是逐条点选。此时面板携带的等待回合身份可能已经被结算（另一处答过、
/// 目标回合续跑过），运行时会把整条消息判为「问询已不再等待」打回来。用户
/// 打的字不能因为一个过期的身份丢掉，所以去掉身份再提交一次。
fn open_chat_stream(
    desktop: &NativeDesktop,
    input: NativeChatInput,
) -> Result<NativeStream, String> {
    let fallback = input.inquiry_turn_id.is_some().then(|| NativeChatInput {
        inquiry_turn_id: None,
        ..input.clone()
    });
    match desktop.send_chat(input) {
        Ok(stream) => Ok(stream),
        Err(first) => match fallback {
            Some(fallback) => {
                // 等待回合的身份已经过期（别处答过、回合被结算）：字还是要送出去的。
                log::warn!("inquiry identity rejected by the runtime, resending as a plain turn");
                desktop
                    .send_chat(fallback)
                    .map_err(|second| format!("{first}；{second}"))
            }
            None => Err(first.to_string()),
        },
    }
}

/// 带提交 id 与插话标记的发送。
///
/// 插话需要两件事同时成立：这次提交带着自己的 `client_message_id`（引擎用它
/// 命名队列行），以及受理后立刻把那一行提到下一个动作边界。所以 id 必须一路
/// 传到 `NativeChatEvent::Queued` 才能完成提升。
fn start_stream_with_id(
    desktop: Arc<NativeDesktop>,
    shared: Arc<Mutex<Shared>>,
    session: String,
    text: String,
    inquiry_turn_id: Option<String>,
    client_message_id: Option<String>,
    interject: bool,
) {
    let interject_id = if interject {
        client_message_id.clone()
    } else {
        None
    };
    let input = NativeChatInput {
        session_id: session.clone(),
        content: text.clone(),
        client_message_id,
        reasoning_effort: None,
        inquiry_turn_id,
        attachments: Vec::new(),
    };
    // Publish the user bubble and 请求中 before the submit call, so the thread
    // reacts to the tap even when opening the lease or building the request
    // takes a moment. The live rows are replaced in place by the first stream
    // frame; a failed submit removes them again and restores the draft.
    let mut live = LiveTurn::new(text.clone());
    let initial_rows = live.rows();
    let stream_id = {
        let mut state = shared.lock().unwrap();
        state.generating = true;
        state.stopping = false;
        state.turn_phase = "requesting".into();
        state.turn_hint.clear();
        state.live_session = session.clone();
        state.live_stream_id = state.live_stream_id.wrapping_add(1);
        let stream_id = state.live_stream_id;
        state.live_root = live.root_id.clone();
        state.live_rows = initial_rows;
        // 新回合从旧清单接着显示：线程已经在跑，转轮先转起来（清单若已全部
        // 完成，胶囊按 plan-complete 显示对勾，不会跟着新回合重新转）。
        if !state.plan.steps.is_empty() && !state.plan.running {
            state.plan.running = true;
            state.plan_rev = state.plan_rev.wrapping_add(1);
        }
        // One clock for the stream and the UI tick: the first visible frame
        // already carries the start time, and the 1 Hz stopwatch keeps the
        // elapsed column moving while a tool runs without events.
        state.turn_started = Some(live.started_at);
        state.live_rev = state.live_rev.wrapping_add(1);
        state.stream_revision = state.stream_revision.wrapping_add(1);
        update_live_subtitle(&mut state, &live);
        state.touch();
        stream_id
    };
    let stream = match open_chat_stream(&desktop, input) {
        Ok(stream) => stream,
        Err(error) => {
            if let Ok(mut state) = shared.lock() {
                if state.live_stream_id == stream_id {
                    state.live_rows.clear();
                    state.live_root.clear();
                    state.live_session.clear();
                    state.turn_started = None;
                    state.generating = false;
                    settle_plan_spinner(&mut state);
                    state.pending_draft = Some(PendingDraft {
                        text,
                    });
                    state.live_rev = state.live_rev.wrapping_add(1);
                    state.stream_revision = state.stream_revision.wrapping_add(1);
                    state.notify(format!("发送失败：{error}"));
                    state.touch();
                }
            }
            return;
        }
    };
    thread::Builder::new()
        .name("wunder-android-stream".into())
        .spawn(move || {
            #[cfg(target_os = "android")]
            let _busy = BusyGuard::start();
            let mut stream = stream;
            let mut last_publish = Instant::now() - LIVE_PUBLISH_FRAME;
            let mut pending = false;
            // 这一轮是否真的发布过计划：没发过计划的回合结束时不替上一份
            // 清单猜完成。
            let mut plan_seen = false;
            loop {
                match stream.blocking_recv() {
                    Some(NativeChatEvent::Event(value)) => {
                        let phase_before = live.phase.clone();
                        let root_before = live.root_id.clone();
                        let tools_before = live.tool_count();
                        let raw = value
                            .get("event")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        apply_event(&mut live, &value);
                        if matches!(raw.as_str(), "question_panel" | "question_panel_clear") {
                            apply_inquiry_event(&shared, &value, &session);
                        }
                        if raw == "approval_request" {
                            apply_chat_approval(&shared, &value, &session);
                        }
                        if raw == "turn_terminal" {
                            clear_chat_approval(&shared, &session);
                        }
                        // Same rule as 桌面版's reducer: every event may carry
                        // occupancy (`context_usage`, `round_usage`, or a
                        // message-stats frame). Applying only the two named
                        // types left the gauge waiting for the durable refresh
                        // at settlement. A stream of a thread the user left
                        // must not paint over the visible one.
                        if let Ok(mut state) = shared.lock() {
                            if state.session_id == session {
                                apply_context_usage_locked(
                                    &mut state,
                                    wunder_desktop::NativeContextUsage::from_value(&value),
                                );
                            }
                        }
                        // 计划工具每次发布整份清单，实时覆盖计划面板；回合结束后
                        // 由落库投影接管。
                        if raw == "plan_update"
                            || value
                                .get("data")
                                .and_then(|data| data.get("source_event"))
                                .and_then(Value::as_str)
                                .is_some_and(|kind| kind == "plan_update")
                        {
                            plan_seen |= apply_plan_event(&shared, &session, &value);
                        }
                        pending = true;
                        // A new tool step, a new phase or a turn identity is
                        // structural: publish at once. Token deltas inside the
                        // same phase are coalesced onto the next frame.
                        let structural = live.phase != phase_before
                            || live.root_id != root_before
                            || live.tool_count() != tools_before
                            || matches!(
                                raw.as_str(),
                                "native_turn_identity"
                                    | "native_execution_identity"
                                    | "native_execution_started"
                                    | "native_execution_status"
                                    | "approval_request"
                                    | "turn_terminal"
                                    | "question_panel"
                                    | "question_panel_clear"
                                    | "error"
                                    | "tool_call"
                                    | "tool_start"
                                    | "tool_result"
                                    | "tool_output"
                                    | "compaction"
                                    | "compaction_start"
                                    | "compaction_completed"
                            );
                        if structural || last_publish.elapsed() >= LIVE_PUBLISH_FRAME {
                            publish_live(&shared, &session, stream_id, &mut live);
                            last_publish = Instant::now();
                            pending = false;
                        }
                    }
                    Some(NativeChatEvent::Queued) => {
                        // 插话：引擎已经把这次提交排进线程队列，现在把它的
                        // 队列行提到下一个动作边界。行是受理后才存在的，所以
                        // 提升只能放在这里，而不是发送之前。
                        if let Some(id) = interject_id.as_deref() {
                            if let Err(error) = desktop.interject_queue_turn(&session, id) {
                                log::warn!(
                                    "interject queue turn failed session={session}: {error}"
                                );
                            }
                        } else {
                            // 普通发送被排进运行时队列时，这一轮要等线程空下来才
                            // 真正开始。手机上不给回执的话，用户只会看到消息消失，
                            // 以为没发出去。
                            notify(&shared, "消息已排队，等当前回合结束后自动发出");
                        }
                    }
                    Some(NativeChatEvent::Finished) => {
                        log::info!("chat stream finished session={session}");
                        if pending {
                            publish_live(&shared, &session, stream_id, &mut live);
                        }
                        // A stream that produced neither text nor an error is
                        // an empty turn, not a successful reply. Surface it so
                        // the transcript cannot end in silence.
                        if live.answer.trim().is_empty()
                            && live.failure.is_none()
                            && live.tool_count() == 0
                        {
                            live.failure = Some("模型未返回内容，请重试".into());
                            publish_live(&shared, &session, stream_id, &mut live);
                        }
                        break;
                    }
                    Some(NativeChatEvent::Failed(message)) => {
                        log::warn!("chat stream failed session={session}: {message}");
                        notify(&shared, message.clone());
                        live.failure = Some(message);
                        publish_live(&shared, &session, stream_id, &mut live);
                        break;
                    }
                    None => {
                        // The producer disappeared without a terminal event.
                        // Never let that look like a completed turn.
                        log::warn!("chat stream disconnected session={session}");
                        let message = "对话已中断，请重试".to_string();
                        notify(&shared, message.clone());
                        live.failure = Some(message);
                        publish_live(&shared, &session, stream_id, &mut live);
                        break;
                    }
                }
            }
            // The floating companion reads the settled phase and bubble hint
            // from the shared projection. A newer stream or a thread switch
            // owns the slot now; this late result must not paint over it.
            if let Ok(mut state) = shared.lock() {
                if state.live_stream_id == stream_id && state.session_id == session {
                    state.turn_phase = if live.failure.is_some() {
                        "error".into()
                    } else {
                        live.phase.clone()
                    };
                    state.turn_hint =
                        project::bubble_hint(live.failure.as_deref().unwrap_or(&live.answer));
                }
            }
            // The compact post-finish snapshot carries no rounds, so it must
            // not overwrite the durable projection: load the detailed turns so
            // the settled turn keeps its work-process rows.
            let snapshot = desktop.read_chat_snapshot(&session).ok();
            let title = snapshot
                .as_ref()
                .map(|snapshot| snapshot.session.title.clone())
                .filter(|title| !title.trim().is_empty());
            let snapshot_status = snapshot
                .as_ref()
                .map(|snapshot| snapshot.session.runtime_status.clone())
                .filter(|status| {
                    !matches!(
                        status.as_str(),
                        "" | "idle" | "ready" | "running" | "queued" | "pending" | "streaming"
                    )
                })
                .unwrap_or_default();
            // 收尾时回读的详细回合比实时帧更完整；只有读成功才敢用它覆盖屏幕
            // 上的计划，否则一次失败的读取会把最后几步退回去。
            let mut detailed_loaded = false;
            if let Ok(turns) = desktop.load_chat_turns(&session) {
                if let Ok(mut state) = shared.lock() {
                    if state.session_id == session {
                        detailed_loaded = true;
                        merge_turns(&mut state.durable_turns, turns);
                        let rows =
                            project_turns_preserving(&state.durable_turns, &state.durable_rows);
                        // 同一批回合可能已经由 watcher 发布过：只有真正换了
                        // 行才推进修订号，免得收尾时白白重建一次时间线。
                        publish_durable_rows(&mut state, rows);
                        restore_pending_inquiry(&mut state, &session);
                        if let Some(title) = title {
                            state.title = title;
                        }
                        if state.live_stream_id == stream_id {
                            state.subtitle =
                                status_subtitle(state.workspace.as_str(), &snapshot_status);
                        }
                    }
                }
            }
            if let Ok(mut state) = shared.lock() {
                // A completed snapshot sometimes lands before the runtime
                // commits the answer. Keep the live rows in that case so the
                // reply the user just watched does not vanish; the UI filters
                // the rows that the durable copy already carries. When the
                // stream never received a turn identity, fall back to matching
                // the settled body/error text instead of the root id.
                if state.live_stream_id == stream_id && state.live_session == session {
                    let visible = state.session_id == session;
                    let covered = visible && live_covered(&state.durable_rows, &live);
                    // Leaving the thread does not stop the turn: drop the
                    // hidden tail instead of holding it for the next selection,
                    // but never touch the generating flag of the thread the
                    // user is actually looking at.
                    if covered || !visible || state.live_rows.is_empty() {
                        state.live_rows.clear();
                        state.live_root.clear();
                    }
                    state.live_session.clear();
                    // The stopwatch belongs to the stream that just settled;
                    // the durable footer carries the final value from here.
                    state.turn_started = None;
                    state.live_rev = state.live_rev.wrapping_add(1);
                    if visible {
                        // 停止/失败/等待问询的回合不算“做完”，不能替模型猜完成。
                        let turn_ok = live.failure.is_none()
                            && !state.stopping
                            && state.inquiry.is_none()
                            && state.chat_approval.is_none();
                        // 这一轮没有发布过计划时，屏幕上的清单属于上一轮：
                        // 可以继续显示，但不能把它当成这一轮的进度收口。
                        let last_plan = state
                            .durable_turns
                            .last()
                            .filter(|turn| live.root_id != "live" && turn.root_id == live.root_id)
                            .and_then(|turn| turn.plan.as_ref())
                            .map(plan_of_view);
                        let plan_published = plan_seen || last_plan.is_some();
                        state.generating = false;
                        state.stopping = false;
                        // 落库回合是收尾时的权威计划：实时帧可能被后面的传输帧
                        // 挤掉，或晚于收尾到达，屏幕上就会停在旧的进度。只看
                        // 最后一轮的计划，避免在提交滞后时退回更早的清单。
                        if detailed_loaded {
                            if let Some((explanation, steps)) = last_plan {
                                if !steps.is_empty() {
                                    set_plan(&mut state, explanation, steps, false);
                                }
                            }
                        }
                        // 线程停下后计划胶囊不再转；全部完成的清单在这里打钩。
                        finish_plan_after_turn(&mut state, turn_ok && plan_published);
                    }
                    state.stream_revision = state.stream_revision.wrapping_add(1);
                    state.touch();
                }
            }
            // 这一轮落定后，本窗口替它保管的下一条消息可以出发了。放在清理
            // 之后，`generating` 已经归位；若投递失败又把它还回了草稿，这里的
            // 判断依然成立，用户按发送即可重发。
            release_next_waiting(&desktop, &shared, &session);
            refresh_context_usage(&desktop, &shared, &session);
            refresh_context_window(&desktop, &shared, &session);
            let active = shared
                .lock()
                .map(|state| state.session_id.clone())
                .unwrap_or_default();
            refresh_sessions(&desktop, &shared, Some(&active));
        })
        .ok();
}

/// Thread subtitle from a durable runtime status phrase. English runtime
/// values (`running`, `idle`, `completed`) become the same Chinese labels the
/// transcript footer uses; an idle or settled thread keeps only the workspace.
fn status_subtitle(workspace: &str, status: &str) -> String {
    let label = project::status_metric(status)
        .map(|(_, value)| value)
        .unwrap_or_default();
    join_status(workspace, &label)
}

fn join_status(workspace: &str, label: &str) -> String {
    [label, workspace]
        .iter()
        .filter(|part| !part.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Mirror the live phase into the thread subtitle so the header reflects the
/// same 请求中/模型输出中/使用工具中 status as the transcript footer. Returns
/// whether the subtitle changed, so steady streaming frames do not bump the
/// scalar revision on every token.
fn update_live_subtitle(state: &mut Shared, live: &LiveTurn) -> bool {
    let Some((_, label)) = project::live_status_metric(&live.phase) else {
        return false;
    };
    let subtitle = join_status(state.workspace.as_str(), &label);
    if state.subtitle == subtitle {
        return false;
    }
    state.subtitle = subtitle;
    true
}

fn publish_live(shared: &Arc<Mutex<Shared>>, session: &str, stream_id: u64, live: &mut LiveTurn) {
    // The identity frame can trail an early status frame. Adopt the durable
    // root of the just-submitted turn as soon as it appears, so the live rows
    // and the durable copy of the same turn share one identity and the tick
    // can hide the stale copy instead of rendering both.
    if live.root_id == "live" {
        if let Ok(state) = shared.lock() {
            if state.session_id == session {
                if let Some(root) = project::running_root_for_text(&state.durable_rows, &live.user)
                {
                    live.root_id = root;
                }
            }
        }
    }
    let mut rows = live.rows();
    if let Ok(mut state) = shared.lock() {
        // A replaced stream (another submit took the live slot, or the user
        // switched threads) must not paint its tail into the transcript.
        if state.live_stream_id != stream_id
            || state.session_id != session
            || state.live_session != session
        {
            return;
        }
        // A fold tap writes straight into the published live rows. Carry those
        // choices across stream frames by row/child identity; the live turn is
        // the only writer of these ids, so no stale turn can match them.
        if state.live_root == live.root_id {
            let opens: std::collections::HashMap<&str, bool> = state
                .live_rows
                .iter()
                .filter(|row| row.foldable)
                .map(|row| (row.id.as_str(), row.open))
                .collect();
            let child_opens: std::collections::HashMap<&str, bool> = state
                .live_rows
                .iter()
                .flat_map(|row| row.process_children.iter())
                .map(|child| (child.id.as_str(), child.open))
                .collect();
            let child_manual: std::collections::HashMap<&str, bool> = state
                .live_rows
                .iter()
                .flat_map(|row| row.process_children.iter())
                .map(|child| (child.id.as_str(), child.manual))
                .collect();
            for row in &mut rows {
                if let Some(open) = opens.get(row.id.as_str()) {
                    row.open = *open;
                }
                for child in &mut row.process_children {
                    // 只有用户亲手点过的条目沿用旧状态；命令输出的自动展开/
                    // 收起每一帧都按最新执行状态重算。
                    if !child_manual
                        .get(child.id.as_str())
                        .copied()
                        .unwrap_or(false)
                    {
                        continue;
                    }
                    child.manual = true;
                    if let Some(open) = child_opens.get(child.id.as_str()) {
                        child.open = *open;
                    }
                }
            }
        }
        // A frame that repeats the same rows (an event that only refreshes
        // metadata, the same throttled tick twice) must not look like new
        // output: bumping the revisions re-armed follow and replaced the live
        // tail for no visible change.
        let changed = state.live_root != live.root_id || !same_rows(&state.live_rows, &rows);
        state.live_session = session.to_owned();
        state.live_root = live.root_id.clone();
        state.turn_phase = live.phase.clone();
        // Selecting a thread mid-run reads a snapshot that may still say
        // idle. A live frame proves the turn is running, so it re-asserts the
        // busy flag instead of leaving the status footer non-authoritative.
        state.generating = true;
        if changed {
            state.live_rows = rows;
            state.live_rev = state.live_rev.wrapping_add(1);
            state.stream_revision = state.stream_revision.wrapping_add(1);
        }
        if update_live_subtitle(&mut state, live) {
            state.touch();
        }
    }
}

fn durable_has_body(rows: &[RowData], root: &str) -> bool {
    !root.is_empty()
        && root != "live"
        && rows.iter().any(|row| {
            row.id
                .strip_prefix(root)
                .and_then(|rest| rest.strip_prefix('-'))
                .is_some_and(|rest| rest.starts_with("body") || rest.starts_with("error"))
        })
}

/// True once the durable projection carries the just-finished live turn.
/// Matching by root id is preferred; matching the settled text keeps the
/// fallback working for streams that failed before publishing an identity.
/// An intermediate round's body must not count as coverage, or the answer the
/// user just watched is cleared before the final commit lands.
fn live_covered(rows: &[RowData], live: &LiveTurn) -> bool {
    let root = live.root_id.as_str();
    let belongs = |row: &RowData| {
        !root.is_empty()
            && root != "live"
            && (row.id == root
                || row
                    .id
                    .strip_prefix(root)
                    .is_some_and(|rest| rest.starts_with('-')))
    };
    if !live.answer.trim().is_empty() {
        let answer = live.answer.trim();
        if root.is_empty() || root == "live" {
            // Identity-less streams fall back to the settled text; the durable
            // watcher may have committed the same answer under its own root.
            return rows
                .iter()
                .rev()
                .find(|row| row.kind == project::KIND_BODY)
                .is_some_and(|row| row.text.trim() == answer);
        }
        return rows
            .iter()
            .filter(|row| belongs(row) && row.kind == project::KIND_BODY)
            .any(|row| row.text.trim() == answer);
    }
    if let Some(message) = &live.failure {
        let message = message.trim();
        if root.is_empty() || root == "live" {
            return rows
                .iter()
                .rev()
                .find(|row| row.kind == project::KIND_ERROR)
                .is_some_and(|row| row.text.trim() == message);
        }
        return rows
            .iter()
            .filter(|row| belongs(row) && row.kind == project::KIND_ERROR)
            .any(|row| row.text.trim() == message);
    }
    durable_has_body(rows, root)
}

fn apply_event(live: &mut LiveTurn, value: &Value) {
    use wunder_desktop::native::NativeMessageStats;

    let raw = value
        .get("event")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let envelope = value.get("data").unwrap_or(value);
    // Tool frames keep their fields on the envelope; every other frame nests
    // one `data` object. Descending blindly into `data` hid the tool name and
    // arguments until the result frame repeated them.
    let data = if envelope.get("tool").is_some() || envelope.get("tool_name").is_some() {
        envelope
    } else {
        envelope.get("data").unwrap_or(envelope)
    };
    // The online stream collapses every `*_delta` frame into
    // `thread_item_delta` and keeps the semantic type in `source_event`.
    let kind = if raw == "thread_item_delta" {
        data.get("source_event")
            .and_then(Value::as_str)
            .unwrap_or(raw)
    } else {
        raw
    };
    // Round identity of the model frame. A reasoning entry belongs to one
    // round; the next round (or continuation execution) opens a new one.
    let round = data["model_round"].as_i64().unwrap_or(live.round);
    let model_frame = matches!(
        kind,
        "llm_output_delta"
            | "llm_output"
            | "llm_request"
            | "delta"
            | "final"
            | "reasoning"
            | "reasoning_delta"
    );
    if let Some(execution) = data
        .get("turn_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    {
        if live.execution.is_empty() {
            live.execution = execution.to_owned();
        } else if live.execution != execution && model_frame {
            // A late frame from an execution this turn already replaced must
            // not reopen an older round's thinking or answer.
            return;
        }
    }
    if round > live.round && live.round > 0 && model_frame {
        live.close_reason(STATUS_DONE);
    }

    if let Some(round) = data["user_round"]
        .as_i64()
        .or_else(|| envelope["user_round"].as_i64())
        .filter(|round| *round > 0)
    {
        live.user_round = round;
    }

    match kind {
        "native_turn_identity" | "native_execution_identity" => {
            if let Some(root) = data
                .get("root_turn_id")
                .and_then(Value::as_str)
                .filter(|root| !root.is_empty())
            {
                live.root_id = root.to_owned();
            }
        }
        "native_execution_started" => {
            // Background goal executions restart model_round at one while the
            // same user turn keeps its earlier steps.
            live.close_reason(STATUS_DONE);
            live.round = 0;
            live.status = STATUS_RUNNING;
            live.phase = "requesting".into();
            if let Some(execution) = data
                .get("turn_id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
            {
                live.execution = execution.to_owned();
            }
            if let Some(root) = data
                .get("root_turn_id")
                .and_then(Value::as_str)
                .filter(|root| !root.is_empty())
            {
                live.root_id = root.to_owned();
            }
        }
        "native_execution_status" => {
            match data.get("status").and_then(Value::as_str).unwrap_or("") {
                "queued" | "pending" => {
                    live.status = STATUS_RUNNING;
                    live.phase = "queued".into();
                }
                "waiting_input" | "waiting_user_input" | "waiting_approval" => {
                    live.close_reason(STATUS_DONE);
                    live.phase = "waiting".into();
                }
                "cancelled" | "canceled" | "interrupted" | "stopped" => {
                    live.close_reason(STATUS_STOPPED);
                    live.status = STATUS_STOPPED;
                    live.phase = "stopped".into();
                }
                "failed" | "error" | "rejected" => {
                    live.close_reason(STATUS_FAILED);
                    live.status = STATUS_FAILED;
                    live.phase = "error".into();
                }
                _ => {
                    live.status = STATUS_RUNNING;
                    live.phase = "requesting".into();
                }
            }
            if let Some(stats) = event_message_stats(data) {
                live.stats = stats;
            }
        }
        "reasoning" => {
            if let Some(text) = data
                .get("delta")
                .and_then(Value::as_str)
                .or_else(|| data.get("reasoning").and_then(Value::as_str))
            {
                live.append_reasoning(round, text, true);
                live.round = live.round.max(round);
            }
        }
        "reasoning_delta" => {
            if let Some(delta) = data
                .get("delta")
                .and_then(Value::as_str)
                .or_else(|| data.get("reasoning_delta").and_then(Value::as_str))
            {
                live.append_reasoning(round, delta, false);
                live.round = live.round.max(round);
            }
        }
        "llm_request" => {
            // Admission of a model call: the previous thought is finished.
            live.close_reason(STATUS_DONE);
            live.phase = "requesting".into();
        }
        "llm_output_delta" | "delta" => {
            if let Some(reasoning) = data
                .get("reasoning_delta")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
            {
                live.append_reasoning(round, reasoning, false);
                live.round = live.round.max(round);
            }
            if let Some(delta) = data
                .get("delta")
                .and_then(Value::as_str)
                .or_else(|| data.get("content").and_then(Value::as_str))
            {
                if !delta.is_empty() {
                    live.close_reason(STATUS_DONE);
                    live.round = live.round.max(round);
                    live.answer.push_str(delta);
                    live.phase = "outputting".into();
                }
            }
        }
        "llm_output" | "final" => {
            if let Some(reasoning) = data
                .get("reasoning_delta")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
            {
                live.append_reasoning(round, reasoning, false);
            }
            // Reasoning reaches the phone once, here: the full text from this
            // frame (or the staged deltas). Streaming it into the thinking box
            // token by token forced a relayout on every frame.
            live.finalize_reasoning(round, data.get("reasoning").and_then(Value::as_str));
            // The round's usage and stream timing are known only now, so the
            // thinking entry takes its right-hand columns before the answer or
            // a tool call closes it.
            let (round_tokens, round_duration) =
                wunder_desktop::NativeWorkflowEntry::model_round_metrics(data);
            live.set_reason_metrics(&round_tokens, &round_duration);
            if let Some(answer) = data
                .get("answer")
                .and_then(Value::as_str)
                .or_else(|| data.get("content").and_then(Value::as_str))
                .filter(|answer| !answer.is_empty())
            {
                live.close_reason(STATUS_DONE);
                live.answer = answer.to_owned();
            }
            if let Some(stats) = event_message_stats(data) {
                live.stats = stats;
            }
            if kind == "final" {
                live.close_reason(project::STATUS_DONE);
                live.status = project::STATUS_DONE;
                live.phase = "done".into();
            }
        }
        "native_stats" => {
            let stats = data
                .get("message_stats")
                .or_else(|| data.get("data"))
                .unwrap_or(data);
            let parsed = NativeMessageStats::from_payload(stats);
            if !parsed.is_empty() {
                live.stats = parsed;
            }
        }
        "context_usage" | "round_usage" => {
            let usage = wunder_desktop::NativeContextUsage::from_value(value);
            if let Some(used) = usage.used {
                live.stats.context_tokens = Some(used);
            }
        }
        "tool_call" | "tool_start" | "tool_result" | "tool_output" => {
            let pending = matches!(kind, "tool_call" | "tool_start");
            if pending {
                // The model acted: its current thinking entry is complete. A
                // late result frame of an older call must not close a newer
                // thought, so only admission closes it.
                live.close_reason(STATUS_DONE);
            }
            let id = data
                .get("tool_call_id")
                .or_else(|| data.get("item_id"))
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .unwrap_or("tool");
            let title = data
                .get("tool")
                .or_else(|| data.get("tool_name"))
                .and_then(Value::as_str)
                .unwrap_or("工具");
            let failed = data["success"] == false
                || data["ok"] == false
                || data["result"]["ok"] == false
                || data["result"]["success"] == false;
            let state = if pending {
                "running"
            } else if failed {
                "failed"
            } else {
                "completed"
            };
            // The stream attaches the rendered result to the frame envelope
            // (`display_result`), exactly where 桌面版's reducer reads it. It is
            // never inside the event payload, so looking there left every tool
            // row blank when expanded. Recompute from the payload as a
            // fallback (replay/queue frames carry no envelope rendering).
            let detail = value
                .get("display_result")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| {
                    data.get("display_result")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| {
                    wunder_desktop::tool_result_display::tool_result_display(title, data, pending)
                });
            let entry = NativeWorkflowEntry::from_payload(id, title, detail, state, data);
            let label = project::tool_label_for_entry(&entry);
            let icon = project::tool_icon_key(&entry.title).to_string();
            let target = project::tool_target(&entry);
            if let Some(existing) = live.tool_mut(&entry.id) {
                existing.title = label;
                existing.tool_icon = icon;
                existing.state = entry.state;
                existing.target = target;
                existing.sections = entry.sections;
                existing.patch = entry.patch_files;
                if !entry.preview.is_empty() {
                    existing.summary = entry.preview;
                }
                if !entry.detail.is_empty() {
                    existing.detail = entry.detail;
                }
                existing.command_output = entry.command_output;
                existing.command_meta = entry.command_meta;
                existing.tokens = entry.tokens;
                existing.duration = entry.duration;
            } else {
                live.push_tool(project::LiveTool {
                    id: entry.id,
                    title: label,
                    command: project::is_command_tool(&entry.title),
                    tool_icon: icon,
                    summary: entry.preview,
                    state: entry.state,
                    detail: entry.detail,
                    command_output: entry.command_output,
                    command_meta: entry.command_meta,
                    target,
                    sections: entry.sections,
                    patch: entry.patch_files,
                    tokens: entry.tokens,
                    duration: entry.duration,
                });
            }
            live.phase = if pending { "tool" } else { "requesting" }.into();
        }
        "command_session_start"
        | "command_session_delta"
        | "command_session_status"
        | "command_session_exit"
        | "command_session_summary" => {
            live.close_reason(STATUS_DONE);
            let session = data
                .get("command_session_id")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !session.is_empty() {
                let index = data
                    .get("command_index")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let key = format!("{session}#{index}");
                let id = data
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .unwrap_or(key.as_str())
                    .to_owned();
                let tool = data
                    .get("tool_display_name")
                    .and_then(Value::as_str)
                    .unwrap_or("运行命令");
                let mut output = live.command_output.get(&key).cloned().unwrap_or_default();
                if let Some(delta) = data.get("delta").and_then(Value::as_str) {
                    output.push_str(delta);
                    if output.len() > 12_000 {
                        let mut start = output.len() - 12_000;
                        while start < output.len() && !output.is_char_boundary(start) {
                            start += 1;
                        }
                        output = output.split_off(start);
                    }
                    live.command_output.insert(key.clone(), output.clone());
                }
                let command = data.get("command").and_then(Value::as_str).unwrap_or("");
                let terminal = matches!(kind, "command_session_exit" | "command_session_summary");
                let exit_code = data.get("exit_code").and_then(Value::as_i64);
                let failed = exit_code.is_some_and(|code| code != 0)
                    || data["success"] == false
                    || data["ok"] == false
                    || matches!(
                        data.get("status").and_then(Value::as_str),
                        Some("failed" | "failed_to_start")
                    );
                let cancelled = matches!(
                    data.get("status").and_then(Value::as_str),
                    Some("cancelled" | "canceled")
                );
                let state = if !terminal {
                    "running"
                } else if failed {
                    "failed"
                } else {
                    "completed"
                };
                let status_label = if cancelled {
                    "已取消"
                } else if !terminal {
                    "运行中"
                } else if failed {
                    "失败"
                } else {
                    "完成"
                };
                let mut detail = format!("执行 · {status_label}");
                if !command.is_empty() {
                    detail.push('\n');
                    detail.push_str(&command.chars().take(240).collect::<String>());
                }
                if !output.is_empty() {
                    detail.push('\n');
                    detail.push_str(&command_tail(&output));
                }
                if let Some(code) = exit_code {
                    detail.push_str(&format!("\nexit {code}"));
                }
                let summary = command
                    .lines()
                    .next()
                    .map(|line| line.trim().chars().take(120).collect::<String>())
                    .filter(|line| !line.is_empty())
                    .unwrap_or_else(|| status_label.to_string());
                let mut command_payload = data.clone();
                command_payload["result"] = serde_json::json!({"data": {
                    "command": command, "output": command_tail(&output), "cwd": data["cwd"],
                    "status": data["status"], "exit_code": exit_code
                }});
                let entry = NativeWorkflowEntry::from_payload(
                    id.as_str(),
                    tool,
                    detail,
                    state,
                    &command_payload,
                );
                if let Some(existing) = live.tool_mut(&id) {
                    existing.title = project::tool_label_for_entry(&entry);
                    existing.state = entry.state;
                    existing.summary = summary;
                    existing.detail = entry.detail;
                    existing.command_output = entry.command_output;
                    existing.command_meta = entry.command_meta;
                } else {
                    let label = project::tool_label_for_entry(&entry);
                    live.push_tool(project::LiveTool {
                        id: entry.id,
                        title: label,
                        // 命令会话（写入 stdin / 等待）不是执行命令本身。
                        command: false,
                        tool_icon: "terminal".into(),
                        summary,
                        state: entry.state,
                        detail: entry.detail,
                        command_output: entry.command_output,
                        command_meta: entry.command_meta,
                        target: String::new(),
                        sections: Vec::new(),
                        patch: Vec::new(),
                        tokens: String::new(),
                        duration: String::new(),
                    });
                }
                live.phase = "tool".into();
            }
        }
        "compaction" | "compaction_completed" | "compaction_start" | "compaction_progress" => {
            live.close_reason(STATUS_DONE);
            let summary = data
                .get("summary_text")
                .and_then(Value::as_str)
                .unwrap_or("上下文压缩");
            let running = matches!(kind, "compaction_start" | "compaction_progress")
                || matches!(data.get("status").and_then(Value::as_str), Some("running"));
            let id = data
                .get("item_id")
                .or_else(|| data.get("compaction_id"))
                .and_then(Value::as_str)
                .unwrap_or("compaction")
                .to_owned();
            let state = if running { "running" } else { "completed" };
            if let Some(existing) = live.tool_mut(&id) {
                existing.state = state.into();
                existing.summary = summary.to_owned();
            } else {
                live.push_tool(project::LiveTool {
                    id,
                    title: "上下文压缩".into(),
                    command: false,
                    tool_icon: "compress".into(),
                    summary: summary.to_owned(),
                    state: state.into(),
                    detail: summary.to_owned(),
                    command_output: String::new(),
                    command_meta: String::new(),
                    target: String::new(),
                    sections: Vec::new(),
                    patch: Vec::new(),
                    tokens: String::new(),
                    duration: String::new(),
                });
            }
            live.phase = if running { "compacting" } else { "requesting" }.into();
        }
        "question_panel" => {
            live.close_reason(STATUS_DONE);
            live.question_panel = Some(data.clone());
            live.phase = "waiting".into();
        }
        "question_panel_clear" => {
            live.question_panel = None;
            live.phase = "requesting".into();
        }
        "turn_terminal" => {
            if let Some(stats) = event_message_stats(data) {
                live.stats = stats;
            }
            let status = data
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("completed");
            let (kind_status, phase) = match status {
                "cancelled" | "canceled" | "stopped" | "interrupted" => (STATUS_STOPPED, "stopped"),
                "failed" | "error" | "rejected" => (STATUS_FAILED, "error"),
                "waiting_input" | "waiting_user_input" | "waiting_approval" => {
                    (STATUS_RUNNING, "waiting")
                }
                _ => (project::STATUS_DONE, "done"),
            };
            live.close_reason(kind_status);
            live.status = kind_status;
            live.phase = phase.into();
            if matches!(status, "failed" | "error" | "rejected") {
                if let Some(message) = data
                    .get("message")
                    .or_else(|| data.get("error"))
                    .and_then(Value::as_str)
                {
                    live.failure = Some(message.to_owned());
                }
            }
        }
        "error" => {
            live.close_reason(STATUS_FAILED);
            if let Some(message) = data
                .get("message")
                .or_else(|| data.get("error_message"))
                .and_then(Value::as_str)
            {
                live.failure = Some(message.to_owned());
            }
            live.phase = "error".into();
        }
        _ => {}
    }
}

fn event_message_stats(data: &Value) -> Option<wunder_desktop::native::NativeMessageStats> {
    let stats = data
        .get("message_stats")
        .or_else(|| data.pointer("/meta/message_stats"))?;
    let parsed = wunder_desktop::native::NativeMessageStats::from_payload(stats);
    (!parsed.is_empty()).then_some(parsed)
}

fn command_tail(output: &str) -> String {
    const MAX_LINES: usize = 10;
    const MAX_CHARS: usize = 1200;
    let mut lines: Vec<&str> = output.lines().collect();
    if lines.len() > MAX_LINES {
        lines = lines.split_off(lines.len() - MAX_LINES);
    }
    let mut text = lines.join("\n");
    if text.chars().count() > MAX_CHARS {
        let tail: String = text
            .chars()
            .skip(text.chars().count() - MAX_CHARS)
            .collect();
        text = format!("…{tail}");
    }
    text
}

#[cfg(test)]
mod session_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn model_card_fixture(key: &str, is_default: bool) -> ModelCard {
        ModelCard {
            key: key.into(),
            model: key.into(),
            model_type: "llm".into(),
            is_default,
            ..Default::default()
        }
    }

    /// 删除当前模型后，输入框上的模型名必须立刻落到新的默认模型上，而不是
    /// 继续显示配置里已经不存在的键。
    #[test]
    fn deleting_the_current_model_falls_back_to_the_default() {
        let mut state = Shared::default();
        state.model_key = "doomed".into();
        state.model_name = "doomed".into();
        state.model_pinned = true;
        let models = vec![model_card_fixture("spare", true)];
        reconcile_model_selection(&mut state, &models, None);
        assert_eq!(state.model_key, "spare");
        assert_eq!(state.model_name, "spare");
        assert!(!state.model_pinned);
    }

    /// 没有手动钉住模型的线程跟随默认位：第一个真实模型接管默认位后，
    /// 输入框上的名字也要跟着换。
    #[test]
    fn an_unpinned_thread_follows_a_new_default() {
        let mut state = Shared::default();
        state.model_key = "old-default".into();
        state.model_name = "old-default".into();
        let models = vec![
            model_card_fixture("old-default", false),
            model_card_fixture("new-default", true),
        ];
        reconcile_model_selection(&mut state, &models, None);
        assert_eq!(state.model_key, "new-default");
        assert_eq!(state.model_name, "new-default");
    }

    /// 改名不应把钉住该模型的线程甩回默认模型。
    #[test]
    fn a_rename_keeps_the_pinned_thread_on_the_same_entry() {
        let mut state = Shared::default();
        state.model_key = "old-key".into();
        state.model_name = "old-key".into();
        state.model_pinned = true;
        let models = vec![
            model_card_fixture("new-key", false),
            model_card_fixture("spare", true),
        ];
        reconcile_model_selection(&mut state, &models, Some(("old-key", "new-key")));
        assert_eq!(state.model_key, "new-key");
        assert_eq!(state.model_name, "new-key");
        assert!(state.model_pinned);
    }

    /// 非会话类型的默认位不能出现在输入框上。
    #[test]
    fn the_composer_default_is_the_conversational_slot() {
        let mut embedding = model_card_fixture("embedding-model", true);
        embedding.model_type = "embedding".into();
        let models = vec![embedding, model_card_fixture("chat-model", true)];
        assert_eq!(default_llm_key(&models).as_deref(), Some("chat-model"));
    }

    /// 线程钉住的模型被改成非会话类型后，运行时已不再采用这个钉住，输入框
    /// 也不能继续显示它。
    #[test]
    fn a_pin_to_a_non_conversational_model_falls_back() {
        let mut state = Shared::default();
        state.model_key = "embedding-model".into();
        state.model_name = "embedding-model".into();
        state.model_pinned = true;
        let mut embedding = model_card_fixture("embedding-model", false);
        embedding.model_type = "embedding".into();
        let models = vec![embedding, model_card_fixture("chat-model", true)];
        reconcile_model_selection(&mut state, &models, None);
        assert_eq!(state.model_key, "chat-model");
        assert!(!state.model_pinned);
    }

    /// watcher 会重复发布同一批提交边界，收尾回读也会再读一遍同样的回合。
    /// 行没变就不该推进修订号——否则壳会重建整条时间线并重启跟随，长对话
    /// 溢出后就是一次上下跳。
    #[test]
    fn republishing_the_same_durable_rows_keeps_the_revisions_quiet() {
        let mut state = Shared::default();
        let mut row = RowData::new(crate::project::KIND_USER, "turn-1-user");
        row.text = "你好".into();
        assert!(publish_durable_rows(&mut state, vec![row.clone()]));
        let rows_rev = state.rows_rev;
        let stream_rev = state.stream_revision;
        // Same id and content: a second watcher batch (or the post-stream
        // reload) must not look like new output.
        assert!(!publish_durable_rows(&mut state, vec![row.clone()]));
        assert_eq!(state.rows_rev, rows_rev);
        assert_eq!(state.stream_revision, stream_rev);
        // A settled answer or a fold toggle is a real visible change.
        row.text = "你好，有什么可以帮你".into();
        assert!(publish_durable_rows(&mut state, vec![row]));
        assert_eq!(state.rows_rev, rows_rev + 1);
        assert_eq!(state.stream_revision, stream_rev + 1);
    }

    #[test]
    fn a_fold_toggle_publishes_even_when_the_text_is_unchanged() {
        let mut state = Shared::default();
        let mut bar = RowData::new(crate::project::KIND_PROCESS, "turn-1-process");
        bar.foldable = true;
        assert!(publish_durable_rows(&mut state, vec![bar.clone()]));
        let rows_rev = state.rows_rev;
        bar.open = true;
        assert!(publish_durable_rows(&mut state, vec![bar]));
        assert_eq!(state.rows_rev, rows_rev + 1);
    }

    /// 流式帧重复（节流后的同内容事件）不能重启跟随：跟随重启会把已滚到
    /// 底部的视口重新拉一次，长对话里就表现为抖动。
    #[test]
    fn a_live_frame_with_the_same_rows_does_not_rearm_the_transcript() {
        let shared = Arc::new(Mutex::new(Shared::default()));
        {
            let mut state = shared.lock().unwrap();
            state.session_id = "s".into();
            state.live_session = "s".into();
            state.live_stream_id = 7;
        }
        let mut live = project::LiveTurn::new("你好".into());
        live.root_id = "turn-1".into();
        live.answer = "先看结论".into();
        // A settled status keeps the duration label stable, so the test is not
        // racing a per-second clock.
        live.status = project::STATUS_DONE;
        publish_live(&shared, "s", 7, &mut live);
        let live_rev = shared.lock().unwrap().live_rev;
        let stream_rev = shared.lock().unwrap().stream_revision;
        publish_live(&shared, "s", 7, &mut live);
        assert_eq!(shared.lock().unwrap().live_rev, live_rev);
        assert_eq!(shared.lock().unwrap().stream_revision, stream_rev);
        live.answer = "先看结论，再看步骤".into();
        publish_live(&shared, "s", 7, &mut live);
        assert_eq!(shared.lock().unwrap().live_rev, live_rev + 1);
    }

    #[test]
    fn the_greeting_follows_the_agent_description() {
        let shared = Arc::new(Mutex::new(Shared::default()));
        set_greeting(&shared, "  你好，我是 wunder。  ");
        assert_eq!(shared.lock().unwrap().greeting, "你好，我是 wunder。");
        let rev = shared.lock().unwrap().greeting_rev;
        // 同一句话不推进修订号，界面不会被重复刷新。
        set_greeting(&shared, "你好，我是 wunder。");
        assert_eq!(shared.lock().unwrap().greeting_rev, rev);
        set_greeting(&shared, "换一句问候");
        let state = shared.lock().unwrap();
        assert_eq!(state.greeting, "换一句问候");
        assert_eq!(state.greeting_rev, rev + 1);
    }

    #[test]
    fn transcript_links_leave_the_workspace_route() {
        assert!(is_external_transcript_link("https://example.com/a.pdf"));
        assert!(is_external_transcript_link("HTTP://example.com"));
        for source in [
            "notes/plan.md",
            "/sdcard/Download/报告.docx",
            "file:///sdcard/Download/a.png",
            "mailto:someone@example.com",
            "./图片/截图.png",
        ] {
            assert!(!is_external_transcript_link(source), "{source}");
        }
    }

    #[test]
    fn uploaded_files_are_announced_once_with_the_next_message() {
        let shared = Arc::new(Mutex::new(Shared::default()));
        remember_upload(&shared, "screenshots/a.png", None);
        remember_upload(&shared, "/图片/b.jpg", None);
        remember_upload(&shared, "screenshots/a.png", None);
        {
            let state = shared.lock().unwrap();
            assert_eq!(state.pending_uploads.len(), 2);
            assert_eq!(state.pending_uploads[1].path, "图片/b.jpg");
        }
        let text = append_upload_notice(&shared, "看看这张图".to_string());
        assert!(text.starts_with("看看这张图"));
        assert!(text.contains("有 2 个新文件已放入当前工作目录："));
        assert!(text.contains("1. screenshots/a.png"));
        assert!(text.contains("2. 图片/b.jpg"));
        assert!(text.contains("请根据任务需要自行决定是否读取或处理"));
        // 提示只跟一条消息走：发出去以后输入框就该空了。
        assert!(shared.lock().unwrap().pending_uploads.is_empty());
        assert_eq!(
            append_upload_notice(&shared, "下一条".to_string()),
            "下一条"
        );
    }

    #[test]
    fn an_empty_draft_can_still_carry_uploaded_files() {
        let shared = Arc::new(Mutex::new(Shared::default()));
        remember_upload(&shared, "截图.png", None);
        let text = append_upload_notice(&shared, String::new());
        assert!(text.starts_with("有 1 个新文件已放入当前工作目录："));
        assert!(text.contains("截图.png"));
    }

    fn inquiry_panel(answered: bool) -> InquiryView {
        InquiryView {
            turn_id: "turn-waiting".into(),
            page: 0,
            expanded: false,
            questions: vec![InquiryQuestionView {
                question: "用哪种格式？".into(),
                multiple: false,
                no_preference: false,
                other: String::new(),
                options: vec![InquiryOptionView {
                    label: "表格".into(),
                    description: String::new(),
                    recommended: false,
                    selected: answered,
                }],
            }],
        }
    }

    /// 用户不点选项、直接在输入框里打字，是手机上最常见的回答方式。这条消息
    /// 不能把没答完的面板当成已回答取走——那样会带上一个等待回合的身份，运行
    /// 时按「问询已不再等待」拒掉整条消息，用户看到的就是「发不出去」。
    #[test]
    fn an_unanswered_panel_never_hijacks_the_composer_send() {
        let shared = Arc::new(Mutex::new(Shared::default()));
        {
            let mut state = shared.lock().unwrap();
            state.session_id = "s".into();
            state.inquiry = Some(inquiry_panel(false));
        }
        assert!(take_inquiry_answer(&shared, "s", false).is_none());
        let state = shared.lock().unwrap();
        let panel = state.inquiry.as_ref().expect("未回答的面板必须留在屏幕上");
        assert_eq!(panel.turn_id, "turn-waiting");
        assert!(panel.questions[0].options[0].selected == false);
        assert!(state.consumed_inquiries.is_empty());
        drop(state);
        // 这条消息就是用户自己打的字，不带任何问询身份。
        assert_eq!(
            composer_content("", "别问了，就用 Excel"),
            "别问了，就用 Excel"
        );
    }

    /// 面板答完了，它就是这条消息的主体；用户顺手打的补充跟在后面。
    #[test]
    fn an_answered_panel_becomes_the_message_body() {
        let shared = Arc::new(Mutex::new(Shared::default()));
        {
            let mut state = shared.lock().unwrap();
            state.session_id = "s".into();
            state.inquiry = Some(inquiry_panel(true));
        }
        let (reply, turn_id) =
            take_inquiry_answer(&shared, "s", false).expect("答完的面板必须随消息发出");
        assert_eq!(turn_id.as_deref(), Some("turn-waiting"));
        assert!(reply.contains("【问询面板选择】"));
        assert!(reply.contains("答案：表格"));
        let mut expected = reply.clone();
        expected.push_str("\n\n用户补充：顺便说一句");
        assert_eq!(composer_content(&reply, "顺便说一句"), expected);
        assert_eq!(composer_content(&reply, "  "), reply);
        let state = shared.lock().unwrap();
        assert!(state.inquiry.is_none());
        assert!(!state.consumed_inquiries.is_empty());
        // 交出去的面板不会被历史投影捡回来。
        assert!(pending_inquiry(&state.durable_turns, "s", &state.consumed_inquiries).is_none());
    }

    /// 面板自带的提交键在没有任何答案时出声提醒（答任一题即可提交），
    /// 但同样不改动面板。
    #[test]
    fn the_panel_submit_key_asks_for_an_answer() {
        let shared = Arc::new(Mutex::new(Shared::default()));
        {
            let mut state = shared.lock().unwrap();
            state.session_id = "s".into();
            state.inquiry = Some(inquiry_panel(false));
        }
        assert!(take_inquiry_answer(&shared, "s", true).is_none());
        let state = shared.lock().unwrap();
        assert!(state.inquiry.is_some());
        assert_eq!(state.toast, "请先回答任一问题");
    }

    #[test]
    fn withdrawing_one_upload_keeps_the_rest() {
        let shared = Arc::new(Mutex::new(Shared::default()));
        remember_upload(&shared, "a.txt", None);
        remember_upload(&shared, "b.txt", None);
        forget_upload(&shared, 0);
        let state = shared.lock().unwrap();
        assert_eq!(state.pending_uploads.len(), 1);
        assert_eq!(state.pending_uploads[0].path, "b.txt");
    }

    #[test]
    fn a_running_thread_counts_as_busy_only_for_its_own_session() {
        let mut state = Shared::default();
        state.session_id = "s".into();
        state.generating = true;
        let shared = Arc::new(Mutex::new(state));
        assert!(thread_busy(&shared, "s"));
        assert!(!thread_busy(&shared, "other"));
        shared.lock().unwrap().generating = false;
        assert!(!thread_busy(&shared, "s"));
    }

    #[test]
    fn a_running_goal_keeps_the_thread_busy_without_a_local_stream() {
        let mut state = Shared::default();
        state.session_id = "s".into();
        state.goal.phase = "active".into();
        state.goal.activation = "armed".into();
        let shared = Arc::new(Mutex::new(state));
        assert!(thread_busy(&shared, "s"));
    }

    #[test]
    fn a_settled_turn_stops_the_plan_capsule() {
        let mut state = Shared::default();
        state.plan = PlanView {
            explanation: "计划".into(),
            steps: vec![PlanStepView {
                step: "第一步".into(),
                status: "in_progress".into(),
            }],
            running: true,
        };
        settle_plan_spinner(&mut state);
        assert!(!state.plan.running, "停下的线程不能再转");
        // The plan itself stays on screen.
        assert_eq!(state.plan.steps.len(), 1);
        let rev = state.plan_rev;
        settle_plan_spinner(&mut state);
        assert_eq!(state.plan_rev, rev, "已经停住时不再触发重绘");
    }

    #[test]
    fn plan_status_matches_the_tool_aliases() {
        for raw in ["completed", "done", "complete", "已完成", " finished "] {
            assert_eq!(plan_status(raw), "completed", "{raw}");
        }
        for raw in ["in_progress", "in-progress", "doing", "进行中"] {
            assert_eq!(plan_status(raw), "in_progress", "{raw}");
        }
        for raw in ["pending", "todo", "未开始", "", "unknown"] {
            assert_eq!(plan_status(raw), "pending", "{raw}");
        }
    }

    #[test]
    fn a_plan_event_without_a_checklist_keeps_the_published_plan() {
        let mut state = Shared::default();
        state.session_id = "s".into();
        state.plan = PlanView {
            explanation: "计划".into(),
            steps: vec![PlanStepView {
                step: "第一步".into(),
                status: "completed".into(),
            }],
            running: true,
        };
        let shared = Arc::new(Mutex::new(state));
        // 工具回执（completed/total）也会带 plan_update 语义的字段，但它没有
        // plan 清单；拿它当计划会把屏幕上的清单擦掉。
        assert!(!apply_plan_event(
            &shared,
            "s",
            &json!({"event":"plan_update","data":{"status":"ok","completed":1,"total":1}}),
        ));
        let state = shared.lock().unwrap();
        assert_eq!(state.plan.steps.len(), 1);
        assert_eq!(state.plan.steps[0].status, "completed");
        assert!(state.plan.running);
    }

    #[test]
    fn a_plan_event_normalizes_aliases_and_reports_publication() {
        let mut state = Shared::default();
        state.session_id = "s".into();
        state.generating = true;
        let shared = Arc::new(Mutex::new(state));
        assert!(apply_plan_event(
            &shared,
            "s",
            &json!({"event":"plan_update","data":{"explanation":"进度","plan":[
                {"step":"甲","status":"done"},
                {"step":"乙","status":"已完成"}
            ]}}),
        ));
        let state = shared.lock().unwrap();
        assert_eq!(state.plan.steps.len(), 2);
        assert!(plan_all_complete(&state.plan.steps));
        assert!(state.plan.running, "生成中的回合转轮继续转");
    }

    #[test]
    fn a_successful_turn_closes_the_trailing_running_step() {
        let mut state = Shared::default();
        state.plan = PlanView {
            explanation: "计划".into(),
            steps: vec![
                PlanStepView {
                    step: "第一步".into(),
                    status: "completed".into(),
                },
                PlanStepView {
                    step: "第二步".into(),
                    status: "in_progress".into(),
                },
            ],
            running: true,
        };
        let rev = state.plan_rev;
        finish_plan_after_turn(&mut state, true);
        assert!(plan_all_complete(&state.plan.steps), "最后一步应打钩");
        assert!(!state.plan.running);
        assert_eq!(state.plan_rev, rev + 1);

        // 后面还有 pending：回合结束也不替模型猜完成。
        let mut state = Shared::default();
        state.plan = PlanView {
            explanation: "计划".into(),
            steps: vec![
                PlanStepView {
                    step: "第一步".into(),
                    status: "completed".into(),
                },
                PlanStepView {
                    step: "第二步".into(),
                    status: "in_progress".into(),
                },
                PlanStepView {
                    step: "第三步".into(),
                    status: "pending".into(),
                },
            ],
            running: true,
        };
        finish_plan_after_turn(&mut state, true);
        assert!(!plan_all_complete(&state.plan.steps));
        assert!(!state.plan.running, "转轮仍要停");

        // 用户停止/失败的回合不做完成收口。
        let mut state = Shared::default();
        state.plan = PlanView {
            explanation: "计划".into(),
            steps: vec![
                PlanStepView {
                    step: "第一步".into(),
                    status: "completed".into(),
                },
                PlanStepView {
                    step: "第二步".into(),
                    status: "in_progress".into(),
                },
            ],
            running: true,
        };
        finish_plan_after_turn(&mut state, false);
        assert_eq!(state.plan.steps[1].status, "in_progress");
        assert!(!state.plan.running);
    }

    #[test]
    fn withdrawing_a_waiting_message_puts_it_back_into_the_draft() {
        let mut state = Shared::default();
        state.session_id = "s".into();
        state.waiting_turns.push(WaitingTurn {
            queue_id: "waiting-1".into(),
            client_message_id: "native-send-1".into(),
            session: "s".into(),
            text: "第二条".into(),
            inquiry_turn_id: None,
        });
        state.waiting_turns.push(WaitingTurn {
            queue_id: "waiting-2".into(),
            client_message_id: "native-send-2".into(),
            session: "other".into(),
            text: "别处的消息".into(),
            inquiry_turn_id: None,
        });
        let shared = Arc::new(Mutex::new(state));
        withdraw_waiting(&shared, "waiting-1", true);
        let state = shared.lock().unwrap();
        assert_eq!(state.waiting_turns.len(), 1);
        assert_eq!(state.waiting_turns[0].queue_id, "waiting-2");
        assert_eq!(
            state
                .pending_draft
                .as_ref()
                .map(|draft| draft.text.as_str()),
            Some("第二条")
        );
        assert_eq!(state.waiting_rev, 1);
    }

    #[test]
    fn deleting_a_waiting_message_does_not_touch_the_draft() {
        let mut state = Shared::default();
        state.session_id = "s".into();
        state.waiting_turns.push(WaitingTurn {
            queue_id: "waiting-1".into(),
            client_message_id: "native-send-1".into(),
            session: "s".into(),
            text: "不要了".into(),
            inquiry_turn_id: None,
        });
        let shared = Arc::new(Mutex::new(state));
        withdraw_waiting(&shared, "waiting-1", false);
        let state = shared.lock().unwrap();
        assert!(state.waiting_turns.is_empty());
        assert!(state.pending_draft.is_none());
        assert_eq!(state.waiting_rev, 1);
    }

    #[test]
    fn trajectory_rows_group_turns_and_localize_status() {
        let page = json!({
            "trajectory": [
                {
                    "kind": "user_message", "user_round": 2, "status": "completed",
                    "summary": "继续", "started_at": 1_700_000_000.0
                },
                {
                    "kind": "tool_call", "user_round": 2, "status": "failed",
                    "tool_name": "shell", "summary": "执行命令",
                    "args_preview": "{\"cmd\":\"ls\"}"
                }
            ]
        });
        let items = trajectory_projection(&page).items;
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].group.as_str(), "第 2 轮");
        assert_eq!(items[1].group.as_str(), "");
        assert_eq!(items[0].status.as_str(), "完成");
        assert_eq!(items[1].status.as_str(), "失败");
        assert!(items[1].failed);
        assert_eq!(items[1].title.as_str(), "工具调用 · shell");
        assert!(items[1].detail.contains("参数"));
    }

    #[test]
    fn trajectory_detail_stays_bounded() {
        let page = json!({
            "trajectory": [{
                "kind": "tool_result", "user_round": 1, "status": "completed",
                "args_preview": "x".repeat(4000)
            }]
        });
        let items = trajectory_projection(&page).items;
        assert_eq!(items[0].detail.chars().count(), 901);
        assert!(items[0].detail.ends_with('…'));
    }

    #[test]
    fn trajectory_detail_line_estimate_counts_wrapped_rows() {
        assert_eq!(detail_line_estimate(""), 1);
        assert_eq!(detail_line_estimate("短"), 1);
        assert_eq!(detail_line_estimate("a\nb"), 2);
        assert_eq!(detail_line_estimate(&"x".repeat(52)), 1);
        assert_eq!(detail_line_estimate(&"x".repeat(53)), 2);
        assert_eq!(detail_line_estimate(&"字".repeat(53)), 3);
        assert_eq!(detail_line_estimate(&"x".repeat(10_000)), 60);
    }

    #[test]
    fn trajectory_audit_sums_consumption_and_keeps_the_time_bar() {
        let page = json!({
            "trajectory": [
                {
                    "kind": "user_message", "user_round": 1, "status": "completed",
                    "summary": "开始", "started_at": 1_700_000_000.0,
                    "completed_at": 1_700_000_001.0
                },
                {
                    "kind": "assistant_message", "user_round": 1, "status": "completed",
                    "summary": "回复", "started_at": 1_700_000_005.0,
                    "completed_at": 1_700_000_009.2,
                    "stats": {"request_consumed_tokens": 1240}
                },
                {
                    "kind": "tool_call", "user_round": 1, "status": "failed",
                    "tool_name": "shell", "summary": "失败",
                    "started_at": 1_700_000_010.0, "completed_at": 1_700_000_010.8
                },
                {
                    "kind": "assistant_message", "user_round": 2, "status": "completed",
                    "summary": "继续", "started_at": 1_700_000_020.0,
                    "completed_at": 1_700_000_023.0,
                    "stats": {"usage": {"total_tokens": "860"}}
                }
            ]
        });
        let projection = trajectory_projection(&page);
        assert!(projection.audit.enabled);
        assert_eq!(projection.audit.failed, 1);
        assert_eq!(projection.audit.span.as_str(), "23.0s");
        assert_eq!(projection.audit.peak.as_str(), "4.2s");
        assert!(projection.audit.summary.contains("消耗 2.1k"));
        assert!(projection.audit.summary.contains("工具 1"));
        assert!(projection.audit.summary.contains("模型 2"));
        assert!(projection.audit.summary.contains("2 轮"));
        assert_eq!(projection.segments.len(), 4);
        assert_eq!(projection.segments[0].lane, 0);
        assert_eq!(projection.segments[1].lane, 1);
        assert_eq!(projection.segments[2].lane, 2);
        assert_eq!(projection.segments[3].lane, 1);
        assert!(projection.segments[0].boundary);
        assert!(!projection.segments[1].boundary);
        assert!(!projection.segments[2].boundary);
        assert!(projection.segments[3].boundary);
        assert!((projection.segments[0].offset - 0.0).abs() < f32::EPSILON);
        assert!((projection.segments[3].offset - 20.0 / 23.0).abs() < 0.001);
        assert!((projection.segments[3].width - 3.0 / 23.0).abs() < 0.001);
        assert_eq!(projection.bars.len(), 3);
        assert!(projection.bars[0].reported && projection.bars[0].peak);
        assert!((projection.bars[0].ratio - 1.0).abs() < f32::EPSILON);
        assert_eq!(projection.bars[1].kind, 2);
        assert!(projection.bars[1].failed);
        assert!((projection.bars[1].ratio - 0.8 / 4.2).abs() < 0.001);
        assert!((projection.bars[2].ratio - 3.0 / 4.2).abs() < 0.001);
        assert!(projection.bars[0].label.contains("4.2s"));
        assert!(projection.bars[0].label.contains("模型回复"));
    }

    #[test]
    fn trajectory_bars_mark_unreported_steps_and_lanes() {
        let page = json!({
            "trajectory": [
                {
                    "kind": "tool_call", "user_round": 1, "status": "completed",
                    "tool_name": "shell", "started_at": 100.0
                },
                {
                    "kind": "assistant_message", "user_round": 1, "status": "completed",
                    "started_at": 110.0, "completed_at": 112.0
                }
            ]
        });
        let projection = trajectory_projection(&page);
        assert_eq!(projection.segments[0].lane, 2);
        assert_eq!(projection.segments[1].lane, 1);
        assert_eq!(projection.bars.len(), 2);
        assert!(!projection.bars[0].reported);
        assert_eq!(projection.bars[0].ratio, 0.0);
        assert!(projection.bars[0].label.contains("耗时未知"));
        assert!(projection.bars[1].reported && projection.bars[1].peak);
        assert!((projection.bars[1].ratio - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn trajectory_rows_carry_expanded_audit_meta() {
        let page = json!({
            "trajectory": [{
                "kind": "assistant_message", "user_round": 1, "status": "completed",
                "summary": "回复", "started_at": 1_700_000_000.0,
                "completed_at": 1_700_000_004.2,
                "stats": {"request_consumed_tokens": 1240}
            }]
        });
        let projection = trajectory_projection(&page);
        let item = &projection.items[0];
        assert!(item.meta.contains("耗时 4.2s"));
        assert!(item.meta.contains("消耗 1.2k"));
        assert!(item.meta.contains("状态 完成"));
        assert_eq!(item.round, 1);
    }

    #[test]
    fn workspace_uploads_keep_names_unique_and_kinds_follow_extensions() {
        let mut existing = std::collections::HashSet::new();
        existing.insert("report.md".to_string());
        existing.insert("report (2).md".to_string());
        assert_eq!(unique_upload_name(&existing, "report.md"), "report (3).md");
        assert_eq!(unique_upload_name(&existing, "fresh.txt"), "fresh.txt");
        assert_eq!(workspace_kind("a/photo.JPG", false), 1);
        assert_eq!(workspace_kind("a/archive.zip", false), 3);
        assert_eq!(workspace_kind("a/code.rs", false), 4);
        assert_eq!(workspace_kind("a/unknown.bin", false), 5);
        assert_eq!(workspace_kind("a/folder", true), 0);
        assert_eq!(parent_workspace_path("a/b/c"), "a/b");
        assert_eq!(parent_workspace_path("top"), "");
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(2048), "2.0 KB");
    }

    #[test]
    fn stream_delta_reaches_the_live_answer_before_the_final_frame() {
        let mut live = LiveTurn::new("hi".into());
        for delta in ["你", "好"] {
            apply_event(
                &mut live,
                &json!({
                    "event": "thread_item_delta",
                    "data": {"session_id": "s", "data": {
                        "source_event": "llm_output_delta", "delta": delta
                    }}
                }),
            );
        }
        assert_eq!(live.answer, "你好");
        assert_eq!(live.phase, "outputting");
    }

    #[test]
    fn tool_call_shows_a_preview_before_its_result_frame() {
        let mut live = LiveTurn::new("hi".into());
        apply_event(
            &mut live,
            &json!({
                "event": "thread_item_delta",
                "data": {"session_id": "s", "data": {
                    "source_event": "tool_call",
                    "tool": "shell",
                    "tool_call_id": "call-1",
                    "arguments": {"command": "ls -la"}
                }}
            }),
        );
        assert_eq!(live.tool_count(), 1);
        let tool = match &live.steps[0] {
            project::LiveStep::Tool(tool) => tool,
            _ => panic!("tool step"),
        };
        // 命令类工具在工作过程里只写一个动词。
        assert_eq!(tool.title, "执行");
        assert_eq!(tool.tool_icon, "terminal");
        assert_eq!(tool.summary, "ls -la");
        assert_eq!(tool.state, "running");
        assert_eq!(live.phase, "tool");
    }

    #[test]
    fn live_thinking_entries_split_at_tools_and_rounds() {
        let mut live = LiveTurn::new("hi".into());
        apply_event(
            &mut live,
            &json!({"event":"reasoning_delta","data":{"model_round":1,"delta":"第一段"}}),
        );
        apply_event(
            &mut live,
            &json!({"event":"tool_call","data":{
                "tool":"shell","tool_call_id":"call-1","arguments":{"command":"ls"}
            }}),
        );
        apply_event(
            &mut live,
            &json!({"event":"reasoning_delta","data":{"model_round":2,"delta":"第二段"}}),
        );
        apply_event(
            &mut live,
            &json!({"event":"llm_output_delta","data":{"model_round":2,"delta":"答案"}}),
        );

        let rows = live.rows();
        let bar = rows
            .iter()
            .find(|row| row.kind == project::KIND_PROCESS)
            .expect("process bar");
        assert_eq!(bar.process_children.len(), 3);
        assert_eq!(bar.process_children[0].detail, "第一段");
        assert_eq!(bar.process_children[0].status_kind, project::STATUS_DONE);
        assert_eq!(bar.process_children[1].kind, project::KIND_TOOL);
        assert_eq!(bar.process_children[2].detail, "第二段");
        assert_eq!(bar.process_children[2].status_kind, project::STATUS_DONE);
        // The answer starts a new phase; no thought is left spinning.
        assert!(bar
            .process_children
            .iter()
            .filter(|child| child.kind == project::KIND_REASON)
            .all(|child| child.status_kind != project::STATUS_RUNNING));
    }

    #[test]
    fn intermediate_round_body_never_counts_as_final_coverage() {
        let mut live = LiveTurn::new("hi".into());
        live.root_id = "turn-1".into();
        live.answer = "final answer".into();
        let mut body = RowData::new(project::KIND_BODY, "turn-1-body-final");
        body.text = "earlier round".into();
        assert!(!live_covered(&[body], &live));
        let mut settled = RowData::new(project::KIND_BODY, "turn-1-body-final");
        settled.text = "final answer".into();
        assert!(live_covered(&[settled], &live));
    }

    #[test]
    fn pending_identity_adopts_the_running_durable_root() {
        let mut user = RowData::new(project::KIND_USER, "turn-9-user");
        user.text = "hi".into();
        let mut footer = RowData::new(project::KIND_FOOTER, "turn-9-footer");
        footer.status_kind = project::STATUS_RUNNING;
        assert_eq!(
            project::running_root_for_text(&[user, footer], "hi").as_deref(),
            Some("turn-9")
        );
    }

    #[test]
    fn question_panel_event_unwraps_two_envelopes_and_queues_the_panel() {
        let shared = Arc::new(Mutex::new(Shared::default()));
        shared.lock().unwrap().session_id = "s".into();
        apply_inquiry_event(
            &shared,
            &json!({
                "event": "question_panel",
                "data": {"session_id": "s", "timestamp": "0", "data": {
                    "turn_id": "turn-1",
                    "questions": [{
                        "question": "选哪个方案？",
                        "options": [{"label": "A", "recommended": true}]
                    }]
                }}
            }),
            "s",
        );
        let state = shared.lock().unwrap();
        let panel = state.inquiry.as_ref().expect("the panel is queued");
        assert_eq!(panel.turn_id, "turn-1");
        assert_eq!(panel.questions.len(), 1);
        assert!(panel.questions[0].options[0].recommended);
    }

    fn tool_record(name: &str, category: &str) -> ToolRecord {
        ToolRecord {
            name: name.into(),
            title: name.into(),
            description: format!("{name} description"),
            category: category.into(),
        }
    }

    #[test]
    fn agent_groups_follow_desktop_categories_and_selection() {
        let catalog = vec![
            tool_record("read_file", "内置工具"),
            tool_record("run_shell", "内置工具"),
            tool_record("summarize", "技能"),
            tool_record("weather", "MCP 工具"),
        ];
        let groups = agent_groups(&catalog, &["read_file".to_string()], "", true);
        let titles = groups.iter().map(|g| g.title.as_str()).collect::<Vec<_>>();
        assert_eq!(titles, ["内置工具", "MCP 工具", "技能工具"]);
        assert_eq!(groups[0].tools.len(), 2);
        assert!(groups[0].tools[0].enabled);
        assert!(!groups[0].tools[1].enabled);
        assert!(!groups[0].all_selected);
        // Builtins resolve per tool like the desktop settings page, not one
        // category glyph for the whole group.
        assert_eq!(groups[0].tools[0].icon.as_str(), "file-lines");
        assert_eq!(groups[0].tools[1].icon.as_str(), "terminal");

        let filtered = agent_groups(&catalog, &[], "WEATHER", true);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].tools[0].name.as_str(), "weather");
        assert!(!filtered[0].all_selected);
    }

    #[test]
    fn agent_settings_icons_come_from_tool_identity_not_descriptions() {
        let tool = |name: &str, description: &str| ToolRecord {
            name: name.into(),
            title: name.into(),
            description: description.into(),
            category: "内置工具".into(),
        };
        // 旧实现按名称+描述匹配 read_image：读取文件与安卓屏幕的描述都会
        // 提到 read_image，结果被劫持成眼睛；安卓通知当时没有规则可命中。
        let catalog = vec![
            tool(
                "读取文件",
                "读取工作区内的纯文本文件，图片请用 read_image 查看。",
            ),
            tool("读图工具", "读取本地图片、GIF 或视频帧。"),
            tool("安卓屏幕", "截取手机屏幕；截图可用 read_image 查看。"),
            tool("安卓通知", "读取并筛选手机通知栏消息。"),
        ];
        let groups = agent_groups(&catalog, &[], "", true);
        let visual = |name: &str| {
            groups[0]
                .tools
                .iter()
                .find(|tool| tool.name == name)
                .map(|tool| (tool.icon.to_string(), tool.tone.to_string()))
        };
        assert_eq!(
            visual("读取文件"),
            Some(("file-lines".into(), "file".into()))
        );
        assert_eq!(visual("读图工具"), Some(("eye".into(), "search".into())));
        assert_eq!(
            visual("安卓屏幕"),
            Some(("display".into(), "general".into()))
        );
        assert_eq!(visual("安卓通知"), Some(("bell".into(), "general".into())));
    }

    #[test]
    fn group_titles_follow_the_ui_language_but_keep_the_category_identity() {
        assert_eq!(agent_group_title("技能", true), "技能工具");
        assert_eq!(agent_group_title("技能", false), "Skill tools");
        assert_eq!(agent_group_title("内置工具", true), "内置工具");
        assert_eq!(agent_group_title("内置工具", false), "Built-in tools");
        let catalog = vec![tool_record("read_file", "内置工具")];
        let groups = agent_groups(&catalog, &[], "", false);
        assert_eq!(groups[0].category.as_str(), "内置工具");
        assert_eq!(groups[0].title.as_str(), "Built-in tools");
    }

    #[test]
    fn english_groups_keep_tool_identity_for_the_switch() {
        let catalog = vec![tool_record("读取文件", "内置工具")];
        let groups = agent_groups(&catalog, &[], "", false);
        assert_eq!(groups[0].tools[0].name.as_str(), "读取文件");
        assert_eq!(groups[0].tools[0].title.as_str(), "读取文件");
    }

    #[test]
    fn agent_text_fields_are_trimmed_deduped_and_bounded() {
        let values = vec![
            " a ".to_string(),
            String::new(),
            "b".to_string(),
            "a".to_string(),
            "c".to_string(),
        ];
        assert_eq!(dedup_text(values, 2), ["a", "b"]);
        assert_eq!(join_tool_path("", "x.md"), "x.md");
        assert_eq!(join_tool_path("notes", "x.md"), "notes/x.md");
    }

    fn cron_record(kind: &str) -> wunder_desktop::CronRecord {
        wunder_desktop::CronRecord {
            id: "job-1".into(),
            name: "测试任务".into(),
            enabled: true,
            schedule: String::new(),
            next_run: String::new(),
            last_status: "未运行".into(),
            last_error: String::new(),
            workspace_id: "ws".into(),
            workspace_name: "默认工作区".into(),
            message: "hello".into(),
            delete_after_run: false,
            schedule_kind: kind.into(),
            schedule_at: "2026-11-07T23:14:00+08:00".into(),
            every_s: 3600,
            cron_expr: "0 9 * * 1-5".into(),
            timezone: "Asia/Shanghai".into(),
        }
    }

    #[test]
    fn cron_schedule_text_is_human_readable() {
        assert_eq!(cron_schedule_text(&cron_record("every")), "每 1 小时");
        assert!(cron_schedule_text(&cron_record("cron")).contains("Cron 0 9 * * 1-5"));
        assert!(cron_schedule_text(&cron_record("at")).contains("定时一次"));
    }

    #[test]
    fn cron_timestamps_are_rebased_to_local_time() {
        let raw = "2026-11-07T15:25:09.541+00:00";
        let expected = chrono::DateTime::parse_from_rfc3339(raw)
            .unwrap()
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M")
            .to_string();
        assert_eq!(cron_run_time(raw), expected);
        assert_eq!(cron_run_time(""), "");

        let next = "2026-11-07 15:14";
        let expected_next = chrono::NaiveDateTime::parse_from_str(next, "%Y-%m-%d %H:%M")
            .unwrap()
            .and_utc()
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M")
            .to_string();
        assert_eq!(cron_next_run_text(next), expected_next);
        assert_eq!(cron_next_run_text("未计划"), "");
    }

    #[test]
    fn managed_workspace_folders_are_sanitized_and_deduplicated() {
        let base = std::env::temp_dir().join(format!(
            "wunder-workspace-slug-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        assert_eq!(managed_workspace_slug("我的/项目", &base), "我的-项目");
        assert_eq!(managed_workspace_slug(" .. ", &base), "workspace");
        std::fs::create_dir_all(base.join("项目")).unwrap();
        assert_eq!(managed_workspace_slug("项目", &base), "项目-2");
        std::fs::create_dir_all(base.join("项目-2")).unwrap();
        assert_eq!(managed_workspace_slug("项目", &base), "项目-3");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn workspace_cards_follow_the_record_and_selection() {
        let record = wunder_desktop::NativeWorkspace {
            workspace_id: "ws_one".into(),
            name: "文档整理".into(),
            root_path: "/tmp/workspaces/one".into(),
            icon: "flask".into(),
            color: "teal".into(),
            sort_index: 0,
            created_at: 0.0,
            updated_at: 0.0,
            thread_count: 3,
        };
        let card = mobile_workspace(&record, true);
        assert_eq!(card.id.as_str(), "ws_one");
        assert_eq!(card.name.as_str(), "文档整理");
        assert_eq!(card.icon.as_str(), "flask");
        assert_eq!(card.color.as_str(), "teal");
        assert_eq!(card.thread_count, 3);
        assert!(card.active);
        assert!(!mobile_workspace(&record, false).active);
    }

    #[test]
    fn a_created_workspace_owns_its_folder_and_new_threads() {
        super::session_tests::with_test_desktop(check_workspace);
    }

    fn check_workspace(desktop: Arc<NativeDesktop>, root: &std::path::Path) {
        let shared = Arc::new(Mutex::new(Shared::default()));

        let workspace = create_managed_workspace(&desktop, "测试 工作区", "flask", "teal", "")
            .expect("create the managed workspace");
        assert!(std::path::Path::new(&workspace.root_path).is_dir());
        assert!(workspace
            .root_path
            .replace('\\', "/")
            .contains("/workspaces/"));
        assert_eq!(workspace.name, "测试 工作区");
        assert_eq!(workspace.icon, "flask");

        // A picked host folder is bound as-is instead of creating a managed
        // folder; this is the path the editor's "选择" button supplies.
        let picked = root.join("picked-folder");
        std::fs::create_dir_all(&picked).unwrap();
        let external = create_managed_workspace(
            &desktop,
            "手机目录",
            "folder",
            "blue",
            picked.to_str().unwrap(),
        )
        .expect("create the picked folder workspace");
        assert!(std::path::Path::new(&external.root_path).is_dir());
        assert!(external.root_path.ends_with("picked-folder"));
        assert!(!external
            .root_path
            .replace('\\', "/")
            .contains("/workspaces/"));

        select_workspace(&desktop, &shared, &workspace.workspace_id).expect("select");
        assert_eq!(
            shared.lock().unwrap().selected_workspace,
            workspace.workspace_id
        );
        refresh_workspaces(&desktop, &shared).expect("refresh");
        assert!(shared
            .lock()
            .unwrap()
            .workspaces
            .iter()
            .find(|card| card.id == workspace.workspace_id)
            .is_some_and(|card| card.active));

        let session = desktop
            .create_session(Some(&workspace.workspace_id))
            .expect("session in the new workspace");
        assert_eq!(session.workspace_name, "测试 工作区");
        assert!(desktop
            .list_sessions(Some(&workspace.workspace_id))
            .unwrap()
            .iter()
            .any(|candidate| candidate.id == session.id));

        // The drawer mirrors the desktop sidebar: a selected workspace hides
        // threads that live in another one.
        let other = desktop
            .list_workspaces()
            .unwrap()
            .into_iter()
            .find(|candidate| candidate.workspace_id != workspace.workspace_id)
            .expect("the seeded default workspace");
        let other_session = desktop
            .create_session(Some(&other.workspace_id))
            .expect("session in the default workspace");
        shared.lock().unwrap().selected_workspace = workspace.workspace_id.clone();
        refresh_sessions(&desktop, &shared, Some(&session.id));
        let visible = shared
            .lock()
            .unwrap()
            .sessions
            .iter()
            .map(|candidate| candidate.id.to_string())
            .collect::<Vec<_>>();
        assert!(visible.contains(&session.id));
        assert!(!visible.contains(&other_session.id));

        // A Markdown image referenced by its absolute workspace path decodes
        // into the shared slot the transcript hydrates from.
        let image_path = std::path::Path::new(&workspace.root_path).join("chart.png");
        std::fs::write(
            &image_path,
            include_bytes!("../../wunder-desktop/frontend/assets/markdown-example.png"),
        )
        .unwrap();
        let source = image_path.to_string_lossy().to_string();
        let roots = markdown_image_roots(&desktop, &shared);
        let image = read_markdown_image(&desktop, &roots, &source).expect("the image decodes");
        assert_eq!((image.width, image.height), (640, 280));
        assert_eq!(image.frames.len(), 1);
        assert!(image.delays.is_empty());
        assert_eq!(image.frames[0].len(), 640 * 280 * 4);

        // A GIF in the same workspace keeps every frame and its delay.
        use image::{Delay, Frame, Rgba, RgbaImage};
        let gif_path = std::path::Path::new(&workspace.root_path).join("anim.gif");
        {
            let mut encoded = Vec::new();
            {
                let mut encoder = image::codecs::gif::GifEncoder::new(&mut encoded);
                for red in [255u8, 128, 0] {
                    encoder
                        .encode_frame(Frame::from_parts(
                            RgbaImage::from_pixel(8, 6, Rgba([red, 0, 0, 255])),
                            0,
                            0,
                            Delay::from_numer_denom_ms(120, 1),
                        ))
                        .unwrap();
                }
            }
            std::fs::write(&gif_path, encoded).unwrap();
        }
        let gif_source = gif_path.to_string_lossy().to_string();
        let gif = read_markdown_image(&desktop, &roots, &gif_source).expect("the GIF decodes");
        assert_eq!(gif.frames.len(), 3);
        assert_eq!(gif.delays, vec![120, 120, 120]);
        assert_eq!((gif.width, gif.height), (8, 6));
    }
}

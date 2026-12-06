//! Process-scoped Android host.
//!
//! The activity comes and goes (rotation, "don't keep activities", returning
//! from recents after the system destroyed it), but the agent runtime must
//! not. The application context, the foreground service and the wake lock all
//! belong to the process, so the engine and the phone bridge keep working
//! after any single activity is gone.

use anyhow::{Context as _, Result};
use jni::objects::{GlobalRef, JObject, JObjectArray, JString, JValue};
use jni::{JNIEnv, JavaVM};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Mutex, OnceLock};

const SERVICE_CLASS: &str = "dev.wunder.android.WunderRuntimeService";
const UI_BRIDGE_CLASS: &str = "dev.wunder.android.UiBridge";

struct Host {
    vm: JavaVM,
    app: GlobalRef,
    service: GlobalRef,
    ui_bridge: GlobalRef,
}

static HOST: OnceLock<Host> = OnceLock::new();

/// What the system document picker was opened for. The picker runs in another
/// activity, so the target travels with the selection instead of being
/// re-read after the user returns.
#[derive(Clone, Debug)]
enum PickTarget {
    /// Upload files into this workspace-relative directory. `attach` marks a
    /// pick started from the chat composer or a share: those files also land
    /// in the input row so the next message tells the model what arrived.
    Workspace { dir: String, attach: bool },
    /// Upload text files into the tool resource the phone is browsing.
    ToolFiles,
    /// Import one skill archive (first selected file).
    SkillArchive,
}

static PENDING_PICK: Mutex<Option<PickTarget>> = Mutex::new(None);

/// One result of the system document picker, routed by the requester.
pub enum PickedFiles {
    Workspace {
        dir: String,
        files: Vec<String>,
        attach: bool,
    },
    ToolFiles(Vec<String>),
    SkillArchive(String),
    /// The host refused the request (no camera app, provider refused the
    /// grant, …). Carries a message the shell shows as a toast.
    Failed(String),
}

/// Install the host once per process and ask for notification permission on
/// every activity start (the request is idempotent and only prompts while the
/// user has not answered it).
///
/// `activity` is the current NativeActivity jobject borrowed from
/// `AndroidApp::activity_as_ptr`. It must not be wrapped in a GlobalRef we
/// own, and it is only used synchronously here; the process-scoped host keeps
/// the application context instead.
pub fn install(activity: *mut std::ffi::c_void) {
    if let Err(first) = try_install() {
        // A fresh process can hit a window where ART reports a pending
        // exception with no exception object behind it; one retry has been
        // enough to get past it on first launch.
        if let Err(error) = try_install() {
            log::error!("android runtime host unavailable: {error:#} (first attempt: {first:#})");
        }
    }
    // The service may have stopped itself when the task was removed while
    // idle; a fresh activity must bring it back even though the host is
    // already initialized.
    start_service();
    request_notification_permission(activity);
}

/// Retry process-scoped services using the Application. The Java activity
/// lifecycle binds the current window independently of JNI initialization.
pub fn ensure_installed() {
    if HOST.get().is_none() {
        match try_install() {
            Ok(()) => start_service(),
            Err(error) => log::warn!("android runtime host retry failed: {error:#}"),
        }
    }
}

/// Dismiss the soft keyboard. Safe from any thread; the Java side re-posts.
pub fn hide_keyboard() {
    let Some(host) = HOST.get() else {
        return;
    };
    let Ok(mut env) = host.vm.attach_current_thread() else {
        return;
    };
    let result = env.call_static_method(&host.ui_bridge, "hideKeyboard", "()Z", &[]);
    if result.is_err() {
        clear_java_exception(&mut env);
    }
}

/// Match the system-bar icons to the palette. `light` is true for the light
/// workbench (dark icons), false for the deep-sea dark base (light icons).
pub fn set_light_system_bars(light: bool) {
    let Some(host) = HOST.get() else {
        return;
    };
    let Ok(mut env) = host.vm.attach_current_thread() else {
        return;
    };
    let result = env.call_static_method(
        &host.ui_bridge,
        "setLightSystemBars",
        "(Z)V",
        &[JValue::Bool(u8::from(light))],
    );
    if result.is_err() {
        clear_java_exception(&mut env);
    }
}

pub fn set_input_overlay_open(open: bool) {
    let Some(host) = HOST.get() else {
        return;
    };
    let Ok(mut env) = host.vm.attach_current_thread() else {
        return;
    };
    let result = env.call_static_method(
        &host.ui_bridge,
        "setInputOverlayOpen",
        "(Z)V",
        &[JValue::Bool(open as u8)],
    );
    if result.is_err() {
        clear_java_exception(&mut env);
    }
}

// Retain native-key navigation even during early host initialization.
static SLINT_BACK_REQUESTS: AtomicI32 = AtomicI32::new(0);

/// Native key and predictive gesture deliveries use the same IME check and
/// duplicate filter on the Android UI thread.
pub fn request_back() {
    let mut accepted = false;
    if let Some(host) = HOST.get() {
        if let Ok(mut env) = host.vm.attach_current_thread() {
            match env.call_static_method(&host.ui_bridge, "requestBack", "()Z", &[]) {
                Ok(value) => accepted = value.z().unwrap_or(false),
                Err(_) => clear_java_exception(&mut env),
            }
        }
    }
    // Java 没接住（窗口已销毁或宿主没装上）时记在本进程里，交给渲染 tick。
    // 否则这次返回会彻底消失——这正是“返回键整体失灵”的来源之一。
    if !accepted {
        SLINT_BACK_REQUESTS.store(1, Ordering::Relaxed);
    }
}

pub fn take_slint_back_requests() -> i32 {
    SLINT_BACK_REQUESTS.swap(0, Ordering::Relaxed)
}

/// Drain Back presses recorded by the activity. The UI tick turns them into
/// page navigation; a second Back on the chat root closes the activity. Java
/// only lets the foreground window drain, so a recreated activity cannot lose
/// its presses to the window it replaced.
pub fn take_back_requests() -> i32 {
    let Some(host) = HOST.get() else {
        return 0;
    };
    let Ok(mut env) = host.vm.attach_current_thread() else {
        return 0;
    };
    match env.call_static_method(&host.ui_bridge, "takeBackRequests", "()I", &[]) {
        Ok(value) => value.i().unwrap_or(0).max(0),
        Err(error) => {
            clear_java_exception(&mut env);
            log::error!("take back requests: {error}");
            0
        }
    }
}

/// Drain foreground-departure events recorded by the activity. The UI tick
/// clears transient surfaces (toasts) so a paused window never comes back
/// showing a message the user already left behind.
pub fn take_host_pause_events() -> i32 {
    let Some(host) = HOST.get() else {
        return 0;
    };
    let Ok(mut env) = host.vm.attach_current_thread() else {
        return 0;
    };
    match env.call_static_method(&host.ui_bridge, "takeHostPauseEvents", "()I", &[]) {
        Ok(value) => value.i().unwrap_or(0).max(0),
        Err(error) => {
            clear_java_exception(&mut env);
            log::error!("take host pause events: {error}");
            0
        }
    }
}

/// Close the visible activity after the shell accepted a Back-to-exit. The
/// engine and its foreground service are process-scoped and settle on their
/// own; only the window goes away here.
pub fn finish_activity() {
    let Some(host) = HOST.get() else {
        return;
    };
    let Ok(mut env) = host.vm.attach_current_thread() else {
        return;
    };
    if let Err(error) = env.call_static_method(&host.ui_bridge, "finishActivity", "()V", &[]) {
        clear_java_exception(&mut env);
        log::error!("finish activity: {error}");
    }
}

fn open_picker(target: PickTarget) {
    if let Ok(mut pending) = PENDING_PICK.lock() {
        *pending = Some(target);
    }
    let Some(host) = HOST.get() else {
        return;
    };
    let Ok(mut env) = host.vm.attach_current_thread() else {
        return;
    };
    if let Err(error) = env.call_static_method(&host.ui_bridge, "pickFiles", "()V", &[]) {
        clear_java_exception(&mut env);
        log::error!("open the file picker: {error}");
    }
}

/// Open the system document picker for the workspace at `dir`.
pub fn pick_files(dir: &str) {
    open_picker(PickTarget::Workspace {
        dir: dir.to_string(),
        attach: false,
    });
}

/// Same picker, but the upload also becomes composer material: the chat's
/// 「上传文件」 tile and system shares go through here.
pub fn pick_attachment_files(dir: &str) {
    open_picker(PickTarget::Workspace {
        dir: dir.to_string(),
        attach: true,
    });
}

/// In-app camera. The shot lands in the app cache first; the result travels
/// back through the pick queue so the engine copies it into the workspace
/// exactly like an uploaded file (and attaches it to the thread).
pub fn take_photo(dir: &str) {
    open_camera(dir, "takePhoto");
}

/// Native video capture. Same staging contract as `take_photo`: the clip is
/// written into the app cache by the system camera app, then the engine moves
/// it into the workspace and attaches it to the thread.
pub fn record_video(dir: &str) {
    open_camera(dir, "recordVideo");
}

fn open_camera(dir: &str, method: &str) {
    if let Ok(mut pending) = PENDING_PICK.lock() {
        *pending = Some(PickTarget::Workspace {
            dir: dir.to_string(),
            attach: true,
        });
    }
    let Some(host) = HOST.get() else {
        return;
    };
    let Ok(mut env) = host.vm.attach_current_thread() else {
        return;
    };
    if let Err(error) = env.call_static_method(&host.ui_bridge, method, "()V", &[]) {
        clear_java_exception(&mut env);
        log::error!("open the camera ({method}): {error}");
    }
}

/// Whether a pick or capture is still waiting for its result. The UI tick
/// drains results every frame while one is in flight, so a photo lands in the
/// composer without the up-to-a-second delay of the idle poll.
pub fn pick_pending() -> bool {
    PENDING_PICK
        .lock()
        .map(|pending| pending.is_some())
        .unwrap_or(false)
}

/// Open the picker for text files of the tool resource being browsed.
pub fn pick_tool_files() {
    open_picker(PickTarget::ToolFiles);
}

/// Open the picker for one skill archive.
pub fn pick_skill_archive() {
    open_picker(PickTarget::SkillArchive);
}

/// Open the system folder picker for a workspace root.
pub fn pick_directory() {
    let Some(host) = HOST.get() else {
        return;
    };
    let Ok(mut env) = host.vm.attach_current_thread() else {
        return;
    };
    if let Err(error) = env.call_static_method(&host.ui_bridge, "pickDirectory", "()V", &[]) {
        clear_java_exception(&mut env);
        log::error!("open the folder picker: {error}");
    }
}

/// Poll the folder picker result. Java returns null until the system answers;
/// an empty value means the user cancelled.
pub fn take_picked_directory() -> Option<Result<String, String>> {
    let host = HOST.get()?;
    let Ok(mut env) = host.vm.attach_current_thread() else {
        return None;
    };
    let value = match env.call_static_method(
        &host.ui_bridge,
        "takePickedDirectory",
        "()Ljava/lang/String;",
        &[],
    ) {
        Ok(value) => value,
        Err(error) => {
            clear_java_exception(&mut env);
            log::error!("take the picked directory: {error}");
            return None;
        }
    };
    let Ok(object) = value.l() else {
        return None;
    };
    if object.is_null() {
        return None;
    }
    let object = JString::from(object);
    let Ok(path) = env.get_string(&object) else {
        return None;
    };
    let path = path.to_string_lossy().into_owned();
    if path.is_empty() {
        return None;
    }
    match path.strip_prefix('!') {
        Some(message) => Some(Err(message.to_string())),
        None => Some(Ok(path)),
    }
}

/// Poll the filenames staged by the picker. Java must not call native code
/// (NativeActivity loads the library through the framework class loader), so
/// the UI tick pulls the result instead. An empty result still consumes the
/// pending target, which covers the user cancelling the picker.
pub fn take_picked() -> Option<PickedFiles> {
    // Peek first: Java answers null while its copy thread is still staging the
    // selection, and consuming the target then would drop the eventual result.
    let target = PENDING_PICK.lock().ok().and_then(|pending| pending.clone())?;
    let Some(host) = HOST.get() else {
        return None;
    };
    let Ok(mut env) = host.vm.attach_current_thread() else {
        return None;
    };
    let value = match env.call_static_method(
        &host.ui_bridge,
        "takePickedFiles",
        "()[Ljava/lang/String;",
        &[],
    ) {
        Ok(value) => value,
        Err(error) => {
            clear_java_exception(&mut env);
            log::error!("take picked files: {error}");
            return None;
        }
    };
    let Ok(object) = value.l() else {
        return None;
    };
    if object.is_null() {
        return None;
    }
    let array = JObjectArray::from(object);
    let mut files = Vec::new();
    let count = env.get_array_length(&array).unwrap_or(0);
    for index in 0..count {
        let Ok(element) = env.get_object_array_element(&array, index) else {
            continue;
        };
        if element.is_null() {
            continue;
        }
        if let Ok(path) = env.get_string(&JString::from(element)) {
            files.push(path.to_string_lossy().into_owned());
        }
    }
    // The picker answered (including "cancelled" as an empty list); the target
    // must not leak into the next pick.
    PENDING_PICK.lock().ok().and_then(|mut pending| pending.take());
    // Java reports a refusal as one sentinel entry: `!<message>`. Real staged
    // paths are absolute, so the prefix cannot collide with a file name.
    if let Some(message) = files.first().filter(|path| path.starts_with('!')) {
        return Some(PickedFiles::Failed(
            message.trim_start_matches('!').to_string(),
        ));
    }
    if files.is_empty() {
        return None;
    }
    match target {
        PickTarget::Workspace { dir, attach } => Some(PickedFiles::Workspace {
            dir,
            files,
            attach,
        }),
        PickTarget::ToolFiles => Some(PickedFiles::ToolFiles(files)),
        PickTarget::SkillArchive => Some(PickedFiles::SkillArchive(files.remove(0))),
    }
}

/// Poll the legacy save dialog result. Android 10+ saves synchronously and
/// never lands here.
pub fn take_save_results() -> Vec<(bool, String)> {
    let Some(host) = HOST.get() else {
        return Vec::new();
    };
    let Ok(mut env) = host.vm.attach_current_thread() else {
        return Vec::new();
    };
    let value = match env.call_static_method(
        &host.ui_bridge,
        "takeSaveResult",
        "()Ljava/lang/String;",
        &[],
    ) {
        Ok(value) => value,
        Err(error) => {
            clear_java_exception(&mut env);
            log::error!("take the save result: {error}");
            return Vec::new();
        }
    };
    let Ok(object) = value.l() else {
        return Vec::new();
    };
    if object.is_null() {
        return Vec::new();
    }
    let text = env
        .get_string(&JString::from(object))
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (flag, name) = text.split_once('|').unwrap_or(("0", ""));
    vec![(flag == "1", name.to_string())]
}

/// Start a voice clip. Returns `recording`, `permission` (system prompt
/// opened; the granted callback starts capture) or `failed:<reason>`.
pub fn start_voice() -> String {
    call_string("startVoice")
}

/// Ask the capture thread to stop. The WAV path arrives through
/// [`take_voice_events`].
pub fn stop_voice() -> String {
    call_string("stopVoice")
}

/// Abandon the clip in flight; nothing is written or transcribed.
pub fn cancel_voice() -> String {
    call_string("cancelVoice")
}

/// Whether the phone has a speech recognizer to fall back to when no ASR
/// model is configured.
pub fn system_voice_available() -> bool {
    call_string("systemVoiceAvailable") == "1"
}

/// Start the phone's own recognizer. The text arrives as
/// `system|done|<text>` through [`take_voice_events`].
pub fn start_system_voice() -> String {
    call_string("startSystemVoice")
}

/// Ask the system recognizer to finish and return what it heard.
pub fn stop_system_voice() -> String {
    call_string("stopSystemVoice")
}

/// Abandon the system recognition; no result is published.
pub fn cancel_system_voice() -> String {
    call_string("cancelSystemVoice")
}

/// Drain capture events: `recording`, `denied`, `cancelled`, `done|<path>`,
/// `error|<message>`, `system|done|<text>` or `system|error|<message>`.
///
/// 输入卡已不再提供语音键，事件队列暂时没有调用方；录音与识别链路保留，
/// 后续有别的入口时直接接回这里。
#[allow(dead_code)]
pub fn take_voice_events() -> Vec<String> {
    call_string_array("takeVoiceEvents")
}

/// Raw permission states as one JSON object. The settings page maps them to
/// user-facing labels; an unavailable activity yields an empty object.
pub fn permission_snapshot() -> String {
    call_string("permissionSnapshot")
}

/// Open the system settings surface for one managed permission.
pub fn open_permission(id: &str) {
    let Some(host) = HOST.get() else {
        return;
    };
    let Ok(mut env) = host.vm.attach_current_thread() else {
        return;
    };
    let Ok(id) = env.new_string(id) else {
        return;
    };
    let result = env.call_static_method(
        &host.ui_bridge,
        "openPermission",
        "(Ljava/lang/String;)V",
        &[JValue::Object(&id)],
    );
    if result.is_err() {
        clear_java_exception(&mut env);
    }
}

/// Open one workspace file with an installed viewer through the read-only
/// document provider. Returns false when no activity can handle it.
pub fn open_workspace_file(workspace_id: &str, relative: &str) -> bool {
    call_workspace_bool("openWorkspaceFile", workspace_id, relative)
}

/// Open the containing folder (or a directory itself) in a file manager.
pub fn open_workspace_location(workspace_id: &str, relative_dir: &str) -> bool {
    call_workspace_bool("openWorkspaceLocation", workspace_id, relative_dir)
}

/// Open one local file that has no workspace provider route (a chat
/// attachment, a temp artifact, or a file outside every workspace) with the
/// system viewer. The host registers a one-shot read grant for exactly this
/// path, so no directory is exposed.
pub fn open_local_file(path: &str) -> bool {
    let Some(host) = HOST.get() else {
        return false;
    };
    let Ok(mut env) = host.vm.attach_current_thread() else {
        return false;
    };
    let Ok(path) = env.new_string(path) else {
        return false;
    };
    match env.call_static_method(
        &host.ui_bridge,
        "openLocalFile",
        "(Ljava/lang/String;)Z",
        &[JValue::Object(&path)],
    ) {
        Ok(value) => value.z().unwrap_or(false),
        Err(error) => {
            clear_java_exception(&mut env);
            log::warn!("openLocalFile failed: {}", error);
            false
        }
    }
}

/// Open one http(s) link from the transcript in the system browser. Returns
/// false when the URL is not a web link or no viewer accepts the intent.
pub fn open_external_url(url: &str) -> bool {
    let Some(host) = HOST.get() else {
        return false;
    };
    let Ok(mut env) = host.vm.attach_current_thread() else {
        return false;
    };
    let Ok(url) = env.new_string(url) else {
        return false;
    };
    match env.call_static_method(
        &host.ui_bridge,
        "openExternalUrl",
        "(Ljava/lang/String;)Z",
        &[JValue::Object(&url)],
    ) {
        Ok(value) => value.z().unwrap_or(false),
        Err(error) => {
            clear_java_exception(&mut env);
            log::warn!("openExternalUrl failed: {}", error);
            false
        }
    }
}

fn call_workspace_bool(method: &str, workspace_id: &str, relative: &str) -> bool {
    let Some(host) = HOST.get() else {
        return false;
    };
    let Ok(mut env) = host.vm.attach_current_thread() else {
        return false;
    };
    let (Ok(id), Ok(relative)) = (env.new_string(workspace_id), env.new_string(relative)) else {
        return false;
    };
    match env.call_static_method(
        &host.ui_bridge,
        method,
        "(Ljava/lang/String;Ljava/lang/String;)Z",
        &[JValue::Object(&id), JValue::Object(&relative)],
    ) {
        Ok(value) => value.z().unwrap_or(false),
        Err(error) => {
            clear_java_exception(&mut env);
            log::warn!("{method}: {error}");
            false
        }
    }
}

/// Install time of the current APK, in Unix milliseconds. The Android update
/// check compares a same-version nightly release against this value.
pub fn installed_at_millis() -> i64 {
    let Some(host) = HOST.get() else {
        return 0;
    };
    let Ok(mut env) = host.vm.attach_current_thread() else {
        return 0;
    };
    match env.call_static_method(&host.ui_bridge, "installedAtMillis", "()J", &[]) {
        Ok(value) => value.j().unwrap_or(0),
        Err(error) => {
            clear_java_exception(&mut env);
            log::error!("read installed-at time: {error}");
            0
        }
    }
}

/// Drain the terminal status of the last package-install session.
pub fn take_install_result() -> Option<String> {
    let result = call_string("takeInstallResult");
    (!result.is_empty()).then_some(result)
}

/// Hand a verified update APK to the system package installer. Returns
/// `started`, `permission` or `failed:<reason>`.
pub fn install_apk(path: &str) -> String {
    let Some(host) = HOST.get() else {
        return "failed:no host".into();
    };
    let Ok(mut env) = host.vm.attach_current_thread() else {
        return "failed:jvm".into();
    };
    let result = (|| -> anyhow::Result<String> {
        let path = env.new_string(path)?;
        let value = env.call_static_method(
            &host.ui_bridge,
            "installApk",
            "(Ljava/lang/String;)Ljava/lang/String;",
            &[JValue::Object(&path)],
        )?;
        let object = value.l()?;
        if object.is_null() {
            return Ok("failed:null".into());
        }
        Ok(env
            .get_string(&JString::from(object))?
            .to_string_lossy()
            .into_owned())
    })();
    match result {
        Ok(value) => value,
        Err(error) => {
            clear_java_exception(&mut env);
            log::error!("install Android update: {error:#}");
            "failed:jni".into()
        }
    }
}

fn call_string(method: &str) -> String {
    let Some(host) = HOST.get() else {
        return "failed:no host".into();
    };
    let Ok(mut env) = host.vm.attach_current_thread() else {
        return "failed:jvm".into();
    };
    let result = (|| -> Result<String> {
        let value =
            env.call_static_method(&host.ui_bridge, method, "()Ljava/lang/String;", &[])?;
        let object = value.l()?;
        if object.is_null() {
            return Ok(String::new());
        }
        Ok(env
            .get_string(&JString::from(object))?
            .to_string_lossy()
            .into_owned())
    })();
    match result {
        Ok(value) => value,
        Err(error) => {
            clear_java_exception(&mut env);
            log::error!("call UiBridge.{method}: {error:#}");
            "failed:jni".into()
        }
    }
}

#[allow(dead_code)]
fn call_string_array(method: &str) -> Vec<String> {
    let Some(host) = HOST.get() else {
        return Vec::new();
    };
    let Ok(mut env) = host.vm.attach_current_thread() else {
        return Vec::new();
    };
    let value = match env.call_static_method(
        &host.ui_bridge,
        method,
        "()[Ljava/lang/String;",
        &[],
    ) {
        Ok(value) => value,
        Err(error) => {
            clear_java_exception(&mut env);
            log::error!("call UiBridge.{method}: {error}");
            return Vec::new();
        }
    };
    let Ok(object) = value.l() else {
        return Vec::new();
    };
    if object.is_null() {
        return Vec::new();
    }
    let array = JObjectArray::from(object);
    let mut events = Vec::new();
    let count = env.get_array_length(&array).unwrap_or(0);
    for index in 0..count {
        let Ok(element) = env.get_object_array_element(&array, index) else {
            continue;
        };
        if element.is_null() {
            continue;
        }
        if let Ok(text) = env.get_string(&JString::from(element)) {
            events.push(text.to_string_lossy().into_owned());
        }
    }
    events
}

/// Copy one workspace file out of the sandbox. Returns `saved`, `pending`
/// (legacy save dialog opened) or `failed:<reason>`.
pub fn save_file_to_phone(source_path: &str, display_name: &str) -> String {
    let Some(host) = HOST.get() else {
        return "failed:no host".into();
    };
    let Ok(mut env) = host.vm.attach_current_thread() else {
        return "failed:jvm".into();
    };
    let result = (|| -> Result<String> {
        let source = env.new_string(source_path)?;
        let name = env.new_string(display_name)?;
        let value = env.call_static_method(
            &host.ui_bridge,
            "saveFile",
            "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
            &[JValue::Object(&source), JValue::Object(&name)],
        )?;
        let object = value.l()?;
        if object.is_null() {
            return Ok("failed:null".into());
        }
        Ok(env
            .get_string(&JString::from(object))?
            .to_string_lossy()
            .into_owned())
    })();
    match result {
        Ok(status) => status,
        Err(error) => {
            clear_java_exception(&mut env);
            log::error!("save a workspace file: {error:#}");
            "failed:jni".into()
        }
    }
}

/// Human-readable phone model used as the cloud device label.
pub fn device_name() -> Option<String> {
    let host = HOST.get()?;
    let mut env = host.vm.attach_current_thread().ok()?;
    let result = (|| -> Result<String> {
        let value = env.call_static_method(
            &host.ui_bridge,
            "deviceName",
            "()Ljava/lang/String;",
            &[],
        )?;
        let object = value.l()?;
        if object.is_null() {
            return Ok(String::new());
        }
        Ok(env
            .get_string(&JString::from(object))?
            .to_string_lossy()
            .into_owned())
    })();
    match result {
        Ok(name) if !name.trim().is_empty() => Some(name.trim().to_string()),
        Ok(_) => None,
        Err(error) => {
            clear_java_exception(&mut env);
            log::warn!("read the Android device name: {error:#}");
            None
        }
    }
}

/// The application context. Stable for the whole process, unlike an Activity.
pub fn app_context() -> Option<GlobalRef> {
    HOST.get().map(|host| host.app.clone())
}

/// Run `f` on the current thread with the JNI env and application context.
/// Used by the process-scoped helpers (phone bridge, Ubuntu runtime) that need
/// the app class loader; a Java exception left behind by `f` is cleared so it
/// cannot leak into the next JNI call.
pub fn with_app<R>(f: impl FnOnce(&mut JNIEnv<'_>, &JObject<'_>) -> R) -> Option<R> {
    let host = HOST.get()?;
    let mut env = host.vm.attach_current_thread().ok()?;
    let result = f(&mut env, host.app.as_obj());
    if env.exception_check().unwrap_or(false) {
        clear_java_exception(&mut env);
    }
    Some(result)
}

/// Reflect the engine's busy state into the foreground notification and hold a
/// wake lock while a turn runs. Called from engine threads; a failure only
/// costs the notification text, never the turn.
pub fn set_busy(busy: bool) {
    let Some(host) = HOST.get() else {
        return;
    };
    let Ok(mut env) = host.vm.attach_current_thread() else {
        return;
    };
    let result = env.call_static_method(
        &host.service,
        "setBusy",
        "(Landroid/content/Context;Z)V",
        &[
            JValue::Object(host.app.as_obj()),
            JValue::Bool(busy as u8),
        ],
    );
    if result.is_err() {
        clear_java_exception(&mut env);
    }
}

/// Update the count shown as "运行中 N 线程". The service keeps its
/// foreground notification; only the simple thread count changes.
pub fn set_running_threads(threads: i32) {
    let Some(host) = HOST.get() else {
        return;
    };
    let Ok(mut env) = host.vm.attach_current_thread() else {
        return;
    };
    let result = env.call_static_method(
        &host.service,
        "setRunningThreads",
        "(Landroid/content/Context;I)V",
        &[
            JValue::Object(host.app.as_obj()),
            JValue::Int(threads.max(0)),
        ],
    );
    if result.is_err() {
        clear_java_exception(&mut env);
    }
}

/// Reflect the Ubuntu environment install into the foreground notification and
/// hold a wake lock while extraction runs. The notification reads "正在安装运行
/// 环境…" rather than the agent-thread count, since extraction is not a turn.
pub fn set_installing(installing: bool) {
    let Some(host) = HOST.get() else {
        return;
    };
    let Ok(mut env) = host.vm.attach_current_thread() else {
        return;
    };
    let result = env.call_static_method(
        &host.service,
        "setInstalling",
        "(Landroid/content/Context;Z)V",
        &[
            JValue::Object(host.app.as_obj()),
            JValue::Bool(installing as u8),
        ],
    );
    if result.is_err() {
        clear_java_exception(&mut env);
    }
}

fn try_install() -> Result<()> {
    if HOST.get().is_some() {
        return Ok(());
    }
    let context = ndk_context::android_context();
    // SAFETY: android-activity initialized the process JVM before android_main.
    let vm = unsafe { JavaVM::from_raw(context.vm().cast()) }.context("wrap the Android JavaVM")?;
    let mut env = vm.attach_current_thread()?;
    let outcome = install_with_env(&mut env, context.context());
    if outcome.is_err() {
        clear_java_exception(&mut env);
    }
    drop(env);
    let (app, service, ui_bridge) = outcome?;
    let _ = HOST.set(Host {
        vm,
        app,
        service,
        ui_bridge,
    });
    log::info!("android runtime host installed");
    Ok(())
}

fn install_with_env(
    env: &mut JNIEnv<'_>,
    application: *mut std::ffi::c_void,
) -> Result<(GlobalRef, GlobalRef, GlobalRef)> {
    // android-activity publishes the process Application in ndk_context.
    let application = unsafe { JObject::from_raw(application.cast()) };
    let app = env.new_global_ref(&application)?;

    let loader = env
        .call_method(
            app.as_obj(),
            "getClassLoader",
            "()Ljava/lang/ClassLoader;",
            &[],
        )
        .and_then(|value| value.l())
        .context("read the application class loader")?;
    let load = |env: &mut JNIEnv<'_>, class_name: &str| -> Result<GlobalRef> {
        let name = env.new_string(class_name)?;
        let class = env
            .call_method(
                &loader,
                "loadClass",
                "(Ljava/lang/String;)Ljava/lang/Class;",
                &[JValue::Object(&name)],
            )
            .and_then(|value| value.l())
            .with_context(|| format!("load {class_name}"))?;
        Ok(env.new_global_ref(class)?)
    };
    let service = load(env, SERVICE_CLASS)?;
    let ui_bridge = load(env, UI_BRIDGE_CLASS)?;

    Ok((app, service, ui_bridge))
}

fn start_service() {
    let Some(host) = HOST.get() else {
        return;
    };
    let Ok(mut env) = host.vm.attach_current_thread() else {
        return;
    };
    let result = env.call_static_method(
        &host.service,
        "start",
        "(Landroid/content/Context;)V",
        &[JValue::Object(host.app.as_obj())],
    );
    if result.is_err() {
        clear_java_exception(&mut env);
    }
}

fn request_notification_permission(activity: *mut std::ffi::c_void) {
    let Some(host) = HOST.get() else {
        return;
    };
    let Ok(mut env) = host.vm.attach_current_thread() else {
        return;
    };
    // SAFETY: borrowed from AndroidApp; valid for this synchronous call.
    let activity = unsafe { JObject::from_raw(activity.cast()) };
    let result = env.call_static_method(
        &host.service,
        "requestNotificationPermission",
        "(Landroid/app/Activity;)V",
        &[JValue::Object(&activity)],
    );
    if result.is_err() {
        clear_java_exception(&mut env);
    }
}

fn clear_java_exception(env: &mut JNIEnv<'_>) {
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
}

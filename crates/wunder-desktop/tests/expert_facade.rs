//! Expert memory and archive contracts, using an isolated local runtime.
//! The desktop owns a single built-in agent, so memories and archives are
//! user-global and unknown agent scopes are rejected.
use wunder_desktop::{args::DesktopArgs, NativeDesktop};
use wunder_server::storage::ThreadOpenLeaseStore;

struct IsolatedDesktop {
    api: NativeDesktop,
    _directory: tempfile::TempDir,
    _guard: std::sync::MutexGuard<'static, ()>,
}

impl std::ops::Deref for IsolatedDesktop {
    type Target = NativeDesktop;

    fn deref(&self) -> &Self::Target {
        &self.api
    }
}

fn isolated_desktop() -> anyhow::Result<IsolatedDesktop> {
    static FIXTURE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let guard = FIXTURE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let directory = tempfile::tempdir()?;
    let config = directory.path().join("runtime/config");
    std::fs::create_dir_all(&config)?;
    std::fs::write(config.join("wunder.yaml"), "{}\n")?;
    std::fs::write(
        config.join("desktop.settings.json"),
        r#"{"lan_mesh":{"enabled":false},"llm":{"default":"","models":{}}}"#,
    )?;
    let mut args = DesktopArgs::native_defaults();
    args.temp_root = Some(directory.path().join("runtime").canonicalize()?);
    args.workspace = Some(directory.path().join("workspace"));
    std::env::set_var("WUNDER_HOME", directory.path().join("runtime"));
    let api = NativeDesktop::start_with_args(args)?;
    Ok(IsolatedDesktop {
        api,
        _directory: directory,
        _guard: guard,
    })
}

#[test]
fn expert_memories_archives_and_runtime_are_single_agent_scoped() -> anyhow::Result<()> {
    let api = isolated_desktop()?;
    api.save_expert_memory(
        "__default__",
        "",
        "sample-title",
        "sample-content",
        "preference",
    )?;
    let rows = api.expert_memories("__default__", "sample-content", "preference")?;
    assert_eq!(rows.len(), 1);
    api.save_expert_memory(
        "__default__",
        &rows[0].id,
        "sample-revised",
        "sample-revised-content",
        "preference",
    )?;
    assert_eq!(
        api.expert_memories("__default__", "sample-revised", "")?
            .len(),
        1
    );
    // Replicating onto the same single agent is a no-op source/target clash.
    assert!(api
        .replicate_expert_memories("__default__", "__default__")
        .is_err());
    api.delete_expert_memory("__default__", &rows[0].id)?;
    assert!(api.expert_memories("__default__", "", "")?.is_empty());

    // 清空按钮覆盖整个智能体的全部碎片，而不是当前过滤后的可见项。
    api.save_expert_memory(
        "__default__",
        "",
        "sample-a",
        "sample-a-content",
        "preference",
    )?;
    api.save_expert_memory(
        "__default__",
        "",
        "sample-b",
        "sample-b-content",
        "preference",
    )?;
    assert!(api.clear_expert_memories("__default__")? >= 2);
    assert!(api.expert_memories("__default__", "", "")?.is_empty());
    assert!(api.clear_expert_memories("missing-agent").is_err());

    let first = api.create_session(None)?;
    let second = api.create_session(None)?;
    api.archive_session(&first.id)?;
    api.archive_session(&second.id)?;
    let page = api.expert_archives("__default__", 0)?;
    assert_eq!(page.total, 2);
    assert_eq!(page.pages, 1);
    // 最近归档的线程排在最前面。
    assert_eq!(page.items[0].id, second.id);
    assert!(api.expert_archives("__default__", 50)?.items.is_empty());
    let runtime = api.expert_runtime("__default__", Some("2026-01-01"))?;
    assert_eq!(runtime["data"]["daily"].as_array().unwrap().len(), 14);
    assert_eq!(runtime["data"]["summary"]["tool_calls"], 0);
    assert!(api.expert_memories("missing-agent", "", "").is_err());
    assert!(api.expert_archives("missing-agent", 0).is_err());
    Ok(())
}

#[test]
fn archived_threads_can_be_restored_or_deleted_but_active_threads_are_protected(
) -> anyhow::Result<()> {
    let api = isolated_desktop()?;
    let restored = api.create_session(None)?;
    let removed = api.create_session(None)?;
    let active = api.create_session(None)?;

    // The permanent-delete operation is intentionally archive-only. It must
    // never become a bypass around the normal archive/cancel protection.
    assert!(api.delete_archived_session(&active.id).is_err());
    assert_eq!(api.expert_archives("__default__", 0)?.total, 0);

    api.archive_session(&restored.id)?;
    api.archive_session(&removed.id)?;
    let page = api.expert_archives("__default__", 0)?;
    assert_eq!(page.total, 2);
    let archive_ids = page
        .items
        .iter()
        .map(|session| session.id.as_str())
        .collect::<Vec<_>>();
    assert!(archive_ids.contains(&restored.id.as_str()));
    assert!(archive_ids.contains(&removed.id.as_str()));
    assert!(!archive_ids.contains(&active.id.as_str()));

    // Restore returns the session to the active catalogue and removes it from
    // the archive projection without implicitly acquiring an execution lease.
    api.restore_session(&restored.id, None)?;
    let page = api.expert_archives("__default__", 0)?;
    assert_eq!(page.total, 1);
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].id, removed.id);
    let active_ids = api
        .list_sessions(None)?
        .into_iter()
        .map(|session| session.id)
        .collect::<Vec<_>>();
    assert!(active_ids.contains(&restored.id));
    assert!(active_ids.contains(&active.id));
    assert!(!active_ids.contains(&removed.id));

    api.delete_archived_session(&removed.id)?;
    assert_eq!(api.expert_archives("__default__", 0)?.total, 0);
    assert!(api.get_session(&removed.id).is_err());
    assert!(api.delete_archived_session(&restored.id).is_err());
    Ok(())
}

/// A thread that still owes work is not archivable: the old transaction
/// cancelled the live turn itself, so clicking archive silently killed a
/// running thread. Settling the queue first makes the same thread archivable.
#[test]
fn a_thread_with_live_work_is_refused_before_archiving() -> anyhow::Result<()> {
    let api = isolated_desktop()?;
    let session = api.create_session(None)?;
    api.state().monitor.register_queued(
        &session.id,
        api.user_id(),
        "__default__",
        "sample-question",
        false,
        &serde_json::json!({}),
    );
    let error = api
        .archive_session(&session.id)
        .expect_err("a queued thread must not be archived")
        .to_string();
    assert!(error.contains("正在运行"), "{error}");
    assert!(api.list_archived_sessions(0, 50)?.0.is_empty());

    api.state().monitor.mark_finished(&session.id);
    api.archive_session(&session.id)?;
    assert_eq!(api.list_archived_sessions(0, 50)?.1, 1);
    Ok(())
}

/// Archiving a workspace deletes its row but keeps the folder in a snapshot.
/// A restore must put the thread back where it came from — the old code only
/// flipped the status, leaving the thread bound to a workspace that no longer
/// existed, which made it invisible in the sidebar.
#[test]
fn restoring_a_thread_recreates_its_deleted_workspace_from_the_folder() -> anyhow::Result<()> {
    let api = isolated_desktop()?;
    let folder = tempfile::tempdir()?;
    let workspace = api.create_workspace(
        "样例工作区",
        folder.path().to_string_lossy().as_ref(),
        "",
        "",
    )?;
    let session = api.create_session(Some(&workspace.workspace_id))?;
    // Deleting the workspace archives its threads; the folder stays on disk.
    let summary = api.delete_workspace(&workspace.workspace_id, false)?;
    assert_eq!(summary.archived_threads, 1);
    // The folder is still on disk, so the archive page does not have to ask
    // for it: the recorded snapshot alone can put the thread back.
    let page = api.expert_archives("__default__", 0)?;
    let row = page
        .items
        .iter()
        .find(|item| item.id == session.id)
        .expect("archived thread listed");
    assert!(!row.workspace_orphaned);
    assert_eq!(row.workspace_name, workspace.name);
    assert!(api
        .list_workspaces()?
        .iter()
        .all(|row| row.workspace_id != workspace.workspace_id));

    let restored = api.restore_session(&session.id, None)?;
    assert_eq!(restored.workspace_id, workspace.workspace_id);
    assert!(restored.workspace_restored, "{restored:?}");
    assert!(!restored.rebound, "{restored:?}");
    let recovered = api
        .list_workspaces()?
        .into_iter()
        .find(|row| row.workspace_id == workspace.workspace_id)
        .expect("workspace recovered");
    assert_eq!(recovered.root_path, workspace.root_path);
    assert_eq!(recovered.name, workspace.name);
    assert!(api
        .list_sessions(Some(&workspace.workspace_id))?
        .iter()
        .any(|row| row.id == session.id));
    Ok(())
}

/// The recorded folder is gone and nothing was picked: the restore still has
/// to succeed, so the thread is attached to the default workspace instead of
/// disappearing into a dead binding.
#[test]
fn restoring_a_thread_whose_folder_is_gone_rebinds_to_a_live_workspace() -> anyhow::Result<()> {
    let api = isolated_desktop()?;
    let folder = tempfile::tempdir()?;
    let workspace = api.create_workspace(
        "临时工作区",
        folder.path().to_string_lossy().as_ref(),
        "",
        "",
    )?;
    let session = api.create_session(Some(&workspace.workspace_id))?;
    api.delete_workspace(&workspace.workspace_id, false)?;
    drop(folder);
    // The recorded folder is gone, so the archive page asks for a new one.
    let page = api.expert_archives("__default__", 0)?;
    assert!(
        page.items
            .iter()
            .find(|item| item.id == session.id)
            .expect("archived thread listed")
            .workspace_orphaned
    );

    let restored = api.restore_session(&session.id, None)?;
    assert!(restored.rebound, "{restored:?}");
    assert!(!restored.workspace_restored, "{restored:?}");
    let live = api
        .list_workspaces()?
        .into_iter()
        .find(|row| row.workspace_id == restored.workspace_id)
        .expect("restored thread is bound to a live workspace");
    assert_eq!(live.name, restored.workspace_name);
    assert!(api
        .list_sessions(Some(&restored.workspace_id))?
        .iter()
        .any(|row| row.id == session.id));
    Ok(())
}

#[test]
fn archived_detail_is_read_only_and_does_not_acquire_a_thread_lease() -> anyhow::Result<()> {
    let api = isolated_desktop()?;
    let session = api.create_session(None)?;
    api.archive_session(&session.id)?;

    let (detail, _messages) = api.get_archived_session_detail(&session.id)?;
    assert_eq!(detail.id, session.id);
    assert!(api
        .state()
        .storage
        .get_thread_open_lease(&session.id, api.user_id())?
        .is_none());
    assert!(api.get_archived_session_detail("missing").is_err());

    Ok(())
}

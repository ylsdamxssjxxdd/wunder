//! Native tools controller. Resource selection has a generation guard so slow
//! filesystem reads never populate another tab; only one mutation runs at once.
use crate::{
    FileCard, KnowledgeInfo, MainWindow, McpServerDraft, ToolCard, ToolResource, ToolsDialog,
    WorkspaceFileRow,
};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{
    rc::Rc,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};
use wunder_desktop::native::{
    NativeKnowledgeConfig, NativeMcpConfig, NativeToolManager, NativeToolResource, ToolResourceKind,
};
use wunder_desktop::{NativeDesktop, ToolRecord};

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    Rc::new(VecModel::from(items)).into()
}
fn card(tool: ToolRecord) -> ToolCard {
    let visual =
        wunder_desktop::tool_icons::tool_card_visual(&tool.name, &tool.description, &tool.category);
    ToolCard {
        name: tool.name.into(),
        title: tool.title.into(),
        description: tool.description.into(),
        category: tool.category.into(),
        enabled: false,
        icon: visual.icon.into(),
        tone: visual.tone.into(),
    }
}
fn resource(item: NativeToolResource) -> ToolResource {
    ToolResource {
        name: item.name.into(),
        description: item.description.into(),
        detail: item.detail.into(),
        readonly: item.readonly,
    }
}
fn mcp_config(config: &NativeMcpConfig) -> McpServerDraft {
    McpServerDraft {
        name: config.name.clone().into(),
        display_name: config.display_name.clone().into(),
        endpoint: config.endpoint.clone().into(),
        transport: config.transport.clone().into(),
        description: config.description.clone().into(),
        headers: config.headers.clone().into(),
    }
}
fn kb_config(config: &NativeKnowledgeConfig) -> KnowledgeInfo {
    KnowledgeInfo {
        name: config.name.clone().into(),
        description: config.description.clone().into(),
        base_type: config.base_type.clone().into(),
        embedding_model: config.embedding_model.clone().into(),
        chunk_size: config.chunk_size.clone().into(),
        chunk_overlap: config.chunk_overlap.clone().into(),
        ragflow_dataset_id: config.ragflow_dataset_id.clone().into(),
    }
}
fn kind(tab: i32) -> Option<ToolResourceKind> {
    match tab {
        1 => Some(ToolResourceKind::Mcp),
        2 => Some(ToolResourceKind::Skill),
        3 => Some(ToolResourceKind::Knowledge),
        _ => None,
    }
}
fn selected(app: &MainWindow) -> Option<(ToolResourceKind, String)> {
    let rows = match app.get_tools_tab() {
        1 => app.get_tools_servers(),
        2 => app.get_tools_skill_resources(),
        _ => return None,
    };
    let row = rows.row_data(usize::try_from(app.get_tools_selected()).ok()?)?;
    Some((kind(app.get_tools_tab())?, row.name.to_string()))
}
fn error(app: &MainWindow, error: impl std::fmt::Display) {
    crate::native_pages::show_error(app, format!("工具操作失败：{error}"));
}
/// 工具页里看得见的进行中文案。`status` 是 Toast 通道，而且以「正在」开头的
/// 进度会被有意静默，所以耗时操作的说明单独走 `tools-busy`，由工具区转圈显示。
fn busy(app: &MainWindow, zh: &str, en: &str) {
    app.set_tools_busy((if app.get_ui_zh() { zh } else { en }).into());
}
/// 模型配置变化会改变可用工具集合（语音、图像、视频工具随对应类型的模型
/// 出现或消失）。让目录退回未预热并立即重拉，避免智能体设置重启才见。
pub(crate) fn invalidate_catalog(app: &MainWindow) {
    app.set_tools_warmed(false);
    app.invoke_refresh_tools();
}
/// 操作结束：同时撤掉进行中文案，避免下次转圈时还挂着上一次的说明。
fn idle(app: &MainWindow) {
    app.set_tools_working(false);
    if !app.get_tools_busy().is_empty() {
        app.set_tools_busy("".into());
    }
}
fn apply(app: &MainWindow, catalog: Vec<ToolRecord>, manager: NativeToolManager) {
    // 分类卡片只喂给智能体的工具选择器；MCP 与技能页直接读资源列表。
    app.set_tools(model(catalog.into_iter().map(card).collect()));
    crate::entity_state::sync_tool_selection(app);
    // The agent form's card picker renders the catalog itself, so a rebuilt list
    // needs the full group projection, not just an enabled-flag refresh.
    crate::expert_ui::project_tools(app);
    app.set_tools_servers(model(manager.servers.into_iter().map(resource).collect()));
    app.set_tools_skill_resources(model(manager.skills.into_iter().map(resource).collect()));
    let dialog = app.global::<ToolsDialog>();
    dialog.set_server_configs(model(
        manager.server_configs.iter().map(mcp_config).collect(),
    ));
    dialog.set_base_configs(model(manager.base_configs.iter().map(kb_config).collect()));
}

pub fn install(app: &MainWindow, api: Arc<NativeDesktop>) {
    let weak = app.as_weak();
    app.on_search_tool_files(move |query| {
        if let Some(app) = weak.upgrade() {
            filter_files(&app, query.as_str());
        }
    });
    let generation = Arc::new(AtomicU64::new(0));
    let weak = app.as_weak();
    let refresh_api = api.clone();
    app.on_refresh_tools(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_tools_loading() || app.get_tools_working() {
            return;
        }
        app.set_tools_loading(true);
        let previous = selected(&app).map(|(_, name)| name);
        let weak = weak.clone();
        let api = refresh_api.clone();
        std::thread::spawn(move || {
            let result = api
                .tool_manager()
                .and_then(|manager| Ok((api.list_tools()?, manager)));
            let _ = weak.upgrade_in_event_loop(move |app| {
                app.set_tools_loading(false);
                match result {
                    Ok((catalog, manager)) => {
                        apply(&app, catalog, manager);
                        app.set_tools_warmed(true);
                        crate::startup_point("tools_warm_ready");
                        let rows = if app.get_tools_tab() == 2 {
                            app.get_tools_skill_resources()
                        } else {
                            app.get_tools_servers()
                        };
                        let index = previous
                            .and_then(|name| rows.iter().position(|r| r.name == name))
                            .map(|i| i as i32)
                            .unwrap_or(if rows.row_count() > 0 && app.get_tools_tab() == 2 {
                                0
                            } else {
                                -1
                            });
                        app.set_tools_selected(index);
                        app.invoke_select_tool_resource(app.get_tools_tab(), index);
                        // 刷新成功不写 `status`：启动预热、以及每次增删改后的自动
                        // 重整都会走到这里，弹一条「工具目录已同步」只是噪音。工具页
                        // 自己的加载态已经说明这次刷新结束，失败仍走 `error()`。
                    }
                    Err(e) => error(&app, e),
                }
            });
        });
    });

    let weak = app.as_weak();
    let select_api = api.clone();
    let gen = generation.clone();
    app.on_select_tool_resource(move |tab, index| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_tools_working() {
            return;
        }
        let token = gen.fetch_add(1, Ordering::Relaxed) + 1;
        app.set_tools_files(ModelRc::default());
        app.set_tools_file_rows(ModelRc::default());
        app.set_tools_server_tools(ModelRc::default());
        app.set_tools_all_files(ModelRc::default());
        app.set_tools_search("".into());
        app.set_tools_file_path("".into());
        app.set_tools_content("".into());
        app.set_tools_directory("".into());
        app.set_tools_has_more(false);
        app.set_tools_tab(tab);
        let index = if index < 0 && tab == 2 && app.get_tools_skill_resources().row_count() > 0 {
            0
        } else {
            index
        };
        app.set_tools_selected(index);
        let Some((kind, name)) = selected(&app) else {
            return;
        };
        busy(&app, "正在读取工具…", "Loading tools…");
        app.set_tools_working(true);
        let gen = gen.clone();
        let weak = weak.clone();
        let api = select_api.clone();
        std::thread::spawn(move || {
            let result = if kind == ToolResourceKind::Mcp {
                api.tool_server_tools(&name).map(Selection::Tools)
            } else {
                api.tool_resource_files(kind, &name, "", 0)
                    .map(Selection::Files)
            };
            let _ = weak.upgrade_in_event_loop(move |app| {
                idle(&app);
                if gen.load(Ordering::Relaxed) != token {
                    return;
                }
                if selected(&app) != Some((kind, name)) {
                    return;
                }
                match result {
                    Ok(Selection::Tools(rows)) => {
                        app.set_tools_server_tools(model(rows.into_iter().map(card).collect()))
                    }
                    Ok(Selection::Files(files)) => apply_files(&app, files, false),
                    Err(e) => error(&app, e),
                }
            });
        });
    });

    let weak = app.as_weak();
    let file_api = api.clone();
    app.on_open_tool_file(move |path, directory| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_tools_working() {
            return;
        }
        let Some((kind, name)) = selected(&app) else {
            return;
        };
        if directory && kind == ToolResourceKind::Skill {
            toggle_skill_directory(&app, &file_api, &name, path.as_str());
            return;
        }
        let path = if path == ".." {
            std::path::Path::new(app.get_tools_directory().as_str())
                .parent()
                .unwrap_or(std::path::Path::new(""))
                .to_string_lossy()
                .into_owned()
        } else {
            path.to_string()
        };
        busy(
            &app,
            if directory {
                "正在读取目录…"
            } else {
                "正在打开文件…"
            },
            if directory {
                "Loading folder…"
            } else {
                "Opening file…"
            },
        );
        app.set_tools_working(true);
        let weak = weak.clone();
        let api = file_api.clone();
        std::thread::spawn(move || {
            let result = if directory {
                api.tool_resource_files(kind, &name, &path, 0)
                    .map(FileResult::Directory)
            } else {
                api.read_tool_resource(kind, &name, &path)
                    .map(FileResult::Text)
            };
            let _ = weak.upgrade_in_event_loop(move |app| {
                idle(&app);
                if selected(&app) != Some((kind, name)) {
                    return;
                }
                match result {
                    Ok(FileResult::Directory(files)) => {
                        app.set_tools_directory(path.into());
                        app.set_tools_file_path("".into());
                        apply_files(&app, files, false);
                    }
                    Ok(FileResult::Text(content)) => {
                        app.set_tools_file_path(path.into());
                        app.set_tools_content(content.into());
                    }
                    Err(e) => error(&app, e),
                }
            });
        });
    });

    let weak = app.as_weak();
    let more_api = api.clone();
    app.on_more_tool_files(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_tools_working() {
            return;
        }
        let Some((kind, name)) = selected(&app) else {
            return;
        };
        let offset = app.get_tools_all_files().row_count();
        if offset >= 2000 {
            return;
        }
        let directory = app.get_tools_directory().to_string();
        let api = more_api.clone();
        let weak = weak.clone();
        busy(&app, "正在读取目录…", "Loading folder…");
        app.set_tools_working(true);
        std::thread::spawn(move || {
            let result = api.tool_resource_files(kind, &name, &directory, offset);
            let _ = weak.upgrade_in_event_loop(move |app| {
                idle(&app);
                if selected(&app) != Some((kind, name)) || app.get_tools_directory() != directory {
                    return;
                }
                match result {
                    Ok(files) => apply_files(&app, files, true),
                    Err(e) => error(&app, e),
                }
            });
        });
    });

    let weak = app.as_weak();
    let action_api = api.clone();
    app.on_tool_manager_action(move |operation, name, value| {
        let Some(app) = weak.upgrade() else { return };
        if app.get_tools_working() || app.get_tools_loading() {
            return;
        }
        let Some(kind) = kind(app.get_tools_tab()) else {
            return;
        };
        let current = selected(&app).map(|(_, n)| n).unwrap_or_default();
        let directory = app.get_tools_directory().to_string();
        let api = action_api.clone();
        let weak = weak.clone();
        let (busy_zh, busy_en) = match operation.as_str() {
            "delete" => ("正在删除…", "Deleting…"),
            "connect" => ("正在连接 MCP 服务器…", "Connecting to the MCP server…"),
            "export" => ("正在导出…", "Exporting…"),
            "upload" => ("正在上传文件…", "Uploading file…"),
            "file" | "save" => ("正在保存…", "Saving…"),
            _ => ("处理中…", "Working…"),
        };
        busy(&app, busy_zh, busy_en);
        app.set_tools_working(true);
        std::thread::spawn(move || {
            let result = match operation.as_str() {
                "delete" => api.delete_tool_resource(kind, &current).map(|()| 0usize),
                "connect" => api.connect_tool_server(&current),
                "export" => api.export_tool_skill(&current, &name).map(|()| 0usize),
                "save" => api
                    .save_tool_resource(kind, &current, &name, &value, false)
                    .map(|()| 0usize),
                "file" => api
                    .save_tool_resource(kind, &current, &name, &value, true)
                    .map(|()| 0usize),
                "upload" => (|| {
                    let source = std::path::Path::new(name.as_str());
                    if std::fs::metadata(source)?.len() > 2 * 1024 * 1024 {
                        anyhow::bail!("文件超过上传大小限制");
                    }
                    let text = std::fs::read_to_string(source)?;
                    let filename = source
                        .file_name()
                        .and_then(|s| s.to_str())
                        .ok_or_else(|| anyhow::anyhow!("文件名无效"))?;
                    let target = std::path::Path::new(&directory).join(filename);
                    api.save_tool_resource(kind, &current, &target.to_string_lossy(), &text, true)
                        .map(|()| 0usize)
                })(),
                _ => Err(anyhow::anyhow!("未知操作")),
            };
            let _ = weak.upgrade_in_event_loop(move |app| {
                idle(&app);
                match result {
                    Ok(tool_count) => {
                        // 连接会真的去拉远端工具列表；把条数回报出来，
                        // 用户点完就知道连上没有、拿到几个工具。
                        let message = if operation == "connect" {
                            format!("已连接 MCP 服务器，共 {tool_count} 个工具")
                        } else {
                            "工具操作完成".to_string()
                        };
                        app.set_status(message.into());
                        if operation != "save" && operation != "export" {
                            app.invoke_refresh_tools();
                        }
                    }
                    Err(e) => error(&app, e),
                }
            });
        });
    });

    install_dialog_actions(app, &api);
}

/// Dialog-form actions live on the shared ToolsDialog global: the MCP server
/// and knowledge base forms plus the native skill-archive import.
fn install_dialog_actions(app: &MainWindow, api: &Arc<NativeDesktop>) {
    let weak = app.as_weak();
    let save_api = api.clone();
    app.global::<ToolsDialog>().on_save_mcp(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_tools_working() || app.get_tools_loading() {
            return;
        }
        let dialog = app.global::<ToolsDialog>();
        let draft = wunder_desktop::native::NativeMcpServerDraft {
            previous: dialog.get_mcp_previous().to_string(),
            name: dialog.get_mcp_name().to_string(),
            display_name: dialog.get_mcp_display_name().to_string(),
            endpoint: dialog.get_mcp_endpoint().to_string(),
            transport: dialog.get_mcp_transport().to_string(),
            description: dialog.get_mcp_description().to_string(),
            headers: dialog.get_mcp_headers().to_string(),
        };
        busy(&app, "正在保存 MCP 服务器…", "Saving MCP server…");
        app.set_tools_working(true);
        let weak = weak.clone();
        let api = save_api.clone();
        std::thread::spawn(move || {
            let result = api.save_mcp_server(&draft);
            let _ = weak.upgrade_in_event_loop(move |app| {
                idle(&app);
                match result {
                    Ok(()) => {
                        app.set_status("工具操作完成".into());
                        app.invoke_refresh_tools();
                    }
                    Err(e) => error(&app, e),
                }
            });
        });
    });

    let weak = app.as_weak();
    // 知识库表单已隐藏，处理器保留以维持底层配置读写能力。
    let kb_api = api.clone();
    app.global::<ToolsDialog>().on_save_kb(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_tools_working() || app.get_tools_loading() {
            return;
        }
        let dialog = app.global::<ToolsDialog>();
        let base_type = match dialog.get_kb_type_index() {
            1 => "literal",
            2 => "ragflow",
            _ => "vector",
        };
        let draft = wunder_desktop::native::NativeKnowledgeDraft {
            previous: dialog.get_kb_previous().to_string(),
            name: dialog.get_kb_name().to_string(),
            description: dialog.get_kb_description().to_string(),
            base_type: base_type.to_string(),
            embedding_model: dialog.get_kb_embedding_model().to_string(),
            chunk_size: dialog.get_kb_chunk_size().to_string(),
            chunk_overlap: dialog.get_kb_chunk_overlap().to_string(),
            ragflow_dataset_id: dialog.get_kb_dataset_id().to_string(),
        };
        busy(&app, "正在保存知识库…", "Saving knowledge base…");
        app.set_tools_working(true);
        let weak = weak.clone();
        let api = kb_api.clone();
        std::thread::spawn(move || {
            let result = api.save_knowledge_base(&draft);
            let _ = weak.upgrade_in_event_loop(move |app| {
                idle(&app);
                match result {
                    Ok(()) => {
                        app.set_status("工具操作完成".into());
                        app.invoke_refresh_tools();
                    }
                    Err(e) => error(&app, e),
                }
            });
        });
    });

    // Live struct preview and headers validation for the MCP form. Everything
    // stays on the UI thread: the draft is a few short strings.
    let weak = app.as_weak();
    app.global::<ToolsDialog>()
        .on_refresh_mcp_feedback(move || {
            let Some(app) = weak.upgrade() else { return };
            let dialog = app.global::<ToolsDialog>();
            let headers = dialog.get_mcp_headers().to_string();
            let headers_error = match validate_headers_text(&headers) {
                Ok(()) => "",
                Err(message) => message,
            };
            dialog.set_mcp_headers_error(headers_error.into());
            let preview = build_mcp_struct_preview(
                &dialog.get_mcp_name(),
                &dialog.get_mcp_display_name(),
                &dialog.get_mcp_endpoint(),
                &dialog.get_mcp_transport(),
                &dialog.get_mcp_description(),
                &headers,
            );
            dialog.set_mcp_preview(preview.into());
        });

    // 粘贴导入 MCP 配置：解析与落盘都在 worker 里。成功才关窗并清空输入，
    // 失败把错误写回对话框，用户粘贴的内容不丢。
    let weak = app.as_weak();
    let paste_api = api.clone();
    app.global::<ToolsDialog>().on_import_mcp_paste(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_tools_working() || app.get_tools_loading() {
            return;
        }
        let dialog = app.global::<ToolsDialog>();
        let raw = dialog.get_mcp_paste().to_string();
        dialog.set_mcp_paste_error("".into());
        busy(&app, "正在导入 MCP 配置…", "Importing MCP config…");
        app.set_tools_working(true);
        let weak = weak.clone();
        let api = paste_api.clone();
        std::thread::spawn(move || {
            let result = api.import_mcp_servers(&raw);
            let _ = weak.upgrade_in_event_loop(move |app| {
                idle(&app);
                let dialog = app.global::<ToolsDialog>();
                match result {
                    Ok(count) => {
                        dialog.set_mcp_open(false);
                        dialog.set_mcp_paste_mode(false);
                        dialog.set_mcp_paste("".into());
                        let done = "已导入 ".to_string() + &count.to_string() + " 个 MCP 服务器";
                        app.set_status(done.into());
                        app.invoke_refresh_tools();
                    }
                    Err(error) => dialog.set_mcp_paste_error(error.to_string().into()),
                }
            });
        });
    });

    let weak = app.as_weak();
    let import_api = api.clone();
    app.global::<ToolsDialog>().on_import_skill(move || {
        let Some(app) = weak.upgrade() else { return };
        if app.get_tools_working() || app.get_tools_loading() {
            return;
        }
        // The native picker runs modally on the UI thread, matching the
        // settings page supplement import; extraction runs on a worker.
        let Some(archive) = crate::file_dialog::pick_skill_archive() else {
            return;
        };
        busy(&app, "正在导入技能包…", "Importing skill archive…");
        app.set_tools_working(true);
        let weak = weak.clone();
        let api = import_api.clone();
        std::thread::spawn(move || {
            let result = api.import_tool_resource(ToolResourceKind::Skill, &archive);
            let _ = weak.upgrade_in_event_loop(move |app| {
                idle(&app);
                match result {
                    Ok(()) => {
                        app.set_status("工具操作完成".into());
                        app.invoke_refresh_tools();
                    }
                    Err(e) => error(&app, e),
                }
            });
        });
    });
}

fn validate_headers_text(text: &str) -> std::result::Result<(), &'static str> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(());
    }
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(value) if value.is_object() => Ok(()),
        _ => Err("请求头必须是 JSON 对象"),
    }
}

/// Mirror the web struct preview: an MCP config envelope for the draft, or an
/// empty string so the field falls back to its placeholder.
fn build_mcp_struct_preview(
    name: &str,
    display_name: &str,
    endpoint: &str,
    transport: &str,
    description: &str,
    headers: &str,
) -> String {
    let name = name.trim();
    let endpoint = endpoint.trim();
    if name.is_empty() || endpoint.is_empty() {
        return String::new();
    }
    let mut config = serde_json::Map::new();
    let transport = transport.trim();
    if !transport.is_empty() && transport != "auto" {
        config.insert("type".into(), transport.into());
    }
    let description = description.trim();
    if !description.is_empty() {
        config.insert("description".into(), description.into());
    }
    let display_name = display_name.trim();
    config.insert(
        "name".into(),
        if display_name.is_empty() {
            name
        } else {
            display_name
        }
        .into(),
    );
    config.insert("baseUrl".into(), endpoint.into());
    if let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(headers) {
        if !map.is_empty() {
            config.insert("headers".into(), map.into());
        }
    }
    let preview = serde_json::json!({ "mcpServers": { name: config } });
    serde_json::to_string_pretty(&preview).unwrap_or_default()
}

enum Selection {
    Tools(Vec<ToolRecord>),
    Files(wunder_desktop::native::NativeToolFiles),
}
enum FileResult {
    Text(String),
    Directory(wunder_desktop::native::NativeToolFiles),
}
fn apply_files(app: &MainWindow, files: wunder_desktop::native::NativeToolFiles, append: bool) {
    let mut rows = if append {
        app.get_tools_all_files().iter().collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    rows.extend(files.entries.into_iter().map(|f| {
        let entry_type = if f.directory { "dir" } else { "file" };
        FileCard {
            icon: crate::file_icons::workspace_file_icon(&f.name, entry_type),
            name: f.name.into(),
            path: f.path.into(),
            entry_type: entry_type.into(),
            size: format!("{:.1} KB", f.size as f64 / 1024.0).into(),
            modified: Default::default(),
            depth: 0,
            expanded: false,
        }
    }));
    app.set_tools_has_more(files.has_more && rows.len() < 2000);
    if app.get_tools_tab() == 2 && files.has_more && rows.len() < 2000 {
        let offset = rows.len();
        rows.push(FileCard {
            name: "加载更多".into(),
            path: format!("__more__:{offset}:").into(),
            entry_type: "more".into(),
            ..Default::default()
        });
    }
    app.set_tools_all_files(model(rows));
    filter_files(app, app.get_tools_search().as_str());
}

fn filter_files(app: &MainWindow, query: &str) {
    let query = query.trim().to_lowercase();
    let source = app.get_tools_all_files();
    if query.is_empty() {
        project_skill_files(app, source.iter().collect());
        app.set_tools_files(source);
        return;
    }
    let rows = source
        .iter()
        .filter(|row| row.entry_type != "more" && row.name.to_lowercase().contains(&query))
        .collect::<Vec<_>>();
    project_skill_files(app, rows.clone());
    app.set_tools_files(model(rows));
}

fn project_skill_files(app: &MainWindow, files: Vec<FileCard>) {
    app.set_tools_file_rows(model(
        files
            .into_iter()
            .map(|file| WorkspaceFileRow {
                path: file.path,
                name: file.name,
                kind: match file.entry_type.as_str() {
                    "dir" => 1,
                    "more" => 2,
                    _ => 0,
                },
                size_text: file.size,
                icon: file.icon,
                depth: file.depth,
                expanded: file.expanded,
                remaining: -1,
                ..Default::default()
            })
            .collect(),
    ));
}

fn toggle_skill_directory(app: &MainWindow, api: &Arc<NativeDesktop>, name: &str, path: &str) {
    let mut rows = app.get_tools_all_files().iter().collect::<Vec<_>>();
    let Some(index) = rows.iter().position(|row| row.path == path) else {
        return;
    };
    let row = &rows[index];
    let depth = row.depth;
    if row.expanded {
        let end = rows[index + 1..]
            .iter()
            .position(|child| child.depth <= depth)
            .map(|offset| index + 1 + offset)
            .unwrap_or(rows.len());
        rows.drain(index + 1..end);
        rows[index].expanded = false;
        app.set_tools_all_files(model(rows));
        filter_files(app, app.get_tools_search().as_str());
        return;
    }
    if rows.len() >= 2000 {
        return;
    }
    let more = row.entry_type == "more";
    let (directory, offset) = if more {
        let mut parts = path.splitn(3, ':');
        parts.next();
        let offset = parts
            .next()
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(0);
        (parts.next().unwrap_or_default().to_string(), offset)
    } else {
        (path.to_string(), 0)
    };
    let name = name.to_string();
    let key = path.to_string();
    let api = api.clone();
    let weak = app.as_weak();
    busy(app, "正在读取目录…", "Loading folder…");
    app.set_tools_working(true);
    std::thread::spawn(move || {
        let result = api.tool_resource_files(ToolResourceKind::Skill, &name, &directory, offset);
        let _ = weak.upgrade_in_event_loop(move |app| {
            idle(&app);
            if selected(&app) != Some((ToolResourceKind::Skill, name)) {
                return;
            }
            let files = match result {
                Ok(files) => files,
                Err(failure) => {
                    error(&app, failure);
                    return;
                }
            };
            let mut rows = app.get_tools_all_files().iter().collect::<Vec<_>>();
            let Some(index) = rows.iter().position(|row| row.path == key) else {
                return;
            };
            let child_depth = if more { depth } else { depth + 1 };
            let entry_count = files.entries.len();
            let mut children = files
                .entries
                .into_iter()
                .map(|file| FileCard {
                    icon: crate::file_icons::workspace_file_icon(
                        &file.name,
                        if file.directory { "dir" } else { "file" },
                    ),
                    name: file.name.into(),
                    path: file.path.into(),
                    entry_type: if file.directory {
                        "dir".into()
                    } else {
                        "file".into()
                    },
                    size: format!("{:.1} KB", file.size as f64 / 1024.0).into(),
                    depth: child_depth,
                    ..Default::default()
                })
                .collect::<Vec<_>>();
            if files.has_more {
                children.push(FileCard {
                    name: "加载更多".into(),
                    path: format!("__more__:{}:{directory}", offset + entry_count).into(),
                    entry_type: "more".into(),
                    depth: child_depth,
                    ..Default::default()
                });
            }
            children.truncate(2000usize.saturating_sub(rows.len()) + usize::from(more));
            if more {
                rows.splice(index..index + 1, children);
            } else {
                rows[index].expanded = true;
                rows.splice(index + 1..index + 1, children);
            }
            app.set_tools_all_files(model(rows));
            filter_files(&app, app.get_tools_search().as_str());
        });
    });
}

#[cfg(test)]
mod tests {
    use crate::MainWindow;

    /// 回归：保存/删除语音、图像等模型后工具目录必须重新拉取，
    /// 否则智能体设置要重启才能看到新出现的工具。
    #[test]
    fn model_changes_drop_the_catalog_warm_flag() {
        let _ui = crate::test_support::lock();
        crate::register_bundled_font().expect("register bundled font");
        let app = MainWindow::new().expect("create main window");
        app.set_tools_warmed(true);
        super::invalidate_catalog(&app);
        assert!(!app.get_tools_warmed());
    }
}

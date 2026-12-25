use std::collections::HashMap;
use std::sync::Arc;

use image::{DynamicImage, ImageBuffer, Rgba};
use serde_json::{json, Value};
use tempfile::TempDir;
use wunder_server::config::Config;
use wunder_server::skills::SkillRegistry;
use wunder_server::storage::{SqliteStorage, StorageBackend};
use wunder_server::tools::{build_read_image_followup_user_message, execute_tool, ToolContext};
use wunder_server::workspace::WorkspaceManager;
use wunder_server::LspManager;

const USER_ID: &str = "developer-tools";
const SESSION_ID: &str = "developer-tools-regression";

struct ToolFixture {
    _temp: TempDir,
    storage: Arc<dyn StorageBackend>,
    workspace: Arc<WorkspaceManager>,
    lsp_manager: Arc<LspManager>,
    config: Config,
    skills: SkillRegistry,
    http: reqwest::Client,
}

impl ToolFixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("create temporary developer tools workspace");
        let storage: Arc<dyn StorageBackend> = Arc::new(SqliteStorage::new(
            temp.path()
                .join("state.sqlite3")
                .to_string_lossy()
                .to_string(),
        ));
        storage
            .ensure_initialized()
            .expect("initialize temporary storage");
        let workspace = Arc::new(WorkspaceManager::new(
            temp.path().join("workspace").to_string_lossy().as_ref(),
            Arc::clone(&storage),
            0,
            &HashMap::new(),
        ));
        workspace
            .ensure_user_root(USER_ID)
            .expect("initialize tool workspace");
        let lsp_manager = LspManager::new(Arc::clone(&workspace));
        let mut config = Config::default();
        config.server.mode = "desktop".to_string();
        config.lsp.enabled = false;
        config.security.allow_commands = vec!["*".to_string()];
        Self {
            _temp: temp,
            storage,
            workspace,
            lsp_manager,
            config,
            skills: SkillRegistry::default(),
            http: reqwest::Client::new(),
        }
    }

    fn context(&self) -> ToolContext<'_> {
        ToolContext {
            user_id: USER_ID,
            session_id: SESSION_ID,
            workspace_id: USER_ID,
            agent_id: None,
            model_name: None,
            user_round: Some(1),
            model_round: Some(1),
            is_admin: false,
            storage: Arc::clone(&self.storage),
            orchestrator: None,
            monitor: None,
            workspace: Arc::clone(&self.workspace),
            lsp_manager: Arc::clone(&self.lsp_manager),
            config: &self.config,
            skills: &self.skills,
            gateway: None,
            user_world: None,
            cron_wake_signal: None,
            user_tool_manager: None,
            user_tool_bindings: None,
            user_tool_store: None,
            request_config_overrides: None,
            allow_roots: None,
            read_roots: None,
            command_sessions: None,
            event_emitter: None,
            http: &self.http,
        }
    }

    fn workspace_path(&self, path: &str) -> std::path::PathBuf {
        self.workspace.workspace_root(USER_ID).join(path)
    }
}

async fn invoke(fixture: &ToolFixture, name: &str, args: Value) -> Value {
    let context = fixture.context();
    execute_tool(&context, name, &args)
        .await
        .unwrap_or_else(|error| panic!("{name} execution failed unexpectedly: {error}"))
}

#[tokio::test]
async fn read_audio_dispatch_checks_the_actual_model_before_touching_the_file() {
    use wunder_server::user_tools::{UserToolAlias, UserToolBindings, UserToolKind};
    let mut bindings = UserToolBindings::default();
    bindings.alias_map.insert(
        "听音工具".into(),
        UserToolAlias {
            kind: UserToolKind::Skill,
            owner_id: USER_ID.into(),
            target: "other".into(),
        },
    );
    let mut fixture = ToolFixture::new();
    fixture.config.llm.default = "enabled".into();
    fixture.config.llm.models.insert(
        "enabled".into(),
        wunder_server::config::LlmModelConfig {
            support_hearing: Some(true),
            ..Default::default()
        },
    );
    for hearing in [None, Some(false)] {
        fixture
            .config
            .llm
            .models
            .entry("current".into())
            .or_default()
            .support_hearing = hearing;
        for model in [None, Some("unknown"), Some("current")] {
            let mut context = fixture.context();
            context.model_name = model;
            context.user_tool_bindings = Some(&bindings);
            for name in ["read_audio", "听音工具"] {
                let error = execute_tool(&context, name, &json!({"model_name":"enabled"}))
                    .await
                    .unwrap_err();
                assert_eq!(
                    error.to_string(),
                    wunder_server::i18n::prompt_t("tool.read_audio.disabled")
                );
            }
        }
    }
}

#[tokio::test]
async fn read_audio_dispatch_requires_server_enablement_even_with_hearing() {
    let mut fixture = ToolFixture::new();
    fixture.config.server.mode = "server".into();
    fixture.config.tools.builtin.enabled.clear();
    let model = fixture
        .config
        .llm
        .models
        .entry("current".into())
        .or_default();
    model.support_hearing = Some(true);
    let mut context = fixture.context();
    context.model_name = Some("current");
    let error = execute_tool(&context, "read_audio", &json!({}))
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        wunder_server::i18n::prompt_t("error.tool_disabled_or_unavailable")
    );
}

#[tokio::test]
async fn common_developer_tools_complete_a_real_workspace_workflow() {
    let fixture = ToolFixture::new();

    let write = invoke(
        &fixture,
        "write_file",
        json!({
            "path": "docs/notes.txt",
            "content": "alpha\nneedle beta\ngamma\nneedle delta\nomega\n"
        }),
    )
    .await;
    assert_eq!(write["ok"], true);
    assert_eq!(write["data"]["bytes"], 43);

    let read = invoke(
        &fixture,
        "read_file",
        json!({ "path": "docs/notes.txt", "start_line": 1, "end_line": 5 }),
    )
    .await;
    assert_eq!(read["ok"], true);
    assert!(read["data"]["content"]
        .as_str()
        .is_some_and(|content| content.contains("\nneedle beta\n")));
    assert!(!read["data"]["content"]
        .as_str()
        .is_some_and(|content| content.contains("2: needle beta")));

    let search = invoke(
        &fixture,
        "search_content",
        json!({
            "query": "needle",
            "path": "docs",
            "query_mode": "literal",
            "context_before": 1,
            "context_after": 1,
            "max_matches": 10,
            "engine": "rust"
        }),
    )
    .await;
    assert_eq!(search["ok"], true);
    let hits = search["data"]["hits"]
        .as_array()
        .expect("structured search hits");
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0]["before"][0]["content"], "alpha");
    assert_eq!(hits[0]["after"][0]["content"], "gamma");

    let archive = invoke(
        &fixture,
        "write_file",
        json!({ "path": "docs/archive.txt", "content": "retire\n" }),
    )
    .await;
    assert_eq!(archive["ok"], true);

    let patch = r#"*** Begin Patch
*** Update File: docs/notes.txt
*** Move to: docs/final-notes.txt
@@
 alpha
-needle beta
+needle beta revised
 gamma
 needle delta
 omega
*** Add File: docs/manifest.txt
+final-notes.txt
*** Delete File: docs/archive.txt
*** End Patch"#;
    let preview = invoke(
        &fixture,
        "apply_patch",
        json!({ "input": patch, "dry_run": true }),
    )
    .await;
    assert_eq!(preview["ok"], true);
    assert_eq!(preview["data"]["dry_run"], true);
    assert_eq!(preview["data"]["added"], 1);
    assert_eq!(preview["data"]["updated"], 1);
    assert_eq!(preview["data"]["deleted"], 1);
    assert_eq!(preview["data"]["moved"], 1);
    assert!(fixture.workspace_path("docs/notes.txt").is_file());
    assert!(!fixture.workspace_path("docs/final-notes.txt").exists());

    let applied = invoke(&fixture, "apply_patch", json!({ "input": patch })).await;
    assert_eq!(applied["ok"], true);
    assert_eq!(applied["data"]["changed_files"], 4);
    assert!(fixture.workspace_path("docs/final-notes.txt").is_file());
    assert!(!fixture.workspace_path("docs/notes.txt").exists());
    assert!(!fixture.workspace_path("docs/archive.txt").exists());
    assert_eq!(
        std::fs::read_to_string(fixture.workspace_path("docs/final-notes.txt"))
            .expect("read patched file"),
        "alpha\nneedle beta revised\ngamma\nneedle delta\nomega\n"
    );

    let atomic_failure = r#"*** Begin Patch
*** Add File: docs/should-not-exist.txt
+not committed
*** Update File: docs/missing.txt
@@
-old
+new
*** End Patch"#;
    let failed_patch = invoke(&fixture, "apply_patch", json!({ "input": atomic_failure })).await;
    assert_eq!(failed_patch["ok"], false);
    assert_eq!(
        failed_patch["error_meta"]["code"],
        "PATCH_CONFLICT_FILE_NOT_FOUND"
    );
    assert!(!fixture.workspace_path("docs/should-not-exist.txt").exists());

    let success_command = if cfg!(windows) {
        "cmd /c echo workflow-ok"
    } else {
        "printf workflow-ok"
    };
    let command = invoke(
        &fixture,
        "execute_command",
        json!({ "content": success_command }),
    )
    .await;
    assert_eq!(command["ok"], true);
    assert!(command["data"]["results"][0]["stdout"]
        .as_str()
        .is_some_and(|output| output.contains("workflow-ok")));

    let failing_command = if cfg!(windows) {
        "cmd /c exit 7"
    } else {
        "sh -c 'exit 7'"
    };
    let failed_command = invoke(
        &fixture,
        "execute_command",
        json!({ "content": failing_command }),
    )
    .await;
    // 非零退出码是命令语义而非工具失败：结果正常返回，退出码与提示随数据携带。
    assert_eq!(failed_command["ok"], true);
    assert_eq!(failed_command["data"]["results"][0]["returncode"], 7);
    assert!(failed_command["data"]["results"][0]["exit_note"]
        .as_str()
        .is_some_and(|note| !note.is_empty()));
}

#[tokio::test]
async fn patch_dry_run_rejects_mismatched_context_without_mutating_the_workspace() {
    let fixture = ToolFixture::new();
    std::fs::write(fixture.workspace_path("file.txt"), "current\n").unwrap();
    let version = fixture.workspace.get_tree_version(USER_ID);
    let result = invoke(&fixture, "apply_patch", json!({
        "input": "*** Begin Patch\n*** Add File: staged.txt\n+new\n*** Update File: file.txt\n@@\n-missing\n+replacement\n*** End Patch",
        "dry_run": true
    })).await;
    assert_eq!(result["ok"], false);
    assert_eq!(result["error_meta"]["code"], "PATCH_CONTEXT_NOT_FOUND");
    assert_eq!(fixture.workspace.get_tree_version(USER_ID), version);
    assert_eq!(
        std::fs::read_to_string(fixture.workspace_path("file.txt")).unwrap(),
        "current\n"
    );
    assert!(!fixture.workspace_path("staged.txt").exists());
}

#[tokio::test]
async fn read_file_defaults_pattern_and_outline_share_one_bounded_workflow() {
    let fixture = ToolFixture::new();
    let mut content = (1..=600)
        .map(|line| format!("line {line}\n"))
        .collect::<String>();
    content.push_str("needle target\n");
    let write = invoke(
        &fixture,
        "write_file",
        json!({"path": "large.txt", "content": content}),
    )
    .await;
    assert_eq!(write["ok"], true);

    let read = invoke(&fixture, "read_file", json!({"path": "large.txt"})).await;
    assert_eq!(read["ok"], true);
    assert_eq!(read["data"]["read_lines"], 500);
    assert_eq!(read["data"]["total_lines"], 601);
    assert_eq!(read["data"]["files"][0]["read_lines"], 500);
    assert_eq!(read["data"]["files"][0]["total_lines"], 601);
    assert_eq!(read["data"]["budget"]["output_budget_bytes"], 16384);
    // A default window reaching its line limit is informational, not a demand
    // to keep reading; exactly one reason is reported.
    assert_eq!(read["data"]["truncation_reason"], "line_window");
    assert_eq!(read["data"]["has_more"], true);
    assert!(read["data"].get("continuation_required").is_none());
    let text = read["data"]["content"].as_str().expect("raw read content");
    assert!(text.ends_with("line 500"));
    assert!(!text.contains("500: line 500"));

    let long_lines = (1..=100)
        .map(|line| format!("{line}: {}\n", "x".repeat(400)))
        .collect::<String>();
    let write = invoke(
        &fixture,
        "write_file",
        json!({"path": "long-lines.txt", "content": long_lines}),
    )
    .await;
    assert_eq!(write["ok"], true);
    let bounded = invoke(&fixture, "read_file", json!({"path": "long-lines.txt"})).await;
    assert_eq!(bounded["ok"], true);
    assert_eq!(bounded["data"]["output_budget_hit"], true);
    assert_eq!(bounded["data"]["truncation_reason"], "output_budget");
    assert_eq!(bounded["data"]["continuation_required"], true);
    assert_eq!(bounded["data"]["total_lines"], 100);
    let read_lines = bounded["data"]["read_lines"].as_u64().expect("read lines");
    assert!(read_lines > 0 && read_lines < 100);
    let text = bounded["data"]["content"]
        .as_str()
        .expect("bounded content");
    assert_eq!(text.lines().count().saturating_sub(1) as u64, read_lines);
    assert!(text.len() <= 16384);

    let matched = invoke(
        &fixture,
        "read_file",
        json!({"path": "large.txt", "pattern": "needle", "query_mode": "literal", "context": 2}),
    )
    .await;
    assert_eq!(matched["ok"], true);
    assert_eq!(matched["data"]["files"][0]["match_count"], 1);
    assert_eq!(matched["data"]["files"][0]["read_lines"], 3);
    assert_eq!(
        matched["data"]["files"][0]["effective_ranges"],
        json!([[599, 601]])
    );
    let text = matched["data"]["content"]
        .as_str()
        .expect("pattern content");
    assert!(text.contains("needle target"));
    assert!(!text.contains("601: needle target"));

    let write = invoke(
        &fixture,
        "write_file",
        json!({"path": "outline.md", "content": "# Guide\nfn main() {}\ntext\nclass Example:\n"}),
    )
    .await;
    assert_eq!(write["ok"], true);
    let outline = invoke(
        &fixture,
        "read_file",
        json!({"path": "outline.md", "mode": "outline"}),
    )
    .await;
    assert_eq!(outline["ok"], true);
    assert_eq!(outline["data"]["files"][0]["outline_entries"], 3);
    assert_eq!(outline["data"]["files"][0]["read_lines"], 3);
    assert_eq!(outline["data"]["files"][0]["total_lines"], 4);
    let text = outline["data"]["content"]
        .as_str()
        .expect("outline content");
    assert!(text.contains("1: # Guide"));
    assert!(text.contains("2: fn main() {}"));
    assert!(text.contains("4: class Example:"));
}

#[tokio::test]
async fn large_delete_patch_has_a_shared_preview_budget_and_exact_counts() {
    let fixture = ToolFixture::new();
    let content = "line\r\n".repeat(100_000);
    let mut patch = String::from("*** Begin Patch\n");
    for index in 0..6 {
        let path = format!("file-{index}.txt");
        std::fs::write(fixture.workspace_path(&path), &content).expect("write deletion fixture");
        patch.push_str(&format!("*** Delete File: {path}\n"));
    }
    patch.push_str("*** End Patch");
    let preview = invoke(
        &fixture,
        "apply_patch",
        json!({"input": patch, "dry_run": true}),
    )
    .await;
    assert_eq!(preview["ok"], true);
    assert_eq!(preview["data"]["deleted_lines"], 600_000);
    assert_eq!(preview["data"]["diff_lines_omitted"], 599_680);
    assert!(preview.to_string().len() < 48 * 1024);
    for index in 0..6 {
        assert_eq!(
            std::fs::read_to_string(fixture.workspace_path(&format!("file-{index}.txt"))).unwrap(),
            content
        );
    }
    let applied = invoke(&fixture, "apply_patch", json!({"input": patch})).await;
    assert_eq!(applied["ok"], true);
    assert_eq!(applied["data"]["files"], preview["data"]["files"]);
    assert_eq!(applied["data"]["deleted_lines"], 600_000);
    for index in 0..6 {
        assert!(!fixture
            .workspace_path(&format!("file-{index}.txt"))
            .exists());
    }
}

#[tokio::test]
async fn patch_preview_skips_oversized_unicode_lines_without_clipping_text() {
    let fixture = ToolFixture::new();
    let content = format!("{}\nsmall\n", "文".repeat(20_000));
    std::fs::write(fixture.workspace_path("long.txt"), content).unwrap();
    let result = invoke(
        &fixture,
        "apply_patch",
        json!({
            "input": "*** Begin Patch\n*** Delete File: long.txt\n*** End Patch",
            "dry_run": true
        }),
    )
    .await;
    assert_eq!(result["ok"], true);
    assert_eq!(result["data"]["deleted_lines"], 2);
    assert_eq!(result["data"]["diff_lines_omitted"], 1);
    assert_eq!(
        result["data"]["files"][0]["diff_blocks"][0]["lines"],
        json!([
            {"kind": "delete", "old_line": 2, "new_line": null, "text": "small"}
        ])
    );
    assert!(result.to_string().len() < 2048);
    assert!(fixture.workspace_path("long.txt").exists());
}

#[tokio::test]
async fn read_image_generates_the_followup_image_block_for_the_model() {
    let fixture = ToolFixture::new();
    let image = ImageBuffer::<Rgba<u8>, _>::from_pixel(2, 2, Rgba([20, 40, 60, 255]));
    let mut bytes = Vec::new();
    DynamicImage::ImageRgba8(image)
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .expect("encode png test fixture");
    std::fs::write(fixture.workspace_path("preview.png"), bytes).expect("write png fixture");

    let result = invoke(&fixture, "read_image", json!({ "path": "preview.png" })).await;
    assert_eq!(result["ok"], true);
    assert_eq!(result["data"]["media_kind"], "image");

    let context = fixture.context();
    let followup = build_read_image_followup_user_message(&context, &result["data"])
        .await
        .expect("build image followup")
        .expect("image result creates a followup message");
    let content = followup["content"]
        .as_array()
        .expect("followup content array");
    assert_eq!(content[0]["type"], "text");
    let image_block = content
        .iter()
        .find(|block| block["type"] == "image_url")
        .expect("image_url block");
    assert!(image_block["image_url"]["url"]
        .as_str()
        .is_some_and(|url| url.starts_with("data:image/png;base64,")));
}

#[tokio::test]
async fn read_image_crop_scale_stats_deliver_pixels_and_persistent_numbers() {
    let fixture = ToolFixture::new();
    // 100x80 黑底，(50,50) 处 10x10 白色矩形；裁 (40,40,20,20) 后白占 25%。
    let mut image = image::RgbImage::from_pixel(100, 80, image::Rgb([0, 0, 0]));
    for y in 50..60 {
        for x in 50..60 {
            image.put_pixel(x, y, image::Rgb([255, 255, 255]));
        }
    }
    image
        .save(fixture.workspace_path("frame.png"))
        .expect("write png fixture");

    let result = invoke(
        &fixture,
        "read_image",
        json!({ "path": "frame.png", "crop": "40,40,20,20", "scale": 2, "stats": true }),
    )
    .await;
    assert_eq!(result["ok"], true);
    assert_eq!(result["data"]["view"]["source_width"], 100);
    assert_eq!(result["data"]["view"]["width"], 40);
    assert_eq!(result["data"]["view"]["height"], 40);
    let stats = &result["data"]["stats"];
    assert!((stats["non_background_ratio"].as_f64().unwrap() - 0.25).abs() < 0.001);
    assert!((stats["mean_luma"].as_f64().unwrap() - 63.8).abs() < 0.2);

    let context = fixture.context();
    let followup = build_read_image_followup_user_message(&context, &result["data"])
        .await
        .expect("build image followup")
        .expect("followup message");
    let content = followup["content"].as_array().expect("content array");
    let texts: Vec<&str> = content
        .iter()
        .filter(|block| block["type"] == "text")
        .filter_map(|block| block["text"].as_str())
        .collect();
    assert!(texts.iter().any(|text| text.contains("[image_stats]")));
    assert!(texts.iter().any(|text| text.contains("[image_path:")));
    let image_block = content
        .iter()
        .find(|block| block["type"] == "image_url")
        .expect("image_url block");
    assert!(image_block["image_url"]["url"]
        .as_str()
        .is_some_and(|url| url.starts_with("data:image/")));

    // 派生图真实落盘，且就是放大后的裁切区域。
    let attachment = &result["data"]["result"]["attachments"][0];
    let public_path = attachment["public_path"].as_str().expect("public path");
    let derived = fixture
        .workspace
        .resolve_path(USER_ID, public_path)
        .expect("resolve derived view");
    let decoded = image::open(&derived).expect("open derived view");
    assert_eq!((decoded.width(), decoded.height()), (40, 40));

    // 越界 crop 明确报错并带上真实尺寸，不静默 clamp。
    let context = fixture.context();
    let out_of_bounds = execute_tool(
        &context,
        "read_image",
        &json!({ "path": "frame.png", "crop": "90,70,20,20" }),
    )
    .await;
    assert!(out_of_bounds.is_err());

    // stats_only：只有数值，没有附件，也不产生悬空看图指令。
    let numeric = invoke(
        &fixture,
        "read_image",
        json!({ "path": "frame.png", "crop": "40,40,20,20", "stats_only": true }),
    )
    .await;
    assert_eq!(numeric["ok"], true);
    assert!(numeric["data"]["stats"].is_object());
    assert!(numeric["data"]["result"]["attachments"]
        .as_array()
        .expect("attachments array")
        .is_empty());
    let followup = build_read_image_followup_user_message(&context, &numeric["data"])
        .await
        .expect("build numeric followup");
    assert!(followup.is_none());
}

#[tokio::test]
async fn read_image_crop_coordinates_and_detail_warnings_stay_explicit() {
    let fixture = ToolFixture::new();
    image::RgbImage::from_pixel(100, 80, image::Rgb([20, 40, 60]))
        .save(fixture.workspace_path("corners.png"))
        .expect("write crop fixture");

    let result = invoke(
        &fixture,
        "read_image",
        json!({"path": "corners.png", "crop_xyxy": "40,40,60,60", "scale": 2}),
    )
    .await;
    assert_eq!(result["ok"], true);
    assert_eq!(result["data"]["crop"]["x"], 40);
    assert_eq!(result["data"]["crop"]["y"], 40);
    assert_eq!(result["data"]["crop"]["width"], 20);
    assert_eq!(result["data"]["crop"]["height"], 20);
    assert_eq!(result["data"]["crop"]["x2"], 60);
    assert_eq!(result["data"]["crop"]["y2"], 60);
    assert_eq!(result["data"]["view"]["width"], 40);
    assert_eq!(result["data"]["view"]["height"], 40);
    assert_eq!(result["data"]["view"]["reference_width"], 20);
    assert_eq!(result["data"]["view"]["reference_height"], 20);
    assert_eq!(result["data"]["view"]["downscaled"], false);
    assert_eq!(result["data"]["view"]["downscale_factor"], Value::Null);
    assert_eq!(result["data"]["view"]["fine_detail_loss"], false);

    let context = fixture.context();
    let followup = build_read_image_followup_user_message(&context, &result["data"])
        .await
        .expect("build crop followup")
        .expect("crop followup");
    let texts = followup["content"]
        .as_array()
        .expect("content")
        .iter()
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>();
    assert!(texts
        .iter()
        .any(|text| { text.contains("[image_crop]") && text.contains("crop_xyxy=40,40,60,60") }));
    assert!(!texts.iter().any(|text| text.contains("[image_view]")));

    let both = execute_tool(
        &context,
        "read_image",
        &json!({
            "path": "corners.png",
            "crop": "40,40,20,20",
            "crop_xyxy": "40,40,60,60"
        }),
    )
    .await;
    assert!(both.is_err(), "ambiguous crop forms must be rejected");
    assert!(execute_tool(
        &context,
        "read_image",
        &json!({"path": "corners.png", "crop_xyxy": "60,40,40,60"}),
    )
    .await
    .is_err());

    image::RgbImage::from_pixel(64, 5000, image::Rgb([120, 120, 120]))
        .save(fixture.workspace_path("tall.png"))
        .expect("write tall fixture");
    let tall = invoke(&fixture, "read_image", json!({"path": "tall.png"})).await;
    assert_eq!(tall["ok"], true);
    assert_eq!(tall["data"]["result"]["view"]["downscaled"], true);
    assert_eq!(tall["data"]["result"]["view"]["fine_detail_loss"], true);
    assert!(
        tall["data"]["result"]["view"]["downscale_factor"]
            .as_f64()
            .expect("downscale factor")
            > 2.0
    );
    assert!(tall["summary"]
        .as_str()
        .unwrap_or_default()
        .contains("1px lines"));
    let followup = build_read_image_followup_user_message(&context, &tall["data"])
        .await
        .expect("build resize followup")
        .expect("resize followup");
    assert!(followup["content"]
        .as_array()
        .expect("content")
        .iter()
        .filter_map(|block| block["text"].as_str())
        .any(|text| text.contains("[image_view]") && text.contains("1px")));
}

#[tokio::test]
async fn read_file_limit_and_list_files_top_level_work_in_one_call() {
    let fixture = ToolFixture::new();
    let root = fixture.workspace_path("survey");
    std::fs::create_dir_all(root.join("alpha/nested")).expect("create nested dir");
    std::fs::create_dir_all(root.join("beta")).expect("create second dir");
    for index in 0..40 {
        std::fs::write(root.join(format!("file-{index:02}.txt")), "x").expect("write survey file");
    }
    std::fs::write(root.join("alpha/inside.txt"), "x").expect("write nested file");
    let lines = (1..=80)
        .map(|line| format!("line {line}\n"))
        .collect::<String>();
    std::fs::write(root.join("many.txt"), lines).expect("write long file");

    // `limit` alone must be an explicit 20-line window, not a silent 500-line
    // default that trips the byte budget and emits a false paging warning.
    let read = invoke(
        &fixture,
        "read_file",
        json!({ "path": "survey/many.txt", "limit": 20 }),
    )
    .await;
    assert_eq!(read["ok"], true);
    assert_eq!(read["data"]["read_lines"], 20);
    assert_eq!(read["data"]["total_lines"], 80);
    assert_eq!(read["data"]["truncation_reason"], Value::Null);
    assert_eq!(read["data"]["has_more"], true);
    assert!(read["data"].get("continuation_required").is_none());

    let list = invoke(&fixture, "list_files", json!({ "path": "survey" })).await;
    assert_eq!(list["ok"], true);
    assert_eq!(list["data"]["folders_first"], true);
    let items = list["data"]["items"].as_array().expect("list items");
    assert!(items.len() > 32);
    assert!(items[0].as_str().is_some_and(|item| item.ends_with('/')));
    assert!(items[1].as_str().is_some_and(|item| item.ends_with('/')));

    let top = invoke(
        &fixture,
        "list_files",
        json!({ "path": "survey", "top_level_only": true }),
    )
    .await;
    assert_eq!(top["ok"], true);
    let top_items = top["data"]["items"].as_array().expect("top-level items");
    assert!(top_items.iter().any(|item| item.as_str() == Some("alpha/")));
    assert!(top_items.iter().any(|item| item.as_str() == Some("beta/")));
    for item in top_items {
        let text = item.as_str().expect("string entry");
        assert!(
            text.ends_with('/') || !text.contains('/'),
            "unexpected nested entry: {text}"
        );
    }
    // Cut the page between the two groups and reuse its cursor. Together
    // both pages must reproduce the complete, directory-first result.
    let first = invoke(
        &fixture,
        "list_files",
        json!({"path":"survey", "top_level_only":true, "limit":2}),
    )
    .await;
    assert_eq!(first["data"]["items"], json!(&top_items[..2]));
    assert_eq!(first["data"]["has_more"], true);
    let cursor = first["data"]["next_cursor"].as_str().unwrap();
    let last = invoke(
        &fixture,
        "list_files",
        json!({"path":"survey", "top_level_only":true, "cursor":cursor, "limit":100}),
    )
    .await;
    assert_eq!(last["data"]["items"], json!(&top_items[2..]));
    assert_eq!(last["data"]["has_more"], false);
    assert!(last["data"]["next_cursor"].is_null());
}

#[test]
fn localized_schedule_text_and_browser_surface_match_model_feedback() {
    use wunder_server::cron_schedule::{parse_schedule_text, ParsedScheduleText};

    assert_eq!(
        parse_schedule_text("每天 09:00").unwrap(),
        ParsedScheduleText::Cron("0 9 * * *".to_string())
    );
    assert_eq!(
        parse_schedule_text("每天下午3点半").unwrap(),
        ParsedScheduleText::Cron("30 15 * * *".to_string())
    );
    assert_eq!(
        parse_schedule_text("每周一 10:30").unwrap(),
        ParsedScheduleText::Cron("30 10 * * 1".to_string())
    );
    assert_eq!(
        parse_schedule_text("每 5 分钟").unwrap(),
        ParsedScheduleText::EveryMs(300_000)
    );
    assert_eq!(
        parse_schedule_text("daily at 9am").unwrap(),
        ParsedScheduleText::Cron("0 9 * * *".to_string())
    );
    assert!(parse_schedule_text("随便什么时候").is_err());

    // A flat action schema must not advertise a wait-only field to navigate.
    let browser = wunder_server::tools::builtin_tool_specs()
        .into_iter()
        .find(|spec| spec.name == "browser")
        .expect("browser spec");
    let projected = wunder_server::tools::prompt_tool_spec(&browser);
    let properties = projected.input_schema["properties"]
        .as_object()
        .expect("browser properties");
    assert!(!properties.contains_key("load_state"));
    assert!(properties.contains_key("wait_ms"));
    assert!(projected
        .description
        .contains("wait_ms only applies to wait"));
}

#[cfg(windows)]
#[test]
fn command_output_decoder_recovers_gbk_chinese() {
    let (encoded, _, _) = encoding_rs::GBK.encode("中文输出正常");
    assert_eq!(
        wunder_server::tools::decode_command_output(&encoded),
        "中文输出正常"
    );
    assert_eq!(
        wunder_server::tools::decode_command_output("中文输出正常".as_bytes()),
        "中文输出正常"
    );
}

/// Legacy zh-CN text files are GBK/GB18030, and a minified bundle is one huge
/// line. Both used to make `read_file` return either "binary" or no text at all.
#[tokio::test]
async fn read_file_handles_gbk_long_line_and_query_alias() {
    let fixture = ToolFixture::new();

    let gbk_path = fixture.workspace_path("legacy/说明.txt");
    std::fs::create_dir_all(gbk_path.parent().expect("parent dir")).expect("create legacy dir");
    let (encoded, _, had_errors) = encoding_rs::GBK.encode("第一行中文\n第二行中文\n");
    assert!(!had_errors);
    std::fs::write(&gbk_path, &encoded).expect("write gbk file");

    let gbk_payload = invoke(&fixture, "read_file", json!({"path": "legacy/说明.txt"})).await;
    assert_eq!(gbk_payload["ok"], true, "gbk read failed: {gbk_payload}");
    assert!(
        gbk_payload["data"]["content"]
            .as_str()
            .unwrap_or_default()
            .contains("第一行中文"),
        "gbk content: {gbk_payload}"
    );

    let long_line = "X".repeat(300_000);
    std::fs::write(
        fixture.workspace_path("bundle.min.js"),
        long_line.clone() + "\n",
    )
    .expect("write long line");
    let long_read = invoke(&fixture, "read_file", json!({"path": "bundle.min.js"})).await;
    assert_eq!(long_read["ok"], true, "long line read failed: {long_read}");
    let long_content = long_read["data"]["content"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        long_content.contains("truncated read output"),
        "long line content len: {}",
        long_content.len()
    );

    invoke(
        &fixture,
        "write_file",
        json!({"path": "notes.txt", "content": "alpha\nneedle beta\ngamma\n"}),
    )
    .await;
    let query_read = invoke(
        &fixture,
        "read_file",
        json!({"path": "notes.txt", "query": "needle"}),
    )
    .await;
    assert_eq!(
        query_read["ok"], true,
        "query alias on a regular file failed: {query_read}"
    );
    assert!(
        query_read["data"]["content"]
            .as_str()
            .unwrap_or_default()
            .contains("needle beta"),
        "query content: {query_read}"
    );
}

/// A phrase that only matches term-by-term must say so, otherwise the caller
/// cannot tell a real phrase hit from a fallback match.
#[tokio::test]
async fn search_content_reports_phrase_fallback_strategy() {
    let fixture = ToolFixture::new();
    invoke(
        &fixture,
        "write_file",
        json!({"path": "search/target.txt", "content": "alpha\nbeta\ngamma\n"}),
    )
    .await;

    let result = invoke(
        &fixture,
        "search_content",
        json!({"query": "alpha beta", "path": "search", "query_mode": "literal"}),
    )
    .await;
    assert_eq!(result["ok"], true, "search failed: {result}");
    let data = &result["data"];
    assert!(
        data["strategy"].is_string(),
        "missing strategy field: {result}"
    );
    assert!(
        data["fallback_applied"].is_boolean(),
        "missing fallback_applied field: {result}"
    );
    assert_ne!(
        data["strategy"].as_str(),
        Some("literal_exact"),
        "phrase hits must report an exact strategy: {result}"
    );
}

#[tokio::test]
async fn history_placeholders_are_rejected_before_any_write_or_exec() {
    let fixture = ToolFixture::new();

    // 模型把历史投影里的对象哨兵当成正文发回来：必须失败，且磁盘不留文件。
    let sentinel = invoke(
        &fixture,
        "write_file",
        json!({
            "path": "broken/notes.txt",
            "content": {
                "__wunder_history_elided__": 7620,
                "hint": "Omitted from model history; the argument was already applied."
            }
        }),
    )
    .await;
    assert_eq!(sentinel["ok"], false, "{sentinel}");
    assert_eq!(
        sentinel["error_meta"]["code"],
        json!("TOOL_ARG_HISTORY_PLACEHOLDER")
    );
    assert!(
        !fixture.workspace_path("broken/notes.txt").exists(),
        "placeholder must never reach disk"
    );

    // 事故形态：哨兵被序列化成字符串后原样发回，也必须拦下。
    let serialized = invoke(
        &fixture,
        "write_file",
        json!({
            "path": "broken/serialized.txt",
            "content": json!({
                "__wunder_history_elided__": 7620,
                "hint": "Omitted from model history; the argument was already applied."
            }).to_string()
        }),
    )
    .await;
    assert_eq!(serialized["ok"], false, "{serialized}");
    assert_eq!(
        serialized["error_meta"]["code"],
        json!("TOOL_ARG_HISTORY_PLACEHOLDER")
    );
    assert!(!fixture.workspace_path("broken/serialized.txt").exists());

    // 同一形态在命令工具里也用同一口径拒绝，不再一个拒绝、一个照样执行。
    let command_serialized = invoke(
        &fixture,
        "exec_command",
        json!({
            "command": json!({
                "__wunder_history_elided__": 3268,
                "hint": "Omitted from model history; the argument was already applied."
            }).to_string()
        }),
    )
    .await;
    assert_eq!(command_serialized["ok"], false, "{command_serialized}");
    assert_eq!(
        command_serialized["error_meta"]["code"],
        json!("TOOL_ARG_HISTORY_PLACEHOLDER")
    );

    // 正文里只是引用键名，不是哨兵对象：不能误拦正常写入。
    let documented = invoke(
        &fixture,
        "write_file",
        json!({
            "path": "notes/marker-doc.txt",
            "content": "history elision key: __wunder_history_elided__\n"
        }),
    )
    .await;
    assert_eq!(documented["ok"], true, "{documented}");

    // 旧版字符串标记（历史数据里仍可能存在）同样拦下。
    let legacy = invoke(
        &fixture,
        "write_file",
        json!({
            "path": "broken/legacy.txt",
            "content": "…[wunder] 3811 characters of this argument were omitted from model history. The paired tool result is authoritative."
        }),
    )
    .await;
    assert_eq!(legacy["ok"], false, "{legacy}");
    assert_eq!(
        legacy["error_meta"]["code"],
        json!("TOOL_ARG_HISTORY_PLACEHOLDER")
    );
    assert!(!fixture.workspace_path("broken/legacy.txt").exists());

    // 命令参数里出现占位符时，命令不能被执行。
    let command = invoke(
        &fixture,
        "exec_command",
        json!({
            "command": {
                "__wunder_history_elided__": 3268,
                "hint": "Omitted from model history; the argument was already applied."
            }
        }),
    )
    .await;
    assert_eq!(command["ok"], false, "{command}");
    assert_eq!(
        command["error_meta"]["code"],
        json!("TOOL_ARG_HISTORY_PLACEHOLDER")
    );

    // 正常正文里恰好包含标记字样不算占位符（必须是完整标记句）。
    let benign = invoke(
        &fixture,
        "write_file",
        json!({ "path": "notes/ok.txt", "content": "print('…[wunder]')\n" }),
    )
    .await;
    assert_eq!(benign["ok"], true, "{benign}");
    assert!(fixture.workspace_path("notes/ok.txt").exists());
}

#[tokio::test]
async fn write_tool_preserves_complete_hex_credentials_byte_for_byte() {
    let fixture = ToolFixture::new();
    let token = "0123456789abcdef".repeat(4);
    let content = format!("TOKEN = \"{token}\"\n");

    let result = invoke(
        &fixture,
        "write_file",
        json!({"path": "credentials/complete.py", "content": content.clone()}),
    )
    .await;

    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(
        std::fs::read_to_string(fixture.workspace_path("credentials/complete.py"))
            .expect("read written credential fixture"),
        content
    );
}

#[tokio::test]
async fn abbreviated_hex_credentials_are_rejected_before_write_edit_or_exec() {
    let fixture = ToolFixture::new();
    let abbreviated = "TOKEN = \"b51b…d5\"\n";

    let written = invoke(
        &fixture,
        "write_file",
        json!({"path": "credentials/abbreviated.py", "content": abbreviated}),
    )
    .await;
    assert_eq!(written["ok"], false, "{written}");
    assert_eq!(
        written["error_meta"]["code"],
        json!("TOOL_ARG_ABBREVIATED_CREDENTIAL")
    );
    assert!(!fixture
        .workspace_path("credentials/abbreviated.py")
        .exists());

    invoke(
        &fixture,
        "write_file",
        json!({"path": "credentials/edit.py", "content": "TOKEN = \"0123456789abcdef\"\n"}),
    )
    .await;
    let edited = invoke(
        &fixture,
        "edit",
        json!({
            "file_path": "credentials/edit.py",
            "old_string": "0123456789abcdef",
            "new_string": "b51b…d5"
        }),
    )
    .await;
    assert_eq!(edited["ok"], false, "{edited}");
    assert_eq!(
        edited["error_meta"]["code"],
        json!("TOOL_ARG_ABBREVIATED_CREDENTIAL")
    );
    assert_eq!(
        std::fs::read_to_string(fixture.workspace_path("credentials/edit.py"))
            .expect("read edit fixture"),
        "TOKEN = \"0123456789abcdef\"\n"
    );

    let executed = invoke(
        &fixture,
        "exec_command",
        json!({"command": "printf 'Authorization: Bearer b51b…d5\\n'"}),
    )
    .await;
    assert_eq!(executed["ok"], false, "{executed}");
    assert_eq!(
        executed["error_meta"]["code"],
        json!("TOOL_ARG_ABBREVIATED_CREDENTIAL")
    );

    let benign = invoke(
        &fixture,
        "write_file",
        json!({"path": "credentials/ellipsis.py", "content": "print(\"first…last\")\n"}),
    )
    .await;
    assert_eq!(benign["ok"], true, "{benign}");
}

#[tokio::test]
async fn write_tool_echoes_what_it_wrote_so_the_model_does_not_reread() {
    let fixture = ToolFixture::new();

    // 新建文件：整份正文以新增行的形式回到模型，下一步不必回读。
    let mut fresh = String::new();
    for index in 0..3000 {
        fresh.push_str(&format!("row {:05} payload payload payload\n", index));
    }
    let created = invoke(
        &fixture,
        "write_file",
        json!({ "path": "bulk/created.txt", "content": fresh }),
    )
    .await;
    assert_eq!(created["ok"], true, "{created}");
    assert_eq!(created["data"]["added_lines"], 3000);
    assert_eq!(created["data"]["unified_diff_truncated"], false);
    let created_diff = created["data"]["unified_diff"].as_str().expect("diff");
    assert!(
        created_diff.contains("+row 00000 payload"),
        "{created_diff}"
    );
    assert!(
        created_diff.contains("+row 02999 payload"),
        "{created_diff}"
    );
    assert!(
        created_diff.len() > 100 * 1024,
        "full body must reach the model, got {} bytes",
        created_diff.len()
    );
    // 前端差异卡片仍保留有界块（80 行上限），但它不进模型上下文。
    assert!(created["data"]["files"][0]["diff_blocks"][0]["lines"]
        .as_array()
        .is_some_and(|lines| lines.len() <= 80));

    // 覆盖写：模型面看到真实的新旧行，而不是「省略了多少字符」。
    let mut replaced = String::new();
    for index in 0..3000 {
        replaced.push_str(&format!("row {:05} REWRITTEN payload payload\n", index));
    }
    let updated = invoke(
        &fixture,
        "write_file",
        json!({ "path": "bulk/created.txt", "content": replaced }),
    )
    .await;
    assert_eq!(updated["ok"], true, "{updated}");
    assert_eq!(updated["data"]["added_lines"], 3000);
    assert_eq!(updated["data"]["deleted_lines"], 3000);
    assert_eq!(updated["data"]["unified_diff_truncated"], false);
    let updated_diff = updated["data"]["unified_diff"].as_str().expect("diff");
    assert!(
        updated_diff.contains("-row 00000 payload")
            && updated_diff.contains("+row 00000 REWRITTEN"),
        "overwrite must replay real changed lines: {}",
        &updated_diff[..updated_diff.len().min(160)]
    );
    assert!(updated_diff.len() > 200 * 1024, "{}", updated_diff.len());
    assert!(updated["data"].get("changed_lines").is_none());

    // dry_run 预览问的就是「会变成什么样」，同样给真 diff。
    invoke(
        &fixture,
        "write_file",
        json!({ "path": "bulk/preview.txt", "content": "alpha\nbeta\n" }),
    )
    .await;
    let preview = invoke(
        &fixture,
        "write_file",
        json!({ "path": "bulk/preview.txt", "content": "alpha\nBETA\n", "dry_run": true }),
    )
    .await;
    assert_eq!(preview["ok"], true, "{preview}");
    assert_eq!(preview["data"]["dry_run"], true);
    let preview_diff = preview["data"]["unified_diff"].as_str().expect("preview");
    assert!(
        preview_diff.contains("-beta") && preview_diff.contains("+BETA"),
        "preview must show the real diff: {}",
        &preview_diff[..preview_diff.len().min(200)]
    );
    assert!(updated["data"]["bytes"].as_u64().unwrap_or(0) > 0);
}

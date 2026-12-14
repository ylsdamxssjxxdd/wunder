use super::{build_model_tool_success, schema, ToolContext};
use crate::config::LlmModelConfig;
use crate::core::command_utils::apply_platform_spawn_options;
use crate::i18n;
use crate::schemas::ToolSpec;
use anyhow::{anyhow, ensure, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

pub(crate) const NAME: &str = "听音工具";
pub(crate) const ALIAS: &str = "read_audio";
pub(crate) const MAX_CLIPS_PER_ROUND: usize = 2;
const MAX_SECONDS: f64 = 60.0;
const SAMPLE_RATE: u32 = 24_000;
const BYTES_PER_SECOND: u32 = SAMPLE_RATE * 2;
const MIN_SAMPLES: usize = SAMPLE_RATE as usize / 40;
const MEDIA_FORMATS: &str = "wav,mp3,flac,ogg,mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,aac,avi,mpeg,mpegts,asf,flv,aiff,ape,amr";

pub(super) fn spec(language: &str) -> ToolSpec {
    let text = |key| i18n::t_in_language(key, language);
    ToolSpec {
        name: NAME.into(),
        title: None,
        description: text("tool.spec.read_audio.description"),
        input_schema: schema::object(vec![
            schema::string("path").desc(text("tool.spec.read_audio.path")),
            schema::number("start")
                .min(0)
                .desc(text("tool.spec.read_audio.start"))
                .optional(),
            schema::number("end")
                .min(0)
                .desc(text("tool.spec.read_audio.end"))
                .optional(),
        ]),
    }
}

pub(crate) fn supported(model: &LlmModelConfig) -> bool {
    model.support_hearing == Some(true)
        && model.enable != Some(false)
        && crate::llm::is_llm_model(model)
        && !crate::llm::uses_anthropic_messages(model)
}

pub(crate) fn remove_from(names: &mut HashSet<String>) {
    names.remove(NAME);
    names.remove(ALIAS);
}

#[derive(Deserialize)]
struct AudioArgs {
    path: String,
    #[serde(default)]
    start: f64,
    end: Option<f64>,
}

impl AudioArgs {
    fn duration(&self) -> Result<f64> {
        let duration = self.end.map_or(MAX_SECONDS, |end| end - self.start);
        ensure!(
            self.start.is_finite()
                && self.start >= 0.0
                && (0.025..=MAX_SECONDS).contains(&duration),
            i18n::prompt_t("tool.read_audio.range")
        );
        Ok(duration)
    }
}

pub(super) async fn execute(context: &ToolContext<'_>, args: &Value) -> Result<Value> {
    ensure!(
        context
            .model_name
            .and_then(|name| context.config.llm.models.get(name))
            .is_some_and(supported),
        i18n::prompt_t("tool.read_audio.disabled")
    );
    ensure!(
        crate::services::prompting::is_local_runtime_mode(&context.config.server.mode)
            || context
                .config
                .tools
                .builtin
                .enabled
                .iter()
                .any(|name| matches!(name.trim(), NAME | ALIAS)),
        i18n::prompt_t("error.tool_disabled_or_unavailable")
    );
    let args: AudioArgs = serde_json::from_value(args.clone())?;
    let duration = args.duration()?;
    let path = args.path.trim();
    ensure!(!path.is_empty(), i18n::prompt_t("tool.read.no_path"));
    let resolved = super::resolve_tool_path(
        &context.workspace,
        context.workspace_id,
        path,
        &super::collect_read_roots(context),
    )?;
    let metadata = tokio::fs::metadata(&resolved)
        .await
        .map_err(|_| anyhow!(i18n::prompt_t("tool.read.not_found")))?;
    ensure!(
        metadata.is_file() && metadata.len() > 0,
        i18n::prompt_t("tool.read_audio.invalid")
    );
    let mut pcm = tokio::time::timeout(
        Duration::from_secs(30),
        decode_clip(&resolved, args.start, duration),
    )
    .await
    .map_err(|_| anyhow!(i18n::prompt_t("tool.read_audio.timeout")))??;
    let limit = (duration * SAMPLE_RATE as f64).round() as usize * 2;
    let has_more = pcm.len() > limit;
    pcm.truncate(limit);
    let end = args.start + pcm.len() as f64 / BYTES_PER_SECOND as f64;
    let mut result = build_model_tool_success(
        ALIAS,
        "completed",
        "Audio clip prepared for listening.",
        json!({"path": path, "start": args.start, "end": end, "has_more": has_more}),
    );
    if has_more {
        result["data"]["next_start"] = json!(end);
    }
    result["data"]["audio_wav"] = Value::String(encode_wav(&pcm));
    Ok(result)
}

async fn decode_clip(path: &Path, start: f64, duration: f64) -> Result<Vec<u8>> {
    let mut command = Command::new(crate::services::chat_media::ffmpeg_binary());
    command
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .args(["-nostdin", "-v", "error", "-protocol_whitelist", "file"])
        .args([
            "-format_whitelist",
            MEDIA_FORMATS,
            "-ss",
            &start.to_string(),
            "-i",
        ])
        .arg(path)
        .args(["-map", "0:a:0", "-vn", "-t", &(duration + 0.01).to_string()])
        .args(["-ac", "1", "-ar", &SAMPLE_RATE.to_string()])
        .args(["-f", "s16le", "pipe:1"]);
    apply_platform_spawn_options(&mut command);
    let mut child = command
        .spawn()
        .map_err(|error| anyhow!("FFmpeg: {error}"))?;
    let mut pcm = Vec::new();
    let max_bytes = ((duration + 0.1) * BYTES_PER_SECOND as f64) as u64;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow!("FFmpeg: no audio pipe"))?;
    stdout.take(max_bytes).read_to_end(&mut pcm).await?;
    ensure!(
        pcm.len() < max_bytes as usize
            && child.wait().await?.success()
            && pcm.len() >= MIN_SAMPLES * 2,
        i18n::prompt_t("tool.read_audio.invalid")
    );
    Ok(pcm)
}

fn encode_wav(pcm: &[u8]) -> String {
    let size = pcm.len() as u32;
    let mut wav = Vec::with_capacity(44 + pcm.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(size + 36).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&BYTES_PER_SECOND.to_le_bytes());
    wav.extend_from_slice(b"\x02\0\x10\0data");
    wav.extend_from_slice(&size.to_le_bytes());
    wav.extend_from_slice(pcm);
    STANDARD.encode(wav)
}

pub(crate) fn take_followup(data: &mut Value) -> Option<Value> {
    let Value::String(wav) = data.as_object_mut()?.remove("audio_wav")? else {
        return None;
    };
    let mut message = json!({"role":"user", "content":[
        {"type":"text", "text":format!("[read_audio: {}]", data)},
        {"type":"input_audio", "input_audio":{"format":"wav"}}
    ]});
    message["content"][1]["input_audio"]["data"] = Value::String(wav);
    Some(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::services::default_tool_profile::default_tool_names;
    use crate::skills::SkillRegistry;
    use crate::tools::{collect_available_tool_names, collect_tool_catalog_specs};

    #[test]
    fn desktop_lists_audio_without_selecting_it_by_default() {
        let mut config = Config::default();
        config.server.mode = "desktop".into();
        let skills = SkillRegistry::default();
        let available = collect_available_tool_names(&config, &skills, None);
        let specs = collect_tool_catalog_specs(&config, &skills, &available, None);
        let audio = specs.iter().find(|spec| spec.name == NAME).unwrap();
        assert_eq!(audio.input_schema["required"], json!(["path"]));
        assert!(!default_tool_names(&available)
            .iter()
            .any(|name| name == NAME));
        let defaults =
            crate::services::agent_execution::apply_tool_overrides(available.clone(), &[], &[]);
        assert!(!defaults.contains(NAME) && !defaults.contains(ALIAS));
        let explicit =
            crate::services::agent_execution::apply_tool_overrides(available, &[NAME.into()], &[]);
        assert!(explicit.contains(NAME));
    }

    #[test]
    fn ranges_are_bounded_and_unsupported_protocols_are_blocked() {
        for (start, end) in [
            (-1.0, 2.0),
            (2.0, 2.0),
            (3.0, 2.0),
            (0.0, 61.0),
            (0.0, 0.01),
        ] {
            assert!(AudioArgs {
                path: String::new(),
                start,
                end: Some(end)
            }
            .duration()
            .is_err());
        }
        assert!(!supported(&LlmModelConfig {
            provider: Some("anthropic".into()),
            support_hearing: Some(true),
            ..Default::default()
        }));
    }

    #[test]
    fn native_audio_is_bounded_and_projected_for_both_api_modes() {
        let wav = encode_wav(&vec![0; BYTES_PER_SECOND as usize]);
        let mut data = json!({"path":"clip.wav", "audio_wav":wav});
        let followup = take_followup(&mut data).unwrap();
        assert_eq!(data, json!({"path":"clip.wav"}));
        let message = crate::llm::ChatMessage {
            role: "user".into(),
            content: followup["content"].clone(),
            reasoning_content: None,
            anthropic_thinking_blocks: None,
            responses_reasoning: None,
            tool_calls: None,
            tool_call_id: None,
        };
        assert!(crate::token_utils::estimate_content_tokens(&message.content) < 64);
        for mode in ["chat", "responses"] {
            let client = crate::llm::build_llm_client(
                &LlmModelConfig {
                    api_mode: Some(mode.into()),
                    support_hearing: Some(true),
                    ..Default::default()
                },
                reqwest::Client::new(),
            );
            let payload = client.build_request_payload(std::slice::from_ref(&message), false);
            if mode == "chat" {
                assert_eq!(
                    payload["messages"][0]["content"][1]["input_audio"]["data"],
                    wav
                );
            } else {
                assert_eq!(
                    payload["input"][0]["content"][1]["audio_url"],
                    format!("data:audio/wav;base64,{wav}")
                );
            }
        }
    }
}

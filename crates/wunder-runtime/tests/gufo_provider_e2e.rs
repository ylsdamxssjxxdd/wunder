//! 端到端验证：wunder 的 gufo provider 适配是否发出 gufo 能接受的请求。

use base64::Engine;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use wunder_server::config::{Config, LlmModelConfig};
use wunder_server::multimodal_models::{
    generate_image, synthesize_speech, transcribe_audio, AudioTranscriptionRequest,
    ImageGenerationRequest, SpeechSynthesisRequest,
};

#[derive(Clone, Debug)]
struct Captured {
    path: String,
    body: Vec<u8>,
}

impl Captured {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).to_string()
    }
}

async fn spawn_mock() -> (
    String,
    Arc<Mutex<Vec<Captured>>>,
    tokio::sync::oneshot::Sender<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let captured: Arc<Mutex<Vec<Captured>>> = Arc::new(Mutex::new(Vec::new()));
    let recorder = captured.clone();
    let (tx, mut rx) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut rx => break,
                accepted = listener.accept() => {
                    let Ok((mut stream, _)) = accepted else { break };
                    let recorder = recorder.clone();
                    tokio::spawn(async move {
                        let Some((path, body)) = read_request(&mut stream).await else { return };
                        recorder.lock().await.push(Captured { path: path.clone(), body: body.clone() });
                        let reply = dispatch(&path, &body);
                        let _ = stream.write_all(&reply).await;
                        let _ = stream.flush().await;
                    });
                }
            }
        }
    });
    (format!("http://{addr}"), captured, tx)
}

async fn read_request(stream: &mut tokio::net::TcpStream) -> Option<(String, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 16384];
    let header_end = loop {
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..read]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
    };
    let headers = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let path = headers
        .lines()
        .next()?
        .split_whitespace()
        .nth(1)?
        .to_string();
    let length = headers
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())?
        })
        .unwrap_or(0);
    while buf.len() < header_end + 4 + length {
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..read]);
    }
    Some((path, buf[header_end + 4..].to_vec()))
}

fn response_with_status(status: u16, reason: &str, content_type: &str, body: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    out.extend_from_slice(body);
    out
}

fn response(content_type: &str, body: &[u8]) -> Vec<u8> {
    response_with_status(200, "OK", content_type, body)
}

fn error(code: &str, message: &str) -> Vec<u8> {
    response_with_status(
        400,
        "Bad Request",
        "application/json",
        serde_json::json!({"error": {"message": message, "code": code}})
            .to_string()
            .as_bytes(),
    )
}

fn wav() -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF\0\0\0\0WAVEfmt ");
    out
}

fn png() -> Vec<u8> {
    let image = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        1,
        1,
        image::Rgba([1, 2, 3, 255]),
    ));
    let mut bytes = Vec::new();
    image
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .expect("png");
    bytes
}

fn multipart_text(body: &[u8], name: &str) -> Option<String> {
    let text = String::from_utf8_lossy(body);
    let needle = format!("name=\"{name}\"");
    let idx = text.find(&needle)?;
    let after = &text[idx + needle.len()..];
    let start = after.find("\r\n\r\n")? + 4;
    let rest = &after[start..];
    let end = rest.find("\r\n--").unwrap_or(rest.len());
    Some(rest[..end].to_string())
}

fn dispatch(path: &str, body: &[u8]) -> Vec<u8> {
    match path {
        "/v1/audio/voices" => response(
            "application/json",
            serde_json::json!({"data": [{"id": "vivian"}], "voices": ["vivian"]})
                .to_string()
                .as_bytes(),
        ),
        "/v1/audio/speech" => {
            let Ok(payload) = serde_json::from_slice::<serde_json::Value>(body) else {
                return error("parse_error", "invalid json");
            };
            if payload.get("speed").is_some() || payload.get("task_type").is_some() {
                return error("unsupported_field", "speed/task_type must be absent");
            }
            if payload.get("response_format").and_then(|v| v.as_str()) != Some("wav") {
                return error("invalid_response_format", "only wav/pcm");
            }
            if payload.get("ref_audio").is_some() {
                return error("invalid_field", "must use reference_audio");
            }
            if payload
                .get("reference_audio")
                .and_then(|v| v.as_str())
                .is_none()
            {
                return error("missing_reference_audio", "reference_audio required");
            }
            if payload
                .get("reference_text")
                .and_then(|v| v.as_str())
                .is_none()
            {
                return error("missing_reference_text", "reference_text required");
            }
            if payload.get("voice_clone_mode").and_then(|v| v.as_str()) != Some("icl") {
                return error("invalid_voice_clone_mode", "icl expected");
            }
            response("audio/wav", &wav())
        }
        "/v1/audio/transcriptions" => {
            let format = multipart_text(body, "response_format").unwrap_or_default();
            if format != "json" {
                return error("invalid_response_format", "json expected");
            }
            let temperature = multipart_text(body, "temperature").unwrap_or_default();
            if temperature != "0" {
                return error("invalid_temperature", "0 expected");
            }
            response(
                "application/json",
                serde_json::json!({"text": "你好，世界"})
                    .to_string()
                    .as_bytes(),
            )
        }
        "/v1/images/generations" => {
            let Ok(payload) = serde_json::from_slice::<serde_json::Value>(body) else {
                return error("parse_error", "invalid json");
            };
            if payload.get("output_format").and_then(|v| v.as_str()) != Some("png") {
                return error("invalid_output_format", "png expected");
            }
            if payload.get("num_inference_steps").is_some() {
                return error("invalid_field", "num_inference_steps not supported");
            }
            if payload.get("steps").and_then(|v| v.as_u64()) != Some(8) {
                return error("invalid_steps", "steps=8 expected");
            }
            if let Some(size) = payload.get("size").and_then(|v| v.as_str()) {
                let (width, height) = size.split_once('x').expect("size");
                if width.parse::<u32>().unwrap_or(0) % 32 != 0
                    || height.parse::<u32>().unwrap_or(0) % 32 != 0
                {
                    return error("invalid_size", "multiples of 32");
                }
            }
            response(
                "application/json",
                serde_json::json!({"data": [{"b64_json": base64::engine::general_purpose::STANDARD.encode(png())}]})
                    .to_string()
                    .as_bytes(),
            )
        }
        _ => error("not_found", "not found"),
    }
}

fn model(base_url: &str, model: &str, model_type: &str) -> LlmModelConfig {
    LlmModelConfig {
        enable: Some(true),
        provider: Some("gufo".to_string()),
        base_url: Some(base_url.to_string()),
        model: Some(model.to_string()),
        model_type: Some(model_type.to_string()),
        timeout_s: Some(20),
        ..Default::default()
    }
}

#[tokio::test]
async fn gufo_provider_round_trip() {
    let (base_url, captured, shutdown) = spawn_mock().await;

    let mut config = Config::default();
    let mut tts = model(&base_url, "qwen3-tts-12hz-1.7b-base", "tts");
    tts.tts_task_type = Some("Base".to_string());
    tts.tts_response_format = Some("mp3".to_string());
    tts.tts_ref_audio = Some(format!(
        "data:audio/wav;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(wav())
    ));
    tts.tts_ref_text = Some("参考原文".to_string());
    config.llm.models.insert("gufo-tts".into(), tts);
    config.llm.default_tts = Some("gufo-tts".into());
    let speech = synthesize_speech(
        &config,
        SpeechSynthesisRequest {
            text: "测试 gufo 适配".to_string(),
            model_name: None,
            voice: None,
            instructions: None,
            response_format: None,
            speed: None,
            ref_audio: None,
            ref_text: None,
            model_specific_params: None,
        },
    )
    .await
    .expect("tts");
    assert_eq!(speech.content_type, "audio/wav");

    let mut config = Config::default();
    let mut asr = model(&base_url, "qwen3-asr-1.7b", "asr");
    asr.asr_response_format = Some("srt".to_string());
    config.llm.models.insert("gufo-asr".into(), asr);
    config.llm.default_asr = Some("gufo-asr".into());
    let transcription = transcribe_audio(
        &config,
        AudioTranscriptionRequest {
            audio_bytes: wav().into(),
            filename: "clip.wav".to_string(),
            content_type: "audio/wav".to_string(),
            model_name: None,
            language: Some("zh".to_string()),
            prompt: None,
            response_format: None,
            temperature: Some(0.7),
        },
    )
    .await
    .expect("asr");
    assert_eq!(transcription.text, "你好，世界");

    let mut config = Config::default();
    config.llm.models.insert(
        "gufo-image".into(),
        model(&base_url, "Qwen-Image-2.1", "image"),
    );
    config.llm.default_image = Some("gufo-image".into());
    let image = generate_image(
        &config,
        ImageGenerationRequest {
            prompt: "一只橘猫".to_string(),
            model_name: None,
            size: Some("1024x1024".to_string()),
            output_format: Some("webp".to_string()),
            negative_prompt: None,
            num_inference_steps: Some(8),
            guidance_scale: None,
            seed: None,
            input_images: Vec::new(),
            mask_image: None,
            reference_image: None,
            strength: None,
            true_cfg_scale: None,
            output_compression: None,
            layers: None,
            resolution: None,
        },
    )
    .await
    .expect("image");
    assert_eq!(image.content_type, "image/png");

    let paths = captured
        .lock()
        .await
        .iter()
        .map(|item| item.path.clone())
        .collect::<Vec<_>>();
    println!("captured paths: {paths:?}");
    let speech_body = captured
        .lock()
        .await
        .iter()
        .find(|item| item.path == "/v1/audio/speech")
        .map(Captured::text)
        .expect("speech body");
    assert!(!speech_body.contains("\"ref_audio\""));
    assert!(!speech_body.contains("\"speed\""));
    let _ = shutdown.send(());
}

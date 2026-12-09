//! 用真实启动的 gufo 契约 mock 服务联调 wunder 的 gufo provider。
//!
//! mock 服务见 `scripts/mock_gufo_server.py`，它按 gufo 源码的校验规则实现
//! TTS/ASR/图像接口，并输出真实的 WAV 与 PNG。测试需要本机有 python3；
//! 缺失时打印说明并跳过，不影响其他用例。

use base64::Engine;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;
use wunder_server::config::{Config, LlmModelConfig};
use wunder_server::multimodal_models::{
    generate_image, synthesize_speech, transcribe_audio, AudioTranscriptionRequest,
    ImageGenerationRequest, ImageInputFile, SpeechSynthesisRequest,
};

struct MockGufo {
    child: Child,
    base_url: String,
}

impl Drop for MockGufo {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// 启动 mock 服务；python3 不可用时返回 None，让用例跳过。
fn start_mock() -> Option<MockGufo> {
    let script =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../scripts/mock_gufo_server.py");
    if !script.exists() {
        eprintln!("skip gufo live test: {} not found", script.display());
        return None;
    }
    for python in ["python3", "python"] {
        let Ok(mut child) = Command::new(python)
            .arg(&script)
            .args(["--port", "0", "--quiet"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
        else {
            continue;
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            return None;
        };
        let (tx, rx) = mpsc::channel::<String>();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some(rest) = line.strip_prefix("LISTENING ") {
                    let _ = tx.send(rest.trim().to_string());
                }
            }
        });
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(base_url) => {
                eprintln!("gufo mock listening at {base_url}");
                return Some(MockGufo { child, base_url });
            }
            Err(_) => {
                eprintln!("gufo mock did not start in time");
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    eprintln!("skip gufo live test: python3 is not available");
    None
}

fn model(base_url: &str, model: &str, model_type: &str) -> LlmModelConfig {
    LlmModelConfig {
        enable: Some(true),
        provider: Some("gufo".to_string()),
        base_url: Some(base_url.to_string()),
        model: Some(model.to_string()),
        model_type: Some(model_type.to_string()),
        timeout_s: Some(30),
        ..Default::default()
    }
}

fn speech_request(text: &str) -> SpeechSynthesisRequest {
    SpeechSynthesisRequest {
        text: text.to_string(),
        model_name: None,
        voice: None,
        instructions: None,
        response_format: None,
        speed: None,
        ref_audio: None,
        ref_text: None,
        model_specific_params: None,
    }
}

fn test_png(width: u32, height: u32) -> Vec<u8> {
    let image = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        width,
        height,
        image::Rgba([16, 32, 64, 255]),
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

fn image_request(prompt: &str, size: &str, steps: Option<u32>) -> ImageGenerationRequest {
    ImageGenerationRequest {
        prompt: prompt.to_string(),
        model_name: None,
        size: Some(size.to_string()),
        output_format: None,
        negative_prompt: None,
        num_inference_steps: steps,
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
    }
}

#[tokio::test]
async fn gufo_mock_speech_round_trip() {
    let Some(server) = start_mock() else {
        return;
    };
    let base_url = format!("{}/v1", server.base_url);

    // 1. Base 模型的注册音色：不需要参考音频。
    let mut config = Config::default();
    let mut preset = model(&base_url, "qwen3-tts-12hz-1.7b-base", "tts");
    preset.tts_voice = Some("narrator".to_string());
    config.llm.models.insert("gufo-tts-preset".into(), preset);
    config.llm.default_tts = Some("gufo-tts-preset".into());
    let reference = synthesize_speech(&config, speech_request("这是参考音频。"))
        .await
        .expect("preset tts");
    assert_eq!(reference.content_type, "audio/wav");
    assert!(reference.bytes.starts_with(b"RIFF"));

    // 2. 参考音频克隆：wunder 要把 ref_audio 映射成 gufo 的 reference_audio。
    let mut config = Config::default();
    let mut clone = model(&base_url, "qwen3-tts-12hz-1.7b-base", "tts");
    clone.tts_voice = Some("voice-clone".to_string());
    clone.tts_response_format = Some("mp3".to_string());
    clone.tts_ref_audio = Some(format!(
        "data:audio/wav;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&reference.bytes)
    ));
    clone.tts_ref_text = Some("这是参考音频。".to_string());
    config.llm.models.insert("gufo-tts-clone".into(), clone);
    config.llm.default_tts = Some("gufo-tts-clone".into());
    let speech = synthesize_speech(&config, speech_request("端到端语音回环测试"))
        .await
        .expect("clone tts");
    assert_eq!(speech.content_type, "audio/wav");
    assert!(speech.bytes.starts_with(b"RIFF"));

    // 3. ASR 读回同一段音频：mock 从 LSB 里还原文本，证明音频真实可用。
    let mut config = Config::default();
    let mut asr = model(&base_url, "qwen3-asr-1.7b", "asr");
    asr.asr_response_format = Some("srt".to_string());
    config.llm.models.insert("gufo-asr".into(), asr);
    config.llm.default_asr = Some("gufo-asr".into());
    let transcription = transcribe_audio(
        &config,
        AudioTranscriptionRequest {
            audio_bytes: speech.bytes.clone(),
            filename: "speech.wav".to_string(),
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
    assert_eq!(transcription.text, "端到端语音回环测试");
}

#[tokio::test]
async fn gufo_mock_image_contract() {
    let Some(server) = start_mock() else {
        return;
    };
    let base_url = format!("{}/v1", server.base_url);

    let mut config = Config::default();
    let mut image_model = model(&base_url, "Qwen-Image-2.1", "image");
    image_model.image_output_format = Some("webp".to_string());
    config.llm.models.insert("gufo-image".into(), image_model);
    config.llm.default_image = Some("gufo-image".into());

    let image = generate_image(&config, image_request("一只橘猫", "1024x1024", Some(8)))
        .await
        .expect("image");
    assert_eq!(image.content_type, "image/png");
    assert_eq!(image.size.as_deref(), Some("1024x1024"));
    let decoded = image::load_from_memory(&image.bytes).expect("valid png");
    assert_eq!((decoded.width(), decoded.height()), (1024, 1024));

    // 未按 32 对齐的尺寸由上游拒绝，错误要原样带回。
    let error = generate_image(&config, image_request("一只橘猫", "1000x1000", None))
        .await
        .expect_err("misaligned size must fail");
    let message = format!("{error:#}");
    assert!(message.contains("multiples of 32"), "{message}");

    // Turbo 只接受省略步数或 8。
    let mut turbo_config = Config::default();
    turbo_config.llm.models.insert(
        "gufo-turbo".into(),
        model(&base_url, "Qwen-Image-2.1-Turbo", "image"),
    );
    turbo_config.llm.default_image = Some("gufo-turbo".into());
    let turbo = generate_image(&turbo_config, image_request("一只橘猫", "256x256", Some(8)))
        .await
        .expect("turbo image");
    assert_eq!(turbo.content_type, "image/png");

    let error = generate_image(
        &turbo_config,
        image_request("一只橘猫", "256x256", Some(30)),
    )
    .await
    .expect_err("turbo rejects non-8 steps");
    let message = format!("{error:#}");
    assert!(message.contains("Turbo"), "{message}");

    // 不传步数时适配器应省略 steps，普通模型走服务端默认值。
    let default_steps = generate_image(&config, image_request("一只橘猫", "320x320", None))
        .await
        .expect("default steps");
    assert_eq!(default_steps.content_type, "image/png");

    // 图像编辑：单张输入图走 image 字段，gufo 只接受 PNG 输出。
    let mut edit = image_request("把画面改成蓝色", "128x128", Some(8));
    edit.input_images = vec![ImageInputFile {
        bytes: test_png(128, 128).into(),
        filename: "input.png".to_string(),
        content_type: "image/png".to_string(),
    }];
    let edited = generate_image(&config, edit).await.expect("image edit");
    assert_eq!(edited.content_type, "image/png");
    let decoded = image::load_from_memory(&edited.bytes).expect("valid edited png");
    assert_eq!((decoded.width(), decoded.height()), (128, 128));
}

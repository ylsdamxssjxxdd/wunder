#!/usr/bin/env python3
"""gufo 兼容的本地 mock 服务。

按 gufo 源码里的接口契约实现 OpenAI 兼容路由，不加载真实模型：

- ``POST /v1/audio/speech``：生成 24 kHz 单声道 WAV/PCM。
- ``GET  /v1/audio/voices``：返回 ``data[]`` 与 ``voices[]`` 两种形状。
- ``POST /v1/audio/transcriptions``：multipart 转写。
- ``POST /v1/images/generations`` / ``/v1/images/edits``：返回 base64 PNG。
- ``POST /v1/embeddings``：确定性伪向量。
- ``POST /v1/chat/completions``：支持流式与非流式的简单回复。

TTS 会把文本以 LSB 方式写进 PCM，ASR 再从同一段音频里读回文本，因此
可以完成「语音生成 -> 语音转写」的真实回环测试。图像输出是合法的渐变
PNG，尺寸严格按请求生成。

用法::

    python3 scripts/mock_gufo_server.py --port 8080
    # wunder 里提供方选 gufo，地址填 http://127.0.0.1:8080/v1

``--port 0`` 会挑一个空闲端口，并在标准输出打印 ``LISTENING <url>``。
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import json
import math
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from mock_gufo_media import (
    build_wav,
    decode_embedded_text,
    field_text,
    image_dimensions,
    make_png,
    parse_multipart,
    parse_wav,
    synthesize_samples,
)

SAMPLE_RATE = 24_000
MAX_SPEECH_INPUT_BYTES = 16 << 10
MAX_ASR_TEXT_FIELD_BYTES = 16 << 10
MAX_IMAGE_PIXELS = 4_718_592
MAX_IMAGE_SIDE = 4096
MAX_IMAGE_SEED = (1 << 53) - 1

DEFAULT_SERVED_MODELS = [
    "gufo-llm",
    "qwen3-tts-12hz-1.7b-customvoice",
    "qwen3-tts-12hz-1.7b-voice-design",
    "qwen3-tts-12hz-1.7b-base",
    "qwen3-asr-1.7b",
    "Qwen-Image-2.1",
    "Qwen-Image-2.1-Turbo",
    "embeddinggemma-2",
]

TTS_VOICES = {
    "customvoice": ["vivian", "serena", "dylan"],
    "voice-design": ["voice-design"],
    "base": ["voice-clone", "narrator"],
}


def log(message: str) -> None:
    sys.stderr.write(f"[gufo-mock] {message}\n")
    sys.stderr.flush()


def gufo_error(status: int, message: str, code: str, param: str | None = None) -> tuple[int, dict]:
    error = {
        "message": message,
        "type": "invalid_request_error" if status < 500 else "server_error",
        "code": code,
    }
    if param is not None:
        error["param"] = param
    return status, {"error": error}


def json_bytes(payload) -> bytes:
    return json.dumps(payload, ensure_ascii=False).encode("utf-8")


def speech_variant(model: str) -> str:
    lowered = model.lower()
    if "base" in lowered:
        return "base"
    if "voice-design" in lowered or "voicedesign" in lowered:
        return "voice-design"
    return "customvoice"


# ---------------------------------------------------------------------------
# 各模态处理
# ---------------------------------------------------------------------------


def handle_speech(cfg, body: bytes) -> tuple[int, dict | bytes, str, dict]:
    try:
        root = json.loads(body.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError):
        status, payload = gufo_error(400, "request body must be valid JSON", "parse_error")
        return status, payload, "application/json", {}
    if not isinstance(root, dict):
        status, payload = gufo_error(400, "request body must be a JSON object", "invalid_body")
        return status, payload, "application/json", {}

    model = root.get("model")
    text = root.get("input")
    voice = root.get("voice")
    if not isinstance(model, str) or not isinstance(text, str) or (voice is not None and not isinstance(voice, str)):
        message = "'model' and 'input' must be strings; 'voice' must be a string when supplied"
        status, payload = gufo_error(400, message, "invalid_parameter_type")
        return status, payload, "application/json", {}
    if not cfg.serves_tts(model):
        status, payload = gufo_error(400, "unsupported audio speech model", "invalid_model")
        return status, payload, "application/json", {}
    if not text:
        status, payload = gufo_error(400, "'input' must not be empty", "missing_input")
        return status, payload, "application/json", {}
    if len(text.encode("utf-8")) > MAX_SPEECH_INPUT_BYTES:
        status, payload = gufo_error(413, "audio speech input exceeds 16384 UTF-8 bytes", "input_too_large")
        return status, payload, "application/json", {}

    variant = speech_variant(model)
    voices = TTS_VOICES[variant]
    if variant == "customvoice" and voice is None:
        message = "this TTS model requires a 'voice' speaker"
        status, payload = gufo_error(400, message, "missing_voice")
        return status, payload, "application/json", {}
    default_speaker = {"customvoice": "", "voice-design": "voice-design", "base": "voice-clone"}[variant]
    speaker = voice if voice is not None else default_speaker
    if speaker not in voices:
        status, payload = gufo_error(400, "unsupported Qwen3-TTS voice", "invalid_voice")
        return status, payload, "application/json", {}

    instructions = root.get("instructions")
    if instructions is not None and not isinstance(instructions, str):
        status, payload = gufo_error(400, "'instructions' must be a string", "invalid_parameter_type")
        return status, payload, "application/json", {}
    if variant == "voice-design" and not instructions:
        message = "VoiceDesign requests require non-empty 'instructions'"
        status, payload = gufo_error(400, message, "missing_instruction")
        return status, payload, "application/json", {}

    has_reference = any(name in root for name in ("reference_audio", "reference_text", "voice_clone_mode"))
    if variant == "customvoice":
        if has_reference:
            message = "reference audio fields are not supported by this TTS model"
            status, payload = gufo_error(400, message, "unsupported_field")
            return status, payload, "application/json", {}
    elif variant == "voice-design":
        if has_reference:
            message = "reference audio fields are not supported by this TTS model"
            status, payload = gufo_error(400, message, "unsupported_field")
            return status, payload, "application/json", {}
    elif speaker == "narrator":
        # 已注册的 preset 自带参考音频，再传请求级参考字段会产生歧义。
        if has_reference:
            message = "voice 'narrator' is a preset that already supplies reference audio"
            status, payload = gufo_error(400, message, "unsupported_field")
            return status, payload, "application/json", {}
    else:
        reference_audio = root.get("reference_audio")
        if not isinstance(reference_audio, str):
            message = "voice cloning requires base64 WAV 'reference_audio'"
            status, payload = gufo_error(400, message, "missing_reference_audio")
            return status, payload, "application/json", {}
        mode = root.get("voice_clone_mode")
        if mode is not None and mode not in ("icl", "speaker_embedding_only"):
            message = "'voice_clone_mode' must be 'icl' or 'speaker_embedding_only'"
            status, payload = gufo_error(400, message, "invalid_voice_clone_mode")
            return status, payload, "application/json", {}
        reference_text = root.get("reference_text")
        if mode != "speaker_embedding_only" and (
            not isinstance(reference_text, str) or not reference_text
        ):
            message = "ICL voice cloning requires non-empty 'reference_text'"
            status, payload = gufo_error(400, message, "missing_reference_text")
            return status, payload, "application/json", {}
        try:
            decoded = base64.b64decode(reference_audio, validate=True)
        except ValueError:
            decoded = b""
        if parse_wav(decoded) is None:
            message = "reference_audio must be base64-encoded 16-bit WAV"
            status, payload = gufo_error(400, message, "invalid_reference_audio")
            return status, payload, "application/json", {}

    response_format = root.get("response_format", "wav")
    stream_format = root.get("stream_format")
    if stream_format is not None and stream_format not in ("audio", "sse"):
        message = "'stream_format' must be 'audio' or 'sse'"
        status, payload = gufo_error(400, message, "invalid_stream_format")
        return status, payload, "application/json", {}
    if response_format not in ("wav", "pcm"):
        message = "'response_format' must be 'wav' or 'pcm'"
        status, payload = gufo_error(400, message, "invalid_response_format")
        return status, payload, "application/json", {}
    speed = root.get("speed")
    if speed is not None and speed != 1.0:
        message = "Qwen3-TTS currently supports speed 1.0 only"
        status, payload = gufo_error(400, message, "invalid_speed")
        return status, payload, "application/json", {}
    max_new_tokens = root.get("max_new_tokens")
    if max_new_tokens is not None and (
        not isinstance(max_new_tokens, int) or not 1 <= max_new_tokens <= 8192
    ):
        message = "'max_new_tokens' must be between 1 and 8192"
        status, payload = gufo_error(400, message, "invalid_max_new_tokens")
        return status, payload, "application/json", {}
    seed_value = root.get("seed")
    if seed_value is not None and (
        not isinstance(seed_value, int) or not 0 <= seed_value <= 0xFFFFFFFF
    ):
        status, payload = gufo_error(400, "'seed' must be a uint32", "invalid_seed")
        return status, payload, "application/json", {}

    seed = hash((model, text, speaker, instructions or "")) & 0x7FFFFFFF
    if isinstance(seed_value, int):
        seed = seed_value
    samples = synthesize_samples(text, seed)
    wav = build_wav(samples)
    headers = {"X-Gufo-TTS-Backend": "mock-python"}
    if response_format == "pcm":
        pcm = wav[44:]
        if stream_format == "sse":
            return 200, {"_sse_pcm": pcm, "seed": seed}, "text/event-stream", headers
        return 200, pcm, "audio/pcm", headers
    if stream_format == "sse":
        message = "SSE audio requires response_format 'pcm'"
        status, payload = gufo_error(400, message, "invalid_response_format")
        return status, payload, "application/json", {}
    return 200, wav, "audio/wav", headers


def handle_transcription(cfg, content_type: str, body: bytes) -> tuple[int, bytes, str, dict]:
    fields = parse_multipart(content_type, body)
    if fields is None:
        status, payload = gufo_error(
            400,
            "Content-Type must be multipart/form-data with a boundary",
            "invalid_content_type",
        )
        return status, json_bytes(payload), "application/json", {}
    files = fields.get("file")
    if not files or not files[0]:
        status, payload = gufo_error(400, "a non-empty audio 'file' is required", "missing_file")
        return status, json_bytes(payload), "application/json", {}
    model = field_text(fields, "model")
    if model is not None and not cfg.serves_asr(model):
        status, payload = gufo_error(400, "unsupported transcription model", "invalid_model")
        return status, json_bytes(payload), "application/json", {}
    language = field_text(fields, "language")
    prompt = field_text(fields, "prompt")
    if (language is not None and len(language.encode()) > MAX_ASR_TEXT_FIELD_BYTES) or (
        prompt is not None and len(prompt.encode()) > MAX_ASR_TEXT_FIELD_BYTES
    ):
        status, payload = gufo_error(400, "transcription text fields exceed 16384 bytes", "field_too_large")
        return status, json_bytes(payload), "application/json", {}
    response_format = field_text(fields, "response_format") or "json"
    if response_format not in ("json", "text", "verbose_json"):
        status, payload = gufo_error(
            400, "response_format must be json, text, or verbose_json", "invalid_response_format"
        )
        return status, json_bytes(payload), "application/json", {}
    temperature = field_text(fields, "temperature")
    if temperature is not None:
        try:
            value = float(temperature)
        except ValueError:
            value = math.nan
        if not math.isfinite(value) or value != 0.0:
            status, payload = gufo_error(
                400, "native Qwen3-ASR supports temperature 0 only", "invalid_temperature"
            )
            return status, json_bytes(payload), "application/json", {}
    if "timestamp_granularities[]" in fields:
        status, payload = gufo_error(400, "timestamp granularities are not supported", "unsupported_option")
        return status, json_bytes(payload), "application/json", {}
    if "include[]" in fields:
        status, payload = gufo_error(400, "transcription logprobs are not supported", "unsupported_option")
        return status, json_bytes(payload), "application/json", {}
    stream = field_text(fields, "stream")
    if stream is not None and stream not in ("true", "false"):
        status, payload = gufo_error(400, "'stream' must be true or false", "invalid_parameter_type")
        return status, json_bytes(payload), "application/json", {}
    streaming = stream == "true"
    if streaming and response_format != "json":
        status, payload = gufo_error(400, "streaming transcription requires json", "invalid_response_format")
        return status, json_bytes(payload), "application/json", {}
    max_tokens = field_text(fields, "max_tokens")
    if max_tokens is not None:
        try:
            value = int(max_tokens)
        except ValueError:
            value = 0
        if not 1 <= value <= 512:
            status, payload = gufo_error(400, "max_tokens must be between 1 and 512", "invalid_max_tokens")
            return status, json_bytes(payload), "application/json", {}

    audio = files[0]
    parsed = parse_wav(audio)
    if parsed is not None:
        rate, channels, _, pcm = parsed
        duration = (len(pcm) // (2 * channels)) / rate if rate else 0.0
        mono = pcm
        if channels > 1:
            mono = b"".join(pcm[index : index + 2] for index in range(0, len(pcm), 2 * channels))
        text = decode_embedded_text(mono) or (
            f"这是一段 {duration:.1f} 秒的语音（gufo mock 未检测到内嵌文本）。"
        )
    else:
        if not any(
            audio.startswith(magic)
            for magic in (b"ID3", b"OggS", b"fLaC", b"\x1aE\xdf\xa3", b"RIFF")
        ):
            status, payload = gufo_error(400, "unsupported or invalid audio input", "invalid_audio_input")
            return status, json_bytes(payload), "application/json", {}
        rate, duration, text = 16_000, 0.0, "（gufo mock：已接收音频，但只有 WAV 支持文本回环）"

    headers = {
        "X-Gufo-ASR-Backend": "mock-python",
        "X-Gufo-Schema": "audio-asr",
        "Server-Timing": "decode_audio;dur=0, features;dur=0, audio_encoder;dur=0, text_decoder;dur=0",
    }
    if streaming:
        return 200, {"_sse_text": text}, "text/event-stream", headers
    if response_format == "text":
        return 200, text.encode("utf-8"), "text/plain; charset=utf-8", headers
    payload = {"text": text}
    if response_format == "verbose_json":
        payload.update(
            {
                "task": "transcribe",
                "language": (language or "chinese").lower(),
                "duration": round(duration, 3),
                "segments": [],
            }
        )
    return 200, json_bytes(payload), "application/json", headers


def validate_image_size(width: int, height: int) -> tuple[int, dict] | None:
    if (
        width < 32
        or height < 32
        or width % 32
        or height % 32
        or width > MAX_IMAGE_SIDE
        or height > MAX_IMAGE_SIDE
        or width * height > MAX_IMAGE_PIXELS
    ):
        return gufo_error(
            400,
            "image size must be multiples of 32, at most 4096 per side and 4.5 megapixels",
            "invalid_request",
        )
    return None


def image_error(status: int, message: str, code: str) -> tuple[int, bytes, str, dict]:
    return status, json_bytes({"error": {"message": message, "type": "invalid_request_error", "code": code, "param": None}}), "application/json", {}


def parse_size_text(raw: str) -> tuple[int, int] | tuple[int, dict] | None:
    if raw == "auto":
        return None
    separator = raw.find("x")
    if separator < 0:
        return gufo_error(400, "size must be WIDTHxHEIGHT or auto", "invalid_request")
    try:
        width = int(raw[:separator])
        height = int(raw[separator + 1 :])
    except ValueError:
        return gufo_error(400, "invalid image size", "invalid_request")
    return width, height


def reference_size(width: int, height: int) -> tuple[int, int]:
    ratio = width / height
    side = math.sqrt(1024.0 * 1024.0 * ratio)
    return (
        max(32, int(round(side / 32.0)) * 32),
        max(32, int(round(side / ratio / 32.0)) * 32),
    )


def handle_image_generation(cfg, content_type: str, body: bytes, edit: bool) -> tuple[int, bytes, str, dict]:
    uploads: list[bytes] = []
    if edit:
        fields = parse_multipart(content_type, body)
        if fields is None:
            return image_error(400, "Content-Type must be multipart/form-data with a boundary", "invalid_request")
        for name in ("image[]", "image"):
            uploads.extend(fields.get(name, []))
        prompt = field_text(fields, "prompt")
        model = field_text(fields, "model")
        parameters = {}
        for key in (
            "size", "response_format", "output_format", "quality", "background",
            "guidance_scale", "strength", "steps", "seed", "n", "negative_prompt",
        ):
            value = field_text(fields, key)
            if value is not None:
                parameters[key] = value
        parameters["prompt"] = prompt
        parameters["model"] = model
        stream_value = field_text(fields, "stream")
        if stream_value is not None:
            parameters["stream"] = stream_value == "true"
    else:
        try:
            parameters = json.loads(body.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError):
            return image_error(400, "JSON parse error", "invalid_request")
        if not isinstance(parameters, dict):
            return image_error(400, "request must be a JSON object", "invalid_request")

    if not isinstance(parameters.get("prompt"), str):
        return image_error(400, "prompt is required", "invalid_request")
    model = parameters.get("model")
    if model is not None and not cfg.serves_image(str(model)):
        return image_error(404, "requested image model is not loaded", "model_not_found")
    if parameters.get("response_format", "b64_json") != "b64_json" or parameters.get(
        "output_format", "png"
    ) != "png":
        return image_error(400, "image output supports PNG with response_format b64_json", "invalid_request")
    if parameters.get("quality", "auto") not in ("auto", "standard", "high"):
        return image_error(
            400, "quality must be auto, standard or high; steps are checkpoint-specific", "invalid_request"
        )
    if parameters.get("stream") not in (None, False):
        return image_error(400, "streaming image responses are unsupported", "invalid_request")
    if parameters.get("background", "auto") not in ("auto", "opaque", "transparent"):
        return image_error(400, "background must be auto, opaque or transparent", "invalid_request")
    guidance = parameters.get("guidance_scale")
    if guidance is not None:
        try:
            guidance = float(guidance)
        except (TypeError, ValueError):
            guidance = math.nan
        if not 0.0 <= guidance <= 100.0:
            return image_error(400, "guidance_scale must be a number from 0 to 100", "invalid_request")
    strength = parameters.get("strength")
    if strength is not None:
        try:
            strength = float(strength)
        except (TypeError, ValueError):
            strength = math.nan
        if not 0.01 <= strength <= 1.0:
            return image_error(400, "strength must be a number from 0.01 to 1", "invalid_request")

    upload_sizes: list[tuple[int, int]] = []
    for upload in uploads:
        size = image_dimensions(upload)
        if size is None:
            return image_error(400, "reference images must be PNG or JPEG", "invalid_request")
        upload_sizes.append(size)
    if len(upload_sizes) > 10:
        return image_error(400, "Qwen-Image supports at most 10 reference images", "invalid_request")
    if sum(width * height for width, height in upload_sizes) > 32_000_000:
        return image_error(400, "reference images exceed 32 megapixels combined", "invalid_request")

    size_text = parameters.get("size", "auto")
    if not isinstance(size_text, str):
        return image_error(400, "size must be WIDTHxHEIGHT or auto", "invalid_request")
    parsed_size = parse_size_text(size_text)
    if isinstance(parsed_size, tuple) and len(parsed_size) == 2 and isinstance(parsed_size[1], dict):
        return image_error(400, parsed_size[1]["error"]["message"], "invalid_request")
    if parsed_size is None:
        width, height = reference_size(*upload_sizes[-1]) if upload_sizes else (1024, 1024)
    else:
        width, height = parsed_size
    invalid = validate_image_size(width, height)
    if invalid is not None:
        return image_error(400, invalid[1]["error"]["message"], "invalid_request")

    steps = parameters.get("steps")
    if steps is not None:
        try:
            steps = int(steps)
        except (TypeError, ValueError):
            return image_error(400, "image steps must be between 2 and 100", "invalid_request")
        if str(model).lower().endswith("turbo") and steps != 8:
            return image_error(400, "the Turbo checkpoint accepts only 8 steps", "invalid_request")
        if not 2 <= steps <= 100:
            return image_error(400, "image steps must be between 2 and 100", "invalid_request")
    seed_value = parameters.get("seed")
    if seed_value is not None:
        try:
            seed_value = int(seed_value)
        except (TypeError, ValueError):
            seed_value = -1
        if not 0 <= seed_value <= MAX_IMAGE_SEED:
            return image_error(400, "seed must be an integer from 0 to 2^53-1", "invalid_request")
    count = parameters.get("n", 1)
    try:
        count = int(count)
    except (TypeError, ValueError):
        count = 0
    if not 1 <= count <= 10:
        return image_error(400, "n must be between 1 and 10", "invalid_request")

    base_seed = seed_value if seed_value is not None else (hash((model, parameters["prompt"])) & 0xFFFFFF)
    data = []
    for index in range(count):
        png = make_png(width, height, base_seed + index)
        data.append({"b64_json": base64.b64encode(png).decode("ascii")})
    return 200, json_bytes({"created": int(time.time()), "data": data}), "application/json", {}


def pseudo_embedding(text: str, dims: int = 768) -> list[float]:
    values: list[float] = []
    counter = 0
    while len(values) < dims:
        digest = hashlib.sha256(f"{text}#{counter}".encode("utf-8")).digest()
        values.extend((byte / 127.5) - 1.0 for byte in digest)
        counter += 1
    values = values[:dims]
    norm = math.sqrt(sum(value * value for value in values)) or 1.0
    return [round(value / norm, 6) for value in values]


def handle_embeddings(cfg, body: bytes) -> tuple[int, bytes, str, dict]:
    try:
        root = json.loads(body.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError):
        return 400, json_bytes(gufo_error(400, "invalid JSON", "invalid_request")[1]), "application/json", {}
    model = root.get("model")
    if not isinstance(model, str) or not cfg.serves_model(model):
        return 404, json_bytes(gufo_error(404, "model not found", "model_not_found")[1]), "application/json", {}
    raw_input = root.get("input")
    if isinstance(raw_input, str):
        texts = [raw_input]
    elif isinstance(raw_input, list) and all(isinstance(item, str) for item in raw_input):
        texts = raw_input
    else:
        return 400, json_bytes(gufo_error(400, "input must be a string or an array of strings", "invalid_parameter_type")[1]), "application/json", {}
    data = [
        {"object": "embedding", "index": index, "embedding": pseudo_embedding(text)}
        for index, text in enumerate(texts)
    ]
    tokens = sum(len(text) for text in texts)
    payload = {
        "object": "list",
        "data": data,
        "model": model,
        "usage": {"prompt_tokens": tokens, "total_tokens": tokens},
    }
    return 200, json_bytes(payload), "application/json", {}


def chat_reply(messages) -> str:
    text = ""
    for message in messages or []:
        if not isinstance(message, dict) or message.get("role") != "user":
            continue
        content = message.get("content")
        if isinstance(content, str):
            text = content
        elif isinstance(content, list):
            parts = []
            for part in content:
                if isinstance(part, dict) and isinstance(part.get("text"), str):
                    parts.append(part["text"])
            text = "\n".join(parts)
    if not text:
        return "gufo mock：已收到请求，但没有可回复的文本。"
    return f"{text[:1000]}\n\n（gufo mock 回复）"


def handle_chat(cfg, body: bytes):
    try:
        root = json.loads(body.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError):
        status, payload = gufo_error(400, "invalid JSON", "invalid_request")
        return status, payload, "application/json", {}
    model = root.get("model")
    if not isinstance(model, str) or not cfg.serves_model(model):
        status, payload = gufo_error(404, "model not found", "model_not_found")
        return status, payload, "application/json", {}
    messages = root.get("messages")
    if not isinstance(messages, list):
        status, payload = gufo_error(400, "messages must be an array", "invalid_request")
        return status, payload, "application/json", {}
    reply = chat_reply(messages)
    created = int(time.time())
    usage = {
        "prompt_tokens": sum(len(str(message)) for message in messages) // 4,
        "completion_tokens": max(1, len(reply) // 4),
    }
    usage["total_tokens"] = usage["prompt_tokens"] + usage["completion_tokens"]
    if root.get("stream"):
        return 200, {"_chat_stream": {"reply": reply, "model": model, "created": created, "usage": usage, "include_usage": bool((root.get("stream_options") or {}).get("include_usage"))}}, "text/event-stream", {}
    payload = {
        "id": f"chatcmpl-mock-{created}",
        "object": "chat.completion",
        "created": created,
        "model": model,
        "choices": [
            {
                "index": 0,
                "message": {"role": "assistant", "content": reply},
                "finish_reason": "stop",
            }
        ],
        "usage": usage,
    }
    return 200, payload, "application/json", {}


# ---------------------------------------------------------------------------
# HTTP
# ---------------------------------------------------------------------------


class Config:
    def __init__(self, served_models: list[str], relaxed: bool):
        self.served_models = served_models
        self.relaxed = relaxed
        self.counters: dict[str, int] = {}
        self.lock = threading.Lock()

    def record(self, path: str) -> None:
        with self.lock:
            self.counters[path] = self.counters.get(path, 0) + 1

    def serves_model(self, name: str) -> bool:
        if self.relaxed:
            return True
        return name in self.served_models

    def serves_tts(self, name: str) -> bool:
        return name == "qwen3-tts" or "tts" in name or self.serves_model(name)

    def serves_asr(self, name: str) -> bool:
        return name in ("qwen3-asr", "qwen3-asr-1.7b") or self.serves_model(name)

    def serves_image(self, name: str) -> bool:
        lowered = name.lower()
        return "image" in lowered or self.serves_model(name)


class Handler(BaseHTTPRequestHandler):
    server_version = "gufo-mock/0.1"
    protocol_version = "HTTP/1.1"

    @property
    def cfg(self) -> Config:
        return self.server.cfg  # type: ignore[attr-defined]

    def log_message(self, fmt, *args):  # noqa: A003 - 基类签名
        if not getattr(self.server, "quiet", False):  # type: ignore[attr-defined]
            log(fmt % args)

    def _read_body(self) -> bytes:
        try:
            length = int(self.headers.get("Content-Length") or 0)
        except ValueError:
            length = 0
        return self.rfile.read(length) if length > 0 else b""

    def _send(self, status: int, body: bytes, content_type: str, headers: dict) -> None:
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        for key, value in headers.items():
            self.send_header(key, value)
        self.end_headers()
        self.wfile.write(body)
        self.close_connection = True

    def _send_error_payload(self, status: int, payload: dict) -> None:
        self._send(status, json_bytes(payload), "application/json", {})

    def _send_json(self, status: int, payload, headers: dict | None = None) -> None:
        self._send(status, json_bytes(payload), "application/json", headers or {})

    def _stream(self, events) -> None:
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-cache")
        self.send_header("Connection", "close")
        self.end_headers()
        for event in events:
            if isinstance(event, str):
                self.wfile.write(event.encode("utf-8"))
            else:
                self.wfile.write(event)
            self.wfile.flush()
        self.close_connection = True

    def do_GET(self):  # noqa: N802 - 基类方法
        path = self.path.split("?", 1)[0]
        self.cfg.record(path)
        if path in ("/health", "/ready"):
            self._send_json(200, {"status": "ok"})
            return
        if path == "/v1/models":
            models = [
                {"id": name, "object": "model", "created": int(time.time()), "owned_by": "gufo-mock"}
                for name in self.cfg.served_models
            ]
            self._send_json(200, {"object": "list", "data": models})
            return
        if path == "/v1/audio/voices":
            model = self.cfg.served_models[0] if self.cfg.served_models else "gufo-mock"
            data = []
            names = []
            for voice in TTS_VOICES["customvoice"] + TTS_VOICES["base"]:
                data.append({"id": voice, "object": "voice", "model": model})
                names.append(voice)
            self._send_json(200, {"object": "list", "schema": "audio-tts", "data": data, "voices": names})
            return
        if path == "/metrics":
            lines = []
            with self.cfg.lock:
                for key, value in sorted(self.cfg.counters.items()):
                    lines.append(f'gufo_mock_requests_total{{path="{key}"}} {value}')
            body = ("\n".join(lines) + "\n").encode("utf-8")
            self._send(200, body, "text/plain; version=0.0.4", {})
            return
        self._send_error_payload(404, gufo_error(404, "not found", "not_found")[1])

    def do_POST(self):  # noqa: N802 - 基类方法
        path = self.path.split("?", 1)[0]
        self.cfg.record(path)
        body = self._read_body()
        status, payload, content_type, headers = self._dispatch_post(path, body)
        if isinstance(payload, dict) and "_sse_pcm" in payload:
            encoded = base64.b64encode(payload["_sse_pcm"]).decode("ascii")

            def events():
                yield (
                    "event: speech.audio.delta\n"
                    f'data: {{"type":"speech.audio.delta","audio":"{encoded}","response_format":"pcm"}}\n\n'
                )
                yield 'event: speech.audio.done\ndata: {"type":"speech.audio.done"}\n\n'

            self._stream(events())
            return
        if isinstance(payload, dict) and "_sse_text" in payload:
            text = payload["_sse_text"]

            def events():
                position = 0
                while position < len(text):
                    piece = text[position : position + 8]
                    position += 8
                    event = {"type": "transcript.text.delta", "delta": piece}
                    yield f"event: transcript.text.delta\ndata: {json.dumps(event, ensure_ascii=False)}\n\n"
                done = {"type": "transcript.text.done", "text": text}
                yield f"event: transcript.text.done\ndata: {json.dumps(done, ensure_ascii=False)}\n\n"

            self._stream(events())
            return
        if isinstance(payload, dict) and "_chat_stream" in payload:
            info = payload["_chat_stream"]
            self._chat_stream(info)
            return
        body_bytes = payload if isinstance(payload, bytes) else json_bytes(payload)
        self._send(status, body_bytes, content_type, headers)

    def _chat_stream(self, info: dict) -> None:
        reply = info["reply"]
        model = info["model"]
        created = info["created"]
        base = {"id": f"chatcmpl-mock-{created}", "object": "chat.completion.chunk", "created": created, "model": model}

        def events():
            first = dict(base)
            first["choices"] = [{"index": 0, "delta": {"role": "assistant"}, "finish_reason": None}]
            yield f"data: {json.dumps(first, ensure_ascii=False)}\n\n"
            position = 0
            while position < len(reply):
                piece = reply[position : position + 6]
                position += 6
                chunk = dict(base)
                chunk["choices"] = [{"index": 0, "delta": {"content": piece}, "finish_reason": None}]
                yield f"data: {json.dumps(chunk, ensure_ascii=False)}\n\n"
            last = dict(base)
            last["choices"] = [{"index": 0, "delta": {}, "finish_reason": "stop"}]
            if info.get("include_usage"):
                last["usage"] = info["usage"]
            yield f"data: {json.dumps(last, ensure_ascii=False)}\n\n"
            yield "data: [DONE]\n\n"

        self._stream(events())

    def _dispatch_post(self, path: str, body: bytes):
        content_type = self.headers.get("Content-Type", "")
        if path == "/v1/audio/speech":
            return handle_speech(self.cfg, body)
        if path == "/v1/audio/transcriptions":
            return handle_transcription(self.cfg, content_type, body)
        if path == "/v1/images/generations":
            if not content_type.startswith("application/json"):
                return image_error(400, "image generations require application/json", "invalid_request")
            return handle_image_generation(self.cfg, content_type, body, edit=False)
        if path == "/v1/images/edits":
            return handle_image_generation(self.cfg, content_type, body, edit=True)
        if path == "/v1/embeddings":
            return handle_embeddings(self.cfg, body)
        if path == "/v1/chat/completions":
            return handle_chat(self.cfg, body)
        if path.startswith("/v1/videos"):
            return image_error(404, "video generation is not served by this mock", "not_found")
        return 404, gufo_error(404, "not found", "not_found")[1], "application/json", {}


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description="gufo 兼容 mock 服务")
    parser.add_argument("--host", default="127.0.0.1", help="监听地址")
    parser.add_argument("--port", type=int, default=8080, help="监听端口，0 表示自动选择")
    parser.add_argument(
        "--served-model-name",
        action="append",
        default=[],
        help="额外接受的模型名，可重复",
    )
    parser.add_argument(
        "--relaxed-models",
        action="store_true",
        help="接受任意模型名，便于临时联调",
    )
    parser.add_argument("--quiet", action="store_true", help="不打印请求日志")
    args = parser.parse_args(argv)

    served = DEFAULT_SERVED_MODELS + [name for name in args.served_model_name if name]
    cfg = Config(served, args.relaxed_models)
    httpd = ThreadingHTTPServer((args.host, args.port), Handler)
    httpd.cfg = cfg  # type: ignore[attr-defined]
    httpd.quiet = args.quiet  # type: ignore[attr-defined]
    host, port = httpd.server_address[:2]
    print(f"LISTENING http://{host}:{port}", flush=True)
    print(
        "gufo mock 已启动：wunder 提供方选 gufo，地址填 "
        f"http://{host}:{port}/v1；TTS 生成的 WAV 可直接喂给 ASR 回环。",
        flush=True,
    )
    print(
        "TTS 音色：Base 用 voice-clone / narrator，CustomVoice 用 vivian / serena / dylan，"
        "VoiceDesign 用 voice-design；模型名可用 --served-model-name 追加。",
        flush=True,
    )
    try:
        httpd.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        httpd.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

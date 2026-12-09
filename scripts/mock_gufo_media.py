"""gufo mock 的媒体编解码：WAV/PCM、PNG 与 multipart。

独立成模块是为了让 ``mock_gufo_server.py`` 只保留路由与校验逻辑。
"""

from __future__ import annotations

import math
import re
import struct
import zlib

SAMPLE_RATE = 24_000


# ---------------------------------------------------------------------------
# WAV / 语音
# ---------------------------------------------------------------------------


def build_wav(samples: list[int], sample_rate: int = SAMPLE_RATE) -> bytes:
    """16-bit 单声道 WAV。"""
    data = struct.pack(f"<{len(samples)}h", *samples)
    block_align = 2
    return (
        b"RIFF"
        + struct.pack("<I", 36 + len(data))
        + b"WAVEfmt "
        + struct.pack("<IHHIIHH", 16, 1, 1, sample_rate, sample_rate * block_align, block_align, 16)
        + b"data"
        + struct.pack("<I", len(data))
        + data
    )


def parse_wav(data: bytes):
    """返回 (sample_rate, channels, bits, pcm_bytes)；不是 16-bit WAV 时返回 None。"""
    if len(data) < 12 or data[:4] != b"RIFF" or data[8:12] != b"WAVE":
        return None
    position = 12
    fmt = None
    pcm = None
    while position + 8 <= len(data):
        chunk_id = data[position : position + 4]
        size = struct.unpack_from("<I", data, position + 4)[0]
        payload = data[position + 8 : position + 8 + size]
        if chunk_id == b"fmt " and len(payload) >= 16:
            audio_format, channels, rate, _, _, bits = struct.unpack_from("<HHIIHH", payload)
            fmt = (audio_format, channels, rate, bits)
        elif chunk_id == b"data":
            pcm = payload
            break
        position += 8 + size + (size & 1)
    if fmt is None or pcm is None:
        return None
    audio_format, channels, rate, bits = fmt
    if audio_format != 1 or bits != 16 or channels < 1:
        return None
    return rate, channels, bits, pcm


def payload_bits(payload: bytes) -> list[int]:
    bits: list[int] = []
    for byte in payload:
        for shift in range(7, -1, -1):
            bits.append((byte >> shift) & 1)
    return bits


def payload_from_bits(bits: list[int]) -> bytes:
    out = bytearray()
    for index in range(0, len(bits) - 7, 8):
        value = 0
        for bit in bits[index : index + 8]:
            value = (value << 1) | bit
        out.append(value)
    return bytes(out)


def embed_text(samples: list[int], text: str) -> list[int]:
    """把 ``GUFO`` 标记、长度和 UTF-8 文本按每采样 1 bit 写入 LSB。"""
    raw = text.encode("utf-8")
    payload = b"GUFO" + struct.pack(">I", len(raw)) + raw
    bits = payload_bits(payload)
    if len(bits) > len(samples):
        raise ValueError("audio buffer is too short for the embedded text")
    for index, bit in enumerate(bits):
        samples[index] = (samples[index] & ~1) | bit
    return samples


def decode_embedded_text(pcm: bytes) -> str | None:
    """读取第一个声道每个采样的 LSB，还原 TTS 写入的文本。"""
    bits: list[int] = []
    length = 0
    header_read = False
    for index in range(0, len(pcm) - 1, 2):
        bits.append(pcm[index] & 1)
        if not header_read:
            if len(bits) < 64:
                continue
            if bytes(payload_from_bits(bits[:32])) != b"GUFO":
                return None
            length = struct.unpack(">I", bytes(payload_from_bits(bits[32:64])))[0]
            if length == 0 or length > (1 << 20):
                return None
            header_read = True
        if len(bits) >= 64 + length * 8:
            try:
                return bytes(payload_from_bits(bits[64 : 64 + length * 8])).decode("utf-8")
            except UnicodeDecodeError:
                return None
    return None


def synthesize_samples(text: str, seed: int) -> list[int]:
    raw = text.encode("utf-8")
    needed = 64 + len(raw) * 8
    seconds = min(10.0, max(0.6, needed / SAMPLE_RATE + 0.4))
    count = max(needed, int(seconds * SAMPLE_RATE))
    base = 150.0 + (seed % 90)
    phase1 = 0.0
    phase2 = 0.0
    step1 = 2.0 * math.pi * base / SAMPLE_RATE
    step2 = 2.0 * math.pi * (base * 2.02) / SAMPLE_RATE
    samples: list[int] = []
    for index in range(count):
        t = index / SAMPLE_RATE
        envelope = 0.16 + 0.20 * abs(math.sin(math.pi * t / 0.17 + (seed % 7)))
        value = (
            math.sin(phase1) * 0.55
            + math.sin(phase2) * 0.25
            + math.sin(phase1 * 0.5) * 0.12
        )
        phase1 += step1 * (1.0 + 0.03 * math.sin(2.0 * math.pi * 2.7 * t))
        phase2 += step2
        samples.append(int(max(-1.0, min(1.0, value * envelope)) * 32767))
    return embed_text(samples, text)


# ---------------------------------------------------------------------------
# PNG
# ---------------------------------------------------------------------------


def png_chunk(tag: bytes, data: bytes) -> bytes:
    return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)


def make_png(width: int, height: int, seed: int) -> bytes:
    red = seed & 0xFF
    green = (seed >> 8) & 0xFF
    blue = (seed >> 16) & 0xFF
    x_span = max(1, width - 1)
    y_span = max(1, height - 1)
    raw = bytearray()
    row = bytearray(width * 3)
    for y in range(height):
        row_green = (green + (y * 255) // y_span) & 0xFF
        for x in range(width):
            t = (x * 255) // x_span
            offset = x * 3
            row[offset] = (red + t) & 0xFF
            row[offset + 1] = (row_green + (t >> 1)) & 0xFF
            row[offset + 2] = (blue + 255 - t) & 0xFF
        raw.append(0)
        raw += row
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + png_chunk(b"IHDR", ihdr)
        + png_chunk(b"IDAT", zlib.compress(bytes(raw), 6))
        + png_chunk(b"IEND", b"")
    )


def image_dimensions(data: bytes) -> tuple[int, int] | None:
    if data.startswith(b"\x89PNG\r\n\x1a\n") and len(data) >= 24:
        width, height = struct.unpack_from(">II", data, 16)
        return int(width), int(height)
    if data.startswith(b"\xff\xd8"):
        position = 2
        while position + 9 < len(data):
            if data[position] != 0xFF:
                position += 1
                continue
            marker = data[position + 1]
            if marker in (0xD8, 0xD9) or 0xD0 <= marker <= 0xD7:
                position += 2
                continue
            size = struct.unpack_from(">H", data, position + 2)[0]
            if marker in (0xC0, 0xC1, 0xC2, 0xC3, 0xC5, 0xC6, 0xC7, 0xC9, 0xCA, 0xCB, 0xCD, 0xCE, 0xCF):
                height, width = struct.unpack_from(">HH", data, position + 5)
                return int(width), int(height)
            position += 2 + size
    return None


# ---------------------------------------------------------------------------
# multipart
# ---------------------------------------------------------------------------


def parse_multipart(content_type: str, body: bytes) -> dict[str, list[bytes]] | None:
    if "multipart/form-data" not in content_type.lower():
        return None
    match = re.search(r'boundary="?([^";]+)"?', content_type)
    if not match:
        return None
    boundary = b"--" + match.group(1).encode("latin-1")
    fields: dict[str, list[bytes]] = {}
    for segment in body.split(boundary)[1:]:
        if segment.startswith(b"--"):
            break
        if segment.startswith(b"\r\n"):
            segment = segment[2:]
        head, separator, content = segment.partition(b"\r\n\r\n")
        if not separator:
            continue
        if content.endswith(b"\r\n"):
            content = content[:-2]
        name_match = re.search(rb'name="([^"]*)"', head)
        if not name_match:
            continue
        name = name_match.group(1).decode("utf-8", "replace")
        fields.setdefault(name, []).append(content)
    return fields


def field_text(fields: dict[str, list[bytes]], name: str) -> str | None:
    values = fields.get(name)
    if not values:
        return None
    return values[0].decode("utf-8", "replace")

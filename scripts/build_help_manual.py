#!/usr/bin/env python3
"""从使用说明书生成桌面版与安卓版的内嵌帮助手册。

说明书（docs/使用说明书）是唯一内容源：本脚本按 site.json 的分区、分组与页面顺序
生成一份共享的中英文 Markdown，两端编译时直接嵌入正文与 docs/images 配图。

用法：
    python3 scripts/build_help_manual.py           # 生成
    python3 scripts/build_help_manual.py --check   # 只校验是否与说明书一致
"""

from __future__ import annotations

import json
import re
import posixpath
import sys
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent
MANUAL_DIR = REPO_ROOT / "docs" / "使用说明书"
SITE_CONFIG = MANUAL_DIR / "site.json"
IMAGES_DIR = REPO_ROOT / "docs" / "images"
HELP_DIR = REPO_ROOT / "crates" / "shared" / "help"

# 说明书页签 -> 帮助手册分区键。
BLOCK_KEYS = {
    "使用入门": "forms",
    "Get started": "forms",
    "工具": "tools",
    "Tools": "tools",
    "能力": "capabilities",
    "Capabilities": "capabilities",
    "互通": "interlink",
    "Interlink": "interlink",
    "堕落": "corrupt",
    "Corrupt": "corrupt",
}
LANGUAGES = (("zh-CN", "manual.zh.md"), ("en", "manual.en.md"))

FRONTMATTER = re.compile(r"\A---\n(.*?)\n---\n", re.S)
H1 = re.compile(r"\A\s*#\s+[^\n]*\n+")
IMAGE_TAG = re.compile(r'<img\s+[^>]*src="([^"]+)"[^>]*>')
ALT_ATTR = re.compile(r'alt="([^"]*)"')
FIGCAPTION = re.compile(r"<figcaption>(.*?)</figcaption>", re.S)
STRUCTURE_TAG = re.compile(r"^\s*</?(?:div|figure|span|p)(?:\s[^>]*)?>\s*$")
LINK = re.compile(r"\]\((/docs/[^)\s]+|[.\w/-]+\.md(?:#[^)\s]+)?)\)")
TAG = re.compile(r"<[^>]+>")
# 安卓版与桌面版共用同一套配图，正文的图片行原样保留。
BLANK_RUN = re.compile("\n" + chr(123) + "3," + chr(125))


def read_json(path: Path) -> dict[str, Any]:
    return json.loads(path.read_text(encoding="utf-8"))


def parse_frontmatter(text: str) -> tuple[dict[str, str], str]:
    match = FRONTMATTER.match(text)
    if not match:
        return {}, text
    meta: dict[str, str] = {}
    for line in match.group(1).splitlines():
        if ":" not in line:
            continue
        key, _, value = line.partition(":")
        meta[key.strip()] = value.strip()
    return meta, text[match.end():]


def topic_id(slug: str) -> str:
    return slug.replace("/", "-")


def escape_attr(value: str) -> str:
    return (
        value.replace("&", "&amp;")
        .replace("<", "&lt;")
        .replace(">", "&gt;")
        .replace('"', "&quot;")
    )


class Converter:
    """说明书 Markdown -> 帮助手册 Markdown。"""

    def __init__(self, language: str, slugs: dict[str, str], art: set[str]) -> None:
        self.language = language
        self.slugs = slugs
        self.art = art

    def target(self, href: str) -> str | None:
        """站内链接换算成帮助主题 id；站外与跨语言链接返回 None。"""
        path = href.split("#", 1)[0]
        if path.startswith("/docs/"):
            rel = path[len("/docs/"):].strip("/")
        else:
            rel = posixpath.normpath(posixpath.join(self.directory, path[:-3]))
        if not rel:
            return None
        parts = rel.split("/")
        if parts[0] != self.language:
            return None
        if rel in self.slugs:
            return self.slugs[rel]
        indexed = rel + "/index"
        if indexed in self.slugs:
            return self.slugs[indexed]
        return None

    def body(self, text: str) -> str:
        _, body = parse_frontmatter(text)
        # 主题名由工具条显示，正文不再重复一遍一级标题。
        body = H1.sub("", body).lstrip("\n")
        lines: list[str] = []
        for raw in body.splitlines():
            line = raw.rstrip()
            if STRUCTURE_TAG.match(line):
                continue
            line = self.figure(line)
            line = self.links(line)
            # 只清理图注中的 HTML。命令及路径里的 <目标>、<version> 是参数。
            lines.append(line)
        joined = BLANK_RUN.sub("\n\n", "\n".join(lines))
        return joined.strip()

    def figure(self, line: str) -> str:
        """截图与图注换成帮助手册能渲染的 Markdown。"""
        out: list[str] = []
        for src in IMAGE_TAG.findall(line):
            name = Path(src).name
            if not src.startswith("/docs/images/"):
                continue
            if not re.fullmatch(r"/docs/images/[a-z0-9_-]+\.png", src):
                raise ValueError(f"不支持的手册配图路径: {src}")
            self.art.add(name)
            match = ALT_ATTR.search(line)
            if not match or not match.group(1).strip():
                raise ValueError(f"手册配图缺少说明: {src}")
            alt = match.group(1)
            out.append("![" + alt + "](art/" + name + ")")
        caption = FIGCAPTION.search(line)
        if caption:
            text = re.sub(r"\s+", " ", TAG.sub("", caption.group(1))).strip()
            if text:
                out.append("*" + text + "*")
        if out:
            return "\n".join(out)
        return IMAGE_TAG.sub("", line)

    def links(self, line: str) -> str:
        def repl(match: re.Match[str]) -> str:
            ident = self.target(match.group(1))
            if ident:
                return "](topic:" + ident + ")"
            raise ValueError(f"{self.directory}: 找不到站内链接目标 {match.group(1)}")

        return LINK.sub(repl, line)


def headings(body: str, limit: int = 2) -> list[str]:
    found = [m.group(2).strip() for m in re.finditer(r"^(#{2,3})\s+(.+)$", body, re.M)]
    return found[:limit]


def build_manual(language: str, pages: list[dict[str, str]], art: set[str]) -> str:
    slugs = {page["slug"]: topic_id(page["slug"][len(language) + 1:]) for page in pages}
    converter = Converter(language, slugs, art)
    chunks: list[str] = [
        "<!-- help-manual: " + language + " -->",
        "<!-- 由 scripts/build_help_manual.py 从 docs/使用说明书 生成，请勿手工修改。 -->",
    ]
    for page in pages:
        source = MANUAL_DIR / (page["slug"] + ".md")
        converter.directory = posixpath.dirname(page["slug"])
        text = source.read_text(encoding="utf-8")
        meta, _ = parse_frontmatter(text)
        full_title = meta.get("title") or page["slug"]
        # 目录里显示短名：优先用页面的 nav_title；缺省时去掉与分组重名的前缀。
        title = meta.get("nav_title") or ""
        if not title:
            title = full_title
            group = page["group"]
            for prefix in (group, group + " "):
                if title != prefix and title.startswith(prefix):
                    title = title[len(prefix):].strip()
                    break
        body = converter.body(text)
        keywords = [full_title] + [h for h in headings(body) if h != title]
        header = (
            '<!-- topic id="' + slugs[page["slug"]] + '"'
            ' block="' + page["block"] + '"'
            ' title="' + escape_attr(title) + '"'
            ' group="' + escape_attr(page["group"]) + '"'
            ' keywords="' + escape_attr(",".join(keywords)) + '" -->'
        )
        chunks.append(header)
        chunks.append(body)
    return "\n\n".join(chunks) + "\n"


def collect_pages(config: dict[str, Any], language: str) -> list[dict[str, str]]:
    pages: list[dict[str, str]] = []
    for entry in config["navigation"]["languages"]:
        if entry["language"] != language:
            continue
        for tab in entry["tabs"]:
            block = BLOCK_KEYS.get(tab["tab"])
            if block is None:
                raise SystemExit("未知页签: " + str(tab["tab"]))
            for group in tab["groups"]:
                for slug in group["pages"]:
                    pages.append({"slug": slug, "block": block, "group": group["group"]})
    return pages


def image_registry(art: set[str]) -> str:
    """两端 include! 这一份清单；include_bytes! 相对于清单自身解析。"""
    lines = [
        "// 由 scripts/build_help_manual.py 生成，请勿手工修改。",
        "fn help_image(slug: &str) -> Option<&'static [u8]> {",
        "    Some(match slug {",
    ]
    for name in sorted(art):
        lines.append(f'        "{Path(name).stem}" => include_bytes!("../../../docs/images/{name}"),')
    return "\n".join(lines + ["        _ => return None,", "    })", "}", ""])


def main() -> int:
    check = "--check" in sys.argv
    config = read_json(SITE_CONFIG)
    art_needed: set[str] = set()
    outputs: dict[Path, str] = {}
    topic_order = None
    for language, filename in LANGUAGES:
        pages = collect_pages(config, language)
        order = [page["slug"].split("/", 1)[1] for page in pages]
        if topic_order is not None and topic_order != order:
            raise ValueError("中英文手册的主题和顺序应一致")
        topic_order = order
        sources = {p.relative_to(MANUAL_DIR).with_suffix("").as_posix()
                   for p in (MANUAL_DIR / language).rglob("*.md")}
        listed = {page["slug"] for page in pages}
        if listed != sources or len(listed) != len(pages):
            raise ValueError(f"{language} 导航重复或与文件不一致: {sorted(sources ^ listed)}")
        text = build_manual(language, pages, art_needed)
        outputs[HELP_DIR / filename] = text
    outputs[HELP_DIR / "images.rs"] = image_registry(art_needed)

    stale = [
        str(path.relative_to(REPO_ROOT))
        for path, content in outputs.items()
        if (path.read_text(encoding="utf-8") if path.exists() else "") != content
    ]
    missing_art = sorted(name for name in art_needed if not (IMAGES_DIR / name).is_file())
    if missing_art:
        raise SystemExit("帮助配图不存在: " + ", ".join(missing_art))

    if check:
        if stale or missing_art:
            print("帮助手册与说明书不一致: " + ", ".join(stale + missing_art))
            return 1
        print("帮助手册已与说明书同步")
        return 0

    for path, content in outputs.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")

    total = sum(content.count("<!-- topic ") for content in outputs.values())
    print(
        "帮助手册已生成: "
        + str(len(outputs))
        + " 个文件（含图片清单）, "
        + str(total)
        + " 个主题, "
        + str(len(art_needed))
        + " 张配图"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

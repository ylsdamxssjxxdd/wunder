"""Build the Windows NSIS installer natively on Windows or Linux."""

import argparse
import hashlib
import json
import math
import os
import re
import shutil
import struct
import subprocess
import sys
import zipfile
from datetime import datetime, timezone
from pathlib import Path


COMPONENT_ORDER = ("python", "node", "git", "bash", "rg", "ffmpeg", "7zip", "powershell", "browser")
TASK_NAMES = {"7zip": "sevenzip"}
ARCH_SETTINGS = {
    "win7-x86": {
        "machine": 0x014C,
        "machine_label": "i386",
        "metadata": "wunder-win7-supplement.json",
        "supplement_dir": "win7-ia32",
        "supplement_name": "wunder-supplement-win7-ia32-common.zip",
        "modern_windows": 0,
    },
    "win10-x64": {
        "machine": 0x8664,
        "machine_label": "x86-64",
        "metadata": "wunder-win10-supplement.json",
        "supplement_dir": "win10-x64",
        "supplement_name": "wunder-supplement-win10-x64-common.zip",
        "modern_windows": 1,
    },
}


def fail(message):
    raise RuntimeError(message)


def sha256_file(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(4 * 1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def read_app_version(path):
    try:
        payload = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        fail("could not read the app version from %s: %s" % (path, error))
    version = str(payload.get("version", "")).strip()
    if not version:
        fail("missing version in " + str(path))
    return version


def read_cargo_version(manifest):
    text = manifest.read_text(encoding="utf-8")
    match = re.search(r'(?m)^version\s*=\s*"([^"]+)"', text)
    if not match:
        fail("could not read a package version from " + str(manifest))
    return match.group(1)


def numeric_version(version):
    parts = [part for part in re.split(r"[^0-9]+", version) if part][:3]
    while len(parts) < 3:
        parts.append("0")
    return ".".join(str(int(part)) for part in parts) + ".0"


def pe_machine(path):
    with path.open("rb") as stream:
        if stream.read(2) != b"MZ":
            fail("not a PE image: " + str(path))
        stream.seek(0x3C)
        offset = struct.unpack("<I", stream.read(4))[0]
        stream.seek(offset)
        if stream.read(4) != b"PE\x00\x00":
            fail("missing PE signature: " + str(path))
        return struct.unpack("<H", stream.read(2))[0]


def task_name(component):
    return TASK_NAMES.get(component, component)


def section_name(name):
    return "SEC_" + re.sub(r"[^A-Za-z0-9_]", "_", name).upper()


def nsis_quote(value):
    text = str(value)
    if "\r" in text or "\n" in text:
        fail("NSIS values may not contain newlines")
    return '"' + text.replace("$", "$$").replace('"', '$\\"') + '"'


def supplement_info(source, metadata_name):
    sizes = dict((name, 0) for name in COMPONENT_ORDER)
    files = dict((name, 0) for name in COMPONENT_ORDER)
    unknown = set()
    metadata = None
    if source.is_dir():
        opt_root = source / "opt"
        if opt_root.is_dir():
            unknown = set(path.name for path in opt_root.iterdir()
                          if path.is_dir() and path.name not in COMPONENT_ORDER)
        for name in COMPONENT_ORDER:
            root = opt_root / name
            if not root.is_dir():
                continue
            for path in root.rglob("*"):
                if path.is_file():
                    files[name] += 1
                    sizes[name] += path.stat().st_size
        metadata_path = source / metadata_name
        if metadata_path.is_file():
            metadata = json.loads(metadata_path.read_text(encoding="utf-8"))
    else:
        with zipfile.ZipFile(str(source)) as stream:
            for entry in stream.infolist():
                name = entry.filename.replace("\\", "/")
                if name.startswith("/") or re.search(r"(^|/)\.\.(/|$)", name):
                    fail("supplement archive contains an unsafe path: " + name)
                parts = name.split("/")
                if len(parts) >= 3 and parts[0] == "opt":
                    if parts[1] not in sizes:
                        unknown.add(parts[1])
                        continue
                    if not name.endswith("/"):
                        files[parts[1]] += 1
                    sizes[parts[1]] += entry.file_size
                if name == metadata_name:
                    metadata = json.loads(stream.read(entry).decode("utf-8"))
    if unknown:
        fail("补充包含有安装器未声明的组件（会静默漏装）: " + ", ".join(sorted(unknown)))
    return sizes, files, metadata


def install_supplement_stage(archive, destination):
    digest = sha256_file(archive)
    marker = destination / ".wunder-pack.json"
    if marker.is_file() and (destination / "opt").is_dir():
        try:
            record = json.loads(marker.read_text(encoding="utf-8"))
        except ValueError:
            record = {}
        if record.get("sha256") == digest:
            print("[wunder-pack] reusing supplement stage: " + str(destination))
            return
    temporary = Path(str(destination) + ".tmp")
    if temporary.exists():
        shutil.rmtree(str(temporary))
    temporary.mkdir(parents=True)
    print("[wunder-pack] extracting supplement: " + archive.name)
    with zipfile.ZipFile(str(archive)) as stream:
        stream.extractall(str(temporary))
    (temporary / ".wunder-pack.json").write_text(json.dumps({
        "sha256": digest,
        "source": archive.name,
    }) + "\r\n", encoding="utf-8")
    if destination.exists():
        shutil.rmtree(str(destination))
    temporary.rename(destination)


def component_version(metadata, name):
    if not metadata:
        return ""
    entry = metadata.get(name) or {}
    return str(entry.get("version", ""))


def format_label(labels, name, version, size):
    template = labels.get(name) or name
    label = template.replace("{version}", version).replace("  ", " ").strip()
    return label + labels.get("approxSize", "").replace("{size}", str(int(math.ceil(size / 1048576.0))))


def windows_switch_cleanup():
    # Older installers have no architecture marker. GetBinaryTypeW inspects
    # the installed executable without running it (0 = x86, 6 = x64).
    lines = [
        '!if "${ModernWindows}" == "1"',
        '  StrCpy $2 0',
        '!else',
        '  StrCpy $2 6',
        '!endif',
    ]
    for relative in (
        r"bin\wunder-desktop.exe",
        r"bin\wunder-cli.exe",
        r"opt\python\python.exe",
        r"opt\node\node.exe",
    ):
        lines.extend([
            r"""  System::Call 'kernel32::GetBinaryTypeW(w "$INSTDIR\%s", *i .r1) i .r0'""" % relative,
            '  ${If} $0 != 0',
            '  ${AndIf} $1 == $2',
            '    Goto switch_windows_runtime',
            '  ${EndIf}',
        ])
    lines.extend(['  Goto keep_windows_runtime', 'switch_windows_runtime:'])
    binaries = (r"bin\wunder-desktop.exe", r"bin\wunder-cli.exe")
    for relative in (*binaries, r"opt\supplement.json", r"bin\wunder-install-components.txt"):
        lines.append(r'  Delete "$INSTDIR\%s"' % relative)
    for component in COMPONENT_ORDER:
        lines.append(r'  RMDir /r "$INSTDIR\opt\%s"' % component)
    # Ignore absent components, but stop if a locked file survived cleanup.
    for relative in (*binaries, *(r"opt\%s\*.*" % name for name in COMPONENT_ORDER)):
        lines.append(r'  IfFileExists "$INSTDIR\%s" switch_windows_busy 0' % relative)
    lines.extend([
        '  Goto keep_windows_runtime',
        'switch_windows_busy:',
        '  MessageBox MB_ICONSTOP|MB_OK "无法替换旧版运行环境。请关闭 wunder 及其工具进程后重试。" /SD IDOK',
        '  Abort',
        'keep_windows_runtime:',
        '  ClearErrors',
    ])
    return lines


def write_generated_files(stage_root, labels, core, supplement_root, version, available, sizes, metadata):
    names = ("desktop", "cli") + tuple(available)
    task_lines = []
    for name in names:
        task = task_name(name)
        section = "${%s}" % section_name(name)
        task_lines.extend([
            "  !insertmacro UnselectSection %s" % section,
            '  ${StrStr} $0 ",$TaskSpec," ",%s,"' % task,
            '  ${If} $0 != ""',
            "    !insertmacro SelectSection %s" % section,
            "  ${EndIf}",
        ])
    (stage_root / "tasks.generated.nsh").write_text(
        "\r\n".join(task_lines) + "\r\n", encoding="utf-8-sig")

    selected_lines = []
    for name in available:
        selected_lines.extend([
            "  SectionGetFlags ${%s} $0" % section_name(name),
            "  IntOp $0 $0 & ${SF_SELECTED}",
            "  ${If} $0 != 0",
            '    ${If} $SelectedComponents != ""',
            '      StrCpy $SelectedComponents "$SelectedComponents,"',
            "    ${EndIf}",
            '    StrCpy $SelectedComponents "$SelectedComponents%s"' % name,
            "  ${EndIf}",
        ])
    (stage_root / "selected-components.generated.nsh").write_text(
        "\r\n".join(selected_lines) + "\r\n", encoding="utf-8-sig")

    merge_lines = [
        '  StrCpy $R2 $UninstallComponents',
        '  ${Do}',
        '    StrCpy $R3 $R2 1 -1',
        '    ${If} $R3 == "$\\r"',
        '    ${OrIf} $R3 == "$\\n"',
        '      StrCpy $R2 $R2 -1',
        '    ${Else}',
        '      ${ExitDo}',
        '    ${EndIf}',
        '  ${Loop}',
        '  StrCpy $R0 ",$SelectedComponents,"',
        '  StrCpy $R1 ",$R2,"',
        '  StrCpy $R5 ""',
    ]
    for component in COMPONENT_ORDER + ("fonts",):
        merge_lines.extend([
            '  ${StrStr} $R3 $R1 ",%s,"' % component,
            '  ${If} $R3 != ""',
            '    ${StrStr} $R4 $R0 ",%s,"' % component,
            '    ${If} $R4 == ""',
            '      ${If} $R5 != ""',
            '        StrCpy $R5 "$R5,"',
            '      ${EndIf}',
            '      StrCpy $R5 "$R5%s"' % component,
            '    ${EndIf}',
            '  ${EndIf}',
        ])
    merge_lines.extend([
        '  ${If} $R5 != ""',
        '    ${If} $SelectedComponents != ""',
        '      StrCpy $SelectedComponents "$SelectedComponents,"',
        '    ${EndIf}',
        '    StrCpy $SelectedComponents "$SelectedComponents$R5"',
        '  ${EndIf}',
    ])
    (stage_root / "merge-components.generated.nsh").write_text(
        "\r\n".join(merge_lines) + "\r\n", encoding="utf-8-sig")

    component_labels = {}
    for name in ("desktop", "cli"):
        executable = "wunder-%s.exe" % name
        size = (core / executable).stat().st_size
        component_labels[name] = format_label(labels, name, version, size)
    for name in available:
        component_labels[name] = format_label(
            labels, name, component_version(metadata, name), sizes[name])

    page_items = [name for name in names]
    page_lines = [
        'Function ComponentsPageCreate',
        '  !insertmacro MUI_HEADER_TEXT "选择组件" "默认全部勾选，可用“全选 / 取消全选”一键切换，也可逐项调整。"',
        '  nsDialogs::Create 1018',
        '  Pop $0',
        '  ${If} $0 == error',
        '    Abort',
        '  ${EndIf}',
        '  ${NSD_CreateCheckbox} 0u 0u 100% 12u "全选 / 取消全选"',
        '  Pop $UiChkAll',
        '  ${NSD_OnClick} $UiChkAll ComponentsPageSelectAllClick',
    ]
    offset = 13
    for index, name in enumerate(page_items):
        page_lines.extend([
            '  ${NSD_CreateCheckbox} 0u %du 100%% 11u %s' % (offset, nsis_quote(component_labels[name])),
            '  Pop $UiChk%d' % index,
            '  ${NSD_OnClick} $UiChk%d ComponentsPageItemClick' % index,
            '  SectionGetFlags ${%s} $0' % section_name(name),
            '  IntOp $0 $0 & ${SF_SELECTED}',
            '  ${If} $0 != 0',
            '    ${NSD_Check} $UiChk%d' % index,
            '  ${EndIf}',
        ])
        offset += 11
    page_lines.extend([
        '  Call ComponentsPageSyncSelectAll',
        '  nsDialogs::Show',
        'FunctionEnd',
        '',
        'Function ComponentsPageSyncSelectAll',
        '  StrCpy $1 1',
    ])
    for index in range(len(page_items)):
        page_lines.extend([
            '  ${NSD_GetState} $UiChk%d $0' % index,
            '  ${If} $0 != ${BST_CHECKED}',
            '    StrCpy $1 0',
            '  ${EndIf}',
        ])
    page_lines.extend([
        '  ${If} $1 == 1',
        '    ${NSD_Check} $UiChkAll',
        '  ${Else}',
        '    ${NSD_Uncheck} $UiChkAll',
        '  ${EndIf}',
        'FunctionEnd',
        '',
        'Function ComponentsPageSelectAllClick',
        '  Pop $0',
        '  ${NSD_GetState} $UiChkAll $1',
        '  ${If} $1 == ${BST_CHECKED}',
    ])
    for index in range(len(page_items)):
        page_lines.append('    ${NSD_Check} $UiChk%d' % index)
    page_lines.append('  ${Else}')
    for index in range(len(page_items)):
        page_lines.append('    ${NSD_Uncheck} $UiChk%d' % index)
    page_lines.extend([
        '  ${EndIf}',
        '  Call ComponentsPageApplySelection',
        'FunctionEnd',
        '',
        'Function ComponentsPageItemClick',
        '  Pop $0',
        '  Call ComponentsPageSyncSelectAll',
        '  Call ComponentsPageApplySelection',
        'FunctionEnd',
        '',
        'Function ComponentsPageApplySelection',
    ])
    for index, name in enumerate(page_items):
        section = "${%s}" % section_name(name)
        page_lines.extend([
            '  ${NSD_GetState} $UiChk%d $0' % index,
            '  ${If} $0 == ${BST_CHECKED}',
            '    !insertmacro SelectSection %s' % section,
            '  ${Else}',
            '    !insertmacro UnselectSection %s' % section,
            '  ${EndIf}',
        ])
    page_lines.extend([
        'FunctionEnd',
        '',
        'Function ComponentsPageLeave',
        '  Call ComponentsPageApplySelection',
        'FunctionEnd',
    ])
    (stage_root / "components-page.generated.nsh").write_text(
        "\r\n".join(page_lines) + "\r\n", encoding="utf-8-sig")
    vars_lines = ['Var UiChkAll']
    vars_lines.extend('Var UiChk%d' % index for index in range(len(page_items)))
    (stage_root / "components-page-vars.generated.nsh").write_text(
        "\r\n".join(vars_lines) + "\r\n", encoding="utf-8-sig")

    uninstall_lines = ['  StrCpy $0 ",$UninstallComponents,"']
    for name in COMPONENT_ORDER + ("fonts",):
        uninstall_lines.extend([
            '  ${UnStrStr} $1 $0 ",%s,"' % name,
            '  ${If} $1 != ""',
            '    RMDir /r "$INSTDIR\\opt\\%s"' % name,
            "  ${EndIf}",
        ])
    (stage_root / "uninstall-components.generated.nsh").write_text(
        "\r\n".join(uninstall_lines) + "\r\n", encoding="utf-8-sig")

    lines = [
        'Section "-Prepare"',
        '  SetOutPath "$INSTDIR"',
        *windows_switch_cleanup(),
        '  Delete "$INSTDIR\\bin\\wunder.exe"',
        '  RMDir /r "$INSTDIR\\bin\\resources"',
        '  RMDir "$INSTDIR\\sessions"',
        '  RMDir /r "$INSTDIR\\opt\\remotion"',
    ]
    if available:
        lines.append('  CreateDirectory "$INSTDIR\\opt"')
    lines.extend([
        '  SetOutPath "$INSTDIR"',
        "  File %s" % nsis_quote(core / ".wunder-home"),
        "SectionEnd",
        "",
    ])
    for name in ("desktop", "cli"):
        executable = "wunder-%s.exe" % name
        label = component_labels[name]
        lines.extend([
            "Section %s %s" % (nsis_quote(label), section_name(name)),
            '  SetOutPath "$INSTDIR\\bin"',
            "  File %s" % nsis_quote(core / executable),
            '  CreateDirectory "$SMPROGRAMS\\心舰"',
        ])
        if name == "desktop":
            lines.extend([
                '  SetOutPath "$INSTDIR"',
                '  CreateShortCut "$DESKTOP\\wunder 桌面版.lnk" "$INSTDIR\\bin\\wunder-desktop.exe"',
                '  CreateShortCut "$SMPROGRAMS\\心舰\\wunder 桌面版.lnk" "$INSTDIR\\bin\\wunder-desktop.exe"',
            ])
        else:
            lines.extend([
                '  CreateDirectory "$INSTDIR\\workspace"',
                '  SetOutPath "$INSTDIR\\workspace"',
                '  CreateShortCut "$SMPROGRAMS\\心舰\\wunder 命令行.lnk" "$INSTDIR\\bin\\wunder-cli.exe"',
            ])
        lines.extend(["SectionEnd", ""])
    for name in available:
        task = task_name(name)
        if not re.match(r"^[A-Za-z_][A-Za-z0-9_]*$", task):
            fail("NSIS 任务名必须以字母或下划线开头，请为组件 %s 配置 TASK_NAMES" % name)
        label = component_labels[name]
        root = supplement_root / "opt" / name
        lines.extend([
            "Section %s %s" % (nsis_quote(label), section_name(name)),
            "  ClearErrors",
            '  RMDir /r "$INSTDIR\\opt\\%s"' % name,
            "  IfErrors 0 component_%s_files" % task,
            '    MessageBox MB_ICONSTOP|MB_OK "无法清空目录：$INSTDIR\\opt\\%s。请关闭正在使用该组件的程序后重试。" /SD IDOK' % name,
            "    Abort",
            "component_%s_files:" % task,
            '  SetOutPath "$INSTDIR\\opt\\%s"' % name,
            "  File /r %s" % nsis_quote(root / "*"),
            "SectionEnd",
            "",
        ])
    (stage_root / "payload.generated.nsi").write_text(
        "\r\n".join(lines) + "\r\n", encoding="utf-8-sig")


def get_offline_root(repo_root):
    offline_root = os.environ.get("WUNDER_OFFLINE_ROOT", "")
    if not offline_root and os.environ.get("WUNDER_BUILDER_ROOT"):
        offline_root = str(Path(os.environ["WUNDER_BUILDER_ROOT"]) / "offline")
    if not offline_root and os.name != "nt":
        profile = "kylin-arm" if os.uname().machine in ("aarch64", "arm64") else "kylin-x86"
        offline_root = str(repo_root.parent / "Rust-builder" / profile / "offline")
    return Path(offline_root) if offline_root else None


def find_cached_supplement(repo_root, arch_settings):
    offline_root = get_offline_root(repo_root)
    if offline_root is None:
        return None
    candidate = (offline_root / "supplement-prebuilt" / arch_settings["supplement_dir"]
                 / arch_settings["supplement_name"])
    return candidate if candidate.is_file() else None


def find_makensis(explicit, repo_root):
    candidates = []
    if explicit:
        candidates.append(explicit)
    if os.environ.get("WUNDER_MAKENSIS"):
        candidates.append(os.environ["WUNDER_MAKENSIS"])
    offline_root = get_offline_root(repo_root)
    if offline_root is not None:
        candidates.append(str(offline_root / "tools" / "nsis" / "makensis"))
    found = shutil.which("makensis")
    if found:
        candidates.append(found)
    if os.name == "nt":
        builder_root = Path(os.environ.get("WUNDER_WIN7_BUILDER_ROOT",
                         os.environ.get("WUNDER_BUILDER_ROOT", str(repo_root.parent / "Rust-builder" / "win7"))))
        candidates.append(str(builder_root / "offline" / "tools" / "nsis" / "Bin" / "makensis.exe"))
        for variable in ("ProgramFiles(x86)", "ProgramFiles"):
            if os.environ.get(variable):
                candidates.append(str(Path(os.environ[variable]) / "NSIS" / "makensis.exe"))
    for candidate in candidates:
        path = shutil.which(candidate) if not Path(candidate).is_file() else str(Path(candidate).resolve())
        if path:
            return path
    fail("makensis 不可用。请安装 NSIS 3，或用 --makensis / WUNDER_MAKENSIS 指定编译器。")


def makensis_version(executable):
    result = subprocess.run([executable, "-VERSION"], check=True, stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, text=True)
    return result.stdout.strip()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=sorted(ARCH_SETTINGS), default="win7-x86")
    parser.add_argument("--desktop", type=Path, required=True)
    parser.add_argument("--cli", type=Path, required=True)
    parser.add_argument("--supplement", type=Path)
    parser.add_argument("--output-dir", type=Path, required=True)
    parser.add_argument("--core-only", action="store_true")
    parser.add_argument("--compression", choices=("lzma", "zlib", "bzip2", "none"), default="lzma")
    parser.add_argument("--makensis", default="")
    parser.add_argument("--version", default="")
    parser.add_argument("--stage-dir", type=Path)
    args = parser.parse_args()

    repo_root = Path(__file__).resolve().parents[3]
    installer_root = repo_root / "packaging" / "windows" / "installer"
    arch_settings = ARCH_SETTINGS[args.arch]
    stage_root = args.stage_dir or repo_root / "temp_dir" / "installer" / args.arch
    stage_root = stage_root.resolve()
    output_dir = args.output_dir.resolve()
    stage_root.mkdir(parents=True, exist_ok=True)
    output_dir.mkdir(parents=True, exist_ok=True)

    version = args.version or read_app_version(repo_root / "config" / "app_version.json")
    if read_cargo_version(repo_root / "Cargo.toml") != version:
        fail("app_version.json 与 workspace 版本不一致，请运行 scripts/sync_app_version.py 后用同一修订重建产物")
    if read_cargo_version(repo_root / "crates/wunder-desktop/frontend" / "Cargo.toml") != version:
        fail("app_version.json 与 crates/wunder-desktop/frontend 版本不一致，请用同一修订重建产物")
    for path, label in ((args.desktop, "desktop"), (args.cli, "cli")):
        if not path.is_file():
            fail(label + " 输入缺失: " + str(path))
        if pe_machine(path) != arch_settings["machine"]:
            fail(label + " 必须是 %s PE: %s" % (arch_settings["machine_label"], path))

    core = stage_root / "core"
    if core.exists():
        shutil.rmtree(str(core))
    core.mkdir(parents=True)
    shutil.copy2(str(args.desktop), str(core / "wunder-desktop.exe"))
    shutil.copy2(str(args.cli), str(core / "wunder-cli.exe"))
    (core / ".wunder-home").write_text("portable\r\n", encoding="utf-8")

    available = []
    sizes = dict((name, 0) for name in COMPONENT_ORDER)
    files = dict((name, 0) for name in COMPONENT_ORDER)
    metadata = None
    supplement_root = None
    if not args.core_only and not args.supplement:
        args.supplement = find_cached_supplement(repo_root, arch_settings)
        if args.supplement:
            print("[wunder-pack] cached supplement: " + str(args.supplement))
    if not args.core_only:
        if not args.supplement:
            fail("缺少补充包；请传 --supplement、准备离线缓存，或使用 --core-only")
        if not args.supplement.exists():
            fail("补充包不存在: " + str(args.supplement))
        sizes, files, metadata = supplement_info(args.supplement, arch_settings["metadata"])
        available = [name for name in COMPONENT_ORDER if files[name] > 0]
        if not available:
            fail("补充包里没有 opt/<component> 文件: " + str(args.supplement))
        if args.supplement.is_dir():
            supplement_root = args.supplement.resolve()
        else:
            supplement_root = stage_root / "supplement"
            install_supplement_stage(args.supplement, supplement_root)
        if ((metadata or {}).get("7zip") or {}).get("bundled") and files["7zip"] == 0:
            fail("补充包元数据声明 7-Zip 已打包，但归档里缺少 opt/7zip/7z.exe: " + str(args.supplement))

    labels = json.loads((installer_root / "component-labels.json").read_text(encoding="utf-8"))
    write_generated_files(stage_root, labels, core, supplement_root, version, available, sizes, metadata)
    for name in ("wunder.nsi",):
        shutil.copy2(str(installer_root / name), str(stage_root / name))
    for name in ("eva01-head.ico", "wizard-banner.bmp"):
        shutil.copy2(str(repo_root / "images" / name), str(stage_root / name))

    output_base = "wunder-desktop-%s-%s-setup" % (version, args.arch)
    installer = output_dir / (output_base + ".exe")
    executable = find_makensis(args.makensis, repo_root)
    compiler_version = makensis_version(executable)
    option = "/" if os.name == "nt" else "-"
    arguments = [
        executable, option + "V3",
        option + "DAppVersion=" + version,
        option + "DVersionInfoVersion=" + numeric_version(version),
        option + "DOutputFile=" + str(installer),
        option + "DPackCompression=" + args.compression,
        option + "DModernWindows=%d" % arch_settings["modern_windows"],
        str(stage_root / "wunder.nsi"),
    ]
    print("[wunder-pack] makensis: %s (%s)" % (executable, compiler_version))
    print("[wunder-pack] components: " + (", ".join(available) if available else "core only"))
    result = subprocess.run(arguments)
    if result.returncode:
        fail("NSIS 编译失败（makensis 退出码 %d）" % result.returncode)
    if not installer.is_file():
        fail("安装包未产出: " + str(installer))

    installer_hash = sha256_file(installer)
    components = []
    for name in available:
        components.append({
            "name": name,
            "version": component_version(metadata, name),
            "bytes": sizes[name],
            "files": files[name],
            "defaultSelected": True,
        })
    inputs = []
    for path, role in ((args.desktop, "desktop"), (args.cli, "cli"), (args.supplement, "supplement")):
        if path is None:
            continue
        item = {
            "role": role,
            "file": path.name,
            "directory": path.is_dir(),
            "bytes": None if path.is_dir() else path.stat().st_size,
            "sha256": None if path.is_dir() else sha256_file(path),
        }
        inputs.append(item)
    manifest = {
        "product": "wunder",
        "version": version,
        "target": args.arch,
        "installer": {"file": installer.name, "bytes": installer.stat().st_size, "sha256": installer_hash},
        "compression": args.compression,
        "nsis": compiler_version,
        "builtAt": datetime.now(timezone.utc).isoformat(),
        "coreOnly": args.core_only,
        "components": components,
        "inputs": inputs,
    }
    (output_dir / (output_base + ".manifest.json")).write_text(
        json.dumps(manifest, ensure_ascii=False, indent=2) + "\r\n", encoding="utf-8")
    (output_dir / (output_base + ".exe.sha256")).write_text(
        installer_hash + "  " + installer.name + "\r\n", encoding="utf-8")
    print("[wunder-pack] installer: %s (%d bytes, sha256 %s)"
          % (installer.name, installer.stat().st_size, installer_hash))


if __name__ == "__main__":
    try:
        main()
    except RuntimeError as error:
        print("[wunder-pack] " + str(error), file=sys.stderr)
        sys.exit(2)

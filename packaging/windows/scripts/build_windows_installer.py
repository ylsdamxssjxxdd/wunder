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
COMPONENT_ENTRIES = {
    "python": "python.exe", "node": "node.exe", "git": "cmd/git.exe",
    "bash": "bin/bash.exe", "rg": "rg.exe", "ffmpeg": "bin/ffmpeg.exe",
    "7zip": "7z.exe", "powershell": "pwsh.exe", "browser": "chromium-1091/chrome-win/chrome.exe",
}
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


def component_identity(root, name):
    """Hash installed names and bytes, not ZIP order, timestamps or version labels."""
    paths = sorted(p.relative_to(root).as_posix() for p in root.rglob("*") if p.is_file())
    if not paths:
        fail("empty component: " + name)
    digest = hashlib.sha256()
    total_size = 0
    for relative in paths:
        if relative.lower() == ".wunder-install.sha256":
            fail("reserved installer marker in " + name)
        digest.update(relative.encode("utf-8") + b"\0")
        path = root / relative
        digest.update(bytes.fromhex(sha256_file(path)))
        total_size += path.stat().st_size
    entry = COMPONENT_ENTRIES[name]
    if entry not in paths:
        entry = paths[0]
    return digest.hexdigest(), entry, (root / entry).stat().st_size, total_size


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
    for relative in (*binaries, *(path + ".sha256" for path in binaries),
                     r"opt\supplement.json", r"bin\wunder-install-components.txt"):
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


def write_generated_files(stage_root, labels, core, supplement_root, version, available, sizes, metadata,
                          identities):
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
    page_names = {
        "desktop": "桌面版", "cli": "命令行", "python": "Python", "node": "Node.js",
        "git": "Git", "bash": "Bash", "rg": "ripgrep", "ffmpeg": "FFmpeg",
        "7zip": "7-Zip", "powershell": "PowerShell", "browser": "Supermium",
    }
    page_sizes = dict(
        (name, int(math.ceil(identities[name][3] / 1048576.0))) for name in names)
    page_lines = [
        'Function ComponentsPageCreate',
        '  !insertmacro MUI_HEADER_TEXT "选择要安装的内容" "升级会跳过未变化的组件；修复时请选中需要恢复的内容。"',
        '  nsDialogs::Create 1018',
        '  Pop $0',
        '  ${If} $0 == error',
        '    Abort',
        '  ${EndIf}',
        '  ${NSD_CreateCheckbox} 2% 0 43% 9% "全选组件"',
        '  Pop $UiChkAll',
        '  ${NSD_OnClick} $UiChkAll ComponentsPageSelectAllClick',
        '  ${NSD_CreateCheckbox} 53% 0 45% 9% "修复已选组件"',
        '  Pop $UiRepair',
        '  ${NSD_SetState} $UiRepair $Repair',
        '  ${NSD_CreateGroupBox} 2%% 11%% 96%% 20%% "wunder %s · 程序"' % version,
    ]
    for index, name in enumerate(page_items[:2]):
        x = 5 if index == 0 else 52
        size_x = x + 29
        page_lines.extend([
            '  ${NSD_CreateCheckbox} %d%% %d%% 25%% 8%% %s' % (
                x, 19, nsis_quote(page_names[name])),
            '  Pop $UiChk%d' % index,
            '  ${NSD_OnClick} $UiChk%d ComponentsPageItemClick' % index,
            '  ${NSD_CreateLabel} %d%% %d%% 17%% 8%% "约 %d MB"' % (
                size_x, 19, page_sizes[name]),
            '  Pop $UiSize%d' % index,
            '  SectionGetFlags ${%s} $0' % section_name(name),
            '  IntOp $0 $0 & ${SF_SELECTED}',
            '  ${If} $0 != 0',
            '    ${NSD_Check} $UiChk%d' % index,
            '  ${EndIf}',
        ])
    page_lines.append('  ${NSD_CreateGroupBox} 2% 33% 96% 49% "运行环境 · 按需选择"')
    for row, start in enumerate(range(0, len(available), 2)):
        for column, name in enumerate(available[start:start + 2]):
            index = 2 + start + column
            x = 5 if column == 0 else 52
            y = 38 + row * 9
            page_lines.extend([
                '  ${NSD_CreateCheckbox} %d%% %d%% 25%% 8%% %s' % (
                    x, y, nsis_quote(page_names[name])),
                '  Pop $UiChk%d' % index,
                '  ${NSD_OnClick} $UiChk%d ComponentsPageItemClick' % index,
                '  ${NSD_CreateLabel} %d%% %d%% 17%% 8%% "%d MB"' % (
                    x + 29, y, page_sizes[name]),
                '  Pop $UiSize%d' % index,
                '  SectionGetFlags ${%s} $0' % section_name(name),
                '  IntOp $0 $0 & ${SF_SELECTED}',
                '  ${If} $0 != 0',
                '    ${NSD_Check} $UiChk%d' % index,
                '  ${EndIf}',
            ])
    page_lines.extend([
        '  ${NSD_CreateLabel} 5% 84% 90% 7% ""',
        '  Pop $UiSummary',
        '  Call ComponentsPageUpdateSummary',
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
        '  Call ComponentsPageUpdateSummary',
        'FunctionEnd',
        '',
        'Function ComponentsPageItemClick',
        '  Pop $0',
        '  Call ComponentsPageSyncSelectAll',
        '  Call ComponentsPageApplySelection',
        '  Call ComponentsPageUpdateSummary',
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
        '  ${NSD_GetState} $UiRepair $Repair',
        '  Call ComponentsPageApplySelection',
        '  Call ComponentsPageUpdateSummary',
        'FunctionEnd',
    ])
    summary_lines = [
        'Function ComponentsPageUpdateSummary',
        '  StrCpy $UiSelectedCount 0',
        '  StrCpy $UiSelectedBytes 0',
    ]
    for index, name in enumerate(page_items):
        summary_lines.extend([
            '  ${NSD_GetState} $UiChk%d $0' % index,
            '  ${If} $0 == ${BST_CHECKED}',
            '    IntOp $UiSelectedCount $UiSelectedCount + 1',
            '    IntOp $UiSelectedBytes $UiSelectedBytes + %d' % identities[name][3],
            '  ${EndIf}',
        ])
    summary_lines.extend([
        '  IntOp $1 $UiSelectedBytes + 1048575',
        '  IntOp $1 $1 / 1048576',
        '  ${NSD_SetText} $UiSummary "已选 $UiSelectedCount 项 · 解压后约 $1 MB"',
        'FunctionEnd',
    ])
    page_lines.extend(["", *summary_lines])
    vars_lines = ['Var UiChkAll', 'Var UiSummary', 'Var UiSelectedCount', 'Var UiSelectedBytes']
    vars_lines.extend('Var UiSize%d' % index for index in range(len(page_items)))
    vars_lines.extend('Var UiChk%d' % index for index in range(len(page_items)))
    (stage_root / "components-page.generated.nsh").write_text(
        "\r\n".join(page_lines) + "\r\n", encoding="utf-8-sig")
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
        '  Call StartInstall',
        '  !insertmacro BeginStep prepare "准备安装目录"',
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
        '  Call FinishStep',
        "SectionEnd",
        "",
    ])
    for name in names:
        label = nsis_quote(component_labels[name])
        digest, entry, size, _ = identities[name]
        supplement = name in available
        base = "opt\\" + name if supplement else "bin"
        marker = ".wunder-install.sha256" if supplement else entry + ".sha256"
        probe = nsis_quote(entry.replace("/", "\\"))
        lines.extend([
            "Section %s %s" % (label, section_name(name)),
            "  !insertmacro BeginStep %s %s" % (name, label),
            '  StrCpy $Marker "$INSTDIR\\%s\\%s"' % (base, marker),
            '  StrCpy $Probe %s' % probe,
            '  StrCpy $Probe "$INSTDIR\\%s\\$Probe"' % base,
            '  StrCpy $ProbeBytes %d' % size,
            '  StrCpy $Digest "%s"' % digest,
            '  Call CheckComponent',
            '  ${If} $StepAction != "skipped"',
        ])
        if supplement:
            lines.extend([
                '    RMDir /r "$INSTDIR\\%s"' % base,
                '    ${If} ${Errors}',
                '      Call ComponentFailed',
                '    ${EndIf}',
                '    SetOutPath "$INSTDIR\\%s"' % base,
                '    File /r %s' % nsis_quote(supplement_root / "opt" / name / "*"),
            ])
        else:
            lines.extend([
                '    SetOutPath "$INSTDIR\\bin"',
                '    File %s' % nsis_quote(core / entry),
            ])
        lines.extend([
            '    Call CommitComponent',
            '  ${EndIf}',
            '  Call FinishStep',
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

    identities = {}
    for name in ("desktop", "cli"):
        path = core / ("wunder-%s.exe" % name)
        size = path.stat().st_size
        identities[name] = sha256_file(path), path.name, size, size
    for name in available:
        identities[name] = component_identity(supplement_root / "opt" / name, name)

    labels = json.loads((installer_root / "component-labels.json").read_text(encoding="utf-8"))
    write_generated_files(stage_root, labels, core, supplement_root, version, available, sizes, metadata,
                          identities)
    for name in ("wunder.nsi", "install-steps.nsh"):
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
            "sha256": identities[name][0],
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
            "sha256": identities[role][0] if role in identities else (
                None if path.is_dir() else sha256_file(path)),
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

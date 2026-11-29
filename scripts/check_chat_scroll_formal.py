#!/usr/bin/env python3
"""安卓版长对话跟随滚动的形式化复验（离线）。

用法（仓库根目录）：
    TLA2TOOLS=/path/tla2tools.jar JAVA=/usr/bin/java \
        python3 scripts/check_chat_scroll_formal.py            # 含反例图，约 5 分钟
    TLA2TOOLS=... JAVA=... python3 scripts/check_chat_scroll_formal.py --no-png
    TLA2TOOLS=... JAVA=... python3 scripts/check_chat_scroll_formal.py --keep

两段验证：
  * 逐条规则直接跑 TLC（快、结论明确）：修复前的 ScrollFollow.tla 必须在三条读者
    规则上报反例、TypeOK 与 NoBlankBelow 通过；最终实现的 ScrollFollowFixed.tla
    必须五条全空间通过。
  * 用 statechart 出图与反例路径（--cover --png），并检查 summary 里没有未引用的
    条件。图只是索引，结论以第一段为准。
任一偏差以非零码退出。TLC 状态、原始日志与完整报告都留在仓库外。
"""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

FILES = [
    "ScrollFollow.tla",
    "ScrollFollowFixed.tla",
    "ScrollFollow.cfg",
    "ScrollFollowFixed.cfg",
    "ScrollFollow.map.mjs",
]
RULES = ["TypeOK", "NoBlankBelow", "TailInSight", "ReaderPlaceHeld", "SwitchLandsOnMemory"]
EXPECTED = {
    "ScrollFollow": {
        "TypeOK": "holds",
        "NoBlankBelow": "holds",
        "TailInSight": "broken",
        "ReaderPlaceHeld": "broken",
        "SwitchLandsOnMemory": "broken",
    },
    "ScrollFollowFixed": {
        "TypeOK": "holds",
        "NoBlankBelow": "holds",
        "TailInSight": "holds",
        "ReaderPlaceHeld": "holds",
        "SwitchLandsOnMemory": "holds",
    },
}


def node_binary():
    """Prefer an explicit NODE: the Playwright driver node hangs the chart step."""
    return os.environ.get("NODE") or shutil.which("node") or "node"


def run_rule(scratch, java, jar, module, rule):
    cfg = scratch / f"{module}-{rule}.cfg"
    base = (scratch / f"{module}.cfg").read_text(encoding="utf-8").splitlines()
    kept = [line for line in base if not line.startswith("INVARIANT ")]
    kept.append(f"INVARIANT {rule}")
    cfg.write_text("\n".join(kept) + "\n", encoding="utf-8")
    result = subprocess.run(
        [java, "-XX:+UseParallelGC", "-cp", jar, "tlc2.TLC", "-workers", "4",
         "-metadir", str(scratch / f"states-{module}-{rule}"),
         "-config", str(cfg), str(scratch / f"{module}.tla")],
        capture_output=True, text=True,
    )
    output = result.stdout + result.stderr
    if "Exception" in output or "TLC threw" in output or "not completely specified" in output:
        raise SystemExit(f"TLC failed on {module}.{rule}:\n{output[-800:]}")
    if "No error has been found" in output:
        return "holds"
    if "is violated" in output:
        return "broken"
    raise SystemExit(f"TLC did not decide {module}.{rule}:\n{output[-800:]}")


def main():
    repository = Path(__file__).resolve().parents[1]
    source = repository / "docs" / "形式化证明" / "android-chat-scroll-follow" / "models"
    jar = os.environ.get("TLA2TOOLS")
    java = os.environ.get("JAVA") or shutil.which("java")
    if not jar or not Path(jar).is_file():
        raise SystemExit("set TLA2TOOLS to an existing tla2tools.jar (offline, no download)")
    if not java:
        raise SystemExit("set JAVA to a java binary")

    keep = "--keep" in sys.argv
    png = "--no-png" not in sys.argv
    scratch = Path(tempfile.mkdtemp(prefix="chat-scroll-formal-"))
    for name in FILES:
        shutil.copyfile(source / name, scratch / name)
    environment = dict(os.environ, TLA2TOOLS=jar, JAVA=java)

    for module, expected in EXPECTED.items():
        for rule, want in expected.items():
            got = run_rule(scratch, java, jar, module, rule)
            if got != want:
                raise SystemExit(f"{module} {rule}: expected {want}, got {got}")
            print(f"{module:18s} {rule:20s} {got}")

    command = [
        node_binary(),
        str(repository / "skills" / "statechart" / "scripts" / "statechart.mjs"),
        "from-spec",
        str(scratch / "ScrollFollow.tla"),
        "--fixed",
        str(scratch / "ScrollFollowFixed.tla"),
        "--expect-broken", "TailInSight",
        "--expect-broken", "ReaderPlaceHeld",
        "--expect-broken", "SwitchLandsOnMemory",
        "--title", "安卓版长对话跟随滚动",
        "--cover",
    ]
    if png:
        command.append("--png")
    out = scratch / "report"
    command += ["--out", str(out)]
    subprocess.run(command, env=environment, check=True)

    summary = json.loads((out / "summary.json").read_text(encoding="utf-8"))
    for model, uncited in summary.get("uncited", {}).items():
        if uncited:
            raise SystemExit("conditions without a code citation: " + model)
    print("model states: " + str(summary["modelStates"]))
    print("report: " + str(out))
    if keep:
        print("kept: " + str(scratch))
    else:
        shutil.rmtree(scratch, ignore_errors=True)


if __name__ == "__main__":
    main()

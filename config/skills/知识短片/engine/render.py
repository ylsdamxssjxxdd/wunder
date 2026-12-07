# -*- coding: utf-8 -*-
"""逐帧 seek → 截图 → 管道进 ffmpeg。画面是 t 的纯函数，所以可以只渲一段、只截几帧、乱序截。

  python render.py <工程>                       全片 → <工程>/renders/raw.mp4（无声）
  python render.py <工程> --jobs 4              全片，按镜头切段、最多 4 路并行渲再无损拼起来（长片用这个）
  python render.py <工程> --only 3              只重渲第 3 镜（也接受镜名 / 时间区间），只写分段、不重拼全片
  python render.py <工程> --only 3 7 --concat   渲完这几镜再拼一次（连着改几镜时最后拼一遍就够）
  python render.py <工程> --parts 0:12 12:30    不用 SHOTS 时手动指定分段边界
  python render.py <工程> --concat              把 renders/_parts/_part*.mp4 拼成 raw.mp4（默认保留分段）
  python render.py <工程> --clean-parts         拼接成功后删掉分段（默认保留，方便下次只重渲脏镜头）
  python render.py <工程> --web                 发布转码 → renders/web.mp4（1080p30、+faststart；打印体积/码率）
  python render.py <工程> --stills 2.5 8.5 21   只截几帧 → <工程>/review/s_0002.50.png
  python render.py <工程> --stills 8 --mark 船  截帧并画元素包围盒 → review/m_*.png
  python render.py <工程> --sheet 16            全片均匀取 16 帧拼一张 → review/sheet.jpg（开工后先看这个，再渲染）
  python render.py <工程> --sheet 3.5 9 21.5    指定时刻拼一张
  python render.py <工程> --sheet 16 --from renders/final.mp4  从成片抽帧拼图（看编码后 banding / 音画对齐）
  python render.py <工程> --motion 8.2 10.6     一段时间里均匀取 12 帧拼一张 → review/motion_8.2-10.6.jpg（看转场、看动作）
  python render.py <工程> --strip 8.2 9.2 24    连续帧条带 → review/strip_*.jpg（看运动顺不顺）
  python render.py <工程> --clip 0 12 [名字]    只渲一段 → renders/<名字或_clip>.mp4（成功写 .done）
  python render.py <工程> --clips 0:12 20:30    一次渲多段并自动拼 → renders/clips.mp4
  python render.py <工程> --preview 8.2 10.6    低码率预览片段 → renders/preview_*.mp4
  python render.py <工程> --events              导出音效事件表 → audio/events.json（逐帧跑代码、不出像素、带进度）
  python render.py <工程> --det [样本数]        确定性自检：失败报差异区域、元素名、可疑全局写入
  python render.py <工程> --lint                静态+运行时自检：END/FPS、字体、音效、meta、分镜表、Math.random 等
  python render.py <工程> --storyboard          核对 storyboard.md 的时间列与 film.js 的 SHOTS 是否逐镜对得上
  python render.py <工程> --check-safe [间隔]   安全区检查：包围盒 + 像素（隐藏字幕后看 y>840；忽略辉光/柔边）
  python render.py <工程> --check-band [间隔]   只做像素检查；手写 ctx 也查，--band-strict 连辉光一起查
  python render.py <工程> --overlap [间隔]      遮挡检查：按实际相交面积报告，可用 fr.mark(..., {allow:'名字'}) 放行
                                               检查类命令都支持 --fast：间隔翻倍、帧数减半，先粗查再精查
  python render.py --diff A.mp4 B.mp4           两版逐帧差分 → A_diff.jpg + 时刻表
  python render.py --help                       打印这份用法就退出（不读工程、不渲染）
  python render.py <工程> --resume              兼容旧命令：续渲本来就是默认行为，加不加一样
  python render.py <工程> --keep-parts          兼容旧命令：分段默认保留，加不加一样
  python render.py <工程> --serve               起本地预览 http://127.0.0.1:8765/?play；?t=41 冻结在 41 秒
                                                （8765 被占用时自动换端口；页面出错会显示错误层）

工程目录里只需要 index.html + film.js。引擎（vk.js、vk-kit.js）留在本文件所在目录，
中文优先用 engine/fonts 里的思源宋体/黑体，缺失时退到系统字体（Windows 宋体/雅黑，
Linux 与安卓文泉驿/Noto）或 /usr/share/fonts/wunder（云端）；要固定字形就放 engine/fonts，
开发环境可跑 get_fonts.py 下载。字体都由内置小服务器挂到 /engine/ 下，
不用往每个工程里拷字体，也没有 file:// 的跨目录字体限制。

镜头表：film.js 里 VK.film({ shots: [{ no, name, from, to }, …] }) 声明后，--jobs 按镜头切段、
--storyboard 用同一张表核对；分镜之间的空档会自动补成「空档」段，保证拼接总时长不变。
安全区/遮挡/包围盒依赖 vk.js 的 recordFrame：给装置用 fr.mark('船', () => { … }) 命名，
字幕由 K.subs 自动标成「字幕」。像素检查会临时隐藏字幕，把「实心内容帧」与「底 + look.under + 后期」
的纯背景帧相减：背景两边都有，不算越界；实心帧跳过 bloom、fr.glow/spark/comet/flash 和柔边，
辉光漫进字幕带不算越界，手写 ctx 画的东西仍会被查出来。fr.g({clip}) 的包围盒按裁剪后的可见范围算。
flat（B 寓言）整幅场景都在前景层，默认跳过像素检查，包围盒只查 fr.mark 命名的装置。
"""
import errno, hashlib, http.server, io, json, math, os, random, re, subprocess, sys, tempfile, threading, time
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path

ENGINE = Path(__file__).resolve().parent
REQUIRED_FONTS = [
    "NotoSerifSC-VF.ttf", "NotoSansSC-VF.ttf",
    "CormorantGaramond.ttf", "CormorantGaramond-Italic.ttf",
    "Lora.ttf", "Lora-Italic.ttf", "JetBrainsMono.ttf", "CourierPrime-Regular.ttf",
]
SAFE_Y = 840
KNOWN_SFX = {"tick", "soft", "chord", "bloom", "rise", "thud", "tock", "stamp", "shimmer", "hush"}
SUB_RE = re.compile(r"字幕|sub(?:title)?|caption", re.I)

_RENDER_LOCK_HANDLE = None
LOCK_NO_KERNEL = {getattr(errno, name) for name in ("ENOLCK", "EOPNOTSUPP", "ENOTSUP", "EINVAL") if hasattr(errno, name)}

def _lock_kernel(handle):
    """对锁文件加内核锁（进程一死由系统释放，不会留下“假占用”）。"""
    if os.name == "nt":
        import msvcrt
        handle.seek(0)
        msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
    else:
        import fcntl
        fcntl.flock(handle.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)

def _lock_owner(lock_path):
    """锁文件里记的主人：{pid, started, cmd}；旧版留下的空文件读出来是 {}。"""
    try:
        data = json.loads(lock_path.read_text(encoding="utf-8") or "{}")
    except (OSError, json.JSONDecodeError, ValueError):
        return {}
    return data if isinstance(data, dict) else {}

def _flock_holder(lock_path):
    """锁里没写主人时问内核：F_GETLK 会告诉我拿着这把锁的 PID。取不到就返回 None。"""
    if os.name == "nt":
        return None
    try:
        import fcntl, struct
        with open(lock_path, "a+b") as f:
            req = struct.pack("hhqqi", fcntl.F_WRLCK, 0, 0, 0, 0)
            res = fcntl.fcntl(f.fileno(), fcntl.F_GETLK, req)
            kind, _, _, _, pid = struct.unpack("hhqqi", res)
            return None if kind == fcntl.F_UNLCK else int(pid) or None
    except Exception:
        return None

def _pid_alive(pid):
    try:
        pid = int(pid)
    except (TypeError, ValueError):
        return False
    if pid <= 0:
        return False
    try:
        if os.name == "nt":
            import ctypes
            k32 = ctypes.windll.kernel32
            handle = k32.OpenProcess(0x1000, False, pid)      # PROCESS_QUERY_LIMITED_INFORMATION
            if not handle:
                return False
            code = ctypes.c_ulong()
            ok = k32.GetExitCodeProcess(handle, ctypes.byref(code))
            k32.CloseHandle(handle)
            return bool(ok) and code.value == 259             # STILL_ACTIVE
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    except Exception:
        return True          # 查不清就当它活着：宁可让用户确认，也不两个进程抢同一段
    return True

def _claim_lock(handle):
    payload = {"pid": os.getpid(), "started": time.strftime("%Y-%m-%d %H:%M:%S"), "cmd": " ".join(sys.argv)[:200]}
    try:
        handle.seek(0)
        handle.truncate()
        handle.write(json.dumps(payload, ensure_ascii=False).encode("utf-8"))
        handle.flush()
    except OSError:
        pass

def ensure_render_lock(proj):
    """同一工程同时只允许一个进程使用浏览器/写 renders/（渲染和检查都算）。

    锁文件里写着 PID 与启动时间，进程一死内核锁自动释放；如果文件是上次被 kill
    留下的（旧版空文件、或文件系统不支持内核锁），查一下 PID/内核锁的主人，
    人已经不在就直接接管 —— 不用再手工 rm renders/.render.lock。
    并行渲染的子进程通过环境变量识别父进程已持锁，不再重复加锁。"""
    global _RENDER_LOCK_HANDLE
    if _RENDER_LOCK_HANDLE is not None or os.environ.get("WUNDER_RENDER_LOCK") == "held":
        return
    lock_path = Path(proj) / "renders/.render.lock"
    lock_path.parent.mkdir(parents=True, exist_ok=True)
    for attempt in range(3):
        handle = open(lock_path, "a+b")
        try:
            _lock_kernel(handle)
        except OSError as error:
            handle.close()
            if getattr(error, "errno", None) in LOCK_NO_KERNEL:      # 网络盘/容器里没有 flock：退化成看 PID
                handle = open(lock_path, "a+b")
                owner = _lock_owner(lock_path)
                pid = owner.get("pid")
                if pid and _pid_alive(pid):
                    handle.close()
                    sys.exit(f"另一个渲染/检查进程（PID {pid}，{owner.get('started', '时间未知')} 启动）"
                             "正在使用这个工程（renders/.render.lock）。等它结束再试。")
                _claim_lock(handle)
                _RENDER_LOCK_HANDLE = handle
                os.environ["WUNDER_RENDER_LOCK"] = "held"
                return
            owner = _lock_owner(lock_path)
            pid = owner.get("pid") or _flock_holder(lock_path)
            if pid and _pid_alive(pid):
                sys.exit(f"另一个渲染/检查进程（PID {pid}，{owner.get('started', '时间未知')} 启动）"
                         "正在使用这个工程（renders/.render.lock）。等它结束再试；"
                         "不要和它同时写同一段。")
            if pid:
                print(f"  锁文件的主人（PID {pid}）已经不在了，接管 renders/.render.lock", flush=True)
            elif attempt == 0:
                print("  锁文件没有主人（像是上次被强制中断留下的），重试接管", flush=True)
            time.sleep(.3)
            continue
        _claim_lock(handle)
        _RENDER_LOCK_HANDLE = handle
        os.environ["WUNDER_RENDER_LOCK"] = "held"
        return
    sys.exit(f"renders/.render.lock 一直被占用，但查不到活着的进程。确认没有渲染在跑后删掉它：\n  rm \"{lock_path}\"")

def temp_output(out):
    """先写隐藏临时文件再原子改名：产物路径上永远不会出现半个 mp4。
    扩展名必须留在最后（ffmpeg 靠后缀推断封装格式），不能写成 name.tmp-pid。"""
    out = Path(out)
    suffix = "".join(out.suffixes)
    stem = out.name[: -len(suffix)] if suffix else out.name
    return out.with_name(f".{stem}.tmp-{os.getpid()}{suffix}")

def ffmpeg_bin():
    return os.environ.get("WUNDER_FFMPEG_BIN", "").strip() or "ffmpeg"

def ffprobe_bin():
    # 补充包只带 ffmpeg、不带 ffprobe；有就用，没有就退回 ffmpeg -i 解析。
    return os.environ.get("WUNDER_FFPROBE_BIN", "").strip() or "ffprobe"

def ffmpeg_run(args, what):
    """跑 ffmpeg 并按 UTF-8 解 stderr：Windows 中文控制台默认 GBK，直接 text=True 会炸。"""
    try:
        r = subprocess.run([ffmpeg_bin()] + args, capture_output=True,
                           encoding="utf-8", errors="replace")
    except FileNotFoundError:
        sys.exit(f"找不到 ffmpeg（{ffmpeg_bin()}）：请确认补充包已安装，或把 ffmpeg 放进 PATH")
    if r.returncode != 0:
        detail = (r.stderr or "").strip() or "ffmpeg 没有输出错误信息"
        sys.exit(f"{what}失败（退出码 {r.returncode}）：\n{detail}")
    return r

def font_dirs():
    """字体查找顺序：本地 engine/fonts → opt/fonts（手工放入时）→ 系统字体目录。"""
    dirs = [ENGINE / "fonts"]
    home = os.environ.get("WUNDER_HOME", "").strip()
    if home:
        dirs.append(Path(home) / "opt/fonts/video")
        dirs.append(Path(home) / "opt/fonts/common")
    exe = Path(sys.executable).resolve()
    for parent in exe.parents:
        if parent.name == "opt":
            dirs.append(parent.parent / "opt/fonts/video")
            dirs.append(parent.parent / "opt/fonts/common")
            break
    if len(ENGINE.parents) > 3:
        dirs.append(ENGINE.parents[3] / "config/fonts/video")
        dirs.append(ENGINE.parents[3] / "config/fonts/common")
        dirs.append(ENGINE.parents[3] / "config/fonts")
    dirs.append(Path("/usr/share/fonts/wunder/video"))
    dirs.append(Path("/usr/share/fonts/wunder/common"))
    dirs.append(Path("/usr/share/fonts/wunder"))
    out, seen = [], set()
    for d in dirs:
        try:
            d = d.resolve()
        except OSError:
            pass
        if d not in seen:
            seen.add(d); out.append(d)
    return out

def font_file(name):
    for d in font_dirs():
        p = d / name
        if p.is_file():
            return p
    return None

def warn_missing_fonts():
    missing = [n for n in REQUIRED_FONTS if not font_file(n)]
    if missing:
        print("提示：缺少视频字体：" + "、".join(missing) +
              "\n  可把字体放进 engine/fonts，或运行 python engine/get_fonts.py 下载", file=sys.stderr)

def apply_fontconfig_env():
    """手工放了 opt/fonts 字体时，让 Chrome 通过该 fontconfig 看到宋体/雅黑。"""
    if os.environ.get("FONTCONFIG_FILE"):
        return
    home = os.environ.get("WUNDER_HOME", "").strip()
    if not home:
        return
    conf = Path(home) / "opt/fonts/fonts.conf"
    if conf.is_file():
        os.environ["FONTCONFIG_FILE"] = str(conf)

def playwright_chromium():
    """Playwright 自带的 Chromium（云端镜像/补充包），兼容 chrome-linux64 新布局。"""
    exe_dir = Path(sys.executable).resolve().parent
    bases = [exe_dir / "ms-playwright", exe_dir.parent / "ms-playwright",
             exe_dir.parent.parent / "ms-playwright",
             Path(sys.prefix) / "ms-playwright", Path(sys.prefix).parent / "ms-playwright",
             Path("/opt/ms-playwright")]
    env = os.environ.get("PLAYWRIGHT_BROWSERS_PATH", "").strip()
    if env and env != "0":
        bases.insert(0, Path(env))
    home = os.environ.get("HOME", "").strip()
    if home:
        bases.append(Path(home) / ".cache/ms-playwright")
    patterns = ("chrome-linux64/chrome", "chrome-linux-arm64/chrome", "chrome-linux/chrome",
                "chrome-win64/chrome.exe", "chrome-win/chrome.exe",
                "chrome-mac*/Chromium.app/Contents/MacOS/Chromium")
    for base in bases:
        if not base.is_dir():
            continue
        for pattern in patterns:
            found = [p for p in base.glob(f"chromium-*/{pattern}") if p.is_file()]
            if found:
                def revision(path):
                    m = re.search(r"chromium-(\d+)", str(path))
                    return int(m.group(1)) if m else 0
                return max(found, key=revision)
    return None

def chrome_executable():
    """优先用运行时发布的浏览器（补充包或系统 Edge/Chrome）；其次用 Playwright 自带 Chromium。"""
    env = os.environ.get("WUNDER_CHROME_PATH", "").strip() or os.environ.get("WUNDER_BROWSER_BIN", "").strip()
    if env and Path(env).is_file():
        return Path(env)
    roots = []
    home = os.environ.get("WUNDER_HOME", "").strip()
    if home:
        roots.append(Path(home))
    exe = Path(sys.executable).resolve()
    for parent in exe.parents:
        if parent.name == "opt":
            roots.append(parent.parent)
            break
    rels = [
        "opt/browser/chrome-linux64/chrome", "opt/browser/chrome-linux-arm64/chrome",
        "opt/browser/chrome-linux/chrome",
        "opt/browser/chrome-win64/chrome.exe", "opt/browser/chrome-win/chrome.exe",
        "opt/browser/chrome.exe",
        "opt/browser/chrome-mac/Chromium.app/Contents/MacOS/Chromium",
    ]
    for root in roots:
        for rel in rels:
            p = root / rel
            if p.is_file():
                return p
    # 安卓 proot 的浏览器包固定在 rootfs 的 /opt/browser。
    for abs_path in (Path("/opt/browser/chrome-linux64/chrome"),
                     Path("/opt/browser/chrome-linux-arm64/chrome"),
                     Path("/opt/browser/chrome-linux/chrome"), Path("/opt/browser/chrome")):
        if abs_path.is_file():
            return abs_path
    return playwright_chromium()

class Handler(http.server.SimpleHTTPRequestHandler):
    proj = None
    def translate_path(self, path):
        p = path.split("?", 1)[0].split("#", 1)[0]
        if p.startswith("/engine/fonts/"):
            f = font_file(p[len("/engine/fonts/"):])
            if f: return str(f)
        if p.startswith("/engine/"): return str(ENGINE / p[len("/engine/"):])
        return str(self.proj / p.lstrip("/")) if p != "/" else str(self.proj / "index.html")
    def do_GET(self):
        if self.path.startswith("/favicon"): self.send_response(204); self.end_headers(); return
        super().do_GET()
    def end_headers(self):
        self.send_header("Cache-Control", "no-store"); super().end_headers()
    def log_message(self, *a): pass

def serve(proj, port=0):
    h = type("H", (Handler,), {"proj": proj})
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", port), h)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv, f"http://127.0.0.1:{srv.server_address[1]}/"

def open_page(p, url):
    # 关掉 LCD 次像素抗锯齿（跳着 seek 字边不抖）；每帧等合成器跑完再截；固定 sRGB
    args = ["--disable-lcd-text", "--run-all-compositor-stages-before-draw", "--force-color-profile=srgb"]
    exe = chrome_executable()
    # 安卓 proot 内的浏览器包与常见容器一样没有可用的沙箱，必须显式关掉。
    if exe and str(exe).startswith("/opt/browser/"):
        args += ["--no-sandbox", "--no-zygote", "--disable-dev-shm-usage", "--disable-gpu"]
    if exe:
        try:
            b = p.chromium.launch(executable_path=str(exe), args=args)
        except Exception as e:
            print(f"[chrome] 内置浏览器启动失败（{exe}）：{e}", file=sys.stderr)
            b = None
    else:
        b = None
    if b is None:
        try:
            b = p.chromium.launch(args=args)
        except Exception as e:
            print(f"[chrome] Playwright 自带 Chromium 启动失败：{e}", file=sys.stderr)
            b = p.chromium.launch(channel="chrome", args=args)
    pg = b.new_page(viewport={"width": 1920, "height": 1080}, device_scale_factor=1)
    pg.on("console", lambda m: m.type in ("error", "warning") and print("[page]", m.text))
    pg.on("pageerror", lambda e: print("[pageerror]", e))
    pg.goto(url)
    try:
        pg.wait_for_function("window.READY === true || !!window.__vkError", timeout=180000)
    except Exception as error:
        b.close()
        sys.exit(f"页面 180 秒内没有 READY：{error}\n"
                 "  先看 --serve 的页面错误层；字体缺失可运行 python engine/get_fonts.py。")
    error = pg.evaluate("window.__vkError || null")
    if error:
        b.close()
        sys.exit("页面代码出错：\n" + str(error))
    pg.evaluate("() => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))")
    return b, pg

def frame_error(pg):
    try: return pg.evaluate("window.__vkError || null")
    except Exception: return None

def raise_if_error(pg, where=""):
    error = frame_error(pg)
    if error:
        sys.exit(("画面代码出错" + (f"（{where}）" if where else "") + "：\n") + str(error))

def shot(pg, t):
    pg.evaluate(f"seek({t})")
    raise_if_error(pg, f"t={t:g}s")
    return pg.screenshot(type="png")

def with_page(proj, fn):
    from playwright.sync_api import sync_playwright
    ensure_render_lock(proj)   # 检查类命令也占锁，避免两个进程抢 CPU 互相拖慢
    srv, url = serve(proj)
    p = sync_playwright().start()
    b = pg = None
    try:
        b, pg = open_page(p, url)
        return fn(pg)
    finally:
        # Playwright 的 sync 对象绑定创建它的线程，收尾必须留在主线程做；
        # 丢到子线程会 greenlet 报错，浏览器反而关不掉。
        # 收尾本身万一卡住，看门狗直接结束进程——这时输出已经完整。
        pending = sys.exc_info()[1]
        code = 0
        if isinstance(pending, SystemExit):
            code = 1 if isinstance(pending.code, str) else (pending.code or 0)
        elif pending is not None:
            code = 1
        done = threading.Event()
        def watchdog():
            if done.wait(8.0): return
            if isinstance(pending, SystemExit) and isinstance(pending.code, str):
                print(pending.code, file=sys.stderr, flush=True)
            _hard_exit(code)
        threading.Thread(target=watchdog, daemon=True).start()
        for step in (lambda: pg is not None and pg.close(),
                     lambda: b is not None and b.close(), p.stop):
            try: step()
            except Exception: pass
        done.set()
        try: srv.shutdown()
        except Exception: pass
        try: srv.server_close()
        except Exception: pass

# ---------- 命令行 ----------
def flag_args(a, name):
    """取 --flag 后面直到下一个 --flag 的值；同时接受 --flag=value 写法。"""
    out = []
    for i, token in enumerate(a):
        if token.startswith(name + "="):
            return [token.split("=", 1)[1]]
        if token == name:
            i += 1
            while i < len(a) and not a[i].startswith("--"):
                out.append(a[i]); i += 1
            break
    return out

def flag_value(a, name, default=None):
    vals = flag_args(a, name)
    return vals[0] if vals else default

def as_float(text, label):
    try: return float(text)
    except (TypeError, ValueError): sys.exit(f"{label} 需要数字，收到：{text!r}")

def as_int(text, label, default):
    if text is None: return default
    try: return int(float(text))
    except (TypeError, ValueError): sys.exit(f"{label} 需要整数，收到：{text!r}")

# ---------- 用法自检：--help 一定有回应，打错的开关不许静默开渲 ----------
LONG_FLAG_RE = re.compile(r'"(--[A-Za-z][A-Za-z0-9-]*)"')
HELP_TOKENS = {"-h", "--help", "help"}
# 旧版命令里的写法，现在等于默认行为：照收，不报错，也不再偷偷改渲染范围。
COMPAT_FLAGS = {"--resume", "--keep-parts"}

def source_flags(path=None):
    """本文件里作为开关出现过的 "--名字" 字面量。

    新增开关只要写进代码就被认可，不用另维护一份白名单；单横线的 ffmpeg 参数不算开关。
    """
    try:
        text = Path(path or __file__).read_text(encoding="utf-8")
    except OSError:
        return set()
    return set(LONG_FLAG_RE.findall(text))

def flag_tokens(argv):
    """命令行里真正像开关的 token（--名字 / -字母）；负数和普通取值不算。"""
    out = []
    for tok in argv:
        if not isinstance(tok, str) or not tok.startswith("-"): continue
        if re.fullmatch(r"-\d+(?:\.\d+)?", tok): continue
        out.append(tok.split("=", 1)[0])
    return out

def print_help(code=0, doc=None):
    """打印用法：--help / 不带参数时走 stdout 并退 0；用法出错时走 stderr 并退非零。

    doc 用调用方自己的 __doc__——audio.py、new_film.py 共用这套自检，不能打出 render.py 的用法。
    """
    print(((doc if doc is not None else __doc__) or "").strip(), file=sys.stdout if code == 0 else sys.stderr)
    sys.exit(code)

def reject_flags(argv, requires=None, known=(), scan=True):
    """不认识的开关、少了下文的开关一律报错退出，绝不落到「渲整片」的默认分支。

    `--help`、手滑打错的开关以前都被静默忽略，然后从头渲整片。
    """
    import difflib
    allowed = set(known) | (source_flags() if scan else set()) | HELP_TOKENS
    given = flag_tokens(argv)
    problems = []
    for tok in dict.fromkeys(given):
        if tok in allowed: continue
        near = difflib.get_close_matches(tok, sorted(allowed), n=2, cutoff=0.6)
        problems.append(f"  {tok} 不是可用开关" + (f"，是不是 {' 或 '.join(near)}？" if near else ""))
    for flag, hosts in (requires or {}).items():
        if flag in given and not hosts & set(given):
            problems.append(f"  {flag} 要跟 {' 或 '.join(sorted(hosts))} 一起用")
    if problems:
        print("参数有误，没有开始渲染：", *problems, sep="\n", file=sys.stderr)
        print(f"\n用 python {Path(sys.argv[0]).name} --help 看全部命令", file=sys.stderr)
        sys.exit(2)

# 只有配着主命令才有意义的开关：单独出现说明用户想干别的，别顺手把整片渲一遍。
USAGE_REQUIRES = {
    "--mark": {"--stills"},
    "--from": {"--sheet"},
    "--samples": {"--diff"},
    "--out": {"--diff", "--clips"},
    "--safe-y": {"--check-safe", "--check-band"},
    "--band-diff": {"--check-safe", "--check-band"},
    "--band-ratio": {"--check-safe", "--check-band"},
    "--band-strict": {"--check-safe", "--check-band"},
    "--fast": {"--check-safe", "--check-band", "--overlap"},
    "--kb": {"--web"},
    "--force": {"--concat"},
}

# ---------- 进度与视频信息 ----------
class Progress:
    def __init__(self, total, label="render", interval=None):
        self.total = max(1, int(total)); self.n = 0; self.t0 = time.time(); self.last = 0.0
        self.label = label; self.tty = sys.stdout.isatty()
        # interval：非 tty 下多少秒最多打一行。检查/事件扫描用 1–2 秒，长任务也能看见还在动。
        self.interval = interval
    def step(self, n):
        self.n = n
        now = time.time()
        gap = self.interval if self.interval is not None else (0.25 if self.tty else 10.0)
        if n < self.total and now - self.last < gap:
            return
        self.last = now
        elapsed = now - self.t0
        rate = n / elapsed if elapsed > 0 else 0
        eta = (self.total - n) / rate if rate > 0 else 0
        msg = f"  {self.label} {n}/{self.total} ({n * 100.0 / self.total:5.1f}%)  已用 {elapsed:.0f}s  剩余 ~{eta:.0f}s"
        if self.tty:
            sys.stdout.write("\r" + msg); sys.stdout.flush()
        else:
            print(msg, flush=True)
    def close(self):
        if self.tty:
            sys.stdout.write("\n"); sys.stdout.flush()

def _print_eta(label, done, total, started):
    """检查类命令每完成约 1/5 打一行，让调用方知道还要多久，不必靠猜。"""
    elapsed = time.monotonic() - started
    rate = done / elapsed if elapsed > 0 else 0
    eta = (total - done) / rate if rate > 0 else 0
    print(f"  {label}: {done}/{total}  已用 {elapsed:.0f}s  预计还需 {eta:.0f}s", flush=True)

def write_review_index(proj):
    """把 review/ 里的图排成可自动刷新的缩略图页：审片时打开一次即可，
    不用每轮手写 HTML，也不必给浏览器开 file:// 权限。"""
    review = Path(proj) / "review"
    if not review.is_dir():
        return None
    files = sorted((p for p in review.iterdir()
                    if p.is_file() and p.suffix.lower() in {".png", ".jpg", ".jpeg"}),
                   key=lambda p: p.stat().st_mtime, reverse=True)
    cards = "\n".join(
        f'<a href="{p.name}" target="_blank"><figure><img src="{p.name}" loading="lazy">'
        f'<figcaption>{p.name}</figcaption></figure></a>' for p in files)
    html = f"""<!doctype html>
<meta charset="utf-8">
<meta http-equiv="refresh" content="5">
<title>review · {Path(proj).name}</title>
<style>
body{{margin:0;padding:16px;background:#111;color:#ddd;font:13px/1.4 system-ui,sans-serif}}
h1{{font-size:15px;font-weight:600;margin:0 0 12px}}
.grid{{display:grid;grid-template-columns:repeat(auto-fill,minmax(320px,1fr));gap:12px}}
figure{{margin:0;background:#1b1b1b;border-radius:6px;overflow:hidden}}
img{{display:block;width:100%;height:auto}}
figcaption{{padding:6px 8px;color:#9a9a9a;font-size:12px;word-break:break-all}}
</style>
<h1>{Path(proj).name} · review（每 5 秒自动刷新，共 {len(files)} 张）</h1>
<div class="grid">{cards}</div>
"""
    out = review / "index.html"
    out.write_text(html, encoding="utf-8")
    return out

def probe_video(path):
    path = Path(path)
    info = {"size": path.stat().st_size if path.exists() else 0}
    try:
        r = subprocess.run(
            [ffprobe_bin(), "-v", "error", "-show_entries", "format=duration,bit_rate",
             "-show_entries", "stream=width,height,r_frame_rate", "-of", "json", str(path)],
            capture_output=True, encoding="utf-8", errors="replace", timeout=30,
        )
        if r.returncode == 0 and r.stdout.strip():
            data = json.loads(r.stdout)
            fmt = data.get("format") or {}
            if fmt.get("duration"): info["duration"] = float(fmt["duration"])
            if fmt.get("bit_rate"): info["bit_rate"] = float(fmt["bit_rate"])
            for stream in data.get("streams") or []:
                if stream.get("width"): info["width"] = int(stream["width"])
                if stream.get("height"): info["height"] = int(stream["height"])
                if stream.get("r_frame_rate") and "/" in stream["r_frame_rate"]:
                    num, den = stream["r_frame_rate"].split("/", 1)
                    if float(den or 0) > 0: info["fps"] = float(num) / float(den)
    except Exception:
        pass
    if "duration" not in info:
        # 补充包只带 ffmpeg、不带 ffprobe 时，从 ffmpeg -i 的 stderr 里取时长/分辨率。
        try:
            r = subprocess.run([ffmpeg_bin(), "-hide_banner", "-i", str(path)],
                               capture_output=True, encoding="utf-8", errors="replace",
                               stdin=subprocess.DEVNULL, timeout=30)
            text = r.stderr or ""
            m = re.search(r"Duration:\s*(\d+):(\d+):([\d.]+)", text)
            if m:
                info["duration"] = int(m.group(1)) * 3600 + int(m.group(2)) * 60 + float(m.group(3))
            m = re.search(r"\b(\d{2,5})x(\d{2,5})\b", text)
            if m:
                info["width"], info["height"] = int(m.group(1)), int(m.group(2))
            m = re.search(r"([\d.]+)\s+fps", text)
            if m and float(m.group(1)) > 0:
                info["fps"] = float(m.group(1))
        except Exception:
            pass
    if "duration" not in info and info["size"] > 0:
        print(f"提示：读不到 {path.name} 的时长（ffprobe 与 ffmpeg -i 都未成功）；"
              f"不影响出片，排查可运行：ffmpeg -i \"{path}\"", file=sys.stderr)
    return info

def print_video(path):
    path = Path(path); info = probe_video(path)
    size_mb = info["size"] / 1048576.0
    dur = info.get("duration")
    bit = info.get("bit_rate") or (info["size"] * 8.0 / dur if dur else None)
    parts = [f"{path.name}: {size_mb:.1f} MB"]
    if dur: parts.append(f"{dur:.1f}s")
    if bit: parts.append(f"{bit / 1e6:.2f} Mbps")
    if info.get("width") and info.get("height"): parts.append(f"{info['width']}x{info['height']}")
    if info.get("fps"): parts.append(f"{info['fps']:.0f}fps")
    print("  " + "  ".join(parts))

def encode_args(crf, preset, preview=False):
    if preview:
        return ["-c:v", "libx264", "-preset", "veryfast", "-crf", "30", "-pix_fmt", "yuv420p",
                "-vf", "scale=960:-2:flags=lanczos", "-an", "-movflags", "+faststart"]
    return ["-c:v", "libx264", "-pix_fmt", "yuv420p", "-crf", f"{crf:g}", "-preset", preset,
            "-movflags", "+faststart"]

# ---------- 源码指纹：续渲与音效事件表都用它判断“工程有没有变” ----------
def project_sources(proj):
    return sorted([p for p in proj.iterdir() if p.is_file() and p.suffix.lower() in (".js", ".html")])

def project_hash(proj):
    h = hashlib.sha1()
    for p in project_sources(proj):
        h.update(p.name.encode("utf-8")); h.update(b"\0"); h.update(p.read_bytes()); h.update(b"\0")
    return h.hexdigest()

# ---------- 音效事件表指纹 ----------
# 续渲用整份源码指纹（画面动一个字就该重渲那一段）；事件表不能这么算：
# 挪一道光的起点和“什么时候响什么”无关，不该逼着重扫全片。
# 这里只把决定音效时间的东西算进去：sfx 代码与声明、META，以及 SUBS/SHOTS 里的时间数字。
EVENT_BLOCKS = (("sfx", "text"), ("META", "text"), ("SUBS", "nums"), ("SHOTS", "nums"))

def _bracket_blocks(text, name):
    """取出 name 后面紧跟的那个括号块（`const SUBS = [...]`、`sfx: [[…]]`、`META = {…}`）。
    只做括号配平、不做语法分析：够覆盖分镜时间和音效声明，又不会把整份源码算进指纹。"""
    out = []
    for match in re.finditer(r"(?<![\w$.])%s(?![\w$])" % re.escape(name), text, re.I):
        i, limit = match.end(), min(len(text), match.end() + 600)
        while i < limit and text[i] not in "[{(":
            i += 1
        if i >= limit:
            continue
        depth, j, quote = 0, i, ""
        while j < len(text):
            ch = text[j]
            if quote:
                if ch == "\\":
                    j += 2
                    continue
                if ch == quote:
                    quote = ""
            elif ch in "'\"`":
                quote = ch
            elif ch in "[{(":
                depth += 1
            elif ch in "]})":
                depth -= 1
                if depth <= 0:
                    j += 1
                    break
            j += 1
        out.append(text[i:j])
    return out

def event_source_digest(proj):
    """音效事件表的指纹：只算“什么时候响什么”，改画面不该让它失效。

    覆盖：含 sfx 的源码行、sfx/META 声明块、SUBS/SHOTS 里的时间数字。
    移动一道光、换个颜色不动它；改台词时间、加减音效、改 meta 才动。
    纯文本扫描，不需要浏览器——audio.py 校验时几乎不花时间。"""
    h = hashlib.sha1()
    for path in project_sources(proj):
        text = path.read_text(encoding="utf-8", errors="replace")
        h.update(path.name.encode("utf-8")); h.update(b"\0")
        for name, mode in EVENT_BLOCKS:
            for block in _bracket_blocks(text, name):
                piece = " ".join(re.findall(r"-?\d+(?:\.\d+)?", block)) if mode == "nums" else block
                h.update(name.encode("utf-8")); h.update(b"\1")
                h.update(piece.encode("utf-8")); h.update(b"\1")
        for line in text.splitlines():
            if re.search(r"\bsfx\b", line, re.I):
                h.update(line.strip().encode("utf-8")); h.update(b"\n")
    return h.hexdigest()

def done_marker(part):
    return part.with_suffix(".done")

def marker_info(part):
    try: text = done_marker(part).read_text(encoding="utf-8").strip()
    except OSError: return {}
    try:
        data = json.loads(text)
        return data if isinstance(data, dict) else {"hash": text}
    except json.JSONDecodeError:
        return {"hash": text}

def marker_range_ok(part, entry):
    info = marker_info(part)
    if info.get("from") is None or info.get("to") is None: return True
    return abs(float(info["from"]) - entry["from"]) <= .01 and abs(float(info["to"]) - entry["to"]) <= .01

def marker_matches(part, digest, entry):
    info = marker_info(part)
    if info.get("hash") != digest: return False
    return marker_range_ok(part, entry)

def clear_manifest(proj):
    (proj / "renders/_parts.json").unlink(missing_ok=True)

def write_manifest(proj, entries, digest):
    data = {"source_hash": digest,
            "parts": [{"file": e["file"], "from": round(e["from"], 3), "to": round(e["to"], 3),
                       "name": e["name"], "no": e["no"]} for e in entries]}
    (proj / "renders/_parts.json").write_text(json.dumps(data, ensure_ascii=False, indent=2), encoding="utf-8")

def read_manifest(proj):
    path = proj / "renders/_parts.json"
    if not path.is_file(): return None
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
        return data if isinstance(data, dict) and isinstance(data.get("parts"), list) else None
    except (OSError, json.JSONDecodeError):
        return None

def fill_gaps(items, end):
    """镜头/分段之间有空档时补成独立段，保证拼完的时长和 END 一致（不然音频和字幕会整体前移）。"""
    items = sorted(items, key=lambda x: x["from"])
    for item in items:
        item["from"] = max(0.0, min(item["from"], end))
        item["to"] = max(item["from"], min(item["to"], end))
    out, cur = [], 0.0
    for item in items:
        if item["from"] > cur + .001:
            out.append({"from": cur, "to": item["from"], "name": "空档", "no": None, "gap": True})
        if item["from"] < cur - .001:
            prev = out[-1]
            prev["to"] = max(prev["to"], item["to"])
            if not prev.get("gap"): prev["name"] += " + " + item["name"]
        else:
            out.append(item)
        cur = max(cur, out[-1]["to"])
    if cur < end - .001:
        out.append({"from": cur, "to": end, "name": "空档", "no": None, "gap": True})
    return out

def shot_ranges(shots, end):
    items = []
    for i, shot in enumerate(shots or []):
        try:
            a, b = float(shot.get("from")), float(shot.get("to"))
        except (TypeError, ValueError, AttributeError):
            continue
        a, b = max(0.0, min(a, end)), max(0.0, min(b, end))
        if b - a <= .001: continue
        items.append({"from": a, "to": b, "name": shot.get("name") or f"镜{i + 1}",
                      "no": shot.get("no", i + 1)})
    # 镜头时间窗允许重叠（相邻镜交叉淡入淡出），但渲染分段必须互不重叠，
    # 否则拼接会重复时间。按下一镜起点切分：每镜保留自己的主区间，
    # 不再把整段重叠镜头合并成一个“抬头 + 白光 + …”的超长段。
    items.sort(key=lambda item: item["from"])
    for index, item in enumerate(items):
        if index + 1 < len(items):
            item["to"] = min(item["to"], items[index + 1]["from"])
    items = [item for item in items if item["to"] - item["from"] > .001]
    return fill_gaps(items, end)

def equal_ranges(end, fps, jobs):
    total = round(end * fps); cuts = [round(total * i / jobs) for i in range(jobs + 1)]
    return [{"from": cuts[i] / fps, "to": cuts[i + 1] / fps, "name": f"part{i}", "no": i + 1}
            for i in range(jobs) if cuts[i + 1] > cuts[i]]

def part_entries(proj, ranges):
    entries = []
    parts_dir = proj / "renders" / "_parts"
    for i, item in enumerate(ranges):
        name = f"_part{i:02d}.mp4"
        entries.append(dict(item, index=i, file=f"_parts/{name}", path=parts_dir / name))
    return entries

def migrate_legacy_parts(proj, entries):
    """旧版把 _partNN.mp4 直接放在 renders/ 根下；收进 renders/_parts/，
    已有分段连同完成标记和日志一起搬家，不重渲。"""
    legacy_dir = Path(proj) / "renders"
    for entry in entries:
        new = entry["path"]
        if new.exists(): continue
        old = legacy_dir / new.name
        if not old.exists(): continue
        new.parent.mkdir(parents=True, exist_ok=True)
        for src, dst in ((old, new), (done_marker(old), done_marker(new)),
                         (old.with_suffix(".log"), new.with_suffix(".log"))):
            if src.exists(): os.replace(src, dst)

def select_entries(entries, tokens):
    picked = set()
    for token in tokens:
        token = (token or "").strip()
        if not token: continue
        if re.fullmatch(r"\d+", token):
            n = int(token)
            hit = [e for e in entries if str(e.get("no")) == token]
            if not hit: hit = [e for e in entries if e["index"] + 1 == n]
        elif re.fullmatch(r"[\d.]+[:–—-][\d.]+", token):
            a, b = parse_clip_specs([token])[0]
            hit = [e for e in entries if e["from"] < b and e["to"] > a]
        else:
            # 先精确匹配名字，避免 "白光" 同时命中 "白光 + 反射" 等多段。
            hit = [e for e in entries if token == e.get("name")]
            if not hit:
                hit = [e for e in entries if token in (e.get("name") or "")]
        if not hit:
            labels = "、".join(f'{e["index"] + 1}{"/" + str(e.get("no")) if e.get("no") is not None else ""}·{e["name"]}' for e in entries)
            sys.exit(f"--only 没有匹配 {token!r}；可用：{labels}")
        picked.update(e["index"] for e in hit)
    return picked

def project_meta(proj):
    def go(pg):
        return {"end": pg.evaluate("END"), "fps": pg.evaluate("FPS"),
                "shots": pg.evaluate("window.SHOTS || null"),
                "subs": pg.evaluate("window.SUBS || null")}
    return with_page(proj, go)

# ---------- 静帧与拼图 ----------
def stills(proj, ts, marks=None):
    from PIL import Image, ImageDraw, ImageFont
    (proj / "review").mkdir(exist_ok=True)
    def go(pg):
        font = None
        if marks is not None:
            try: font = ImageFont.truetype(str(font_file("JetBrainsMono.ttf") or (ENGINE / "fonts/JetBrainsMono.ttf")), 22)
            except Exception: font = ImageFont.load_default()
        for t in ts:
            boxes = pg.evaluate("(t) => recordFrame(t)", t) if marks is not None else []
            png = shot(pg, t)
            orig = proj / f"review/s_{t:07.2f}.png"; orig.write_bytes(png)
            if marks is None:
                continue
            wanted = [x.strip() for m in marks if m and m != "all" for x in m.split(",") if x.strip()]
            picked = []
            for item in boxes:
                name = item.get("name") or ""
                if not name: continue
                if not wanted or any(w == name or w in name for w in wanted): picked.append(item)
            if not picked:
                print(f"  t={t:.2f}s 没有匹配的命名元素；用 fr.mark('名字', …) 包住装置")
                continue
            im = Image.open(io.BytesIO(png)).convert("RGB"); d = ImageDraw.Draw(im)
            for item in picked:
                x0, y0, x1, y1 = item["box"]
                d.rectangle([x0, y0, x1, y1], outline=(255, 90, 90), width=3)
                label = item.get("name") or item.get("kind") or "?"
                if font: d.text((x0 + 4, max(0, y0 - 26)), label, font=font, fill=(255, 90, 90))
            out = proj / f"review/m_{t:07.2f}.png"; im.save(out)
            print(f"  {out}  " + "、".join(f"{b['name']}{b['box']}" for b in picked))
    with_page(proj, go)
    write_review_index(proj)
    print("stills:", len(ts))

def _grid_sheet(frames, cols, cell_w=1920, out=None, quality=90):
    from PIL import Image, ImageDraw, ImageFont
    tw = cell_w // cols; th = tw * 9 // 16
    grid = Image.new("RGB", (cols * tw, -(-len(frames) // cols) * th), (20, 20, 20))
    d = ImageDraw.Draw(grid)
    try: font = ImageFont.truetype(str(font_file("JetBrainsMono.ttf") or (ENGINE / "fonts/JetBrainsMono.ttf")), 18)
    except Exception: font = ImageFont.load_default()
    for i, (raw, label) in enumerate(frames):
        im = (Image.open(io.BytesIO(raw)) if isinstance(raw, (bytes, bytearray)) else raw).convert("RGB")
        im = im.resize((tw, th), Image.LANCZOS)
        x, y = (i % cols) * tw, (i // cols) * th
        grid.paste(im, (x, y))
        d.rectangle([x, y + th - 24, x + 92, y + th], fill=(0, 0, 0))
        d.text((x + 5, y + th - 22), label, font=font, fill=(255, 230, 0))
    if out is not None: grid.save(out, quality=quality)
    return grid

def save_sheets(frames, path, proj):
    """总览按 4×4 排；帧数 > 4 时再每 4 帧出一张 2×2 大图。
    16 帧压到 1920 宽时小字会糊，存疑时刻直接看 2×2 或 stills 单帧，别在总览上硬猜。"""
    path = Path(path)
    cols = 4 if len(frames) > 6 else 2 if len(frames) > 1 else 1
    _grid_sheet(frames, cols, out=path)
    print(f"  拼图总览：{path}（{len(frames)} 帧，{cols} 列）")
    if len(frames) > 4:
        groups = []
        for gi in range(0, len(frames), 4):
            gp = path.with_name(f"{path.stem}_g{gi // 4 + 1}.jpg")
            _grid_sheet(frames[gi:gi + 4], 2, out=gp)
            groups.append(gp)
        print(f"  2×2 大图：{groups[0].parent}/{path.stem}_g1.jpg … 共 {len(groups)} 张")
    write_review_index(proj)

def sheet(proj, args, name="sheet"):
    (proj / "review").mkdir(exist_ok=True)
    def go(pg):
        end = pg.evaluate("END")
        ts = [float(x) for x in args] if len(args) > 1 else [round((i + .5) * end / int(args[0] if args else 16), 2) for i in range(int(args[0] if args else 16))]
        save_sheets([(shot(pg, t), f"{t:.2f}") for t in ts],
                    proj / f"review/{name}.jpg", proj)
    with_page(proj, go)

def sheet_video(proj, video, args, name=None):
    """从成片抽帧拼图：看编码后的暗部 banding、音画是否对齐。--sheet 16 --from renders/final.mp4"""
    video = Path(video)
    if not video.is_file(): sys.exit(f"找不到成片：{video}")
    dur = probe_video(video).get("duration")
    if not dur: sys.exit(f"读不到成片时长：{video}")
    if len(args) > 1:
        ts = [as_float(x, "--sheet") for x in args]
    else:
        n = as_int(args[0] if args else None, "--sheet", 16)
        ts = [round((i + .5) * dur / max(1, n), 2) for i in range(max(1, n))]
    ts = [t for t in ts if 0 <= t <= dur]
    (proj / "review").mkdir(exist_ok=True)
    out_path = proj / "review" / f"{name or ('sheet_' + video.stem)}.jpg"
    save_sheets([(extract_frame(video, t), f"{t:.2f}") for t in ts], out_path, proj)
    print(f"sheet(video): {out_path}  {video.name}  {dur:.1f}s  {len(ts)} 帧")

def strip(proj, t0, t1, n=12):
    def go(pg):
        fps = pg.evaluate("FPS")
        i0, i1 = round(t0 * fps), round(t1 * fps)
        if i1 <= i0: i1 = i0 + 1
        count = i1 - i0
        take = max(2, min(int(n), count)) if count > 1 else 1
        if take <= 1: return [round(i0 / fps, 3)]
        return [round((i0 + k * (count - 1) / (take - 1)) / fps, 3) for k in range(take)]
    times = with_page(proj, go)
    sheet(proj, [repr(t) for t in times], f"strip_{t0:g}-{t1:g}")

# ---------- 渲染 ----------
def frames(proj, out, a=0.0, b=None, crf=14.0, preset="medium", preview=False, label=None):
    ensure_render_lock(proj)
    out = Path(out)
    out.parent.mkdir(parents=True, exist_ok=True)
    tmp = temp_output(out)
    def go(pg):
        end, fps = pg.evaluate("END"), pg.evaluate("FPS")
        bb = end if b is None else min(b, end)
        n0, n1 = round(a * fps), round(bb * fps)
        total = max(0, n1 - n0)
        if total <= 0:
            sys.exit(f"渲染区间为空：{a:g}–{bb:g}s；终点必须大于起点")
        errf = tempfile.TemporaryFile()
        try:
            ff = subprocess.Popen([ffmpeg_bin(), "-v", "error", "-y", "-f", "image2pipe",
                                   "-framerate", str(fps), "-i", "-"]
                                  + encode_args(crf, preset, preview) + [str(tmp)],
                                  stdin=subprocess.PIPE, stderr=errf)
        except FileNotFoundError:
            sys.exit(f"找不到 ffmpeg（{ffmpeg_bin()}）：请确认补充包已安装，或把 ffmpeg 放进 PATH")
        prog = Progress(total, label or out.stem)
        try:
            for k, i in enumerate(range(n0, n1), 1):
                try:
                    ff.stdin.write(shot(pg, i / fps))
                except (BrokenPipeError, OSError):
                    errf.seek(0)
                    ff.kill()
                    tmp.unlink(missing_ok=True)
                    sys.exit("ffmpeg 提前退出：" + (errf.read().decode("utf-8", "replace").strip() or "未知错误"))
                prog.step(k)
        finally:
            try: ff.stdin.close()
            except Exception: pass
        rc = ff.wait(); prog.close()
        if rc != 0:
            errf.seek(0)
            tmp.unlink(missing_ok=True)
            sys.exit(f"ffmpeg 失败（退出码 {rc}）：\n" + errf.read().decode("utf-8", "replace").strip())
        errf.close()
        os.replace(tmp, out)
        # 完成标记由子进程自己写：父进程被杀时，已经渲完的段仍然算数。
        # 标记里带区间，镜头表改了以后同名分段会被判脏，不会拿旧内容去拼。
        if not preview:
            marker = {"hash": project_hash(proj), "from": round(a, 3), "to": round(bb, 3)}
            done_marker(Path(out)).write_text(json.dumps(marker), encoding="utf-8")
        print("done", out, f"{bb - a:.2f}s")
        print_video(out)
    with_page(proj, go)

def concat_parts(proj, parts, out, keep=True):
    ensure_render_lock(proj)
    parts = [p for p in parts if p.exists() and p.stat().st_size > 0]
    if not parts:
        sys.exit("没有可拼接的分段")
    out = Path(out)
    tmp = temp_output(out)
    lst = proj / "renders/_parts.txt"
    lst.write_text("".join(f"file '{p.as_posix()}'\n" for p in parts), encoding="utf-8")
    try:
        ffmpeg_run(["-v", "error", "-y", "-nostdin", "-f", "concat", "-safe", "0", "-i", str(lst),
                    "-c", "copy", "-movflags", "+faststart", str(tmp)], "拼接分段")
    except SystemExit:
        tmp.unlink(missing_ok=True)
        raise
    os.replace(tmp, out)
    lst.unlink(missing_ok=True)
    parts_dir = proj / "renders/_parts"
    if not keep:
        for p in parts:
            p.unlink(missing_ok=True)
            done_marker(p).unlink(missing_ok=True)
            p.with_suffix(".log").unlink(missing_ok=True)
        if parts_dir.exists() and not any(parts_dir.iterdir()):
            parts_dir.rmdir()
        clear_manifest(proj)
    elif parts_dir.exists() and any(parts_dir.iterdir()):
        print(f"  分段保留在 {parts_dir}（改一镜只重渲对应段）；定稿后加 --clean-parts 清理")
    print("done", out)
    print_video(out)

def part_ready(entry):
    """一段是否可以直接用：文件在、非空、有 .done，且区间与当前镜头表一致。"""
    part = entry["path"]
    return (part.exists() and part.stat().st_size > 0
            and done_marker(part).exists() and marker_range_ok(part, entry))

def frames_parallel(proj, out, jobs, crf=14.0, preset="medium", keep=True, fresh=False,
                    only=None, segments=None, join=False):
    """把全片按镜头（或 --parts / 等分）切成段，最多 jobs 个进程同时渲，再无损拼接。
    每段由子进程自己写 .done 标记（内容是工程源码指纹），父进程被杀时已渲完的段仍然有效。
    --only 只重渲指定镜号/名字/时间，只写分段、默认不重拼全片（加 --concat 表示渲完顺带拼一次）；
    分段默认保留，--clean-parts 才删。"""
    ensure_render_lock(proj)
    meta = project_meta(proj)
    end, fps = meta["end"], meta["fps"]
    jobs = max(1, int(jobs))
    shots = meta.get("shots")
    if segments:
        ranges = fill_gaps([{"from": a, "to": min(b, end), "name": f"part{i}", "no": i + 1}
                            for i, (a, b) in enumerate(segments)], end)
        if shots: print("提示：--parts 覆盖了 film.js 的 SHOTS 切分")
    elif shots:
        ranges = shot_ranges(shots, end)
    else:
        ranges = equal_ranges(end, fps, jobs)
    gaps = [r for r in ranges if r.get("gap")]
    if gaps:
        print("  空档已单独成段（保持总时长）：" + "、".join(f"{r['from']:.2f}–{r['to']:.2f}s" for r in gaps))
    entries = part_entries(proj, ranges)
    migrate_legacy_parts(proj, entries)
    digest = project_hash(proj)
    write_manifest(proj, entries, digest)
    selected = select_entries(entries, only) if only else None

    pending = []
    for entry in entries:
        part, done = entry["path"], done_marker(entry["path"])
        complete = part.exists() and part.stat().st_size > 0 and done.exists()
        same_range = complete and marker_range_ok(part, entry)
        if selected is not None and entry["index"] not in selected:
            print(f"  保留 {part.name}（{entry['from']:.2f}–{entry['to']:.2f}s）" if same_range
                  else f"  跳过 {part.name}（区间与当前镜头表不一致或分段不存在，先跑 --jobs）")
            continue
        if selected is not None:
            pending.append(entry)   # 选中的段无条件重渲
            continue
        if complete and same_range and not fresh and marker_matches(part, digest, entry):
            print(f"  skip {part.name}（{entry['from']:.2f}–{entry['to']:.2f}s，源码未变）")
            continue
        pending.append(entry)
    if selected is not None and not pending:
        print("--only 选中的分段本来就是最新的，不再重渲")

    def render_one(entry):
        log = entry["path"].with_suffix(".log")
        entry["path"].parent.mkdir(parents=True, exist_ok=True)
        cmd = [sys.executable, str(Path(__file__).resolve()), str(proj), "--clip",
               repr(entry["from"]), repr(entry["to"]), f"_parts/{entry['path'].stem}",
               "--crf", f"{crf:g}", "--preset", preset]
        env = dict(os.environ, PYTHONIOENCODING="utf-8")
        try:
            with open(log, "w", encoding="utf-8") as lf:
                rc = subprocess.call(cmd, stdout=lf, stderr=subprocess.STDOUT, env=env)
        except OSError as error:
            return entry, -1, log, str(error)
        return entry, rc, log, None

    failures = []
    if pending:
        skipped = len(entries) - len(pending)
        print(f"  渲染 {len(pending)}/{len(entries)} 段（最多 {min(jobs, len(pending))} 路并行；"
              f"每路约 0.5–1 GB 内存）"
              + (f"；{skipped} 段已完成或源码未变，直接复用" if skipped else ""))
        with ThreadPoolExecutor(max_workers=min(jobs, len(pending))) as pool:
            futures = {pool.submit(render_one, entry): entry for entry in pending}
            for future in as_completed(futures):
                entry, rc, log, error = future.result()
                part, done = entry["path"], done_marker(entry["path"])
                ok = rc == 0 and part.exists() and part.stat().st_size > 0 and done.exists()
                if ok:
                    print(f"  done {part.name}（{entry['from']:.2f}–{entry['to']:.2f}s）")
                else:
                    failures.append((entry, rc, log, error))
                    print(f"  第 {entry['index']} 段失败（退出码 {rc}），日志：{log}")
    if failures:
        for _, _, log, error in failures:
            try: tail = log.read_text(encoding="utf-8", errors="replace").splitlines()[-12:]
            except OSError: tail = []
            print(f"--- {log.name} ---\n" + "\n".join(tail or ([error] if error else [])))
        sys.exit(f"{len(failures)} 段未完成。已完成的分段保留在 {proj / 'renders/_parts'}；"
                 f"修好后重跑 --jobs {jobs}（默认续渲），或直接 --concat。")

    if selected is None:
        concat_parts(proj, [entry["path"] for entry in entries], out, keep)
        return
    # --only：默认只把分段写完就收工。把 51 段重拼成 raw.mp4 是纯等待，
    # 连着重渲四镜就白等四遍；攒够了一次 --concat 就行。
    ready = [entry for entry in entries if part_ready(entry)]
    missing = [entry for entry in entries if not part_ready(entry)]
    if not join:
        print(f"--only 只更新了分段，没有重拼全片（{len(ready)}/{len(entries)} 段就绪）")
        if missing:
            names = "、".join(f'{e["index"] + 1}·{e["name"]}' for e in missing[:8])
            print(f"  还缺 {len(missing)} 段：" + names + ("…" if len(missing) > 8 else "")
                  + "（补渲：--jobs <N>）")
        print(f"  要出成片：python engine/render.py \"{proj}\" --concat")
        raw = proj / "renders/raw.mp4"
        if raw.exists():
            print("  注意：renders/raw.mp4 现在比新分段旧；--concat 之后才是最新成片。")
        return
    if missing:
        sys.exit("--only 已重渲，但其余分段还不完整，暂不拼接：" +
                 "、".join(e["path"].name for e in missing) +
                 f"\n  先跑：python engine/render.py \"{proj}\" --jobs {jobs}")
    concat_existing(proj, name=None, keep=keep, force=False)

def concat_existing(proj, name=None, keep=True, force=False):
    manifest = read_manifest(proj)
    expected = {}
    if manifest:
        listed = [proj / "renders" / str(entry.get("file")) for entry in manifest["parts"] if entry.get("file")]
        missing = [p.name for p in listed if not p.is_file()]
        if missing: print("清单里缺失的分段：" + "、".join(missing), file=sys.stderr)
        parts = [p for p in listed if p.is_file()]
        expected = {proj / "renders" / str(entry.get("file")): entry
                    for entry in manifest["parts"] if entry.get("file")}
    else:
        parts = sorted((proj / "renders" / "_parts").glob("_part*.mp4")) or sorted((proj / "renders").glob("_part*.mp4"))
    if not parts:
        sys.exit(f"{proj / 'renders'} 下没有 _part*.mp4")
    complete, skipped = [], []
    for p in parts:
        info = expected.get(p)
        if p.stat().st_size <= 0 or not done_marker(p).exists():
            skipped.append(p.name)
        elif info is not None and not marker_range_ok(p, {"from": float(info["from"]), "to": float(info["to"])}):
            skipped.append(p.name + "（区间不一致，镜头表改过后要重渲）")
        else:
            complete.append(p)
    if skipped and not force:
        print("忽略没有完成标记或区间不一致的分段：" + "、".join(skipped) + "（确认可拼接后加 --force）", file=sys.stderr)
    use = [p for p in parts if p.stat().st_size > 0] if force else complete
    if not use:
        sys.exit("没有已完成的分段可拼；分段可能被超时中断，需重渲对应段")
    if not force and manifest and len(use) < len(manifest["parts"]):
        print(f"注意：只拼了 {len(use)}/{len(manifest['parts'])} 段，成片时长会短于 END；"
              f"补渲后重跑 --concat。", file=sys.stderr)
    concat_parts(proj, use, proj / f"renders/{name or 'raw.mp4'}", keep)

def clips(proj, specs, out_name=None, crf=14.0, preset="medium", keep=False):
    parts = []
    for index, (a, b) in enumerate(specs):
        part = proj / f"renders/_clip{index:02d}.mp4"; parts.append(part)
        frames(proj, part, a, b, crf, preset, label=f"clip {a:g}-{b:g}")
    out = proj / f"renders/{out_name or 'clips'}.mp4"
    concat_parts(proj, parts, out, keep)

def parse_clip_specs(values):
    specs = []
    for value in values:
        for token in value.split(","):
            token = token.strip()
            if not token: continue
            sep = ":" if ":" in token else "-" if "-" in token else None
            if not sep: sys.exit(f"--clips 每段写成 起:止 或 起-止，收到：{token!r}")
            left, right = token.split(sep, 1)
            a, b = as_float(left, "--clips 起点"), as_float(right, "--clips 终点")
            if b <= a: sys.exit(f"--clips 终点必须大于起点：{token!r}")
            specs.append((a, b))
    if not specs: sys.exit("--clips 后面至少写一段，如 0:12 20:30")
    return specs

def preview_clip(proj, a, b, name=None):
    out = proj / f"renders/{name or f'preview_{a:g}-{b:g}'}.mp4"
    frames(proj, out, a, b, preview=True, label=f"preview {a:g}-{b:g}")

def web(proj, name=None, crf=None, kb=None):
    ensure_render_lock(proj)
    final, raw = proj / "renders/final.mp4", proj / "renders/raw.mp4"
    src = final if final.exists() else raw
    if final.exists() and raw.exists() and raw.stat().st_mtime > final.stat().st_mtime + 1:
        print("提示：raw.mp4 比 final.mp4 新，本次用 raw 转码（无音频）；需要声音先重跑 audio.py")
        src = raw
    if not src.exists():
        sys.exit("没有 renders/final.mp4 或 renders/raw.mp4；先渲全片再 --web")
    out = proj / f"renders/{name or 'web'}"
    if out.suffix.lower() != ".mp4": out = out.with_suffix(".mp4")
    args = ["-v", "error", "-y", "-nostdin", "-i", str(src), "-map", "0:v:0", "-map", "0:a?",
            "-c:v", "libx264", "-preset", "slow", "-pix_fmt", "yuv420p", "-movflags", "+faststart"]
    if kb:
        args += ["-b:v", f"{int(kb)}k", "-maxrate", f"{int(kb * 1.2)}k", "-bufsize", f"{int(kb * 2)}k"]
    else:
        args += ["-crf", f"{crf if crf is not None else 23:g}", "-maxrate", "8M", "-bufsize", "16M"]
    tmp = temp_output(out)
    args += ["-c:a", "copy", str(tmp)]
    print("web:", src.name, "→", out.name, "（音频直接复制）" if src.name == "final.mp4" else "（源无音频）")
    try:
        ffmpeg_run(args, "发布转码")
    except SystemExit:
        tmp.unlink(missing_ok=True)
        raise
    os.replace(tmp, out)
    print_video(out)

# ---------- 音效事件 ----------
def collect_events(pg, label="events"):
    """逐帧跑 draw() 收集 fr.sfx()，分块调用以便打印进度。

    全片每一帧都要过：film.js 常把音效放在“一帧宽”的时间窗里（t >= 5.7 && t < 5.734），
    抽样会漏声。像素没人要，vk.js 用扫描上下文只跑代码路径（实测比真画快 30–150×），
    所以要的是“有没有”而不是“好不好看”。返回 (事件表, 扫描说明)。"""
    total = int(pg.evaluate("Math.floor(END * FPS) + 1"))
    pg.evaluate("() => window.__vkEventsBegin()")
    prog = Progress(total, label, interval=2.0)
    step, done, retried, stall = max(1, total // 50), 0, False, 0
    try:
        while done < total:
            before = done
            try:
                done = int(pg.evaluate("(n) => window.__vkEventsStep(n)", step))
            except Exception as error:      # draw() 自己抛错：给一句人话，不要甩 traceback
                sys.exit("音效扫描失败：draw() 在中途抛错。\n" + str(error).strip()[:800])
            if done <= before:
                stall += 1
                if stall > 50:
                    sys.exit("音效扫描没有进展：draw() 里可能有死循环或一直在抛错")
            else:
                stall = 0
            if done < before and not retried:
                retried = True
                print("  扫描中途出错，退回真画布从头重扫（结果一致，只是慢）", flush=True)
            prog.step(done)
            raise_if_error(pg, "events()")
    finally:
        prog.close()
    return pg.evaluate("() => window.__vkEventsEnd()"), {
        "total": total, "fallback": pg.evaluate("window.__vkScanFallback || null")}

def events(proj):
    """导出 audio/events.json：逐帧跑 draw() 收集 fr.sfx()，不出像素，并打印进度。"""
    (proj / "audio").mkdir(exist_ok=True)
    print("events: 载入页面…", flush=True)
    def go(pg):
        m = pg.evaluate("({end: END, fps: FPS, meta: META, shots: SHOTS || null, subs: SUBS || null})")
        print(f"events: 扫描 {int(m['end'] * m['fps']) + 1} 帧（逐帧跑 draw()，保证不漏一帧宽的音效窗）…",
              flush=True)
        ev, scan = collect_events(pg, "events")
        data = {"end": m["end"], "fps": m["fps"], "meta": m["meta"], "events": ev,
                "events_hash": event_source_digest(proj),
                "timeline": {"end": m["end"], "fps": m["fps"], "shots": m["shots"], "subs": m["subs"]},
                "scan": "canvas" if scan.get("fallback") else "fast",
                "source_hash": project_hash(proj),      # 整份源码，仅供排查用
                "source_files": [p.name for p in project_sources(proj)]}
        if scan.get("fallback"):
            print("  注意：扫描退回真画布（" + str(scan["fallback"])[:80] + "）", file=sys.stderr)
        out = proj / "audio/events.json"
        tmp = out.with_name("events.json.tmp")
        tmp.write_text(json.dumps(data, ensure_ascii=False), encoding="utf-8")
        os.replace(tmp, out)
        print("events:", len(ev), "条 →", out)
        print("  音效指纹", data["events_hash"][:10],
              "（只算 sfx 代码与 SUBS/SHOTS 时间；改画面不会让它失效）")
    with_page(proj, go)

# ---------- 分镜表 ----------
# 时间列写得松一点也能读：`1 · 0.6–4.9`、`0.6–4.9`、`1 · 6.5`、`片名 · 6.5–13.4` 都认。
STORY_RANGE = re.compile(r"(\d+(?:\.\d+)?)\s*s?\s*(?:[–—~～-]|至|到)\s*(\d+(?:\.\d+)?)\s*s?")
STORY_NUMBER = re.compile(r"\d+(?:\.\d+)?")
NO_SUB_RE = re.compile(r"^(?:[—–~～/／\-–\s]*|无(?:字幕)?|没有字幕|不出字|纯画面|静默)$", re.I)
CARD_RE = re.compile(r"片名|标题|题卡|title|card", re.I)
BLACK_RE = re.compile(r"黑场|黑屏|black", re.I)

def clean_cell(text):
    return (text or "").strip().replace("**", "").strip()

def is_no_sub(text):
    text = clean_cell(text)
    return not text or bool(NO_SUB_RE.match(text))

def storyboard_label(row):
    if row.get("name"): return row["name"]
    if row.get("no") is not None: return f"第 {row['no']} 镜"
    if row.get("kind") == "card": return "片名卡"
    if row.get("kind") == "black": return "黑场"
    return f"第 {row.get('line', '?')} 行"

def storyboard_prefix(text):
    """时间前面的部分：`7 ·` → (7, '')；`第 7 镜 ·` → (7, '')；`片名 ·` → (None, '片名')。"""
    text = re.sub(r"^#+\s*", "", clean_cell(text)).strip(" ·.、:：—-–")
    if not text: return None, ""
    m = re.match(r"第?\s*(\d+)\s*(?:镜|shot)?", text, re.I)
    if m and m.start() == 0:
        return int(m.group(1)), (text[m.end():] or "").strip(" ·.、:：—-–")
    return None, text

def split_story_row(line):
    if "|" not in line: return None
    cells = [clean_cell(c) for c in line.strip().strip("|").split("|")]
    if len(cells) < 2: return None
    if not any(cells): return None
    if all(not c or re.fullmatch(r":?-{3,}:?", c) for c in cells): return None
    return cells

def parse_story_time(cell):
    """返回 (no, name, from, to, point)。读不出时间就返回 None。"""
    text = clean_cell(cell)
    if not text: return None
    m = STORY_RANGE.search(text)
    if m:
        a, b = float(m.group(1)), float(m.group(2))
        if b < a: a, b = b, a
        no, name = storyboard_prefix(text[:m.start()])
        return no, name, a, b, False
    nums = list(STORY_NUMBER.finditer(text))
    if not nums: return None
    last = nums[-1]
    no, name = storyboard_prefix(text[:last.start()])
    t = float(last.group(0))
    return no, name, t, t, True

def read_storyboard(proj):
    path = proj / "storyboard.md"
    if not path.is_file(): return None
    lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
    time_idx, sub_idx, mode_idx, no_idx = 0, 1, 2, None
    rows = []
    for lineno, raw in enumerate(lines, 1):
        cells = split_story_row(raw)
        if not cells: continue
        time_col = next((i for i, c in enumerate(cells) if re.search(r"时间|时刻|time", c, re.I)), None)
        if not rows and time_col is not None and not any(re.search(r"\d", c) for c in cells):
            time_idx, found_mode = time_col, None
            for i, c in enumerate(cells):
                if re.search(r"字幕|sub(?:title)?|caption", c, re.I): sub_idx = i
                elif re.search(r"画法|做法|mode", c, re.I): mode_idx = i
                elif re.search(r"镜头|景别", c, re.I) and found_mode is None: found_mode = i
                elif re.fullmatch(r"#|镜号|序号|no", c, re.I): no_idx = i
            if mode_idx is None and found_mode is not None: mode_idx = found_mode
            continue
        if time_idx >= len(cells): continue
        parsed = parse_story_time(cells[time_idx])
        if not parsed:
            # 兼容“片名卡 | 6.5–13.4”这类把时间写在第二列的行；只认明确区间，避免把镜号/字幕里的数字当时间。
            for i, cell in enumerate(cells[:4]):
                if i == time_idx or not STORY_RANGE.search(cell): continue
                parsed = parse_story_time(cell)
                if parsed: break
        if not parsed: continue
        no, name, a, b, point = parsed
        if no is None and no_idx is not None and no_idx < len(cells):
            no2, name2 = storyboard_prefix(cells[no_idx])
            if no2 is not None: no = no2
            if not name and name2: name = name2
        row = {"no": no, "name": name, "from": a, "to": b, "point": point,
               "sub": cells[sub_idx] if sub_idx < len(cells) else "",
               "mode": cells[mode_idx] if mode_idx < len(cells) else "",
               "line": lineno}
        text = f"{row['name']} {row['mode']}"
        row["kind"] = ("card" if CARD_RE.search(text) else
                       "black" if BLACK_RE.search(text) else
                       "no_sub" if is_no_sub(row["sub"]) else "shot")
        rows.append(row)
    return sorted(rows, key=lambda r: r["from"]) or None

def merge_storyboard(rows):
    merged = []
    for row in rows:
        if row["to"] <= row["from"]: continue
        if merged and row["from"] <= merged[-1][1] + .05:
            merged[-1] = (merged[-1][0], max(merged[-1][1], row["to"]), merged[-1][2], row)
        else:
            merged.append((row["from"], row["to"], row, row))
    return merged

def storyboard_report(proj, end, shots=None, subs=None, gap=1.5):
    """分镜表自查：时间空档/重叠/END 对不上，以及分镜里的镜头在 SHOTS 中缺函数。"""
    rows = read_storyboard(proj)
    if rows is None: return None
    errors, warnings = [], []

    # 只写一个时刻的片名卡/无字幕段：按到下一镜（或 END）补全，并提示建议写法。
    for i, row in enumerate(rows):
        if row["point"]:
            if i + 1 < len(rows):
                nxt = rows[i + 1]["from"]
            elif isinstance(end, (int, float)) and end > row["from"]:
                nxt = end
            else:
                nxt = row["from"]
            if nxt > row["from"]:
                row["to"] = nxt
                warnings.append(f"{storyboard_label(row)} 只写了时刻 {row['from']:.2f}s，"
                                f"已按 {row['from']:.2f}–{row['to']:.2f}s 处理；建议写成区间")
            else:
                warnings.append(f"{storyboard_label(row)} 只有时刻 {row['from']:.2f}s，没有区间，无法判断覆盖")

    for prev, cur in zip(rows, rows[1:]):
        delta = cur["from"] - prev["to"]
        if delta < -.05:
            errors.append(f"{storyboard_label(prev)} 与 {storyboard_label(cur)} 时间重叠 {-delta:.2f}s")

    merged = merge_storyboard(rows)
    prev_end, prev_row = 0.0, None
    for a, b, first, last in merged:
        if a - prev_end > gap:
            if prev_row is None:
                errors.append(f"开头到 {storyboard_label(first)} 开始空了 {a:.2f}s（黑屏风险）")
            else:
                errors.append(f"{storyboard_label(prev_row)}结束到{storyboard_label(first)}开始空了 "
                              f"{a - prev_end:.2f}s（黑屏风险）")
        prev_end, prev_row = max(prev_end, b), last
    if isinstance(end, (int, float)) and end > 0:
        if end - prev_end > gap:
            errors.append(f"最后一镜到 END 空了 {end - prev_end:.2f}s（黑屏风险）")
        elif prev_end > end + .5:
            errors.append(f"分镜表结束 {prev_end:.2f}s 晚于 END {end:.2f}s")

    if shots:
        ranges = []
        for shot in shots:
            try: a, b = float(shot.get("from")), float(shot.get("to"))
            except (TypeError, ValueError, AttributeError): continue
            if b > a: ranges.append((a, b))
        def uncovered(a, b):
            segs = sorted((max(a, x), min(b, y)) for x, y in ranges if y > a and x < b)
            out, cur = [], a
            for x, y in segs:
                if x > cur + .05: out.append((cur, min(x, b)))
                cur = max(cur, y)
            if cur < b - .05: out.append((cur, b))
            return out
        for row in rows:
            if row["kind"] in ("card", "black"): continue
            if re.search(r"不画|只上字|停住|提问", row["mode"]): continue
            holes = [(a, b) for a, b in uncovered(row["from"], row["to"]) if b - a > .35]
            if holes:
                holes_text = "、".join(f"{a:.2f}–{b:.2f}s" for a, b in holes)
                errors.append(f"{storyboard_label(row)}（{row['from']:.2f}–{row['to']:.2f}s）在 SHOTS 里没有对应镜头：{holes_text}")
        for shot in ranges:
            if not any(shot[0] < row["to"] and shot[1] > row["from"] for row in rows):
                warnings.append(f"SHOTS 里的 {shot[0]:.2f}–{shot[1]:.2f}s 没有出现在分镜表")
    else:
        warnings.append("film.js 没有声明 SHOTS；只能检查分镜表时间，无法核对镜头函数。"
                        "在 VK.film({ shots: SHOTS }) 里传入镜头表后可逐镜核对。")

    if subs is not None:
        def norm(text):
            return re.sub(r"[\s，。！？、；：“”‘’（）()·,\.!\?;:'\"{}!]", "", text or "")
        for row in rows:
            if row["kind"] in ("card", "black"): continue
            overlap = [s for s in subs if isinstance(s, dict) and isinstance(s.get("a"), (int, float))
                       and isinstance(s.get("b"), (int, float)) and s["a"] < row["to"] and s["b"] > row["from"]]
            if row["kind"] == "no_sub":
                if overlap:
                    warnings.append(f"{storyboard_label(row)} 标为无字幕，但 SUBS 在 "
                                    f"{row['from']:.2f}–{row['to']:.2f}s 有字幕")
                continue
            if not overlap:
                warnings.append(f"{storyboard_label(row)} 在分镜表里有字幕，但 SUBS 里没有落在该时段的条目")
            elif row["sub"] and not any(norm(row["sub"]) in norm(s.get("zh")) or norm(s.get("zh")) in norm(row["sub"]) for s in overlap):
                warnings.append(f"{storyboard_label(row)} 分镜表字幕与 SUBS 文本对不上：{row['sub'][:24]}")
    else:
        warnings.append("film.js 没有把 SUBS 传给 VK.film({ subs: SUBS })；跳过字幕对齐检查。")
    return rows, errors, warnings

def print_storyboard(proj, end, shots=None, subs=None):
    report = storyboard_report(proj, end, shots, subs)
    if report is None:
        sys.exit(f"{proj / 'storyboard.md'} 不存在")
    rows, errors, warnings = report
    for message in warnings: print("storyboard warning:", message)
    for message in errors: print("storyboard error:", message)
    if errors:
        print(f"storyboard: {len(errors)} 个错误，{len(warnings)} 个警告")
        sys.exit(1)
    print(f"storyboard: ok（{len(rows)} 行，{len(warnings)} 个警告）")

# ---------- 自检 ----------
def mask_js(src):
    """把注释和字符串换成空格，保留换行与括号：给跨帧状态启发式分析用，不是完整 JS 解析器。"""
    out = list(src); i, n, state = 0, len(src), "code"
    while i < n:
        c = src[i]
        if state == "code":
            if c == "/" and i + 1 < n and src[i + 1] == "/":
                out[i] = out[i + 1] = " "; state = "line"; i += 2
            elif c == "/" and i + 1 < n and src[i + 1] == "*":
                out[i] = out[i + 1] = " "; state = "block"; i += 2
            elif c in ("'", '"', "`"):
                out[i] = " "; state = c; i += 1
            else:
                i += 1
        elif state == "line":
            if c == "\n": state = "code"
            else: out[i] = " "
            i += 1
        elif state == "block":
            if c == "*" and i + 1 < n and src[i + 1] == "/":
                out[i] = out[i + 1] = " "; state = "code"; i += 2
            else:
                if c != "\n": out[i] = " "
                i += 1
        else:
            if c == "\\":
                out[i] = " "; i += 1
                if i < n:
                    if src[i] != "\n": out[i] = " "
                    i += 1
            elif c == state:
                out[i] = " "; state = "code"; i += 1
            else:
                if c != "\n": out[i] = " "
                i += 1
    return "".join(out)

def js_depths(masked):
    depths, depth = [], 0
    for line in masked.splitlines():
        depths.append(depth)
        for ch in line:
            if ch == "{": depth += 1
            elif ch == "}": depth = max(0, depth - 1)
    return depths

def suspicious_globals(proj):
    """找模块级可变变量在函数内被赋值的情况；--det 失败时最常见的根因。"""
    found, seen = [], set()
    for path in project_sources(proj):
        if path.suffix.lower() != ".js": continue
        try: src = path.read_text(encoding="utf-8", errors="replace")
        except OSError: continue
        masked = mask_js(src); lines = src.splitlines(); mlines = masked.splitlines()
        depths = js_depths(masked)
        names = {}
        for index, code in enumerate(mlines):
            if depths[index] > 1: continue
            m = re.match(r"\s*(?:let|var)\s+(.+)", code)
            if not m: continue
            decl = m.group(1).split("=", 1)[0]
            for name in re.findall(r"[A-Za-z_$][\w$]*", decl):
                names.setdefault(name, index + 1)
        for name, decl_line in names.items():
            pattern = re.compile(r"(?<![.\w$])" + re.escape(name) + r"\s*=(?!=)")
            for index, code in enumerate(mlines):
                if index + 1 == decl_line or not pattern.search(code): continue
                rhs = lines[index].split("=", 1)[1].strip() if "=" in lines[index] else ""
                inside = depths[index] > 1
                strong = bool(re.search(r"\bfr\b|\.bind\s*\(|=>|function\b|requestAnimationFrame|setTimeout", rhs))
                if not inside and not strong: continue
                key = (path.name, index + 1, name)
                if key in seen: continue
                seen.add(key)
                why = []
                if inside: why.append("在函数内赋值")
                if strong: why.append("右侧含 fr/回调")
                found.append({"file": path.name, "line": index + 1, "name": name,
                              "why": "、".join(why) or "模块级可变状态",
                              "code": lines[index].strip()[:140], "strong": strong})
        # 直接写 window/globalThis 也是跨帧状态的高危来源
        for index, code in enumerate(mlines):
            m = re.search(r"\b(?:window|globalThis)\.([A-Za-z_$][\w$]*)\s*=(?!=)", code)
            if not m: continue
            rhs = lines[index].split("=", 1)[1].strip() if "=" in lines[index] else ""
            inside = depths[index] > 1
            strong = bool(re.search(r"\bfr\b|\.bind\s*\(|=>|function\b|requestAnimationFrame|setTimeout", rhs))
            if not inside and not strong: continue   # 顶层挂静态数据（如 window.FOLD = …）不算跨帧状态
            key = (path.name, index + 1, m.group(1))
            if key not in seen:
                seen.add(key)
                found.append({"file": path.name, "line": index + 1, "name": m.group(1),
                              "why": "函数内写 window/globalThis" if inside else "写 window/globalThis",
                              "code": lines[index].strip()[:140], "strong": strong or inside})
    found.sort(key=lambda item: (not item["strong"], item["file"], item["line"]))
    return found

def image_difference(png_a, png_b):
    from PIL import Image
    import numpy as np
    a = Image.open(io.BytesIO(png_a)).convert("RGB")
    b = Image.open(io.BytesIO(png_b)).convert("RGB")
    aa = np.asarray(a, dtype=np.int16); bb = np.asarray(b, dtype=np.int16)
    delta = np.abs(aa - bb).max(axis=2)
    mask = delta > 8
    ratio = float(mask.mean()); mean = float(delta.mean())
    ys, xs = np.where(mask)
    bbox = [int(xs.min()), int(ys.min()), int(xs.max()) + 1, int(ys.max()) + 1] if len(xs) else None
    return a, b, delta, bbox, ratio, mean

def save_det_pair(path, a, b, delta, t, bbox, ratio):
    from PIL import Image, ImageDraw, ImageFont
    import numpy as np
    tw, th = 640, 360
    panel = Image.new("RGB", (tw * 3, th), (16, 16, 16))
    for i, im in enumerate((a, b)):
        panel.paste(im.resize((tw, th), Image.LANCZOS), (i * tw, 0))
    heat = Image.fromarray(np.uint8(np.clip(delta * 6, 0, 255))).convert("RGB")
    panel.paste(heat.resize((tw, th), Image.LANCZOS), (2 * tw, 0))
    d = ImageDraw.Draw(panel)
    try: font = ImageFont.truetype(str(font_file("JetBrainsMono.ttf") or (ENGINE / "fonts/JetBrainsMono.ttf")), 18)
    except Exception: font = ImageFont.load_default()
    d.rectangle([0, 0, tw * 3, 26], fill=(0, 0, 0))
    d.text((6, 3), f"t={t:.3f}s  diff={ratio * 100:.2f}%  bbox={bbox}", font=font, fill=(255, 230, 0))
    panel.save(path, quality=90)
    # 原尺寸标注帧：直接看到差异落在哪
    marked = a.copy(); md = ImageDraw.Draw(marked)
    if bbox: md.rectangle(bbox, outline=(255, 70, 70), width=4)
    md.rectangle([0, 0, 620, 34], fill=(0, 0, 0))
    md.text((6, 6), f"t={t:.3f}s  NOT deterministic  diff={ratio * 100:.2f}%", font=font, fill=(255, 70, 70))
    marked.save(path.with_name(path.stem + "_frame.png"))

def det(proj, n=12):
    def go(pg):
        end = pg.evaluate("END")
        r = random.Random(7)
        ts = sorted({round(r.uniform(0, end), 3) for _ in range(max(2, n))})
        first, boxes_first = {}, {}
        for t in ts:
            boxes_first[t] = pg.evaluate("(t) => recordFrame(t)", t)
            raise_if_error(pg, f"t={t:g}s")
            first[t] = pg.screenshot(type="png")
        order = ts[:]; r.shuffle(order)
        second, boxes_second = {}, {}
        for t in order:
            boxes_second[t] = pg.evaluate("(t) => recordFrame(t)", t)
            raise_if_error(pg, f"t={t:g}s")
            second[t] = pg.screenshot(type="png")
        bad = [t for t in ts if hashlib.md5(first[t]).hexdigest() != hashlib.md5(second[t]).hexdigest()]
        if not bad:
            print(f"det: deterministic（{len(ts)} 个时刻，乱序重渲逐字节一致）")
            return
        print(f"det: NOT deterministic at {bad}（{len(ts)} 个时刻）——有东西在跨帧存状态或用了 Math.random()")
        (proj / "review").mkdir(exist_ok=True)
        suspects_static = suspicious_globals(proj)
        static_hint = suspects_static[:6]
        if static_hint:
            print("  可疑全局写入（按可能性排序；修法：改成 draw 内局部变量，或每帧按 t 重算）：")
            for item in static_hint:
                print(f"    {item['file']}:{item['line']}  {item['name']}（{item['why']}）  {item['code']}")
        for t in bad:
            a, b, delta, bbox, ratio, mean = image_difference(first[t], second[t])
            print(f"  t={t:.3f}s  差异 {ratio * 100:.2f}%（平均 {mean:.1f}）  bbox={bbox}")
            # 再从一个邻近时刻跳回来，确认是不是“上一帧留下的状态”
            probe = (t + .37) % max(.001, end)
            pg.evaluate("(t) => seek(t)", probe)
            pg.evaluate("(t) => recordFrame(t)", t)
            raise_if_error(pg, f"t={t:g}s")
            probe_png = pg.screenshot(type="png")
            if hashlib.md5(probe_png).hexdigest() != hashlib.md5(first[t]).hexdigest():
                pd = image_difference(first[t], probe_png)
                print(f"    从 t={probe:.3f}s 跳回后仍不同：差异 {pd[4] * 100:.2f}%，说明状态跟着上一帧走")
            changed = []
            for name, item in ((x.get("name"), x) for x in boxes_first.get(t, []) if x.get("name")):
                other = next((y for y in boxes_second.get(t, []) if y.get("name") == name), None)
                if other and other.get("box") != item.get("box"):
                    changed.append((name, item.get("box"), other.get("box")))
            if changed:
                for name, box_a, box_b in changed[:6]:
                    print(f"    命名元素变化：{name} {box_a} → {box_b}")
            if bbox:
                near = []
                for item in boxes_first.get(t, []):
                    name = item.get("name") or ""
                    if not name or SUB_RE.search(name): continue
                    box = item.get("box") or []
                    if len(box) >= 4 and box[3] > bbox[1] and box[1] < bbox[3] and box[2] > bbox[0] and box[0] < bbox[2]:
                        near.append(name)
                if near:
                    print("    差异区域内的命名元素：" + "、".join(dict.fromkeys(near)))
                else:
                    print("    差异区域内没有命名元素（可能是未 fr.mark 的图元或手写 ctx）")
            outline = proj / f"review/det_{t:07.3f}.jpg"
            save_det_pair(outline, a, b, delta, t, bbox, ratio)
            print(f"    对照图：{outline}（另有 *_frame.png 原尺寸标注帧）")
        if not static_hint:
            print("  没有发现明显的模块级可变变量；再查闭包变量、window.* 写入，或把可疑函数体二分替换定位。")
        write_review_index(proj)
        sys.exit(1)
    with_page(proj, go)

def lint(proj):
    print("lint: 载入页面…", flush=True)
    def go(pg):
        info = pg.evaluate("""() => {
          const c = document.getElementById('stage');
          return { end: window.END, fps: window.FPS, meta: window.META || {},
                   missing: window.VK_MISSING_FONTS || [], images: window.VK_MISSING_IMAGES || [],
                   stage: c ? [c.width, c.height] : null,
                   shots: window.SHOTS || null,
                   subs: window.SUBS || null };
        }""")
        # 音效扫描占绝大多数时间：分块跑并打进度，别再让终端一声不响几分钟。
        try:
            info["events"], _ = collect_events(pg, "lint · 音效扫描")
            info["events_error"] = None
        except SystemExit as error:
            info["events"], info["events_error"] = [], (error.code if isinstance(error.code, str) else "events() 执行失败")
        except Exception as error:      # 页面抛什么错都记进报告，不要只留一个 traceback
            info["events"], info["events_error"] = [], str(error)
        return info
    info = with_page(proj, go)
    print("lint: 汇总…", flush=True)
    errors, warnings = [], []
    end, fps = info.get("end"), info.get("fps")
    if not isinstance(end, (int, float)) or end <= 0: errors.append("END 未定义或不是正数")
    if not isinstance(fps, (int, float)) or fps <= 0: errors.append("FPS 未定义或不是正数")
    if info.get("events_error"): errors.append("events() 抛错：" + str(info["events_error"]))
    if info.get("missing"): errors.append("字体未加载：" + "、".join(info["missing"]))
    if info.get("images"): errors.append("位图素材未加载：" + "、".join(info["images"]))
    if info.get("stage") != [1920, 1080]: errors.append(f"stage 画布是 {info.get('stage')}，应为 1920×1080")
    meta = info.get("meta") or {}
    if not meta.get("title"): warnings.append("meta.title 为空")
    known = KNOWN_SFX
    hushes = []
    for event in info.get("events") or []:
        if not isinstance(event, (list, tuple)) or len(event) < 2: continue
        when, name = event[0], event[1]; params = event[2] if len(event) > 2 and isinstance(event[2], dict) else {}
        if name not in known: errors.append(f"未知音效 {name!r} @ {when}s")
        if not isinstance(when, (int, float)) or when < 0 or (isinstance(end, (int, float)) and when > end + .001):
            errors.append(f"音效 {name} @ {when} 超出 0–{end}s")
        if name == "hush" and isinstance(when, (int, float)):
            hushes.append((when, when + float(params.get("dur", 2.5))))
    for event in info.get("events") or []:
        if not isinstance(event, (list, tuple)) or len(event) < 2: continue
        when, name = event[0], event[1]
        if name == "hush" or not isinstance(when, (int, float)): continue
        for a, b in hushes:
            if a + .05 < when < b - .05:
                warnings.append(f"{name} @ {when}s 落在 hush {a:.2f}–{b:.2f}s 内，会被静音")
    for key in ("noise", "silence"):
        for item in meta.get(key) or []:
            if not isinstance(item, (list, tuple)) or len(item) not in (2, 3):
                errors.append(f"meta.{key} 的条目应为 [起, 止] 或 [起, 止, 强度]：{item!r}"); continue
            a, b = item[0], item[1]
            if not isinstance(a, (int, float)) or not isinstance(b, (int, float)) or b < a:
                errors.append(f"meta.{key} 区间无效：{item!r}")
            elif isinstance(end, (int, float)) and (a < 0 or b > end + .001):
                errors.append(f"meta.{key} 区间 {a}–{b}s 超出 0–{end}s")
    src = "\n".join(p.read_text(encoding="utf-8", errors="replace")
                    for p in project_sources(proj) if p.suffix.lower() == ".js")
    if re.search(r"Math\.random\s*\(", src): errors.append("工程用了 Math.random()，--det 会失败；改用 rng(seed)")
    if re.search(r"Date\.now\s*\(", src): errors.append("工程用了 Date.now()，--det 会失败；时间只从 t 取")
    for item in suspicious_globals(proj):
        if item["strong"]:
            warnings.append(f"模块级可变状态 {item['name']}（{item['file']}:{item['line']}，{item['why']}）"
                            f"在 draw 里赋值；如果它保存跨帧状态，--det 会失败")
    report = storyboard_report(proj, end, info.get("shots"), info.get("subs"))
    if report:
        _, sb_errors, sb_warnings = report
        errors.extend(sb_errors); warnings.extend(sb_warnings)
    for message in warnings: print("lint warning:", message)
    for message in errors: print("lint error:", message)
    if errors:
        print(f"lint: {len(errors)} 个错误，{len(warnings)} 个警告")
        sys.exit(1)
    print(f"lint: ok（{len(warnings)} 个警告）")

def sample_times(end, interval):
    n = max(1, int(math.ceil(end / max(.05, interval))))
    return [round(i * end / n, 3) for i in range(n)]

# 像素兜底：手写 ctx / 渐变不会被 recordFrame 记到。
# 做法是整帧 - 纯背景帧的差分：背景（含 B 的整幅插画）两边都有，不算内容；
# 字幕带里与背景不同的像素才是真正越界的东西。
BAND_DIFF = 10     # 像素差阈值（0–255）
BAND_RATIO = .002  # 超过阈值的像素占比
BAND_MEAN = 1.5    # 平均像素差

def analyze_band_diff(full_png, bg_png, safe_y=SAFE_Y, diff_max=BAND_DIFF):
    from PIL import Image, ImageChops
    import numpy as np
    safe_y = int(safe_y)
    full_im = Image.open(io.BytesIO(full_png)).convert("L")
    w, h = full_im.size
    box = (0, safe_y + 1, w, h)
    bg_im = Image.open(io.BytesIO(bg_png)).convert("L")
    a = np.asarray(ImageChops.difference(full_im.crop(box), bg_im.crop(box)), dtype=np.float32)
    mask = a > diff_max
    ratio = float(mask.mean())
    mean = float(a.mean())
    ys, xs = np.where(mask)
    bbox = ([int(xs.min()), int(ys.min()) + safe_y + 1,
             int(xs.max()) + 1, int(ys.max()) + safe_y + 2] if len(xs) else None)
    return ratio, mean, bbox

def band_suspects(boxes, diff_bbox, safe_y, limit=4):
    """把像素差异区域附近的命名元素找出来，报告里直接写名字而不是只给时刻。"""
    if not boxes:
        return []
    x0, y0, x1, y1 = diff_bbox if diff_bbox else (0, safe_y + 1, 1920, 1080)
    hits = []
    for item in boxes:
        name = item.get("name") or ""
        if SUB_RE.search(name):
            continue
        box = item.get("box") or []
        if len(box) < 4 or box[3] <= safe_y:
            continue
        if box[0] > x1 or box[2] < x0 or box[1] > y1 or box[3] < y0:
            continue
        hits.append(item)
    hits.sort(key=lambda item: item["box"][3], reverse=True)
    return hits[:limit]

def band_scan(pg, times, safe_y=SAFE_Y, diff_max=BAND_DIFF, ratio_max=BAND_RATIO,
              mean_max=BAND_MEAN, out_dir=None, strict=False, hint=""):
    """隐藏字幕后逐帧比较整帧与纯背景帧；手写 ctx、柔边渐变也会被像素抓到。

    默认用 __vkSolid 出“实心内容帧”：跳过 bloom、fr.glow/spark/comet/flash 和柔边。
    辉光是气氛，不算装置越界；实心主体和手写 ctx 仍然会被查到。
    strict=True 时连辉光一起查（容易把贴地的光晕当成越界）。"""
    from PIL import Image, ImageDraw
    safe_y = int(safe_y)
    if not pg.evaluate("typeof window.__vkBackground === 'function'"):
        print("band: 引擎没有 __vkBackground（旧版 vk.js）；跳过像素检查", file=sys.stderr)
        return []
    if pg.evaluate("window.__vkTheme || 'night'") == "flat":
        print("band: flat 场景整幅是插画底，跳过像素检查；装置请用 fr.mark 命名，靠 --check-safe 的包围盒")
        return []
    has_solid = pg.evaluate("typeof window.__vkSolid === 'function'")
    if not strict and not has_solid:
        print("band: 引擎没有 __vkSolid（旧版 vk.js）；本次连辉光一起查，贴地光晕可能误报", file=sys.stderr)
    pg.evaluate("() => { if (window.VKit) window.VKit.subs = function () {}; }")
    flagged = []
    print(f"band: 采样 {len(times)} 个时刻，每个时刻 2 张截图；耗时随帧数线性增长{hint}", flush=True)
    started = time.monotonic()
    step = max(1, len(times) // 5)
    for index, t in enumerate(times, 1):
        if strict or not has_solid:
            pg.evaluate("(t) => seek(t)", t)
        else:
            pg.evaluate("(t) => window.__vkSolid(t)", t)
        raise_if_error(pg, f"t={t:g}s")
        full = pg.screenshot(type="png")
        pg.evaluate("(t) => window.__vkBackground(t)", t)
        raise_if_error(pg, f"t={t:g}s")
        bg = pg.screenshot(type="png")
        ratio, mean, bbox = analyze_band_diff(full, bg, safe_y, diff_max)
        if ratio <= ratio_max and mean <= mean_max:
            if index % step == 0 or index == len(times):
                _print_eta("band", index, len(times), started)
            continue
        boxes = pg.evaluate("(t) => recordFrame(t)", t)
        suspects = band_suspects(boxes, bbox, safe_y)
        item = {"t": t, "ratio": ratio, "mean": mean, "bbox": bbox, "suspects": suspects}
        if out_dir is not None and len(flagged) < 12:
            out_dir.mkdir(parents=True, exist_ok=True)
            im = Image.open(io.BytesIO(full)).convert("RGB")
            draw = ImageDraw.Draw(im)
            draw.line([(0, safe_y), (im.width, safe_y)], fill=(255, 70, 70), width=3)
            for who in suspects:
                box = who["box"]
                draw.rectangle(box, outline=(255, 210, 60), width=3)
            path = out_dir / f"band_{t:07.2f}.png"; im.save(path)
            item["path"] = path
        flagged.append(item)
        if index % step == 0 or index == len(times):
            _print_eta("band", index, len(times), started)
    if out_dir is not None and flagged:
        write_review_index(out_dir.parent)
    if not flagged:
        mode = "辉光一起查" if strict or not has_solid else "忽略辉光/柔边"
        print(f"band: ok（{len(times)} 个采样时刻，字幕已隐藏，{mode}，y≤{safe_y} 与背景一致）")
        return flagged
    print(f"band: {len(flagged)} 个时刻字幕带里有非字幕内容（y>{safe_y}）")
    for item in flagged:
        where = f"，{item['path']}" if item.get("path") else ""
        bbox = f"  bbox={item['bbox']}" if item.get("bbox") else ""
        if item.get("suspects"):
            names = "、".join(f"{s.get('name') or '未命名'}{s['box']}" for s in item["suspects"])
            names = f"  疑似：{names}"
        elif item.get("bbox"):
            names = "  疑似：没有命名元素（手写 ctx 或未 fr.mark 的装置）"
        else:
            names = ""
        print(f"  t={item['t']:.2f}s  与背景差 {item['ratio'] * 100:.2f}%（平均 {item['mean']:.1f}）{bbox}{names}{where}")
    print("  提示：像素检查已忽略 bloom 与 fr.glow/spark/comet/flash；装置用 fr.mark('名字', …) 包住可直接报名字。"
          "要连辉光一起查加 --band-strict；阈值用 --band-diff / --band-ratio 调。")
    print("  如果天空/地面写在 look.under 里却整段误报：under 的回调只能用参数 ctx，不能用 fr.*/fr.x——"
          "后者画在内容层，背景差分会把整幅背景当成越界。")
    return flagged

def check_safe(proj, interval=0.5, safe_y=SAFE_Y, diff_max=BAND_DIFF, ratio_max=BAND_RATIO,
               strict=False, fast=False):
    def go(pg):
        end = pg.evaluate("END")
        if not isinstance(end, (int, float)) or end <= 0:
            sys.exit("END 未定义或不是正数")
        times = sample_times(end, interval)
        flat = pg.evaluate("window.__vkTheme || 'night'") == "flat"
        print(f"check-safe: 全片 {end:g}s，采样 {len(times)} 个时刻（间隔 {interval:g}s），"
              f"含包围盒 + 像素两遍" + ("（已启用 --fast）" if fast else "；要更少帧加 --fast"), flush=True)
        groups = {}
        started = time.monotonic()
        step = max(1, len(times) // 5)
        for index, t in enumerate(times, 1):
            boxes = pg.evaluate("(t) => recordFrame(t)", t)
            raise_if_error(pg, f"t={t:g}s")
            frame_counts = {}
            for item in boxes:
                name = item.get("name") or ""
                if SUB_RE.search(name or ""): continue
                if flat and not name: continue   # B 的整幅插画都在前景层，未命名图元是背景；装置请 fr.mark 命名
                box = item.get("box") or [0, 0, 0, 0]
                if len(box) < 4 or box[3] <= safe_y: continue
                key = name or f"未命名 {item.get('kind') or '?'}"
                frame_counts[key] = frame_counts.get(key, 0) + 1
                runs = groups.setdefault(key, [])
                if runs and t - runs[-1]["t1"] <= interval * 1.6:
                    run = runs[-1]; run["t1"] = t; run["frames"] += 1
                    run["max_per_frame"] = max(run["max_per_frame"], frame_counts[key])
                    if box[3] > run["worst"][3]: run["worst"] = box
                else:
                    runs.append({"t0": t, "t1": t, "frames": 1, "max_per_frame": frame_counts[key], "worst": box})
            if index % step == 0 or index == len(times):
                _print_eta("bbox", index, len(times), started)
        if not groups:
            print(f"bbox: ok（y≤{safe_y}，{len(times)} 个采样时刻）")
        else:
            total = sum(len(runs) for runs in groups.values())
            print(f"bbox: {total} 段越界（y>{safe_y}，{len(times)} 个采样时刻）")
            for key, runs in groups.items():
                for run in runs:
                    extra = f"，每帧最多 {run['max_per_frame']} 个" if key.startswith("未命名") else ""
                    print(f"  {key}: {run['t0']:.2f}–{run['t1']:.2f}s（{run['frames']} 帧{extra}），"
                          f"最低 y={run['worst'][3]}，示例 bbox={run['worst']}")
            print("  提示：字幕由 K.subs 自动标成「字幕」；装置用 fr.mark('名字', …) 包住，报告里就能看到名字。")
        flagged = band_scan(pg, times, safe_y, diff_max, ratio_max, out_dir=proj / "review",
                            strict=strict, hint="（--fast）" if fast else "")
        if not groups and not flagged:
            print(f"safe: ok（{len(times)} 个采样时刻，包围盒与像素都在安全区内）")
        else:
            print(f"safe: 不通过（包围盒 {sum(len(v) for v in groups.values())} 段，像素 {len(flagged)} 个时刻）")
            sys.exit(1)
    with_page(proj, go)

def check_band(proj, interval=0.5, safe_y=SAFE_Y, diff_max=BAND_DIFF, ratio_max=BAND_RATIO,
               strict=False, fast=False):
    def go(pg):
        end = pg.evaluate("END")
        if not isinstance(end, (int, float)) or end <= 0:
            sys.exit("END 未定义或不是正数")
        if band_scan(pg, sample_times(end, interval), safe_y, diff_max, ratio_max,
                     out_dir=proj / "review", strict=strict,
                     hint="（--fast）" if fast else ""):
            sys.exit(1)
    with_page(proj, go)

def check_overlap(proj, interval=1.0, min_ratio=0.02, fast=False):
    def inter(a, b):
        x0, y0 = max(a[0], b[0]), max(a[1], b[1]); x1, y1 = min(a[2], b[2]), min(a[3], b[3])
        return max(0, x1 - x0) * max(0, y1 - y0)
    def area(box):
        return max(0, box[2] - box[0]) * max(0, box[3] - box[1])
    def allows(value):
        if value is None: return set()
        if isinstance(value, str): return {value}
        if isinstance(value, (list, tuple)): return {str(x) for x in value}
        return set()
    def go(pg):
        end = pg.evaluate("END")
        if not isinstance(end, (int, float)) or end <= 0:
            sys.exit("END 未定义或不是正数")
        runs = {}
        named_seen = False
        allowed = 0
        times = sample_times(end, interval)
        print(f"overlap: 全片 {end:g}s，采样 {len(times)} 个时刻（间隔 {interval:g}s）"
              + ("（已启用 --fast）" if fast else "；要更少帧加 --fast"), flush=True)
        started = time.monotonic()
        step = max(1, len(times) // 5)
        for index, t in enumerate(times, 1):
            boxes = [b for b in pg.evaluate("(t) => recordFrame(t)", t) if b.get("name")]
            raise_if_error(pg, f"t={t:g}s")
            if boxes: named_seen = True
            for i in range(len(boxes)):
                for j in range(i + 1, len(boxes)):
                    name_a, name_b = boxes[i]["name"], boxes[j]["name"]
                    allow_a, allow_b = allows(boxes[i].get("allow")), allows(boxes[j].get("allow"))
                    if "all" in allow_a or "all" in allow_b or name_b in allow_a or name_a in allow_b:
                        allowed += 1
                        continue
                    best_hit, best_small, best_box = 0, 0, boxes[j]["box"]
                    for pa in boxes[i].get("parts") or [boxes[i]["box"]]:
                        for pb in boxes[j].get("parts") or [boxes[j]["box"]]:
                            hit, small = inter(pa, pb), min(area(pa), area(pb))
                            if small > 0 and hit > best_hit:
                                best_hit, best_small, best_box = hit, small, pb
                    if best_hit >= 400 and best_small > 0 and best_hit / best_small >= min_ratio:
                        key = " × ".join(sorted([name_a, name_b]))
                        items = runs.setdefault(key, [])
                        if items and t - items[-1]["t1"] <= interval * 1.6:
                            run = items[-1]; run["t1"] = t; run["frames"] += 1
                            if best_hit / best_small > run["ratio"]:
                                run["ratio"], run["area"], run["box"] = best_hit / best_small, best_hit, best_box
                        else:
                            items.append({"t0": t, "t1": t, "frames": 1,
                                          "ratio": best_hit / best_small, "area": best_hit, "box": best_box})
            if index % step == 0 or index == len(times):
                _print_eta("overlap", index, len(times), started)
        tail = f"（另有 {allowed} 对按 allow 跳过）" if allowed else ""
        if not named_seen:
            print("overlap: 没有命名的元素；先用 fr.mark('名字', …) 包住装置再查遮挡")
            return
        if not runs:
            print(f"overlap: ok（{len(times)} 个采样时刻）{tail}")
            return
        print(f"overlap: {sum(len(v) for v in runs.values())} 段相交{tail}")
        for key, items in runs.items():
            for run in items:
                print(f"  {key}: {run['t0']:.2f}–{run['t1']:.2f}s（{run['frames']} 帧），"
                      f"最大实际相交 {run['area']:.0f}px²（占较小图元 {run['ratio'] * 100:.0f}%），"
                      f"示例 bbox={run['box']}")
        print("  提示：有意让两个装置相交时，用 fr.mark('声波圈', () => {…}, {allow:'你'}) 登记。")
        sys.exit(1)
    with_page(proj, go)

# ---------- 版本差分 ----------
def extract_frame(video, t):
    try:
        r = subprocess.run([ffmpeg_bin(), "-v", "error", "-nostdin", "-ss", f"{t:.3f}",
                            "-i", str(video), "-frames:v", "1",
                            "-f", "image2pipe", "-vcodec", "png", "-"], capture_output=True)
    except FileNotFoundError:
        sys.exit(f"找不到 ffmpeg（{ffmpeg_bin()}）：请确认补充包已安装，或把 ffmpeg 放进 PATH")
    if r.returncode != 0 or not r.stdout:
        sys.exit(f"抽帧失败 {video} @ {t:.2f}s：{r.stderr.decode('utf-8', 'replace').strip()}")
    return r.stdout

def diff_videos(a, b, samples=8, out=None):
    from PIL import Image, ImageChops, ImageDraw, ImageFont
    a, b = Path(a), Path(b)
    if not a.exists(): sys.exit(f"找不到 {a}")
    if not b.exists(): sys.exit(f"找不到 {b}")
    da = probe_video(a).get("duration"); db = probe_video(b).get("duration")
    if not da or not db:
        sys.exit("读不到视频时长：ffprobe 不存在时会退回 ffmpeg -i 解析，两者都没成功。\n"
                 "  请确认 PATH 里有可用的 ffmpeg（补充包只带 ffmpeg，不带 ffprobe）。")
    if abs(da - db) > .15:
        print(f"注意：时长不一致 A={da:.2f}s B={db:.2f}s，按较短者比较")
    dur = min(da, db); samples = max(2, min(int(samples), 24))
    times = [(i + .5) * dur / samples for i in range(samples)]
    tw, th, cols = 480, 270, 3
    out_img = Image.new("RGB", (cols * tw, samples * th), (16, 16, 16))
    draw = ImageDraw.Draw(out_img)
    try: font = ImageFont.truetype(str(font_file("JetBrainsMono.ttf") or (ENGINE / "fonts/JetBrainsMono.ttf")), 18)
    except Exception: font = ImageFont.load_default()
    print(f"diff: {a.name} ↔ {b.name}，{samples} 个时刻")
    print("  时刻     平均差  变化像素  bbox")
    for row, t in enumerate(times):
        ia = Image.open(io.BytesIO(extract_frame(a, t))).convert("RGB").resize((tw, th), Image.LANCZOS)
        ib = Image.open(io.BytesIO(extract_frame(b, t))).convert("RGB").resize((tw, th), Image.LANCZOS)
        gray = ImageChops.difference(ia, ib).convert("L")
        hist = gray.histogram(); total = max(1, sum(hist))
        changed = sum(hist[16:]) / total * 100
        mean = sum(i * c for i, c in enumerate(hist)) / total
        mask = gray.point(lambda v: 255 if v > 24 else 0)
        bbox = mask.getbbox()
        heat = Image.merge("RGB", (gray.point(lambda v: min(255, v * 6)), gray, gray))
        x = 0; y = row * th
        out_img.paste(ia, (x, y)); out_img.paste(ib, (x + tw, y)); out_img.paste(heat, (x + 2 * tw, y))
        label = f"{t:.2f}s  mean={mean:.1f}  changed={changed:.1f}%"
        draw.rectangle([x, y, x + 500, y + 24], fill=(0, 0, 0))
        draw.text((x + 5, y + 3), label, font=font, fill=(255, 230, 0))
        print(f"  {t:7.2f}  {mean:7.2f}  {changed:6.1f}%  {bbox}")
    out_path = Path(out) if out else a.with_name(a.stem + "_diff.jpg")
    out_img.save(out_path, quality=88)
    print("diff:", out_path)

# ---------- 主入口 ----------
def _hard_exit(code=0):
    """命令收尾后立即退出。Playwright 驱动偶尔在解释器退出阶段互相等待，
    表现为“输出已经打印完整，进程却还要挂一两分钟”；这里绕开退出清理。"""
    for stream in (sys.stdout, sys.stderr):
        try: stream.flush()
        except Exception: pass
    os._exit(code if isinstance(code, int) else 1)

def main(a):
    if any(tok in HELP_TOKENS for tok in a): print_help(0)
    reject_flags(a, USAGE_REQUIRES, COMPAT_FLAGS)
    if not a: print_help(0)
    crf = as_float(flag_value(a, "--crf", "14"), "--crf")
    preset = flag_value(a, "--preset", "medium")
    clean = "--clean-parts" in a
    keep = not clean
    fresh = "--fresh" in a
    fast = "--fast" in a   # 检查类命令的采样间隔翻倍，帧数减半

    def interval_of(name, default, fast_default=None):
        given = flag_value(a, name)
        if given is not None: return as_float(given, name)
        return fast_default if (fast and fast_default is not None) else default
    if "--diff" in a:
        vals = flag_args(a, "--diff")
        if len(vals) < 2: sys.exit("用法：python render.py --diff A.mp4 B.mp4 [--samples 8] [--out 结果.jpg]")
        diff_videos(vals[0], vals[1], as_int(flag_value(a, "--samples"), "--samples", 8), flag_value(a, "--out"))
        sys.exit()
    if a[0].startswith("--"):
        sys.exit("第一个参数是工程目录，例如：python render.py <工程> --sheet 16")
    proj = Path(a[0]).resolve()
    if not (proj / "film.js").exists(): sys.exit(f"{proj} 里没有 film.js")
    (proj / "renders").mkdir(exist_ok=True)
    apply_fontconfig_env()
    warn_missing_fonts()
    if "--lint" in a:
        lint(proj)
    elif "--storyboard" in a:
        meta = project_meta(proj)
        print_storyboard(proj, meta["end"], meta.get("shots"), meta.get("subs"))
    elif "--check-safe" in a:
        check_safe(proj, interval_of("--check-safe", 0.5, 1.0),
                   as_float(flag_value(a, "--safe-y", str(SAFE_Y)), "--safe-y"),
                   as_float(flag_value(a, "--band-diff", str(BAND_DIFF)), "--band-diff"),
                   as_float(flag_value(a, "--band-ratio", str(BAND_RATIO)), "--band-ratio"),
                   "--band-strict" in a, fast)
    elif "--check-band" in a:
        check_band(proj, interval_of("--check-band", 0.5, 1.0),
                   as_float(flag_value(a, "--safe-y", str(SAFE_Y)), "--safe-y"),
                   as_float(flag_value(a, "--band-diff", str(BAND_DIFF)), "--band-diff"),
                   as_float(flag_value(a, "--band-ratio", str(BAND_RATIO)), "--band-ratio"),
                   "--band-strict" in a, fast)
    elif "--overlap" in a:
        check_overlap(proj, interval_of("--overlap", 1.0, 2.0), fast=fast)
    elif "--web" in a:
        web(proj, flag_value(a, "--web"), kb=as_int(flag_value(a, "--kb"), "--kb", None))
    elif "--concat" in a and not ({"--only", "--parts", "--jobs"} & set(a)):
        concat_existing(proj, flag_value(a, "--concat"), keep, force="--force" in a)
    elif "--serve" in a:
        try:
            srv, url = serve(proj, 8765)
        except OSError:
            srv, url = serve(proj, 0)
            print("8765 被占用，改用", url)
        print("预览:", url + "?play", "（实时播放）")
        print("  冻结帧:", url + "?t=41", "（把 41 换成任意时刻；页面出错会显示在画面上）")
        review_page = write_review_index(proj)
        if review_page:
            print("  审片:", url + "review/index.html", "（缩略图网格，每 5 秒自动刷新）")
        else:
            print("  审片：还没有 review/ 图；先跑 --sheet / --stills / --check-safe")
        print("  Ctrl+C 结束")
        try: threading.Event().wait()
        except KeyboardInterrupt: pass
    elif "--stills" in a:
        ts = [as_float(x, "--stills") for x in flag_args(a, "--stills")]
        if not ts: sys.exit("--stills 后面写时刻，例如 --stills 2.5 8.5")
        stills(proj, ts, flag_args(a, "--mark") if "--mark" in a else None)
    elif "--strip" in a:
        vals = flag_args(a, "--strip")
        if len(vals) < 2: sys.exit("用法：--strip 起 止 [帧数]，例如 --strip 8.2 9.2 24")
        strip(proj, as_float(vals[0], "--strip 起点"), as_float(vals[1], "--strip 终点"),
              as_int(vals[2] if len(vals) > 2 else None, "--strip 帧数", 12))
    elif "--sheet" in a:
        from_video = flag_value(a, "--from")
        if from_video:
            video = Path(from_video)
            if not video.is_absolute() and not video.exists(): video = proj / video
            sheet_video(proj, video, flag_args(a, "--sheet"))
        else:
            sheet(proj, flag_args(a, "--sheet"))
    elif "--motion" in a:
        vals = flag_args(a, "--motion")
        if len(vals) < 2: sys.exit("用法：--motion 起 止 [帧数]")
        t0, t1 = as_float(vals[0], "--motion 起点"), as_float(vals[1], "--motion 终点")
        n = max(2, as_int(vals[2] if len(vals) > 2 else None, "--motion 帧数", 12))
        sheet(proj, [repr(round(t0 + (t1 - t0) * k / (n - 1), 3)) for k in range(n)], f"motion_{t0:g}-{t1:g}")
    elif "--clips" in a:
        clips(proj, parse_clip_specs(flag_args(a, "--clips")), flag_value(a, "--out"), crf, preset, keep)
    elif "--preview" in a:
        vals = flag_args(a, "--preview")
        if len(vals) < 2: sys.exit("用法：--preview 起 止 [名字]")
        preview_clip(proj, as_float(vals[0], "--preview 起点"), as_float(vals[1], "--preview 终点"),
                     vals[2] if len(vals) > 2 else None)
    elif "--clip" in a:
        vals = flag_args(a, "--clip")
        if len(vals) < 2: sys.exit("用法：--clip 起 止 [名字]")
        frames(proj, proj / f"renders/{vals[2] if len(vals) > 2 else '_clip'}.mp4",
               as_float(vals[0], "--clip 起点"), as_float(vals[1], "--clip 终点"), crf, preset)
    elif "--events" in a: events(proj)
    elif "--det" in a: det(proj, as_int(flag_value(a, "--det"), "--det", 12))
    elif "--only" in a or "--parts" in a or "--jobs" in a:
        only = None
        if "--only" in a:
            tokens = []
            for value in flag_args(a, "--only"):
                tokens.extend(x.strip() for x in value.split(",") if x.strip())
            if not tokens: sys.exit("--only 后面写镜号、名字或时间区间，例如 --only 3 或 --only 开场")
            only = tokens
        segments = parse_clip_specs(flag_args(a, "--parts")) if "--parts" in a else None
        jobs = as_int(flag_value(a, "--jobs"), "--jobs", min(4, max(1, os.cpu_count() or 4)))
        frames_parallel(proj, proj / "renders/raw.mp4", jobs, crf, preset, keep, fresh, only, segments,
                        join="--concat" in a)
    else:
        frames(proj, proj / "renders/raw.mp4", crf=crf, preset=preset)

if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except SystemExit as exc:
        if isinstance(exc.code, str):
            print(exc.code, file=sys.stderr)
            _hard_exit(1)
        _hard_exit(exc.code or 0)
    except KeyboardInterrupt:
        _hard_exit(130)
    _hard_exit(0)

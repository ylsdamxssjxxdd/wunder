# wunder（心舰）宣传片

| 影片 | 时长 | 画幅 | 分辨率 |
| --- | --- | --- | --- |
| 短版本.mp4 | 55 秒 | 9:16 | 1080×1920 |
| 长版本.mp4 | 3 分钟 | 16:9 | 1920×1080 |

两版均为 30 fps。编辑 `配文/短版本.txt` 或 `配文/长版本.txt` 可调整字幕与片名。每行依次填写时间、片名与台词，用 `|` 分隔。竖屏字幕可以写 `\n` 换行。片尾文字来自 `配文/共用字卡.txt`。

- `制作脚本/reels.py` 使用成片秒数驱动场景和字幕。`flightpath.py` 控制飞行和上升，`staging.py` 控制机位、朝向、焦距和横滚。
- `制作脚本/whale.py` 合成心舰的鲸啸。`CALLS` 中每项依次为起始秒数、发声时长、基频、相对音量和声调，55 与 180 分别对应短版和长版。
- `制作脚本/framing.py` 按画幅调整舰体取景。
- `制作脚本/export_reel.py` 定义配乐段落并导出 H.264/AAC。编码使用 `slow` 预设和 CRF 24，短版和长版的 `maxrate` 分别为 3.6 和 3.2 Mbps，实际平均码率随画面变化。短版保留受限基线编码、单参考帧和 1 秒关键帧间隔，索引置于文件头。
- `动效分镜.md` 记录主要镜头在两版中的位置。

## 渲染

需要 Bash、`flock`、Python 3（NumPy、Pillow、OpenCV）、GCC、OpenGL/EGL 开发库、支持 `libx264` 的 FFmpeg、Noto CJK、DejaVu 和 Liberation 字体。模型和实拍参考素材保存在宣传片项目中。将 `WUNDER_MEDIA` 指向含 `wunder.glb` 和 `art/` 的资源目录。

```bash
media='/实际路径/wunder宣传片/资源'
WUNDER_MEDIA="$media" bash 'docs/宣传片/制作脚本/render.sh' --frame 短版本 18.6
WUNDER_MEDIA="$media" bash 'docs/宣传片/制作脚本/render.sh' 短版本 长版本
```

从宣传片项目的 `资源/制作脚本/render.sh` 运行时，脚本会自动读取 `资源/` 和同级的 `配文/`。可用 `WUNDER_COPY` 指定配文目录。默认输出到当前目录下的 `temp/宣传片渲染/`，也可通过 `WUNDER_BUILD` 指定输出位置。

## 封面

`render.sh` 导出时会将各自的最后一帧作为 MP4 内嵌封面，并在输出目录的 `封面/` 下另存同名 JPG。发布平台若自行截取缩略图，可手动上传对应的 JPG。这不会改变正片的第一帧。

## 素材来源

舰体采用 Moon ji woo 的 [AAA Wunder (Remake!!)](https://sketchfab.com/3d-models/aaa-wunder-remake-ea08cb9c7e9a4dbeb7cd07449159b1c7)，按 [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/) 许可重新布光、上色和编排动画。原画、角色图和参考图各有其权利归属。

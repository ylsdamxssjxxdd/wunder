# wunder · 心舰天使光环

这里的六张透明 PNG 是正式原稿（16/20/24/32/64/128）。小尺寸以 24px 原稿为基准：20/16 由 24 按同一调色板与描边权重降采样，32 由 24 放大，四个小尺寸共用宽光环、紫色双翼和橙色翼眼，中央光柱统一为橙边 + 金橙芯（`#fc641f` / `#ffb431`）。保留 `eva01-head` 和 `eva01-mark` 文件名，兼容现有安装、升级和网页资源路径。

更换原稿后在仓库根目录依次执行（需要 Pillow 和 NumPy）：

```sh
python scripts/generate_eva01_icons.py
python scripts/generate_eva01_mark.py
python scripts/generate_installer_banner.py
python scripts/generate_linux_banner_logo.py
```

Windows 图标使用多尺寸 DIB 以兼容旧版资源编译器，含 20px 帧（Win7 125% DPI）且透明区写入 AND 掩码，兼顾 Classic 主题下的剪影。`crates/wunder-desktop/frontend/assets/app-icon-{16,20,24,32}.{png,rgba}` 供标题栏、通知与托盘按实际像素尺寸直接显示。macOS 在打包时从 512 像素 PNG 生成 ICNS。

## 图形出处

片尾舰形参考：wunder 宣传片《长版本》末帧。原片采用 Moon ji woo 的 AAA Wunder (Remake!!)（CC BY 4.0），https://sketchfab.com/3d-models/aaa-wunder-remake-ea08cb9c7e9a4dbeb7cd07449159b1c7 。许可：https://creativecommons.org/licenses/by/4.0/ 。本稿按画面重绘并简化，调整了比例与颜色。

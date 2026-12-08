# rustbuilder 运行时包

给智能体离线构建 Rust 程序用的自包含工具链包。随 wunder 运行时目录分发：

```
config/runtime/linux-arm64/rustbuilder-linux-arm64.tar.gz
```

容器启动时由 `scripts/docker-rust-entry.sh` 解包到持久缓存目录，并导出
`WUNDER_RUSTBUILDER_ROOT`；构建过程全程禁网，依赖只来自包内 vendor 快照。

## 目录

| 路径 | 用途 |
| --- | --- |
| `toolchains/stable-*/` | 固定稳定版 Rust（宿主架构），带 aarch64/x86_64 标准库 |
| `toolchains/nightly-*/` | 固定 nightly + rust-src，win7 目标用它 `-Z build-std` 重建 std |
| `mingw-i686-windows-gnu/` | 32 位 Windows 交叉链接器、CRT 与导入库（含 DW2 libgcc_eh） |
| `tools/zig/` | 自带的 zig 交叉链接器，产出 glibc 2.17 起的 Linux 二进制 |
| `vendor/` | cargo vendor 快照，唯一的依赖来源 |
| `catalog.json` | vendor 里可用的 crate 名称与版本 |
| `slint/vendor/` | wunder 的 Slint 补丁源码（i-slint-*、winit、softbuffer、fontique、parley 等） |
| `templates/` | 命令行与 Slint 桌面项目模板 |
| `env.sh` | 环境探测（`RB_STABLE`、`RB_VENDOR`、`RB_MINGW`、`RB_ZIG` 等） |

## 目标

| 名称 | triple | 说明 |
| --- | --- | --- |
| `linux-arm64` | `aarch64-unknown-linux-gnu` | ELF64，glibc ≥ 2.17 |
| `linux-x64` | `x86_64-unknown-linux-gnu` | ELF64，glibc ≥ 2.17 |
| `win7-x86` | `i686-win7-windows-gnu` | 32 位 PE，Win7 兼容，静态 CRT |

## 约束

- 不联网：`CARGO_NET_OFFLINE=true`，`[source.crates-io]` 固定替换为 `vendor/`。
- 不写包目录：`CARGO_HOME` 落在工作区缓存（`env.sh` 的 `rb_cargo_home`）。
- 不自带字体：Slint 走系统字体（sandbox 挂载了 `config/fonts`），
  编译期设 `RUST_FONTCONFIG_DLOPEN=1` 以免依赖 `libfontconfig1-dev`。
- 该包由 `builders/pack-rustbuilder.sh` 从相邻的离线 SDK 打包生成，不要手工改包内文件。

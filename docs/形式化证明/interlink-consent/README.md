# 设备互通授权

2026-12-12。模型假定本机同意共享且网络可用。`connected` 表示云端允许建立互通连接。实际隧道握手、审批和断线由服务端与本机的集成测试覆盖。

`admin`、`user` 对应 `CloudDeviceInterlinkPatch` 的 `interlink_enabled`、`user_interlink_enabled`。管理端只写第一项，云端版的设备开关只写第二项。命令、隧道和实时线程订阅都以 `allows_interlink()` 判定两项权限。

```mermaid
stateDiagram-v2
    state "双方允许" as Both
    state "管理员已停用" as AdminOff
    state "用户已停用" as UserOff
    state "绕过管理员停用" as BadAdmin
    state "覆盖用户停用" as BadUser
    [*] --> Both
    Both --> AdminOff: 管理员停用
    Both --> UserOff: 用户停用
    AdminOff --> BadAdmin: 旧实现接受用户开启
    UserOff --> BadUser: 旧实现接受管理员开启
    AdminOff --> AdminOff: 修复后拒绝用户开启
    UserOff --> UserOff: 修复后仍尊重用户停用
```

复验命令在仓库根目录执行。输出目录取仓库外。期望缺陷模型在 `AdminVeto` 和 `UserVeto` 各给出一条反例，修复模型通过两项检查和 `TypeOK`。

```bash
node skills/statechart/scripts/statechart.mjs from-spec \
  docs/形式化证明/interlink-consent/models/Consent.tla \
  --fixed docs/形式化证明/interlink-consent/models/Fixed.tla \
  --out "$(mktemp -d)"
cargo test -p wunder-runtime --features sqlite-storage --test interlink_review_probe
```

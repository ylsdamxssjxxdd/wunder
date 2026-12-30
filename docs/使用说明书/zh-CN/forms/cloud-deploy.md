---
title: 云端版部署
nav_title: 部署
summary: 云端版随服务端通过 Docker Compose 部署：启动命令、访问入口、端口与部署后的初始化顺序。
updated_at: 2026-12-30
---

# 云端版部署

云端版不单独安装，跟服务端一起部署。一次部署同时提供 API、管理端和成员的云端版页面。

## 启动

在仓库根目录执行对应架构的 Compose 文件：

```bash
# x86_64
docker compose -f docker-compose-x86.yml up -d

# arm64
docker compose -f docker-compose-arm.yml up -d
```

- **前提**：Docker 与 Docker Compose；至少 4 GB 可用内存，同时使用 OnlyOffice、draw.io 与浏览器自动化时按实际负载增加内存；时区默认 `Asia/Shanghai`，部署到其他时区时修改 compose 中服务的 `TZ`。
- **首次启动**：会构建服务端镜像并生成前端静态文件，耗时较长。完成后检查容器状态，确认服务端健康检查通过、网页容器已开始提供页面。
- **数据目录**：数据库、工作区、上传文件、OnlyOffice 数据与浏览器缓存都在 `config/data/` 下（在线更新的发布目录默认也是 `config/data/releases`）。升级或迁移前先备份数据库与整个 `config/data/`。
- **数据库镜像**：默认使用 `postgres:16`；需要使用本地镜像或镜像源时，通过 `POSTGRES_IMAGE` 覆盖，例如启动命令前加 `POSTGRES_IMAGE=postgres:16-amd64`。

## 访问

- **成员（云端版）**：`http://<host>:18001/`。
- **管理员（管理端）**：`http://<host>:18000/`。登录方式与访问限制见[管理端部署](admin-deploy.md)。
- 管理端「用户管理」里的「登入」按钮会自动带上云端版的页面端口。

## 端口

| 服务 | 默认端口 | 说明 |
| --- | --- | --- |
| 服务端 / API / 管理端 | 18000 | `WUNDER_HOST` / `WUNDER_PORT` 可覆盖；改端口时同步调整网页容器的反向代理与访问地址 |
| 云端版页面 | 18001 | `NGINX_PORT` 可覆盖；由独立网页容器提供静态文件，并把 `/wunder` 与 WebSocket 转发给服务端 |
| 沙箱 | 9001 | 只在容器网络内使用，不映射到宿主机 |
| OnlyOffice | 18080 | 在线编辑 Word、表格、演示文稿 |
| draw.io | 18081 | 在线编辑流程图 |
| extra-mcp | 18004 | 额外的 MCP 服务入口 |
| PostgreSQL | 5432 | 只绑定 `127.0.0.1` |

- 云端版的构建产物由独立的网页服务容器只读下发，不由服务端进程托管。
- 单机小规模部署可以把存储后端切成 SQLite（`WUNDER_STORAGE_BACKEND=sqlite`），省掉 PostgreSQL 容器，代价是并发写入与备份方式不同。

## 容器网络

Compose 默认显式使用 `172.30.240.0/24` 作为容器 bridge 网段，避免 Docker 自动分配的网段与现有局域网路由重叠。该网段与现有网络冲突时，在 `.env` 中改成其他空闲网段，例如 `WUNDER_DOCKER_SUBNET=172.31.240.0/24`；网关由 Docker 自动分配。

已有部署修改网络配置后，先停止并删除旧容器网络，再重建，确保旧的冲突路由被移除：

```bash
docker compose -f docker-compose-x86.yml down
docker compose -f docker-compose-x86.yml up -d
# ARM64 将文件名换成 docker-compose-arm.yml
```

配置、数据库与工作区保留在 `config/data/`，不受上述重建影响。

## 部署后初始化

1. 按[管理端部署](admin-deploy.md)确认管理员登录方式，限制 18000 端口的访问来源；需要公网或 HTTPS 访问时在反向代理转发 `/`、`/wunder`（含 WebSocket 升级）与 `/docs`，并放宽大文件上传限制。
2. 打开管理端「系统设置」：确认「允许用户注册」是否开启，按需调整 OnlyOffice、draw.io、CORS 等配置。
3. 打开「模型配置」：添加对话模型（LLM）并设为默认；需要嵌入、语音、图像或视频时添加对应类型的模型。没有可用的默认对话模型时无法开始对话。
4. 打开「单位管理」：建立组织树（最多 4 级），成员注册时需要选择所属单位。
5. 打开「预设智能体」：新建模板，设置模型、提示词、工具、审批模式和允许成员自定义的字段，并设为默认。每个成员开户时按绑定的预设生成唯一的智能体。
6. 打开「用户管理」：创建或批量导入账号，也可以在「系统设置」开启「允许用户注册」。按需调整额度、工具白名单、角色与预设绑定。
7. 需要飞书、企业微信、QQ 机器人等渠道时，在「预设智能体 → 渠道配置」接入；需要发布公告时使用「系统消息」。

成员打开 `http://<host>:18001/` 登录后即可开始对话。容器组成与浏览器要求见[云端版运行环境](cloud-runtime.md)，管理端各面板的操作见[管理端使用](admin-usage.md)。

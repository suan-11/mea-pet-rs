# Changelog

本文件记录 **MeaPet PC (Rust)** 的公开版本变更，遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/) 约定，版本号遵循 [Semantic Versioning](https://semver.org/lang/zh-CN/)。

## [Unreleased]

### Added

- **原生面板记忆全量清空 / 会话轮换与 22 家模型服务商预设闭环（`PanelCommand::ClearMemory`、`PanelCommand::ListProviderPresets`）**：为 `ClearMemory` 补齐传输层 `privileged` 门禁、宿主 `verified_panel` 纵深校验与后台通道路由，在「记忆」页提供模式感知二次确认入口（直连模式清空全部本地记忆与时间线并重置视图；Agent 模式轮换 `session_id` 且只读保留旧时间线）；在「设置 → 模型提供商」非阻塞接入全部 22 家内置服务商预设（支持多协议与空地址 Azure 预设、展示预设说明、按服务隔离草稿 API 密钥且不自动预填未核验模型，列表树自动识别服务商名称），原生面板 IPC 覆盖达 49 / 53（余 4 项为已废弃或非面板控制命令）。

## [0.2.0-rc.1] - 2027-01-01

首个基于原生 Win32 面板、Direct 原生工具调用与 StaticCrt 免依赖打包闭环的公开预发布版本（Windows x64 Core）。

### Added

- **Windows 原生控制面板（`apps/meapet-native-panel`，零 WebView / 零 `node_modules`）**：
  - 8 标签页界面（对话、养成、记忆、工具、任务、插件、设置、诊断），支持 Ink-Sakura Night 深色与 Warm Light 浅色主题、Markdown 渲染与拖拽选字复制、中文 IME 组合输入保护及多 DPI（96–192 DPI）零重叠布局回归；
  - 实时接入后端连通性与 TTS 试听探针（`doctor.rs`）、看屏目标窗口枚举与选择（`chat.rs`）、麦克风枚举与本机离线语音包扫描（`settings.rs`）、以及实时桌宠操控（待机穿透、音量、立绘/Live2D 视口缩放偏移、表情与动作触发）；
  - **离线语音包一键安装与选用闭环（`crates/meapet-protocol`、`crates/meapet-core`、`apps/meapet-native-panel`）**：新增受本机交互面板鉴权保护的 `PanelCommand::InstallVoicePack { preset }`（后台 IPC 通道、600s 有界超时），后端 `AppRuntime::install_voice_pack` 直接复用 `meapet-addons::voice::install`（HTTPS 限流、固定 SHA-256、路径安全防护与原子落盘至 `<data>/addons/onnx-<sha>`），具备并发防重入、已就绪快路径与中文脱敏报错，且绝不改动用户既有配置；在「设置 → 语音与听写」提供「安装内置语音包 (AISHELL-3)」与已就绪语音包（Sherpa ONNX / VITS / GPT-SoVITS）「设为当前语音目录」一键热重载，同时保留其他设置分组未保存草稿。
- **Direct 原生工具调用与本机生态**：
  - 统一工具目录与证据校验执行（`tools_status`、`onebot_*`、`local_skill`、`memory_profile`、`todo_edit`、`compact_context`、`connector_request`、本机回环 `mcp_*`）；
  - 可信主人通道的 OneBot 7 项操作与任务完成主动通知。
- **隔离技能运行器与实用模板（`crates/meapet-skills`、`examples/skills/`）**：
  - 新增短生命周期隔离执行器 `meapet-skill-worker`（Windows AppContainer + Job Object 防逃逸）；
  - 沿用现有 16 个确定性算子内置 8 个附独立宿主 `Contract` 验收与隔离工作进程单测的实用技能模板：`extract-error-lines`、`extract-markdown-todos`、`tally-tags`、`tally-log-levels`、`extract-markdown-headings`、`extract-urls`、`extract-kv-config`、`compact-blank-lines`，并配套 [`docs/mcp-loopback-guide.zh-CN.md`](docs/mcp-loopback-guide.zh-CN.md)。
- **桌宠 HiDPI 自适应与多屏优化（`apps/meapet-desktop`）**：
  - 启用 `PER_MONITOR_AWARE_V2`，透明语音气泡按锚点所在显示器 DPI 动态缩放字体与外框。
- **CI 门禁与免依赖公开发版流水线**：
  - 新增三路并行 CI（`rustfmt` + 严格 `clippy -D warnings`、Windows 全仓测试 + `test-skills.ps1` + 旧版档案迁移 + 打包冒烟、Linux 15 个无头核心 crate 测试与平台壳编译检查）；
  - 新增 [`scripts/package-release-windows.ps1`](scripts/package-release-windows.ps1)（支持 `-StaticCrt` 与 PE 导入表门禁，产出零 `VCRUNTIME140.dll` 依赖的 `MeaPet-win64-core-v<version>.zip` 与 `SHA256SUMS.txt`）及 [`docs/real-machine-verification.zh-CN.md`](docs/real-machine-verification.zh-CN.md)。

### Changed

- 最低支持 Rust 版本（MSRV）升级至 `1.97`，全仓 20 个 crate/app 清零 `clippy -D warnings` 告警。
- 退役旧版 Tauri/WebView2 面板与早期静态设计原型，统一归档至 `archive/` 并移出 Cargo workspace。
- 修复 `reload_config` 保存前取消竞态并补齐选择性热重载行为测试。

### Fixed

- **只读更新检查器支持预发布通道与完整 SemVer 比较（`crates/meapet-core/src/updater.rs`）**：
  - 修复 `0.2.0-rc.1` → `0.2.0-rc.2` / `0.2.0-rc.10` 同主版本预发布升级无法识别的问题，并修正 `+build` 元数据不再误判为预发布；
  - 开启 `include_prerelease` 时自动从 GitHub `/releases/latest` 切换至 `/releases?per_page=10` 列表接口并过滤草稿，避免仅存在预发布版本时返回 HTTP 404。

### Known Limitations（已知边界）

- 公开 Core 便携包仅包含四件套可执行文件、声明式适配器、示例与文档；**不含**立绘/Live2D 模型、Cubism SDK、离线语音权重、WebView 或任何用户数据。
- 真实付费云端模型密钥、真实 QQ 送达、物理麦克风人声拾音以及 Linux 物理桌面（Wayland/X11 实窗与托盘交互）仍属待真机点验范围。

## [0.1.0] - 2026-12-26

Phase 0–3 核心能力与 Memory v2 重构里程碑基线（对应标签 `v0.1.0` / `e72a7f2`）。

- 完成严格无头核心层、SQLite Memory v2（Schema v7，FTS5 + 向量 RRF、睡眠期整理与分域隐私隔离）、多后端流式对话、纯内存隐私看屏与 Watcher、本地 VAD/KWS/ASR 语音闭环、多引擎 TTS、OneBot v11 四传输、Companion MCP 安全服务与桌宠透明窗体。

[Unreleased]: https://github.com/suan-11/mea-pet-rs/compare/v0.2.0-rc.1...HEAD
[0.2.0-rc.1]: https://github.com/suan-11/mea-pet-rs/compare/v0.1.0...v0.2.0-rc.1
[0.1.0]: https://github.com/suan-11/mea-pet-rs/releases/tag/v0.1.0

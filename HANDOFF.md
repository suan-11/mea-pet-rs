# MeaPet Rust 交接 · 2027-01-01

## 1 月 1 日（上午）· 第三批：原生面板补齐 `ClearMemory` 与 `ListProviderPresets`（IPC 基本封口）

- **全量记忆清空与会话轮换闭环（`PanelCommand::ClearMemory`）**：
  - **传输层与宿主层双门禁（[`crates/meapet-protocol/src/ipc.rs`](crates/meapet-protocol/src/ipc.rs)、[`crates/meapet-core/src/lib.rs`](crates/meapet-core/src/lib.rs)）**：将 `PanelCommand::ClearMemory` 纳入 `privileged` 本机控制面板门禁，并在 `AppRuntime::handle_ipc_request` 增加 `req.verified_panel` 纵深校验，阻止非本机交互面板触发破坏性清理；同步补齐 `meapet-protocol` 与 `meapet-core` 双层单测（覆盖未认证拦截、直连模式清空本地记忆与 Agent 模式轮换 `session_id`）。
  - **后台通道与记忆页交互（[`apps/meapet-native-panel/src/bridge.rs`](apps/meapet-native-panel/src/bridge.rs)、[`apps/meapet-native-panel/src/memory.rs`](apps/meapet-native-panel/src/memory.rs)）**：`ClearMemory` 走独立后台通道（65s 有界超时）；在「记忆」页顶栏下方提供独立维护按钮（直连模式「清空全部记忆」、Agent 模式「开启新会话」），强制经原生 `cx.confirm("clear_memory", ...)` 模式感知二次确认防误触，执行期间防重入、失败经 `feedback()` 脱敏、直连清空后重置范围/筛选/分页并自动刷新。
- **22 家内置模型服务商预设接入（`PanelCommand::ListProviderPresets`）**：
  - **非阻塞加载与回退（[`apps/meapet-native-panel/src/providers.rs`](apps/meapet-native-panel/src/providers.rs)）**：首次进入「设置 → 模型提供商」时以独立 tag（`providers-presets`）请求 `ListProviderPresets`，动态加载后端全部 22 家服务商预设（失败时自动回退 4 项静态模板并在下次打开重试）。
  - **多协议与安全不变量**：编辑器下拉框采用 `preset:<id>` 唯一键，完整支持 `openai_chat` / `anthropic_messages` / `ollama_chat` 与空地址预设（`Azure OpenAI`），下方以只读说明展示预设 `note`（及本地免密钥提示）；严守按服务隔离草稿 API 密钥（`swap_secret`）且绝不自动预填未核验模型列表；提供商列表树同步识别并展示友好服务商名称。
- **原生面板 IPC 覆盖现状（49 / 53 已接齐）**：
  - [`crates/meapet-protocol/src/messages.rs`](crates/meapet-protocol/src/messages.rs) 全部 53 个 `PanelCommand` 中 **49 个** 已在原生面板生产路径接齐；剩余 4 个按设计无需接入面板 UI：`CarePet`（已废弃，后端固定拒绝）、`Ping`（协议探活，面板握手直接用 `RegisterPanel`）、`Shutdown`（退出主进程，由系统托盘/CLI 控制）、`TriggerPetInteraction`（桌宠透明窗口直接响应点击/摸头，面板已有表情与动作试播）。
- **验证结果**：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings` 全绿；`meapet-protocol`（17/17 + `meapet-ask` 2/2 + `owner_private_test` 1/1）、`meapet-core`（lib 113/113 + 集成 19/19）、`meapet-native-panel`（163/163，含新增 `memory_clear` / `providers_presets` 共 7 屏 × 5 DPI × 深浅主题 × 7 宽度 Win32 Memory-DC 零重叠布局回归）全部通过。

## 1 月 1 日（上午）· 第二批：原生面板离线语音包闭环与 Skill v1 实用模板扩充

- **原生面板离线语音包一键安装与选用闭环**：
  - **IPC 与权限门禁（[`crates/meapet-protocol/src/messages.rs`](crates/meapet-protocol/src/messages.rs)、[`crates/meapet-protocol/src/ipc.rs`](crates/meapet-protocol/src/ipc.rs)）**：新增 `PanelCommand::InstallVoicePack { preset }` 并纳入 `privileged` 本机交互面板门禁；[`apps/meapet-native-panel/src/bridge.rs`](apps/meapet-native-panel/src/bridge.rs) 将其路由至独立后台通道并配置 600s 有界超时。
  - **复用底层安装器（[`crates/meapet-core/src/lib.rs`](crates/meapet-core/src/lib.rs)、[`crates/meapet-addons/src/voice.rs`](crates/meapet-addons/src/voice.rs)）**：`AppRuntime::install_voice_pack` 直接复用 `meapet_addons::voice::{ONNX_URL, ONNX_SHA, install}`（不重造下载器，落盘 `<data>/addons/onnx-<sha>`），增加 `AtomicBool` 并发防重入守卫、已就绪目录零网络快路径、残缺目录 fail-closed 保护、中文报错脱敏与「绝不改动用户既有配置」约束；同步补齐 `meapet-addons` ONNX `tar.bz2` 解压边界单测。
  - **原生面板交互与热重载（[`apps/meapet-native-panel/src/settings/live.rs`](apps/meapet-native-panel/src/settings/live.rs)、[`apps/meapet-native-panel/src/settings.rs`](apps/meapet-native-panel/src/settings.rs)、[`apps/meapet-native-panel/src/native/layout.rs`](apps/meapet-native-panel/src/native/layout.rs)）**：在「设置 → 语音与听写」接入「安装内置语音包 (AISHELL-3)」（进度条防重入、失败脱敏、成功后自动触发 `ListVoicePacks` 刷新），并为已扫描到的就绪语音包（Sherpa ONNX / VITS / GPT-SoVITS）提供「设为当前语音目录」快捷按钮，经专用读-改-存流程按引擎安全写入 `/tts/onnx_model_dir`、`/tts/vits_model_dir` 或 `/tts/gsv_root` 并触发后端 `rebuild_tts` 热重载，同时完整保留其他设置分组未保存草稿、状态文案零路径泄露。
- **Skill v1 实用模板扩充（沿用现有 16 算子，不改协议）**：
  - 新增 5 个纯文本/日志/Markdown 实用模板：[`tally-log-levels.json`](examples/skills/tally-log-levels.json)（日志级别统计）、[`extract-markdown-headings.json`](examples/skills/extract-markdown-headings.json)（Markdown 标题提取）、[`extract-urls.json`](examples/skills/extract-urls.json)（链接/URL 提取）、[`extract-kv-config.json`](examples/skills/extract-kv-config.json)（`KEY=VALUE` 配置项提取）与 [`compact-blank-lines.json`](examples/skills/compact-blank-lines.json)（去除空行与首尾空白）；
  - 在 [`crates/meapet-skills/src/validation.rs`](crates/meapet-skills/src/validation.rs) 与 [`crates/meapet-skills/src/generation.rs`](crates/meapet-skills/src/generation.rs) 为 5 个新 `Contract` 补齐无冲突识别词（同时修复 `"级别"` 误触全局否定词 `"别"` 的边界）、独立宿主 reference oracle 与保留样例，并在 [`crates/meapet-skills/tests/lifecycle.rs`](crates/meapet-skills/tests/lifecycle.rs) 扩展隔离 `meapet-skill-worker` 端到端验收；同步接入 [`scripts/stage-examples.ps1`](scripts/stage-examples.ps1) 与 [`docs/mcp-loopback-guide.zh-CN.md`](docs/mcp-loopback-guide.zh-CN.md)。
- **验证结果**：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings` 全绿；`meapet-protocol`（16/16）、`meapet-addons`（lib 4/4 + `chat_defaults` 7/7 + `cli_connections` 1/1 + `registry` 10/10）、`meapet-core`（lib 112/112 + 集成 19/19 + `meapet-ask` 2/2 + `owner_private_test` 1/1）、`meapet-native-panel`（158/158，含 96–192 DPI 零重叠回归）、`meapet-skills --test lifecycle`（16/16）及 `scripts/test-skills.ps1`（1 + 34 共 35 项）全部通过；`scripts/package-release-windows.ps1 -Profile debug` 打包（32 文件，5 个新增模板全数随包且零用户数据泄露）与 `--doctor` 冒烟通过。

## 1 月 1 日（早）· `v0.2.0-rc.1` 预发布准备与更新检查器预发布通道修复

- **版本对齐（`0.2.0-rc.1`）**：因远端 `origin` 已存在指向早期 Phase 3 里程碑 `e72a7f2` 的 `v0.1.0` 标签，首个公开预发布版本对齐为 `0.2.0-rc.1`（[`Cargo.toml`](Cargo.toml) + `Cargo.lock` 全仓 20 个 crate/app 同步），后续转正对应 `v0.2.0`。
- **更新检查器预发布修复（[`crates/meapet-core/src/updater.rs`](crates/meapet-core/src/updater.rs)）**：
  - 按 SemVer 2.0.0 规则实现完整预发布比较（支持 `rc.1 → rc.2 → rc.10 → 正式版`，修正 `+build` 元数据不再误判为预发布）；
  - `include_prerelease = true` 时自动将 GitHub `/releases/latest` 改写为 `/releases?per_page=10` 列表接口并过滤草稿选最高版本，避免仅存在预发布版本时返回 HTTP 404；非预发布通道遇到 `/releases/latest` 404 时返回可行动的中文提示。
- **变更日志与 Release Notes 自动化**：新增 [`CHANGELOG.md`](CHANGELOG.md)、[`.github/release.yml`](.github/release.yml) 与 [`scripts/extract-release-notes.ps1`](scripts/extract-release-notes.ps1)，接入 [`.github/workflows/release.yml`](.github/workflows/release.yml)（优先从 `CHANGELOG.md` 提取并拼接 `SHA256SUMS.txt`，未命中时优雅回退 `--generate-notes`），同步将 `CHANGELOG.md` 随核心便携包分发（[`scripts/package-release-windows.ps1`](scripts/package-release-windows.ps1)）。

## 1 月 1 日（凌晨）· 原生面板补齐后端操控能力、CI/StaticCrt 发版闭环

- **CI 与免依赖发版流水线闭环**：[`.github/workflows/release.yml`](.github/workflows/release.yml) 正式启用 `-StaticCrt` 与 PE 导入表静态门禁（云端干跑 `#53001791088` 7m18s 全绿，4 个可执行文件零 `VCRUNTIME140.dll` 依赖）；[`.github/workflows/ci.yml`](.github/workflows/ci.yml) Windows 作业接入 [`scripts/test-skills.ps1`](scripts/test-skills.ps1)（隔离 `meapet-skill-worker` + 合成 CLI 监管 35 项集成测试，云端 CI `#53003140534` 三路全绿）；同步修复 `crates/meapet-pet-window/src/live2d_host.rs` 在 Rust 1.97 `--features live2d` 下的 `clippy::manual_is_multiple_of` 告警。
- **原生面板补齐 4 组后端现成 IPC 能力（`apps/meapet-native-panel`）**：
  - **诊断页实时连通性与试听（`doctor.rs`）**：接入 `PanelCommand::TestConnectivity`（`direct` / `agent` / `tts` / `tts_audition` / `vision`），防并发重复点击，展示合成耗时/音频时长/播放状态与脱敏失败摘要，严守诊断页隐私红线。
  - **对话页看屏目标窗口选择（`chat.rs`）**：在「屏幕观察与语音状态」卡片接入 `PanelCommand::ListWindows`，支持「整个屏幕 / 指定窗口」切换、窗口尺寸展示、手动刷新与空目标保护，向宿主派发 `TriggerWatchNow { scope: Some("application"), application }`。
  - **设置 → 语音与听写（`settings.rs` + `settings/live.rs`）**：接入 `TestConnectivity`（语音合成检测 + 试听）、`ListInputDevices`（麦克风枚举下拉选择并安全落盘 `/voice_input/input_device_name`、保留未枚举到的已保存设备名并清理旧版 `input_device_index`）及 `ListVoicePacks`（本机离线语音包扫描与就绪/缺件展示）。
  - **设置 → 外观与互动实时桌宠操控（`settings/live.rs`）**：新增「实时桌宠操控（立即生效）」卡片，接入 `GetState`、`SetStandbyClickThrough`、`SetVolume`（步进/静音恢复）、`UpdatePetDisplay`（立绘比例与 Live2D 缩放/偏移微调，内置异步 `CommandAck` 防回弹与失败回滚）、`GetLive2dPreview`、`SetExpression` 与 `TriggerMotion`。
- **测试覆盖**：`apps/meapet-native-panel` 增至 **155/155** 项单测通过（含新增 10 项逻辑单测与 `native/layout.rs` 的 5 DPI × 7 宽度 × 深浅主题 Win32 Memory-DC 零重叠/零重键布局回归）。

## 12 月 31 日（晚）· 原生面板语音/看屏入口、HiDPI 气泡、实用技能模板与免依赖测试包

- **原生面板语音/看屏联动与 HiDPI 布局**：`apps/meapet-native-panel/src/chat.rs` 在对话页接入语音收音一键切换、未启用引导卡与 Watcher 自动观察/单次看屏确认；`native/layout.rs`、`native/paint.rs`、`native/transcript.rs` 重排底部输入栏槽位并补齐 96/120/144/192 DPI 无重叠单测，微调胶囊与行内代码描边。
- **桌宠 Per-Monitor DPI v2 与气泡自适应**：`apps/meapet-desktop/src/main.rs` 启用 `PER_MONITOR_AWARE_V2`；`bubble.rs` / `bubble/style.rs` 按锚点所在显示器实时读取 DPI 缩放字体、内边距与外框并补齐单测。
- **本机 MCP 展示与 3 个新 Skill v1 模板**：`apps/meapet-native-panel/src/mcp.rs` 与 `chat_match.rs` 展示工具参数 Schema 摘要、本机端点与云端读取范围；`crates/meapet-skills` 新增 `extract-error-lines.json`（日志错误行提取）、`extract-markdown-todos.json`（Markdown 待办提取）、`tally-tags.json`（标签频次统计）及独立验收单测，配套新增 [本机回环 MCP 与技能模板指南](docs/mcp-loopback-guide.zh-CN.md) 并接入 `scripts/stage-examples.ps1`。
- **免依赖打包与真机清单**：`scripts/package-release-windows.ps1` 新增 `-StaticCrt` 与 PE 导入 DLL 静态检查；新增 [真机与外部链路实测验收清单](docs/real-machine-verification.zh-CN.md)。
- **验证结果**：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`tests/import-legacy.ps1` 全部通过；`meapet-skills/tests/lifecycle.rs`（16/16，含新模板独立验收）及全仓其余单测均通过（注：本机开发环境下 `meapet-skills::isolate` 回环探测受宿主全局环回/代理环境影响未拦截 `127.0.0.1`，私有文件/工作区写入/子进程/环境变量/超时拦截均通过，CI 干净环境已验证通过）。

## 12 月 31 日 · CI 门禁、Linux 无头核心验证与自动发版流水线

- **工具链与静态门禁清零**：[Cargo.toml](Cargo.toml) 的 `workspace.package.rust-version` 升至 `1.97`，清零全仓 20 个 crate/app 的 `cargo clippy --workspace --all-targets --locked -- -D warnings` 告警与 `cargo fmt --all -- --check` 排版差异。
- **三路并行 CI（[`.github/workflows/ci.yml`](.github/workflows/ci.yml)）**：
  - `Format & Clippy`：固定 Rust `1.97.1` 执行 `rustfmt --check` 与严格 `clippy -D warnings`；
  - `Windows Test & Package Smoke`：全仓 `cargo test --workspace --locked`（含 `meapet-skills` AppContainer 隔离）、PowerShell 7 / 5.1 双版本 `tests/import-legacy.ps1` 与 `scripts/package-release-windows.ps1 -Profile debug` 冒烟；
  - `Linux Headless Core Tests & Platform Check`：`ubuntu-latest` 安装 ALSA/Wayland/X11 开发包后，跑通全部 **15 个无头核心 crate** 测试，并对 `meapet-layer-shell`、`meapet-pet-window`、`meapet-desktop` 做 Linux 编译回归检查（同步补齐了 `meapet-addons`/`meapet-core` 中依赖 `cfg!(windows)` 连接器的跨平台测试断言，并消除 Linux 下 3 处条件编译 warning）。
- **公开发版自动打包（[`.github/workflows/release.yml`](.github/workflows/release.yml) + [`scripts/package-release-windows.ps1`](scripts/package-release-windows.ps1)）**：
  - 与依赖本机 `.dev` 缓存的旧 `scripts/portable.ps1` 解耦，洁净产出 `MeaPet-win64-core-v<version>.zip`（四件套可执行文件 + `cli-adapters/*.json` + 公开示例与文档，零模型/立绘/WebView/用户数据）与标准 `SHA256SUMS.txt`，严格匹配 `crates/meapet-core/src/updater.rs`；
  - 内置 `tag == Cargo.toml` 版本门禁、prerelease 自动识别、受保护用户路径防泄露检查、`stage-cli.ps1 -VerifyOnly` 以及兼容 Release GUI 子系统的 `Start-Process -Wait` `--doctor --doctor-format json` 冒烟。
- **云端实跑记录**：`CI`（`#52973045838`）3 个 job 全绿（Windows 5m58s / Linux 4m17s / Lint 2m27s）；`Release` `workflow_dispatch` 干跑（`#52971701864`，`dry_run=true`）全绿（5m47s）。Linux 物理桌面（Wayland/X11 实窗与托盘）、真实云端密钥、真实 QQ 送达与物理麦克风仍属待真机验收边界。

## 12 月 30 日 · DialogueFlow 2（当前测试入口）

[聊天档](../MeaPet-Win32-DialogueFlow-2/1%20启动新版（聊天档）.lnk) · [工具档](../MeaPet-Win32-DialogueFlow-2/2%20启动新版（工具档）.lnk) · [使用说明](../MeaPet-Win32-DialogueFlow-2/使用说明.md) · [当前版本验收](../.dev/qa-grounded-replay-1230/验收-DialogueFlow2.md)。同档先保存草稿并正常退出旧程序。首版 DialogueFlow 仅保留作对照，勿用它实发。

- 在原有选择结果上核对正文以外的收件范围。补正文时换人、换成个人号或改发群，不默认继承原对象。原文成对引号内的空格、换行会保留。放宽了对明确委托代拟、口语疑问、行程词和普通任务编号的误拦。
- 149 段 491 轮隔离回放对照收件对象、逐字正文、调用顺序与回执，425 条面向主人的回答可溯源到各自的动态模拟模型输出。临时档内另用正式打包桌宠做 8 轮无界面 IPC，26 项集成测试直接链接同一发布宿主库。没有进行真实模型、真实 QQ 或前台桌面操作。测试材料与模拟器不随包分发。

## 12 月 30 日 · DialogueFlow 模型选工具、OneBot 与流式聊天

[聊天档](../MeaPet-Win32-DialogueFlow/1%20启动新版（聊天档）.lnk) · [工具档](../MeaPet-Win32-DialogueFlow/2%20启动新版（工具档）.lnk) · [使用说明](../MeaPet-Win32-DialogueFlow/使用说明.md) · [本机验收](../.dev/qa-grounded-replay-1230/验收.md)。保留 Grounded，先保存草稿、正常退出同档程序再换入口。包内不含用户档案、形象、WebView 或脚本运行时。

- 「工具 → 模型连接器」只露出聊天可选和已接入数，管理页先列已接入项。插件按类别与单项折叠，保留搜索、启停、审核、更新。「平台桥接器」的 OneBot 与消息接入设置共用原开关，未知分类进「其他」。
- 可信主人通道将 OneBot 的七项操作注册到单轮工具表。已启用时由聊天模型选择操作和参数，宿主绑定原文、目标及单次执行凭证。没有模型选择不能从旧补问直接发送。代拟和给主人的回应分开生成，回执只约束真实事实，未知不自动重试。关闭插件会撤销旧的待办。静默问答和外部消息不能冒用主人授权。
- 查询、补问、操作后反馈等用主人的本机模型生成。模型可见增量通过同一轮号更新面板与气泡，推理内容、工具决定、代拟的出站正文不作为面向主人的回答。涉及记忆写入、待办、提醒等需核实的回复保留核实再展示逻辑。普通流式与一次返回均支持。
- 本机文字、图片与记忆沿用旧授权，范围已显示且点过实际交接动作时免重复询问，关闭开关、取消、不同目标及外部发送范围依然生效。模型等待使用用户配置，静默问答环境变量为 `MEAPET_MODEL_REPLY_SECONDS`，缺省 60 秒。关联账号变化、不可逆删除等仍保留必要检查。
- 验收只用本机临时档和合成服务。发信链路使用与桌宠发布版匹配的宿主库，无界面 IPC 另测打包的主程序。没有触碰运行窗口、真实服务或真实收件人。不能用隔离结果推断实际模型的语气、工具命中率和屏幕帧率。

## 12 月 30 日 · Grounded 直连聊天、记忆与待办

[聊天档](../MeaPet-Win32-Grounded/1%20启动新版（聊天档）.lnk) · [工具档](../MeaPet-Win32-Grounded/2%20启动新版（工具档）.lnk) · [本机验收说明](../.dev/qa-grounded-notes.md)。请先保存输入并正常退出同档旧版。原 Persona60、静默问答包与现有数据目录保留。

- `meapet-core/src/turn_facts.rs` 在主人的普通文字直连中区分聊天中的约定、档案更改、本机待办、执行中的任务和定时提醒。主面板、双击浮窗及静默 IPC 共享回复处理。模型仍按当前人格生成对话。涉及写入的回合先保留完整的显示和朗读文本，核实执行结果再展示。普通闲聊、转述和创作保留流式输出。遇到明显矛盾仅允许已选的免费本机回环模型在原等待时间内重新生成一次，不重复执行动作。
- 开启记忆时，已验证的主人编辑器可用自然语言把单条待办存进「记忆 → 惦记事项」。复用同范围内同名的有效条目，归档只处理唯一匹配项。普通聊天没有定时器。任务结束通知走已有 OneBot 委托，通知登记或撤回都不代表任务完成。静默问答不能代替面板编辑待办。
- `meapet-memory` 的临时约定及同句末尾反悔保留对话记录，跳过档案、原文全文索引及延后整理。单项档案写入使用现有提取和锁定逻辑，核对实际结果。没有清空原始聊天记录。没有给用户新增开关或确认弹窗。
- [50 项定向回归](../.dev/qa-grounded-final.log)通过，含记忆档案 12 项、OneBot 与工作流 8 项、直连聊天 13 项、模型与宿主 17 项。仅使用合成模型和模拟 OneBot，任务完成与取消由实际技能子进程驱动。未覆盖任意自由表述、第三方 Agent 生成质量和 GUI 真机操作。静默入口 `app/meapet-ask.exe` 使用同目录的新宿主，日常档案与测试会话分开。
- [独立包 IPC 测试](../.dev/qa-grounded-ipc.json)使用打包后宿主的无窗口模式，4 轮全部通过。7 次响应来自测试用流式服务。没有唤起真实模型或运行中的用户桌宠。

## 12 月 30 日 · Persona60 原生版

独立目录为工作区的 `MeaPet-Win32-Persona60`。保存现有输入并正常退出同档旧版后，用第一个快捷方式沿用聊天档，第二个仍指向工具档。请勿覆盖旧目录或复制数据库。用法见 [聊天发 QQ](docs/onebot-owner-chat.zh-CN.md)。

- 在「设置 → 模型与费用」直接编辑「模型回复最长等待时间（秒）」。复用 `llm.direct.timeout_seconds`，直接模型默认 60 秒，范围 1 到 86400。已显式保存的值，包括 120，原样保留。旧档缺项按 60。点「恢复默认 60 秒」只修改草稿。保存后新请求生效。批量模型池、单独的视觉选择与旧直连共用此值，专用记忆模型、Agent Link、OneBot 收发分别计时。
- 代写前点「停止」可以终止模型请求。已经发出的消息只停止生成反馈，不撤销网络动作或重试。取消通过另一条面板连接送达。任务通知在代写结束前可撤销。每个新请求只取消自身的等待。

- Natural 的 QQ 分支在普通聊天开始前就给出了固定补问和固定回执。现在主面板与桌宠浮窗共用宿主 `owner_qq_action`，只让主人明确提交的委托进入发送流程。程序确定目标和动作，模型不能调用发送入口。收到回执后只生成对话回复，渲染失败也不重发。
- `owner_dialogue` 使用当前本机文字路由、角色身份和近期对话回答主人。QQ 对话的短期上下文只保留在进程内，最多三轮、五分钟。主动清除记忆、切换模型配置或退出会清掉它。询问可用工具时，模型只获得可用类别，具体名称、数量和状态由宿主提供。技能结果、文件内容和外部服务原始输出不经模型改写。
- 聊天试发、问候、明确代拟、设置页测试按钮与受委托的任务通知走独立的写作请求。联系人、历史对话、文件和任务输出不会放进这次请求。任务只提供完成或失败的事实。按用户给出的原话发送时不调用代拟。没有可用本机模型或代拟失败时不发替代句。对话回复不可用时，界面标出「系统状态」。不为这些步骤自动切云端、收费或启动未加载的模型。
- 只使用合成数据、隔离宿主与临时回环 OneBot 验收。开发中曾用已加载的本机千问跑通补问、试发和反馈。后续短等待版本出现超时，见 `.dev/qa-persona-strata-timeout.log`。用户要腾出显存，已停止真实千问请求。新版的千问实推待复测，不能把模拟服务结果算作实推。没有测试真实账号收件，也没有切换用户正在运行的实例。
- 详见 [本轮验收](../.dev/qa-persona60-notes.md)。`.dev/qa-persona60-native.log` 为 87 项原生面板及 IPC 测试，`.dev/qa-persona60-host.log` 为 13 项宿主测试和 8 项集成测试。全部通过。等待时间覆盖实际客户端数值、停止、合成延迟、非法值、旧档和重启。使用 600 秒配置时中止了模拟等待，未让模型空跑十分钟。补问有效期从问题生成完成后开始计算。

## 12 月 30 日 · Natural 原生聊天版

[聊天档](../MeaPet-Win32-Natural/1%20启动新版（聊天档）.lnk) · [工具档](../MeaPet-Win32-Natural/2%20启动新版（工具档）.lnk) · [使用说明](docs/onebot-owner-chat.zh-CN.md) · [桌面黑盒测试说明](../../MeaPet-Dialogue-QA/读我-MeaPet.md)。请使用 Natural。中间版本 Spoken 对部分追问和反悔的处理不完整。请先正常退出占用同一档案的旧程序，然后再从对应快捷方式启动。没有替用户切换窗口或更改真实配置。

- 旧逻辑过早把“能不能”归为能力咨询。现在先区分试发、询问和正文。“你试试看能不能给咱的qq发消息”会发测试句，缺本人号码时只问号码。单纯问“能不能给我发qq消息”会接“能呀，想让我发点什么？”。接“就发一句晚安吧”只发“晚安”。用户改口、问格式或聊别的不会被当成这条指令。明确发信后可以直接补正文。补问靠当前对话的一次性标记衔接，模型回答和外部来信没有发送入口。
- 主窗口标题为 MeaPet。保留窗口类名和本机面板通信。聊天不显示独立的“QQ 消息”标题。浮窗和面板沿用同一条主人提交路径。已有本人号码只在本次进程复用，普通联系人和测试按钮不会设置本人号。提交前后仍核对请求来源、连接、允许范围和回执，未知结果不重试。
- 原生界面可在当前可见的工具选项、技能验收和 MCP 请求里用中文选择、补字段、改口或取消。启动并检查已启用的连接器只需一次操作。保留已关闭的偏好、云端计费和服务鉴权，外部材料交接在当前请求中决定一次。已启用的本机文字、看图、整理和本机技能沿用原授权。安装新技能或覆盖版本仍要明确表达。
- 工作区 `.dev/qa-natural-onebot-final.log` 记录 6 组意图测试和 6 组宿主集成测试，`.dev/qa-natural-native.log` 记录 74 项原生控制器测试。包括真实本机技能进程、任务完成或失败通知、取消、防重复、连接变更、未授权来源和不完整回执。未操作用户桌面，未对真实 QQ 发信，未验收真人收件或窗口输入法。
- 旧的 `meapet-ask.exe` 只走模型问答。桌面专用 `meapet-dialogue-qa.exe` 复用正式宿主入口和测试夹具，内存会话加本机临时反向 WebSocket，外部服务不参与。工作区 `.dev/qa-natural-repros/check.ps1` 可重放合成用例。同目录 `dialogue-matrix.json` 记录 90 轮、12 次预期模拟动作，`negative.json` 记录另 37 条反例、0 次动作，`main.json` 和 `staged-qa.json` 记录典型对话及桌面入口复核。其余普通对话返回 other，不测试模型回答质量。

- 发布包共 20 个文件。两个快捷方式、7 个 CLI 适配器和 4 个程序散列已核对。桌宠和原生面板的导入表均无 WebView。保留本机测试用 Cubism Core 和许可文件，不含角色素材、用户配置或数据库。构建记录见工作区 `.dev/build-natural-desktop.log`、`.dev/build-natural-native.log`、`.dev/build-spoken-context-qa.log` 与 `.dev/qa-natural-package.json`。

## 12 月 30 日 · OneClick 原生聊天版

[启动聊天档](../MeaPet-Win32-OneClick/1%20启动新版（聊天档）.lnk) · [启动工具档](../MeaPet-Win32-OneClick/2%20启动新版（工具档）.lnk) · [QQ 使用说明](docs/onebot-owner-chat.zh-CN.md)。先从托盘退出占用同档的旧版。新版沿用对应档案，没有切换正在使用的进程。

- 直接发 QQ 或登记通知时，在原生面板提交一次即可。双击桌宠按回车也能转到同一路径。接收方或正文缺失只补缺项，已有其他草稿时不覆盖。单纯打开面板、还原草稿、模型回复和外部来信不产生发信动作。
- 宿主在后台将请求绑定到具体目标、正文、连接或任务。保留连接鉴权、权限和名单检查、单次消费以及重复发送拦截。状态不明不会重试。通知只传任务状态，退出不补发。
- 对话中已匹配且带齐输入的本机技能可直接执行，已安装技能的普通结果展示后自动结束本次调用，不代替用户评分。新技能通过验收后能直接在聊天里安装、只用这次或稍后处理。外部技能交接只问一次。主动检查连接、已绑定的离线处理和移除未保存的新模型不再额外弹窗。
- 隔离回归通过。工作区 `.dev/qa-owner-native-final.log` 记录 50 项原生控制器测试，`.dev/qa-qq-onestep-host.log` 记录 3 组意图测试，`.dev/qa-owner-onebot-final.log` 记录 4 项宿主集成测试，使用模拟 OneBot 上游及真实本机技能工作进程。没有用新版在用户桌面上逐项点击或再发真实 QQ。先前 OneBot-Direct 私聊只核实到平台成功回执，收件端未核实。
- 构建见 `.dev/build-oneclick-owner.log` 与 `.dev/build-owner-native-final.log`。独立包 20 个文件，两份快捷方式已核对，4 个可执行文件与发布构建的散列一致。见 `.dev/qa-owner-oneclick-package.json`。包含本机测试用 Cubism Core 和许可文件，无角色素材、用户配置、记忆库或 WebView。

## 12 月 30 日 · 旧版 OneBot-Direct 主动发信与任务通知

[聊天档](../MeaPet-Win32-OneBot-Direct/1%20启动新版（聊天档）.lnk) 和 [工具档](../MeaPet-Win32-OneBot-Direct/2%20启动新版（工具档）.lnk) 各自指向原档，不能与占用同档的旧版同时运行。先正常退出旧版再切换。保留旧体验包、Live2D 自动适配、消息接入保存反馈、跨设备反向监听与固定测试私聊。没有覆盖运行中的程序、修改个人配置或对真实 QQ 发信。

- [使用和复测说明](docs/onebot-owner-chat.zh-CN.md)。在主聊天或双击桌宠后提出委托。仅受信任原生聊天面板可以确认，浮窗只转交草稿。每张卡只批准一个对象和一段文字，或一个具体任务的单次提醒。宿主不向模型、MCP、OneBot 来信或通用网络接口开放发送权限。
- 入口在 `crates/meapet-core/src/onebot_chat.rs` 和同名子目录。使用现有反向会话，重新核对开关、名单、隐私和连接标识。临时委托只保存在内存，重启不补发。发送成功指平台接受，收件端未实测。
- 新任务复用 `TaskService` 已安装的本机能力。已有任务由 `SkillHost::on_finish` 或 MCP 的完成信号驱动。通知只带宿主生成的状态短句。撤销通知不取消任务，取消任务不发信。没有新增网络服务。
- 证据在工作区 `.dev/`。面板控制器 36 项、意图分组 3 项、OneBot 相关定向回归 16 项，覆盖范围有重叠。宿主集成另有 5 项，含重启、失败、真实技能工作进程和合成反向 WebSocket。见 `cli3-qa-onebot-chat-panel-final.log`、`cli3-qa-qq-rule-final.log`、`cli3-qa-onebot-new-transport.log`、`cli3-qa-onebot-direct-staged-worker.log`。
- `cli3-build-onebot-direct.log` 和 `cli3-qa-onebot-direct-binaries.json` 记录构建及校验。20 个文件，四个程序与发布构建一致。桌宠带 Cubism Core 与许可，无角色素材和用户数据。主程序帮助入口正常，未发现 WebView 导入。成品桌宠启动并连接临时模拟端的联合检查被自动审批拒绝，未重试。未验证新版真实窗口、跨设备实连或真实 QQ 送达。

## 12 月 29 日 22:03 · ChatFlow-4 原生聊天与能力固化

**当前本机开发版**　[1 聊天档](../MeaPet-Win32-ChatFlow-4/1%20启动新版（聊天档）.lnk) 沿用 MeaPet-Chat-Preview，[2 工具档](../MeaPet-Win32-ChatFlow-4/2%20启动新版（工具档）.lnk) 沿用 MeaPet-Tools-Preview。双击桌宠在身边输入，右键「聊天」或浮窗面板按钮进主面板。旧程序占用同档时要先正常退出。未覆盖旧包或改用户窗口。本机包带 Cubism Core 与许可，无模型和贴图。

- [窗口实测与对照](../MeaPet-UI-Review/2026-12-29-flow-chat/README.md)记录六个并行方向、原生界面和已知限制。输入区向上增长，发送、停止、重试位置固定。主面板和浮窗不会互相中断，同步保留各自的待发内容。原始 Markdown 与 UTF-16 偏移用于选字，路径里的通配符保留。修复中文组词残留回车、切走时的新消息提示、长回复重排、图文失败恢复、多个草稿轮换和窄窗附件标签。
- [空档教学与六组题](../MeaPet-UI-Review/2026-12-29-flow-chat/solid/README.md)从原生浮窗进入主面板。真实 DeepSeek Harness 用本机 Strata 千问生成模块回归清单，宿主验收通过 10 项，手动安装。应用内关工具和模型、退出进程、隔离模型端点再重启。三份新材料逐字匹配，模型与外援增量 0。「这次只看 core」仅过滤当前已复用清单。原始材料仍校验，下一轮恢复全量。执行仍需点「任务 → 本机运行并显示结果」。
- [隔离档导出的 JSON](../MeaPet-UI-Review/2026-12-29-flow-chat/solid/final4/coach/git-module-checklist.json)与仓库既有示例哈希一致。教学档未导入样例，生成受宿主任务定义与操作集限制。没有安装到使用中的两份体验档。用于验收的外援程序副本已清理。模型与工具调用次数分开计数，按宿主真实回执显示。
- 直连本机图片追问按已完成的同范围最近一对消息 ID 添加来源说明，不自动重传图片，记录号仅放在运行内存。千问能根据上轮描述判断旋转方向，但小图仍可能多说暗线、忽略简短格式。压缩后追问核对正确，固定端点的请求体未截取。MCP 题走真实协议与合成服务。
- 323 项 Rust 测试、8 组原生实窗、13 组聊天专项复核通过。24 个状态共 386 个控件未检出重叠或横向越界。真实输入法候选窗、系统剪贴板、物理 Shift+Enter、混合 DPI 切换与显示器帧率未测。本轮未复跑 Live2D 素材。[原生操作说明](docs/native-panel.zh-CN.md)和[验收清单](../MeaPet-UI-Review/2026-12-29-flow-chat/confirmed/integrity.json)。

## 12 月 29 日 20:01 · 原生面板 Flow

**早期对照版**　[1 聊天档](../MeaPet-Win32-Flow/1%20启动新版（聊天档）.lnk) 和 [2 工具档](../MeaPet-Win32-Flow/2%20启动新版（工具档）.lnk) 分别沿用 MeaPet-Chat-Preview 和 MeaPet-Tools-Preview。旧版占用同档时先正常退出。右键桌宠「聊天」打开面板，双击打开浮动输入。保留原件和旧包，不合档，不覆盖配置。

- 在完整桌宠和 IPC 上接入 Antigravity R6 的原生样式。插件分开分类和安装操作，状态和动作靠行尾，已安装项可展开管理。记忆、工具等页随宽度重排，七组设置宽窗并列、窄窗切换。保留墨灰樱粉、暖白主题，默认入口没有 WebView。系统文件选择、菜单和敏感安全提示保留系统行为。
- 面板的布局、控件复用、输入滚动、气泡选字、下拉列表和确认框在 `apps/meapet-native-panel/src/native/`。用固定导航、有限页面缓存、按需移动和局部绘制减少切页跳动。保留草稿、选区和阅读位置。后续不要靠整窗重建或强制置底来修刷新。
- [本机验收与宽窄窗截图](../MeaPet-UI-Review/2026-12-29-r6/README.md)保存了 Art-Ready、R6、Flow 三版对照。每版 72 次切页的布局稳定中位数分别为 73.13、80.78、19.71 毫秒，导航重建分别 720、720、0 次，未测真实屏幕帧率。修正 Flow-Ready 宽窗设置分类和内容区相交 4 像素，最终版复查 67 个状态的 1,274 个操作控件，未检出重叠或横向越界。
- 132 项 Rust 测试、八组隔离实窗和旧档互斥检查通过。[复现步骤](docs/native-panel.zh-CN.md)新增 `-Mode flow`。只用合成资料和本机回环服务。真实输入法候选窗、混合 DPI 和显示器逐帧表现仍需实机观察。Wanko 在同一桌宠程序另测，未截图或打包。此包有 Cubism Core，仅供本机调试。

## 12 月 29 日 18:30 · Windows 原生面板与独立桌宠

**上一版 Art-Ready**　[聊天档启动](../MeaPet-Win32-Art-Ready/1%20启动新版（聊天档）.lnk) 沿用 `MeaPet-Chat-Preview`，[工具档启动](../MeaPet-Win32-Art-Ready/2%20启动新版（工具档）.lnk) 沿用 `MeaPet-Tools-Preview`。同档只能运行一个宿主。不要直接启动 app 里的 exe 来找旧记录。保留早期体验包，未改用户窗口或配置。打包及测试方法见[原生端说明](docs/native-panel.zh-CN.md)，截图和记录见[本机验收](../MeaPet-UI-Review/2026-12-29-native/README.md)。

1. 正式 Windows 前端切至 `apps/meapet-native-panel` 和 Rust Win32 桌宠，面板使用原有 IPC。启动器指向 `meapet-native-panel.exe`，默认不回退到旧面板。双击桌宠调出附近的轻量输入框，右键「聊天」或托盘进完整面板。原生一级导航为对话、养成、记忆、工具、任务、插件、设置、诊断。网页留作旧版对照，用户暂缓主面板美化。
2. 右键桌宠 → 形象，可选 PNG、WebP 或 `.model3.json`，可记住两种选择、重新切回、恢复插件默认。全新档使用灰块。路径在各档 `appearance.local.json`，不复制资源，不扫描旧目录。缺失、错误描述或原生模型加载失败按立绘和灰块顺序回退。使用 SDK 的本机开发版保留许可说明，不得把模型或贴图一起分发。本次没有测试用户的角色。已授权 Wanko 仅在本机隔离桌面渲染，未截图、拷贝或随包提供。
3. 直接用自然语言提出任务。本机基础文本操作可以直接返回，模块回归清单优先匹配已学流程。任务页展示待办、材料与审核，收起不取消。点名 Claude Code 时保持指定对象，不能访问本机项目就说明限制。MCP 客户端在插件页添加，当前只支持本机回环 Streamable HTTP。已有 Companion MCP 服务端保留独立开关。诊断页按真实配置和可用性展示，OneBot 总开且通道全关允许静默空闲。
4. 提供商与模型顺序分开维护，文字、视觉、听力、工具调用、视频理解各自排序。新用途开关与实际接入状态分离。听力和视频未接入。自动识别模型上下文，保留明确上限。新增提供商缺模型能力时支持取消、自动配置、仍然保存。文字模型可处理启用的记忆整理，向量可选。核心档案使用用户证据，支持动态条目、锁定和本机导出。上下文可直接请求压缩或单独发送 `/compact`。只有本机接近上限才主动触发，禁止转发历史到外部。
5. 最后一轮 13 包 402 项通过、0 失败、20 项默认跳过，另过滤此前通过的 1 项桌宠窗口测试。独立模拟脚本 34 项通过，覆盖其中 9 个默认跳过项。开启 Live2D 的桌宠与窗口库 51 项通过。原生隔离验收覆盖空档、已装工作流、图片与失败恢复、独立工具和插件页、模型顺序、提供商三种决定、两向档案互斥、MCP 和形象。旧网页曾有一条基础工具初始折叠断言失败，原生版补测了这点，未重跑旧页面。
6. 本轮较早时使用实际加载的 Strata 千问做过合成图、整理和手动压缩。只读元数据上报 262144。收尾检查时本机 8085 未连接，没有自行开机或切换服务。本轮外部交接使用模拟进程，未测真实外部账号、付费、QQ、真人录音或其他系统。工作区保留未提交的并行更改。

设置专项的只读检查见[可选功能与设置保存](docs/optional-settings-review.zh-CN.md)。有两项后续风险，旧模型池的结构错误可能阻断无关保存，设置重载在写盘之前会中断当前回复。按用户要求仅记录，未扩大改动。

## 历史记录 · 12 月 29 日 16:04 · 聊天结果、工具开关与沿用原档

**此前网页面板版**　[1 启动新版（聊天档）](../MeaPet-Chat-Ready/1%20启动新版（聊天档）.lnk) 沿用 `MeaPet-Chat-Preview` 的千问、Claude Code 和已装技能。[2 启动新版（工具档）](../MeaPet-Chat-Ready/2%20启动新版（工具档）.lnk) 沿用 `MeaPet-Tools-Preview`，含 DeepSeek。先从托盘退出占用同一份档案的旧版。程序放在独立目录，两份库不合并，不复制密钥。没有操作用户正在用的窗口或代跑旧任务。

1. 这次按用户要求同步了 Rust、正式面板和验收脚本。设置的「工具与权限」区分本机、已安装与待接入。内置清单 7 项，保留 Antigravity，移除 Gemini CLI 推荐，兼容过去已安装的适配器。已启用且通过版本审核的工具默认可选，单开关立即生效，关闭状态保存在插件库，重启仍生效。
2. 在聊天首行写「用 CLI 帮我根据 Git 变更生成回归清单」，下面贴变更路径。多个候选直接选择。支持自动交接时只在实际派发前确认一次，回执自动解析并独立验证，手动导入收在备用选项。已有技能可直接本机复用。受信的本机免费预设用开关管理聊天、主动发图和技能生成，保留主动关闭选择。费用、云端、屏幕捕获边界不变。
3. 答案先进入聊天，安装、仅用一次、折叠或刷新时间线均保留且不重复。辅助卡片右上角 × 隐藏，可从「找回工具卡」恢复待办。材料、答案和缩略图仅在当前面板内存中保留，重开历史只显示已有附件元数据，不能恢复旧版已清掉的答案。
4. 测试见[发布版截图和通过记录](../MeaPet-UI-Review/2026-12-29-chat/README.md)。8 包 Rust 常规 182 项通过，加跑 10 项，共 192 项通过。剩余 8 项真实供应商程序和 1 项未加载的 Ollama 未跑。正式 Windows 面板 10 组通过，含真实本机 Strata Qwen4、合成图、模拟 Claude Code 和 DeepSeek 回执。没有向外部账号发任务。
5. 重打包使用 `scripts/stage-profile-preview.ps1`，传入新输出目录及两个独立的原档目录。`--existing-profile` 核验配置和旧库，配合 `--panel-bin` 和同档互斥。用 `node scripts/test-profile-preview.mjs target/release` 在隔离档复测双向互斥、路径和重开。详见[操作指南](docs/harness-install.zh-CN.md)、[面板接口](docs/chat-tools.zh-CN.md)、[验收记录](docs/ui-v2-acceptance.zh-CN.md)。

养成只保留好感度，形象为灰色方块，免费模式默认开启，仅本机限制放在模型高级隐私规则。当前开发分支 `dev/rust-plugins`，改动尚未提交。以下记录反映各自验收时点。

## 历史记录 · 12 月 29 日下午 · Claude Code 和两种 ACP 客户端已打通，当时面板有两项待修

**接手顺序**　先看[13:55 交付复核和 UI 验收](docs/ui-v2-acceptance.zh-CN.md)、[聊天审批协议](docs/chat-tools.zh-CN.md)和[运行边界](docs/harness-connectors.zh-CN.md)。使用示例见[用户指南](docs/harness-install.zh-CN.md)。开发机可打开[截图与返修提示词](../MeaPet-UI-Review/2026-12-29-1334/index.html)或[返修包](../MeaPet-UI-Review/MeaPet-UI-1334-CLI.zip)。这些材料在仓库外，仅供用户自行安排 UI 工作。

1. 正式入口仍是 `apps/meapet-panel/ui/`，前端已有聊天审核和七组设置。13:55 再次核对七个源文件与 13:34 全部相同。可用 `--project-task=tools-edit` 单独重现返回修改的失败。`chat-tools.js` 等四个未跟踪文件要随交付提供，[复核记录](../MeaPet-UI-Review/2026-12-29-1355/README.md)已写明。13:34 版核对 Claude Code 2.1.358 成功，却把 `cli_ready` 标红、没显示版本，且只识别 `session_ready`，因此不提供 Claude 的「用本机模型交接一次」。宿主通过受信面板接口实测成功。前端应识别两种协议，保留所有审批限制。不要伪造 ACP 会话。
2. 复用提议及确认均为 `input_bound:true`、`input_format:body_text`。修改绑定材料后按旧提议预览会被拒绝，面板此时丢失修改。前端应先放弃旧提议，保留草稿并让用户重新发送。不得放宽原文校验或自动重发。其他已复验的旧问题见验收单。
3. WorkBuddy 和 Antigravity 在临时环境握手成功，建会话返回 -32000，需要专用登录环境。没有使用日常登录、云端推理、真实 QQ、麦克风或付费账号。未验证非 Windows 平台、任意用户项目执行或厂商云端回包。待用户提供专用账号、目标和环境，不能从已安装推断可委派真实任务。

### Rust 代码与权限

- 继续复用 `TaskService`、`CliSpec`、`HarnessTurn`、API 3 适配器与 Skill v1。没有捆绑 RabiRoute、Node、Python 或新增常驻服务。CLI 使用独立安装的原生程序或厂商自带运行时。普通咨询仍按手动回填或已绑定的隔离离线程序处理。
- `chat_intent.rs`、`chat_access.rs`、`cli_connection.rs` 将被动状态、安装、批准模板、核对程序、确认启动分开。允许一次检查不授予执行权限。五种客户端按内置摘要识别，`acp_install.rs` 核对并锁住本机入口。`acp_profile.rs` 负责临时用户目录、环境、Job Object、超时和退出。第三方进程仍有当前用户权限，可能联网，计费未知。WorkBuddy 短时启用随机口令的本机服务。仅本机规则禁止启动第三方进程。
- `acp.rs` 负责 ACP 临时会话，拒绝文件、终端及额外授权。`claude_print.rs` 使用 Claude Code 原生 exe。连接只读版本，生成使用一次性标准输入、JSON 输出和本机 Messages 流，关闭工具、用户会话恢复和持久化。
- `cli_handoff.rs`、`cli_workflow.rs` 只允许手动 JSON 生成预览经用户选择转换。预览、确认时复核原轮模型锁、隐私、授权用途、适配器、程序和有效期。面板不指定命令或 URL。仅发固定规则与合成示例，原文留在宿主。第三方回包须与本机模型结果一致，工作进程另做独立测试。每次上限一次，不自动修复，不转付费，安装单独确认。`status` 和 `skill_job` 按任务号给出交接信息和计数，不能把本机费用当成第三方保证免费。
- `pending_review` 只返回编号、类别、轮次与时限，重开面板只能用编号放弃。令牌不进入时间线。取消、撤权、隐私收紧或版本变化会阻止旧批准继续生效。

### Windows 实测

- `cargo test --workspace --offline --locked --no-fail-fast --features meapet-desktop/vits-japanese` 通过 335 项、失败 0 项，默认跳过 19 项。这 19 个测试名称已逐项对照单独运行结果，5 项真实程序检查、3 项真实程序和本机模型交接、1 项模拟 Claude 进程、10 项技能路由全部通过。勿把脚本重复覆盖的常规用例再累加。定向 rustfmt 通过。Clippy 仍报告 `crates/meapet-config/src/migrate.rs:115` 原有初始化风格警告。
- `scripts/test-skills.ps1 -SkipBuild -LocalModel qwen3.5:4b -StrataModel qwen4-35b-a3b-ud-iq4_xs` 通过 1 项进程和 30 项路由。离线版复跑 1 + 28 项通过，跳过两项模型。合成程序验证 EOF、重复 JSON、非零退出、超时和取消。真实 Tauri 的 `--first-run --plugins --skills` 22 条通过，`--project-task=tools` 27 条通过，含合成回执。可见审批另测，见下条。
- Claude Code 2.1.358 与 DeepSeek Harness 通过受信面板接口分别用本机 Strata Qwen4-35B-A3B 生成七步 Git 模块清单，单次请求、10 项验收、确认安装、禁用连接器后更换输入复用。DeepSeek 还通过正式按钮全程点击。Ollama Qwen3.5 4B 与 Claude Code、Hermes 配合翻倍，各通过 7 项。DeepSeek 排序去重通过 8 项。分别重启、禁用对应适配器后仍可复用。
- 加 `--check-cards` 只实点检查和交接预览，生成前拒绝。DeepSeek 通过，Claude Code 在交接按钮缺失处失败。另有一次并发复测的 DeepSeek WebView 超时，随后串行测试通过。一次 Claude Code + Qwen4 候选独立验收未过，未安装且没有自动重试。原失败记录仅能确认包摘要不同，无法确定哪项检查失败。已补不含输入与源码的测试诊断，后续独立串行复测及最终构建通过。
- [本机可导入的 JSON](../MeaPet-UI-Review/2026-12-29-1334/git-module-checklist-qwen4.json) 的 SHA-256 为 `ea03d6270760e2ad07a0a2fb60ab1af03aa2f7904dd47811e887dab0ca53a654`。只读取输入文本和预览输出。使用完全空模型池、无 CLI 的另一测试档，导入确认与重启复用分别 10 项通过，模型调用 0 次。没有关闭用户运行中的模型。
- 本机复核档位于 `../.dev/` 下。Claude Code 最终生成档为 `mea-actions-X8TlOe`，DeepSeek 正式按钮安装档为 `mea-actions-Cn1WJl`，无模型重启档为 `mea-actions-9DahOo`。相关日志为 `cli3-*.log`。临时副本清理被自动审批阻止，测试目录保留。不要把临时配置、日志、浏览器缓存或二进制加入仓库。

## 历史记录 · 12 月 29 日中午 · 当时正式 UI 尚待接入

**当前界面基线。** 最新设计在 `design-v2/index.html`，11:42 版只更新静态原型。面板的 `apps/meapet-panel/src-tauri/tauri.conf.json` 中 `frontendDist` 仍指向 `../ui`。六个正式前端文件与首轮交接包逐个 SHA-256 相同，所以调试客户端也会显示旧界面。单独打开了 Edge 离线评审台。未将模拟页面塞进正式程序，未更新任何日常安装包。

- [11:42 版复验](docs/ui-v2-acceptance.zh-CN.md)覆盖四种视口、两种主题、两档字号。任务搜索已修复。费用未知仍能模拟批准、发送失败丢文字和附件、放弃修改不能还原计费规则是三项阻塞。好感度单值、本机高级规则、搜索折叠与快捷跳转中文组词仍要修。
- 给用户自行派发的材料在工作区同级 `MeaPet-UI-Review/2026-12-29-1142/正式接入提示词.txt` 和 `MeaPet-UI-Review/MeaPet-UI-1142-正式接入.zip`。本次目标是实际的 `apps/meapet-panel/ui/` 补丁，旧版只交原型的提示不再适用。收到前端补丁后重编译 `meapet-panel`，用隔离档重新验证，不向外部主动派单。
- Rust 的 [聊天工具接口](docs/chat-tools.zh-CN.md)支持本机 `reuse`、点名 `access`、本机生成 `generate`、适配器生成 `skill` 与 `consult`。一次性授权绑定请求和版本。检测、启用、允许预览、执行与安装互相独立。手动交接明确返回 `can_execute:false`、`billing:"unknown"`、`cost:null`、`max_calls:0`，不能派单或授权自动化。默认不授权生成。精确匹配本机能力后，不触发生成、不花费 CLI 次数。
- 本机生成使用模型池显式用途 `skill_generation`，仅支持指定回环 Ollama 与 Strata。原文留在本机测试。单次凭据沿用首次截止时间。任务进度 `skill_job` 不带原始数据或凭据。撤权可终止对应的聊天生成，安装前再次核对适配器版本和绑定。换版本后即使面板没有刷新也不能拿旧凭据安装。普通聊天结束不会取消已确认的后台任务。
- 面板普通消息在受理前检查模型用途、费用及授权。静态策略不允许则直接拒绝，保留草稿，不启动回合。状态探测、额度核验等动态失败仍需前端按 `turn_failed` 处理。本机技能复用不依赖聊天模型。时间线、记忆列表、记忆诊断、养成和通知统一使用好感度数字。保留内部人格和旧数据。

### 本轮实测

- `cargo test --workspace --offline --locked --no-fail-fast --features meapet-desktop/vits-japanese` 通过 320 项，失败 0 项，默认忽略 10 项。`scripts/test-skills.ps1 -SkipBuild -LocalModel qwen3.5:4b` 通过 25 项，已包含上述 9 项，未重复计数。Strata 8085 未就绪，本轮未启动。Clippy 无新增警告，仍有 `config/src/migrate.rs:115` 的既有初始化风格提示。
- 隔离的真实桌宠、Tauri、命名管道与工作进程通过 `--project-task=tools`、`tools-local`、`routing` 和 `--first-run --plugins --skills`。另过 `scripts/test-growth.ps1`。本机 Qwen3.5 4B 生成一次，170041 得 340082。测试档确认安装后改用 1829371，直接得到 3658742。未修改日常档，未启用真实麦克风、云服务或第三方账号。
- WorkBuddy、Hermes、Antigravity、DeepSeek 仅被动探测入口，回执为合成文本。CLI 执行、撤权及 ACP 用隔离测试程序。宿主测试以可信 Tauri 调用驱动，和新界面完整可用是不同的验收项。
- 日志在工作区同级 `.dev/cli3-workspace-end.log`、`.dev/cli3-end-*.log`、`.dev/cli3-jobs-growth.log` 与 `.dev/cli3-lint-end.log`。大量历史工作区改动尚未提交，任何提交前逐个核对来源。

## 12 月 29 日上午 · 好感度、模型规则与主动工具

- `get_growth` 的成功载荷只有 `{"affection":42}`，实时事件只有 `{"kind":"affection_changed","affection":43}`。数字为示例。删除喂食、玩耍、休息、签到、任务及额外状态的更新逻辑。旧 `care_pet` 返回失败，不转成摸头。旧 `growth_v1` 只读，保留总分、当日已加分与摸头冷却。API 2 仅用聊天与触摸奖励，旧照料倍率兼容读取但不执行。默认每次加 1、每天至多 15，总分上限 100，触摸间隔 30 秒。内部人格和历史记忆保留。见[开发说明](docs/development.zh-CN.md)。
- `model_route(status).strategies` 只列极速、均衡、深度、自定义。`rules.local_only` 是本轮生效规则，默认关。免费模式默认开。旧版已启用的隐私与费用限制不能通过临时指定模型绕开。选择工具需要满足单独的授权规则。
- 主人从可信面板发起的直连纯文本请求先查本机能力，点名或唯一匹配可直接准备咨询。选择不明时模型至多选一次，模型选择的结果必须经人复核。未知、撤销或版本不符不代选。工具正文不进入选择模型，含多行材料或敏感标记的工具轮次在时间线和广播只保留摘要。
- [聊天工具审批](docs/chat-tools.zh-CN.md)区分查询、提议、咨询、执行和安装。短时自动处理只适用于显式确认的 Windows 隔离离线纯文本咨询，受用途、版本、文件摘要、次数、时长与大小限制。支持取消、撤销与后台恢复，不重放未完成任务。新增专用 Rust ACP 驱动，拒绝文件、终端及提权回调。双向协议只用测试程序验证。
- [适配器说明](docs/harness-connectors.zh-CN.md)涵盖 8 个手动交接模板。WorkBuddy、Hermes、Antigravity、DeepSeek 在本机只确认了候选入口，回填用合成文本。未验证登录、计费或线上会话。包内无 RabiRoute、Node、Python 或常驻代理。Windows 默认仍是灰色方块，不带立绘、角色包或 Cubism。

### 验收与下一步

- 正式面板和独立原型均未改。第二版原型离线检查了三种尺寸、两种主题和两档字号，共 12 组。照料区、模型选择器的仅本地选项和常用区开关仍在。正式面板旧版顶部读数依赖阶段名，须改为接收单值，按接入单删除旧控件后再做视觉验收。
- Windows 隔离档验证旧照料请求被拒绝，摸头使 5 变 6，重启后 30 秒内再次触摸仍为 6。API 2 升级跨过 10 分只发一次数值事件。模拟路由验证自动选择、追问、单次、会话、全局、重置和无可用模型时拒绝。
- 本机 Strata Qwen4 首次双候选选择无效时宿主拒绝执行。拆分选择提示和执行提示后，连续两轮在合成请求中选中隔离候选，面板丢弃提议，没有启动真实外部 CLI。
- 本机 `qwen4-35b-a3b-ud-iq4_xs` 在临时档生成整数翻倍和逐行去重排序，分别调用一次。排序通过 8 项独立检查，安装后输入换成中文仍能复用，不再调用生成器。未关闭用户的 Strata。
- `cargo test --workspace --offline --locked --no-fail-fast --features meapet-desktop/vits-japanese` 通过 308 项，失败 0 项，默认忽略 8 项。单独执行 `scripts/test-skills.ps1 -SkipBuild -StrataModel qwen4-35b-a3b-ud-iq4_xs` 通过 17 项，覆盖 7 项默认忽略的测试。去重共 315 项通过，仅未运行需要单独加载 Ollama 的测试。七个主要 crate 的 Clippy 退出码为 0，`meapet-config/src/migrate.rs:115` 有一项旧配置初始化写法提示。
- 最终调试构建通过 22 项 Windows 桌面检查、16 项聊天工具检查、模型路由与重启摸头回归。`stage-cli.ps1 -VerifyOnly` 核实 8 份 JSON，共 7,885 字节。以上为调试构建和临时档，未发布。记录在仓库上级 `.dev/cli2-` 前缀的 `workspace-4.log`、`skills-strata-release.log`、`growth-release.log`、`desktop-release.log`、`tools-release.log`、`routing-final.log`、`strata-4.log`、`lint-all.log` 和 `design-v2.json`。

## 12 月 29 日凌晨 · 原型复测与聊天授权

- 第一轮原稿在 [design/](design/index.html)，[修正后的独立复测副本](../MeaPet-UI-Review/design/index.html)、[复测记录](../MeaPet-UI-Review/README.md) 和 [补丁](../MeaPet-UI-Review/prototype.patch) 在工程同级。只修了副本里的演示脚本。原稿、首轮任务包、六个正式面板文件都没有被覆盖。第二轮正式面板改造仍等用户确认设计方向和分工，不要代用户派活。
- Edge 离线临时档验证 3 种尺寸、2 个主题、2 档字号，共 12 组。复现过拒绝后还能重开并批准、覆盖新草稿和固定路径示例替代输入。副本现在关闭后可以接着审，拒绝、改用任务、过期或批准后旧卡片失效。模拟组词事件和断线时保留草稿，不能代替真实输入法与设备实测。工作台里的预览图沿用第一轮截图。测试日志在同级 `.dev/review-design.json` 与 `.dev/verified-neon.json`。
- 点名未知或撤销的自定义 CLI 曾经漏掉名称限制。已加失败用例并修复，现会核对首行指令里的 ID，匹配不全不会使用其他连接器或消耗其单次授权。`/cli local-stub` 可本机查询指定授权。聊天回复完成后才可读取提议，中途取消、异常或撤销时作废。详见[真实工具接口](docs/chat-tools.zh-CN.md)。离线演示的状态和审批按钮不能替代宿主校验。
- 定向回归共 94 项 Rust 测试通过。核心、协议、直连与 Agent 回归 77 项，技能单元与生命周期 15 项，额外的手动回执与离线程序 2 项。两项可选本机生成套件未重跑。最新 Windows 桌面隔离回归 20 项通过。回环模型加测试程序覆盖核对与拒绝、已撤销和未知工具、恶意参数、取消、独立测试、安装和复用。真实 Strata Qwen4 在最新调试版用一个合成请求返回函数调用，丢弃后没有执行。四种外部 CLI 只确认本机入口，未验证真实账号和计费。
- 对照同级 `.dev/phase-tool-receipt.log`、`.dev/phase-chat-skills-all.log`、`.dev/phase-tool-receipt-int.log`、`.dev/cli-receipt-e2e.log`、`.dev/cli-receipt-smoke.log` 和 `.dev/cli-receipt-strata.log`。改动只在工作区和调试版，未提交、推送或覆盖日常包。

## 12 月 28 日晚 · UI 由用户自行派发

**只准备材料，不代发、不转派。** [Antigravity Neon High 任务书](UI_HANDOFF.md)开头有可复制提示词。[前端接口说明](docs/ui-contract.zh-CN.md)区分可用操作与待接入原型。先由用户评审离线原型，方向确认后再接收正式前端补丁。保留灰块，不加角色素材。没有发起外部设计会话。

- 同级 [MeaPet-UI-Handoff.zip](../MeaPet-UI-Handoff.zip) 仅含任务书、[启动提示](../MeaPet-UI-Handoff/启动提示.txt)、接口说明、[离线图册](../MeaPet-UI-Handoff/index.html)、十张隔离窗口截图、六个前端文件与校验表。21 项已重新打开核验。SHA-256 为 `43b58d8e172de1333bf0725cfb4b0970ea3385388d6d3716e61131887446bc64`。不可发送整个工作区、运行目录、.dev、配置、聊天记录或个人截图。
- 本轮新功能以工作区和 `target/debug` 为准。下面的发布包校验是较早版本。本轮未同步到四个日常包，未提交、推送或发布。收到前端改稿时按快照与现状做三方比较，保留本地改动。
- **真实本机生成与离线复用**。Strata 的 Qwen4 生成[Git 模块回归清单](examples/skills/git-module-checklist.json)。最终成功的任务调用一次，151 条 Git 路径筛出 104 个文件、17 个模块。只安装在隔离测试档。卸载模型权重，重启桌宠，换一批 52 条路径，结果 36 个文件、11 个模块，模型调用为 0。两轮独立检查各 10/10。测试材料位于同级 `.dev/mea-actions-cVKaHI/`，不外发。不要装进日常档。
- **路由与分组设置**。实现见 `meapet-config/src/router.rs`、`meapet-core/src/model_router.rs`、`meapet-direct/src/readiness.rs` 和 `apps/meapet-panel/ui/`。免费模式默认开启，另有仅本地、策略、手动模型及单轮、会话、全局范围。七组折叠设置入口在 `settings.js`。真实面板配合回环模拟服务验证七次回复，一次指定离线模型被拒绝。授权通过不代表模型已加载。尚未实测云端计费。
- **工具边界**。Rust 宿主已有[受限聊天工具接口](docs/chat-tools.zh-CN.md)。面板 `#cli-settings` 仍是挂载点，四个工具的开发用 ACP 测试见[连接器记录](docs/harness-connectors.zh-CN.md)。API 3 插件、Agent 聊天后端和任务页手动交接都不能代替聊天授权。不得直接授予 shell 或把试验探针用作生产入口。
- **复测**。配置 29、直连 7、核心与取消 31 项 Rust 定向测试通过。Windows 隔离面板 `scripts/test-desktop-actions.mjs` 的 `--project-task=router` 记录 10 张图，`--project-task=routing` 使用模拟服务，`--plugins --skills` 记录 20 条 PASS。附件超限样例按当前测试池 32K 窗口生成，验证拒绝时请求数不变且原文、附件保留。日志在同级 `.dev/ui-brief.log`、`.dev/router-turns.log`、`.dev/ui-post-folds2.log`。

## 12 月 28 日晚 · 聊天工具与设计回传

- 用户自行安排设计，交付在 [design/](design/index.html)。设计稿与正式面板六个页签一致，原型有 217 个静态 ID，其中 159 个与正式面板共有。正式面板保留另外 312 个控件 ID。当前回传是离线原型，六个正式前端文件与交接包逐字节相同。第一轮交接包是冻结快照，新增功能见[后端接入说明](docs/chat-tools.zh-CN.md)。禁止把演示数据、登录状态、账户信息、账单和测试按钮搬到生产界面。
- `meapet-protocol` 只从已注册且通过进程核验的交互连接派生聊天工具资格。普通 IPC、命令行自测、附件请求、Agent、MCP 和 OneBot 不能借此使用聊天授权。默认无授权，先审 API 3 插件，再按摘要单独授予本次或当前会话的查询／提议权。模型只可返回已提供的一个 ID。提议不包含用户输入，五分钟内可进入既有的 `preview_author` 与逐次授权流程。用户手动交接或使用独立批准的离线程序。取消、拒绝、改版、重新授权、关闭及清理记忆时的状态见接口说明。
- 真实 Strata Qwen4 用一次合成请求返回 `meapet_prepare_skill`，限定连接器为测试桩。核对提议后丢弃，未执行 CLI。面板回环模拟模型另测原生离线测试程序、独立测试、隔离档安装及复用。WorkBuddy、Hermes、Antigravity 和 DeepSeek Harness 仅通过被动检测确认本机入口，登录、费用和实网会话未验证。
- 复测先运行 Rust 定向测试，再按[接口说明](docs/chat-tools.zh-CN.md)顺序编译和启动面板实验。不要在验收中途并发替换技能工作程序，摘要变化会使待确认结果失效。开发档的工具选择调用不依赖 Node，测试脚本只在开发机运行。
- 本轮 Rust 定向回归去重后共 92 项通过，另有两项需加载模型的生成套件本轮未跑。Windows 桌面隔离回归 20 项通过。模型路由使用回环模拟服务完成 7 次回复和 1 次拒绝。逐项记录在同级 `.dev/phase-chat-final-rust.log`、`.dev/phase-chat-skills-all.log`、`.dev/phase-chat-final-int.log`、`.dev/cli-final-smoke.log`、`.dev/cli-final-e2e.log`、`.dev/cli-final-routing.log` 和 `.dev/cli-strata1.log`。

## 接手先看

- 在 `mea-pet-rs` 工作，分支 `dev/rust-plugins` 跟踪 `qyac/dev/rust-plugins`，HEAD 为 `f8c1e27`。同级 `mea-pet-public` 是原版对照。工作区包含大量未提交和未跟踪文件，包括 `crates/meapet-addons/src/updates.rs`。仅拉远端分支会缺少本轮改动。先看 `git status --short` 和未跟踪文件，保留本地工作。
- 首选同级 `MeaPet-Lite/meapet-desktop.exe`。同级 `MeaPet-Release`、`MeaPet-Native`、`MeaPet-Live2D` 保留目录名与独立存档。旧角色资源、相关运行库和原始构建在同级 `.dev/pre-gray-20261228`，早期运行时实验存档在 `.dev/retired-harness-20261228`。这些均不打包。
- 用户希望节省额度，按改动范围复测。当天只写[开发日记](../开发日记/2026-12-28.md)，积累几天后共同确认首集脚本和分镜。

## 当前架构与使用

- 默认程序生成一块 128×128 的纯灰方块。用户明确安装 API 2 形象配置时立即启用，停用或卸载后回到灰块。原版图片、旧配置和命令行参数不会触发加载。普通包不需要 SDK。静态资源示例和可选模型接口见[开发说明](docs/development.zh-CN.md)。
- 双击方块进入「任务」。`apps/meapet-panel/ui/tasks.js` 在首次使用时加载，`PanelCommand::SkillTask` 经本机面板进程校验后进入 `meapet-agent::task_service`。禁止聊天、MCP、OneBot 和其他 IPC 客户端提交技能授权。API 1 互动、API 2 配置、API 3 CLI 仍在「诊断与控制 → 插件管理」，Skill v1 使用独立目录。
- `crates/meapet-skills` 中的工作流、验证、隔离、目录和任务状态分开实现。FTS5 复用记忆分词，不读取聊天原文，不调用模型。生成目标包括 Git 模块回归清单、去重排序、翻倍和整数倍率。可调整的倍率复用同一工作流。不能独立验证的包不允许安装。详细流程见[使用指南](docs/harness-install.zh-CN.md)与[实现边界](docs/harness-connectors.zh-CN.md)。
- 按需启动的 Rust 子进程运行 JSON 和受限整数 Rhai。Windows 使用 AppContainer 及 Job Object。任务结束清理工作目录。保留版本由用户逐次确认。已安装技能每次都要授权本次输入与预览。文件导出单独确认，只在目标目录独占新建一份文件。异常重启后停止未完成任务，不重发、不沿用旧确认。
- CLI 规则位于 `cli-adapters/`，四个内置连接器只做手动交接。新增离线原生 CLI 需另外批准规则和绑定绝对路径与程序摘要。已支持多项同时获批，更新和回滚使该项批准失效。禁止把已移出的 Node、RabiRoute 或外部模型服务打回包中。

## 已验证与待验证

- Windows 桌宠、面板、协议、核心、取消与流式解析 92 项定向回归通过。真实窗口测试确认初始 128×128 灰块，安装合成灰矩形后变为 128×64，禁用或移除后实时恢复方块，任务执行中切回聊天仍保留草稿。
- 任务、连接器、直连与插件定向回归 40 项通过，另补 1 项草稿过期和崩溃恢复测试通过。含独立工作进程拒绝直接读写、联网和创建子进程的实测探针。手动回填与离线 Rust CLI 使用合成回执，验收涉及版本绑定、无效摘要、会话恢复、一次修复、倍率预设、草稿、回滚、归档和导出。主测试命令会跳过需单独构建工作程序或真实本机模型的 4 项，用 `scripts/test-skills.ps1` 分开执行。
- 用户自行启动本机 Strata 后实测 `qwen4-35b-a3b-ud-iq4_xs`。翻倍和去重排序各生成 1 次，均未修复。排序工作流通过 8 项检查，安装后在新输入上只执行本地技能。Ollama `qwen3.5:4b` 单独验证过翻倍。模型测试只使用临时库和合成数据。不要假设服务一直在线，常规回归不需要启动模型。
- 最后一次发布校验在 `MeaPet-Lite` 核对 114 个文件。原生窗口、面板、三个区域 WAV 和 VITS 无声合成通过，未检出角色图、模型、Cubism、Node、RabiRoute、Python 或私有 CLI 绑定。4 个本机包的可执行程序 SHA-256 已和优化构建核对，原有配置及存档保持不变。备份在同级 `.dev/before-task-panel-20261228`。本轮未提交或推送。
- 外部环境仍待用户提供测试账号、目标与可用环境。未测试真实 QQ、真实麦克风、带账号的联网 CLI、计费和其他操作系统。后续优先完善具备独立验收标准的复杂任务类型，验证新规则后再扩展自动执行范围。
- 原语音、记忆、养成与早期版本检查见[本地验收记录](docs/native-verification.zh-CN.md)。以下是历史状态，不代表当前发行内容。

## 历史插件管理 · 20:04

开发版 `target/debug` 已支持 API 1 互动插件和 API 2 语音、直连对话模型、Live2D、养成插件。双击 `启动开发版.bat`，进入「诊断与控制 → 插件管理」。[安装与更新说明](docs/development.zh-CN.md#验证插件独立更新)附有可直接导入的示例。每个插件可通过 HTTPS 直链和独立提供的 SHA-256 手动更新。只更新 JSON 配置与规则，模型资产和推理引擎仍由本机提供。未添加发布者签名、后台轮询或自动发布，未覆盖正式包。

定向测试 `cargo test --locked -p meapet-core -p meapet-memory -p meapet-addons --lib --test registry --no-fail-fast` 通过 53 项，含隔离 HTTPS 服务器。真实面板 `node scripts/test-desktop-actions.mjs target/debug --plugins` 通过 18 项。见同级 `.dev/plug2-t2.log` 与 `.dev/plug2-ui1.log`。没有对公网源发起更新或使用真实外部账号。

## 历史记录 · 19:53

本轮仅更新开发版 `target/debug`。双击 `启动开发版.bat`，进入「诊断与控制 → 互动插件」。[示例与验证步骤](docs/development.zh-CN.md#验证插件独立更新)覆盖本地更新检查、按插件设置台词优先级、停用、单版回滚和卸载。当前 API 1 只支持声明式 JSON 互动规则。没有加入远程自动更新、可执行插件或发布者签名。

Rust 定向测试 35 项通过，`node scripts/test-desktop-actions.mjs target/debug --plugins` 在隔离环境记录 17 条 PASS。日志在同级 `.dev/plugin-t1.log` 和 `.dev/plugin-ui1.log`。

## 外部验收待办

1. 先核对用户提供的专用环境和测试目标。未提供前继续使用隔离存档、回环服务和合成音频，避免真实发信、付费调用、录音和截屏。
2. 分项补验 QQ/OneBot、云端及外部 Agent、真实麦克风与播放、屏幕授权与截图、干净系统和 Linux 实际桌面。记录环境、期望与实测结果。遇到失败先修复并定向回归。
3. 将结果补入验收记录和当天日记。跨平台工作由用户此前完成，实机验证仍需单独记录。

---

## 历史记录 · 2026-12-26

> **说明**：以下第 1–5 节为 2026-12-26 Phase 3 / Memory v2 节点快照（当时仍为 18 crate、`apps/meapet-panel` Tauri 面板、尚无 `.github/workflows`）。最新架构与能力现状请以本文顶部 2027-01-01 节及 [`README.md`](README.md) 为准。

## 1. 当前状态与总目标

**Phase 0（Gates 1–5）、Phase 1 MVP、Phase 2 生态与全仓审计、Phase 3（3A 桌宠交互/窗口持久化/Live2D 视口微调、3B 语音 ASR 闭环/多模态附件/主动看屏 Watcher 与框选截图 UI、3C 完整 22 厂商向导/GPT-SoVITS/非 LLM 跨语种配音翻译/离线语音包/安全更新检查与白名单策略），以及 Memory v2 记忆系统重构（SQLite Schema v7、FTS5+向量 RRF、睡眠期整理与分域隐私隔离）均已完成并在 Windows x64 实测通过。**

- **Phase 0 基线**：[`docs/adr/0001-phase0-poc.md`](docs/adr/0001-phase0-poc.md)
- **Phase 1 MVP 记录**：[`docs/adr/0002-phase1-mvp.md`](docs/adr/0002-phase1-mvp.md)
- **Phase 2 交付与全仓审计报告**：[`docs/adr/0003-phase2-ecosystem-and-audit.md`](docs/adr/0003-phase2-ecosystem-and-audit.md)
- **Phase 3 完整交付与实测记录**：[`docs/adr/0004-phase3-completion.md`](docs/adr/0004-phase3-completion.md)
- **Memory v2 记忆系统重构记录**：[`docs/adr/0005-memory-v2.md`](docs/adr/0005-memory-v2.md)（已完成落地与全仓 `157/157` 实测验证）

---

## 2. Workspace 架构总览（18 个 Crate / App）

### 严格无头核心层（13 个 Crate，已通过 `cargo tree` 验证 0 UI/图形/WebView 依赖）

| Crate | 核心能力 |
| --- | --- |
| `crates/meapet-protocol` | 本地 NDJSON IPC（4 MiB 上限支持内存图片附件，Win32 Named Pipe / Unix `0o600` Socket）、`ChatAttachment`、5 字段 `ReplySegment`、统一 4 工具 `CapabilityRegistry`、全量 Phase 3 `PanelCommand` 与 `RuntimeEvent` 推送 |
| `crates/meapet-config` | `ConfigV2`（含 Phase 2/3 `vision`/`watcher`/`voice_input.asr`/`onebot`/`click_feedback`/`tts.translation`/GSV/`update`）、`$ENV_VAR` 原子保存不展开、v1→v2 无损迁移、独立 `pet_window_state.json`/`wizard_window_state.json` + 多屏安全区夹紧、22 厂商预设、付费渠道免责常量与 `assert_update_safe` 覆盖保护白名单 |
| `crates/meapet-memory` | SQLite Schema v7（v6 自动备份无损升级）、`jieba-rs` FTS5 + 可选稠密向量 RRF 混合检索、Prompt Cache 友好上下文拼装、双时间线软失效、核心档案槽位 / 角色每日日记 / 关键词世界书 / 时效惦记事项、睡眠期纯整理引擎、Markdown 导出、7 档好感度与元数据级 `file_attachments`（严格 0 UI / 0 HTTP 依赖） |
| `crates/meapet-conversation` | 分段流式解析、句级切片、单一 `CancellationToken`/`GenerationGuard`、`TurnPresentation` 音画同步与 TTS 失败即时回退 |
| `crates/meapet-direct` | OpenAI Chat/Responses SSE、Anthropic Messages SSE、Ollama NDJSON（全部 4 协议原生支持 `ContentPart::Image` 多模态直传、首事件前重试、2 MiB 单行上限、reasoning 抑制、Debug 密钥脱敏） |
| `crates/meapet-agent` | 统一 `AgentBackend`：**Agent Link v1** + **Hermes TUI Gateway**（含 `image.attach_bytes`）+ **OpenClaw Gateway v4**（Ed25519 身份 + `chat.send` `attachments`） |
| `crates/meapet-mcp` | Companion MCP Streamable HTTP（6 道安全门禁、具体 IP 字面量、常量时间 Bearer `>= 32` 字符、TLS/mTLS、`DefaultBodyLimit`） |
| `crates/meapet-audio` | `rodio`/`cpal` 播放、实时 0–100% 音量、150 ms `EchoGate`、气泡时长公式 `max(min, audio + 500ms)` |
| `crates/meapet-tts` | 动态 `sherpa-onnx` C API、常驻 `vits_infer.py --serve`、串行固定种子 `GptSovitsBackend`（`seed=0` + 按语种参考音频）、MiMo 云端 TTS、非 LLM 跨语种机器翻译（单段上限 3 次、语种脚本校验）、离线 ONNX/VITS/GSV 语音包扫描与统一 `TtsRouter` |
| `crates/meapet-vision` | 隐私优先纯内存截屏（Win32 GDI / Linux Wayland `grim` 管道、零落盘、单次授权锁、`allow_cloud` 门禁）、`enumerate_visible_windows` 应用列表、Ollama/MiMo 视觉中转与默认关闭的 `Watcher` 调度/敏感画面脱敏提示 |
| `crates/meapet-voice` | `EchoGate` 联动 `VadSegmenter`（优先 `SherpaSileroVadBackend`，缺失回退能量 VAD）、`SherpaKwsDetector` + `LiveKwsListener` 唤醒词流式推理、Win32 `RegisterHotKey` PTT、**本地 `SherpaOnnxAsrBackend`（SenseVoice / Whisper 离线 + Zipformer 流式/离线双模，`sherpa-onnx` v2.0.1 C API）与 OpenAI 兼容 HTTP `/audio/transcriptions`**，以及 `cpal` 实时麦克风采集闭环 |
| `crates/meapet-onebot` | 纯 CQ 编解码、全 4 传输（`forward_ws`/`reverse_ws`/`http_api`/`http_post`）+ 双向 Hub（17 动作白名单、8 MiB 上限、串行 `PendingTurn` 队列） |
| `crates/meapet-core` | `AppRuntime` 总编排、身体分区互动引擎（`interaction_voices/` 预录语音 + 冷却 + 好感）、多模态附件 SHA-256 隐私入库、实时语音输入闭环（含全局热键 PTT 与双重隐私门控 KWS 常驻唤醒）、Watcher 调度、连通性/TTS 试听探针、只读 GitHub Release 更新检查与聚合 `--doctor --doctor-format json` |

### 平台与桌面壳层（5 个 Crate / App）

- `crates/meapet-layer-shell` · `crates/meapet-live2d-sys` · `crates/meapet-pet-window`（支持多屏工作区枚举、静态立绘底中锚点热缩放、`glViewport` Live2D 实时缩放/偏移/帧率微调与语义事件钩子）
- `apps/meapet-desktop`（主宿主：`--doctor` / `--headless` / GUI + Win32 托盘实时状态提示 & Linux `StatusNotifierItem` DBus 桥接 + 桌宠本体右键菜单 + `pet_window_state.json` 持久化 + 全屏半透明鼠标拖选区域截图 UI + 透明气泡）
- `apps/meapet-panel`（4 标签页 Tauri v2 静态前端，零 `node_modules`、零 XSS 注入点：聊天附件 chips & 剪贴板贴图、语音收音开关、完整 22 厂商预设 ConfigV2 向导、OneBot 渐进展开面板、Live2D 视口实时滑块、连通性/试听/语音包/更新检查、付费免责声明与 `wizard_window_state.json` 持久化）

---

## 3. 全仓测试、审计与 Windows x64 实测结果（2026-12-26）

- **全仓单测与集成测试**（`cargo test --workspace --locked`）：**`157 passed, 0 failed, 0 ignored`**（含 Memory v2 Schema v6→v7 迁移、FTS5+向量 RRF、分域隐私隔离与睡眠期整理 Mock HTTP E2E）
- **本机真实 `sherpa-onnx-c-api.dll`（v2.0.1）三引擎实测**（只读引用旧仓外置资产）：`real_sherpa_silero_vad_smoke`（真 `silero_vad.onnx` + `EchoGate` 门控）、`real_sherpa_asr_smoke`（真 Zipformer 流式 `OnlineRecognizer`）、`real_sherpa_kws_smoke`（真 `KeywordSpotter` 流式解码）**`3/3 passed`**
- **严格 Clippy**：默认与 `--all-features` 下均 **0 警告**（`-D warnings`）
- **无头核心隔离审计**：全部 **13/13** 核心 crate **0 项** UI/图形/WebView 依赖
- **安全与隐私静态审计**：`apps/meapet-panel/ui/` **0** 处 XSS 危险汇；`crates/meapet-vision/src/` **0** 处写盘调用；旧版 Python 仓库 **0** 改动
- **Windows Release 制品体积**（Phase 3 Release E2E 实测）：
  - `meapet-desktop.exe`：**`23,300,608` B（`22.221 MiB`）**（默认）/ **`23,742,464` B（`22.643 MiB`）**（`--features live2d`）
  - `meapet-panel.exe`：**`9,402,880` B（`8.967 MiB`）**
  - `meapet-pet-window.exe`：**`1,617,920` B（`1.543 MiB`）**
- **Release 真机 E2E 实测**：
  - `--doctor --doctor-format json`（洁净目录）：`overall_ready=false`，`watcher.enabled=false`，`voice.asr.state=missing_model`，`tts.gpt_sovits.state=missing_python`，`mics=4`，零密钥泄露（Memory v2 落地后 `schema_version=7`）。
  - `--doctor`（旧仓 `config.example.json` 副本）：生成 `config.v1.bak.json`，`$MEA_PET_HERMES_DASHBOARD_SESSION_TOKEN` 原样保留未展开。
  - Headless 双进程 IPC（25× Ping）：`ok=true`，`connect=0.097 ms`，**`p50=0.022 ms / p95=0.039 ms / max=0.344 ms`**，`chinese_text_preserved=true`，退出码 `0`，零孤儿进程。
  - Live GUI 静态立绘（`--features live2d` 二进制）：**`WS=18.48 MiB`**，`p50=0.024 ms / p95=0.114 ms`，`ok=true`，`chinese_text_preserved=true`，退出时自动写出 `pet_window_state.json`，退出码 `0`，零孤儿进程。

---

## 4. 明确未验证边界（如实披露）

1. **Linux / WSL2 编译与实机运行**：当前 WSL2 仍无 `rustc`/`cargo` 工具链（`command -v cargo rustc` 返回 127），Linux `#[cfg(target_os = "linux")]` 路径（Wayland `meapet-layer-shell` 气泡、`grim` 管道、Linux `StatusNotifierItem` DBus 探测、`scripts/wayland-smoke.sh`）仅完成静态签名与代码核查，尚未在 Linux 实机重跑。
2. **外部真实服务、模型权重与物理桌面交互**：ASR HTTP、非 LLM 翻译、GitHub Release 更新检查、多模态直连/Agent、OneBot、Vision 中转均已通过本地真实 HTTP/WS 服务器端到端验证；`sherpa-onnx-c-api.dll`（v2.0.1）动态加载与 Silero VAD / Zipformer ASR / KWS 推理已通过真实 DLL + 真实 ONNX 权重实测。真实收费云端 API、SenseVoice/Whisper 模型权重、外部 `gsv_infer.py` PyTorch 权重、真实物理麦克风人声拾音与桌面中文 IME 物理选词仍需人工真机点验。
3. **其余未迁移项**：
   - **外围下载器与打包**：离线语音包下载/校验/安装器（`onnx_voice_pack.py`/`vits_pack.py`）、互动语音批量预缓存工具、自动更新下载器、Wayland Fidus 贴片定位（`fidus_position.py`）与 `.github/workflows` 发布流水线尚未迁移。
   - **Linux 桌面壳补齐**：Linux `StatusNotifierItem` 托盘目前仅为 DBus 探针、框选截图与右键菜单在非 Windows 端为降级路径。

---

## 5. 快速回归命令

```powershell
# 全仓测试与严格 Clippy
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings

# 构建 Release 双壳制品
cargo build --release --locked -p meapet-desktop -p meapet-panel -p meapet-pet-window
cargo build --release --locked -p meapet-desktop --features live2d

# 统一诊断 JSON
./target/release/meapet-desktop.exe --doctor --doctor-format json
```

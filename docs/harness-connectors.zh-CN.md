# Skill v1 与 Harness CLI 实现边界

面板入口和操作见[使用指南](harness-install.zh-CN.md)。示例均为合成数据。应用内没有 Node、Python、RabiRoute 或常驻代理进程。开发时参考了 RabiRoute 适配器的参数与事件分类，本仓库保存自己编写的规则。第三方 CLI、推理服务和模型独立安装。

## 入口与数据流

- 原插件继续由 `meapet-addons` 管理。API 1 是互动，API 2 是语音、直连模型、好感度、形象配置，API 3 描述 CLI。只有用户安装的形象自动替换上一形象。多个已审 CLI 可并存，每个独立启停、更新和回滚。
- Skill v1 是独立的本地工作流，存放在配置目录的 `skills/catalog.db`。独立的「任务」页按需加载。桌宠检查管道对端可执行文件，敏感命令只接收同目录面板。普通 IPC、聊天、OneBot 和 MCP 不能发起技能授权或批准 CLI。此检查依赖本机安装目录可信，无法防御拥有相同用户权限的恶意主机程序篡改应用。
- `TaskService` 组合 `SkillHost`、`CliSpec`、`HarnessTurn` 与现有直连请求构造器。搜索使用 SQLite FTS5 和记忆模块的中文分词，索引仅含能力元数据和预设名。最多展示三个匹配项，复合目标还要符合完整验收条件。歧义留给用户选择。搜索不调用模型。
- 本机已有适用能力、草稿或可调倍率时优先复用。生成只接受明确的独立验收目标，目前支持 Git 模块回归清单、逐行去重并排序、整数翻倍和指定整数倍率。生成任务使用 API 3 通用启动器时必须是可隔离的离线程序并经逐次确认。纯文本咨询另可申请短时限次授权。双向协议使用专用 Rust 驱动，Hermes 与 OpenClaw 的已有通道保持独立。
- `preview_author` 只产生待审请求。批准绑定模型或程序、规则版本、输入、目标和脚本策略，5 分钟失效，消费一次。模型只看到任务规则与合成样例。默认额外付费上限为零。仅格式或可复现逻辑错误可修复一次。每次最多 120 秒，任务总计 300 秒。超时、未知回执、取消和权限失败都不会自动重发。
- 外部生成器只可返回 `steps`、`tests` 与显式允许的 `rhai`。示例见下文。标识、版本、权限和验收标准由宿主控制。默认权限只有读取本次输入与提交预览。生成内容不能选择路径、命令、网络、存档或工具。输出仅以纯文本呈现。
- `start` 和 `confirm_author` 返回任务编号。后台一次运行一项任务，面板轮询进度、取消或恢复待确认卡片。任务不占用聊天轮次。重启时未结束的记录标记为中断，不自动发送、交付或安装。任务输入、输出及批准令牌不写入工作记录。库中保存加盐输入摘要、状态和版本，用户明确保留的工作流会保存其源码与合成样例。

## 声明式规则

普通 CLI 由 `cli-adapters/<name>.json` 描述，包含正反例。七份内置规则为 [Codex](../cli-adapters/codex.json)、[Claude Code](../cli-adapters/claude.json)、[Kimi](../cli-adapters/kimi.json)、[WorkBuddy](../cli-adapters/workbuddy.json)、[Hermes](../cli-adapters/hermes.json)、[Antigravity](../cli-adapters/antigravity.json) 和 [DeepSeek Harness](../cli-adapters/deepseek.json)。通用手动模板不授予程序执行权。专用 Rust 驱动只处理已支持的协议，真实账号和第三方费用须单独验证。

| 字段 | 处理 |
| --- | --- |
| `detect` | 按程序名检测候选。执行阶段要求本地绑定的绝对路径和程序摘要。 |
| `launch`、`resume`、`input`、`model_flag` | 有类型的参数数组，替换完整的占位参数，stdin 或独立 argv 传入合成任务。不执行 shell，不自动恢复最后会话。 |
| `consult` | 可选。声明支持的纯文本咨询用途和别名。无此字段的旧包保留查询和技能提议。权限由宿主另行授予。 |
| `output`、`exit_map`、`timeout_ms` | 支持文本、JSON、JSONL。按 JSON Pointer 和条件读取完成、错误、会话和最终文本，验证返回值和会话 ID。 |
| `mode`、`tests` | 默认手动。内置联网 CLI 的启动参数锁定为已审核模板。新增离线规则需独立授权、程序绑定和隔离。 |

### 原生 ACP 文本驱动

只对已审核且已绑定的 Windows 离线程序开放。见[合成规则](../crates/meapet-agent/tests/fixtures/acp.json)。声明 `output.format = "acp"`，使用 `mode = "offline"` 和 `input = "stdin"`，不支持恢复会话、命令行提示词或自定义退出码。单独的 Rust 驱动在同一个 AppContainer、Job Object 和截止时间内完成 `initialize`、`session/new`、`session/prompt`。新会话只使用隔离目录，MCP 列表为空。只收集同会话的助手文本片段，思考片段和元数据不展示。最多 256 帧，每帧最多 256 KiB，整段输出最多 2 MiB。只有匹配的结束帧、正常退出和非空文本一起成立才接受结果。

文件、终端、额外授权等请求会收到拒绝并终止本轮。错误会话、格式错误、超限或取消均不重试。内置七个联网工具保留手动交接。下文的单次本机交接另有显式授权，不能凭手动模板自动执行。限次授权只影响[只读咨询](chat-tools.zh-CN.md)，生成、修复、安装、目录导出仍沿用独立审批。

生成器针对整数翻倍的最小合法返回示例

```json
{"steps":[{"id":"s1","op":"integer.scale.v1","from":["input"],"value":2}],"tests":[{"input":11,"expect":22}]}
```

完整的 Skill 文件见 [JSON 工作流](../examples/skills/sorted-unique.json) 和 [Rhai 表达式](../examples/skills/double-rhai.json)。每步使用版本化操作，检查输入类型、依赖顺序、扇出、大小和连通性。Rhai 仅支持受限整数表达式，输入变量为 `x`，无导入、动态求值、文件或网络接口。应用不把模型返回的任意脚本交给系统解释器。

## 验收与保留

- Windows 每个样例启动新的 `meapet-skill-worker.exe`，使用无额外能力的 [AppContainer](https://learn.microsoft.com/en-us/windows/win32/secauthz/implementing-an-appcontainer)、显式管道句柄与 [Job Object](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects)。每批先无数据预热，再按例限时 2 秒。结束后清理本批目录和配置。其他平台当前限制脚本、离线 CLI 与写文件能力。
- 独立测试包括作者样例、宿主保留样例、历史回归、重复运行和本次输入独立验算。以是否通过全部必要测试决定能否安装。批准时复核前版摘要、候选和工作程序版本。一次性结果只在内存中保留至下一任务或退出。目录另行授权，新建独立文件，不覆盖已有文件。
- 最多启用 12 个技能、5 个待确认草稿，每个技能最多 5 个预设。草稿 7 天过期，30 天内确认成功至少 3 次且至少 2 种输入才主动推荐安装，丢弃后 30 天内静默。60 天未使用仅建议归档。版本通过两组不同的成功输入后才可成为稳定回退点。归档恢复和回滚均需重新验收。

## 本机复测

```powershell
cargo test --locked -p meapet-skills -p meapet-agent -p meapet-addons -p meapet-direct --no-fail-fast
.\scripts\test-skills.ps1
.\scripts\test-skills.ps1 -StrataModel qwen4-35b-a3b-ud-iq4_xs
.\scripts\test-skills.ps1 -LocalModel qwen3.5:4b
node scripts/test-desktop-actions.mjs target/debug --plugins --skills
```

不带模型选项的脚本仅执行合成测试，含手动回填、离线 CLI 测试程序、授权和本机隔离进程。在 Windows 上另用同一 Rust 测试程序检查 Claude 单次打印的版本读取、临时环境、标准输入结束、非零退出码、重复回执、超时和取消。只有显式指定模型才对已经运行的本地推理服务提交任务。最后一条使用已有开发测试工具驱动真实 WebView2 窗口，不进入安装包。七份手动适配器仍需真实账号验收。

## 2026-12-29 · 独立安装的 CLI 和本机模型交接

下表记录较早批次的真实 CLI 检查。下午的聊天发布版使用受控模拟程序与真实本机 Strata 验收，未重新启动供应商程序。两批结果分开记录，见[面板验收](ui-v2-acceptance.zh-CN.md)。

聊天接口、确认字段和拒绝流程见[聊天工具与审批](chat-tools.zh-CN.md)。以下是 Windows 开发版可选路径。API 3 适配器继续以手动模式安装，授权、模板版本和原有手动回填规则都保留。新增的启动能力只匹配内置清单的原始字节，不从导入包接受程序路径或命令。常规离线 CLI 仍走 AppContainer。

| 安装的工具 | 允许一次连接检查的实测结果 | 单独批准后实测 |
| --- | --- | --- |
| Claude Code 2.1.358 | 原生 exe、`--version`、`cli_ready`。无 ACP 会话 | 标准输入、JSON 结果，经本机 Messages 接口用 Strata Qwen4 生成 Git 模块清单，10 项检查通过。另用 Ollama Qwen3.5 4B 翻倍，7 项通过 |
| DeepSeek Harness | ACP 握手及临时会话成功 | Strata Qwen4 生成同一清单，10 项通过。Ollama 排序去重，8 项通过 |
| Hermes Bundled | 指定临时自定义服务，ACP 握手及临时会话成功 | Ollama 整数翻倍，7 项通过。重启并停用适配器后，输入 -901 得到 -1802 |
| WorkBuddy | ACP 握手成功，临时配置建会话返回 -32000 | 需要专用测试账号。无真实回执 |
| Antigravity | ACP 握手成功，临时配置建会话返回 -32000 | 需要专用测试账号。无真实回执，未分配 UI 工作 |

**验证范围**　真实供应商进程和本机模型，输入为合成的变更路径、文本与数字。测试脚本通过真实 Tauri 面板接口模拟逐次确认。可见按钮验收另见[正式面板验收](ui-v2-acceptance.zh-CN.md)。没有测试真实供应商账号、付费模型或日常目录。CLI 充当本机工作流生成的传输方式，表中的模型才是推理来源。

### 实现与限制

- `cli_connection.rs` 负责异步核对、单次确认、取消与结果过期。核对文件最多 30 秒，确认窗口 5 分钟，连接检查上限 110 秒。`acp_install.rs` 仅支持固定安装布局，持有只读文件句柄、核对程序与入口文件 SHA-256。CLI 更新后应重新核对，入口哈希不覆盖完整的第三方依赖树。只检查安装不启动进程。
- `acp_profile.rs` 为每次启动建立临时目录，清空继承环境，仅设置固定参数和必要系统变量。使用 Windows Job Object 管理进程树，监督结束时清理。没有把第三方程序放进 AppContainer，仍具当前用户权限。代理设置不能保证完全隔绝磁盘或网络。WorkBuddy 检查需要短时打开带随机口令的本机监听，连接提示和口令不转发给面板。第三方费用未知，不能自动派发。开启仅本机隐私规则时阻止这些外部进程。
- `acp.rs` 用 `HarnessTurn` 处理握手、会话和消息。拒绝读写文件、终端和追加授权。`claude_print.rs` 复用 `CliSpec` 参数及结果解析，独立处理 Claude Code 的单次输入输出。启动使用 [Claude Code CLI 参数](https://code.claude.com/docs/en/cli-reference)，包括 `--bare`、`--safe-mode`、空工具列表和禁止保留会话。按[官方网关设置](https://code.claude.com/docs/en/llm-gateway)将模型请求指向本次回环端口。不会复制用户的密钥，也不会将供应商二进制打包。
- `cli_workflow.rs` 仅在确认后按需建立一次性回环接口。ACP 客户端用 `/v1/chat/completions`，Claude Code 用 `/v1/messages`。两条路径分开校验临时凭据、请求来源、模型别名和任务内容。真正给模型的只有宿主持有的合成配方。额外上下文、原始路径、工具和模型指令都不透传。最多放行一次本机请求，输出摘要一致、进程干净退出和独立工作进程验证通过后仍需用户确认安装。没有自动修复或付费兜底。
- Claude Code 与 DeepSeek 分别通过 Qwen4 生成的七步清单在本轮字节相同。文件只要求 `input.read` 和 `output.preview`，未启用 Rhai。在空模型池且无适配器的新测试档中，导入、确认安装及重启后复用均通过 10 项测试，模型请求 0 次。这是通过验收的样本。另一次 Claude Code 经 Qwen4 生成的候选摘要不同，未通过独立验证，未安装，未自动重试。随后两次独立的串行测试均通过，不能据此假设生成结果总是相同。

### 按需复测

先运行上面的构建命令。下列测试需要独立安装对应程序。第一条仅执行合成测试。第二条启动五种真实 CLI 做临时检查，不传任务。带 `handoff_` 的测试和后面的面板流程会启动真实 CLI 及本机推理，需提前准备本机模型。只想做普通回归时不运行这些选项。

~~~powershell
cargo test --offline --locked -p meapet-addons --test cli_connections
cargo test --offline --locked -p meapet-addons --test cli_connections -- installed_ --ignored --nocapture --test-threads=1
$env:MEAPET_TEST_SKILL_WORKER = (Resolve-Path 'target/debug/meapet-skill-worker.exe').Path
$env:MEAPET_TEST_LOCAL_MODEL = 'qwen3.5:4b'
cargo test --offline --locked -p meapet-addons --test cli_connections -- handoff_ --ignored --nocapture --test-threads=1
node scripts/test-desktop-actions.mjs target/debug --project-task=tools-claude
node scripts/test-desktop-actions.mjs target/debug --project-task=tools-acp-strata
node scripts/test-desktop-actions.mjs target/debug --project-task=tools-acp
~~~

`tools-claude` 和 `tools-acp-strata` 分别通过 Claude Code 和 DeepSeek Harness 接入 `127.0.0.1:8085` 上已加载的 `qwen4-35b-a3b-ud-iq4_xs`。`tools-acp` 使用 DeepSeek Harness 和 `127.0.0.1:11434` 的 Ollama。若只验证原生 Claude Code，可将安装测试和交接测试的过滤词分别改为 `installed_claude_code` 和 `handoff_claude_code`。

## 2026-12-28 · 开发探针历史记录（已由上述验收更新）

本次只做隔离探测，未授权工具调用。会话创建与聊天接管是不同能力。探测程序不跟随安装包分发。开发版的本机模型可通过[聊天工具](chat-tools.zh-CN.md)查询经单独授权的 API 3 连接器或准备技能建议。模型没有执行、登录或许可授予权限。任务页保留原来的主动确认与手动交接。

| 对象 | 实测到哪一步 | 尚未验证 |
| --- | --- | --- |
| WorkBuddy CLI | ACP initialize 成功，session/new 返回 -32000，需要认证 | 登录后的建会话和任务结果 |
| Antigravity CLI | 隔离目录 ACP 握手成功，session/new 返回 -32000，需要认证 | 用户日常登录状态与实际任务。设计任务由用户自行发起 |
| Hermes CLI | ACP 检查和握手通过，session/new 返回 -32603 | 未定位内部错误。另一次普通聊天试验遭自动审批拒绝，未执行 |
| DeepSeek Harness | 真实 ACP 进程握手、会话和固定文本回包验证通过，路由到本机临时模拟服务 | 未请求真实推理，未测云端账号或账单 |

开发用 [acp_probe.rs](../crates/meapet-agent/examples/acp_probe.rs) 复用 HarnessTurn 校验协议消息。构建命令为 `cargo build --locked -p meapet-agent --example acp_probe`。程序接受适配器标识、已安装程序的绝对路径，以及 WorkBuddy 与 DeepSeek 自带的入口文件绝对路径。其他参数由程序固定。当时仅验证 DeepSeek 的固定测试回复，现已支持 Hermes 的回环模拟。其余情形仅观察握手与会话状态。测试目录和代理设置不能代替系统级网络隔离。不得把这些开发探针注册成聊天可调用的命令，也不得把供应商运行时打入 MeaPet 包。

## Git 模块回归清单

[可导入示例](../examples/skills/git-module-checklist.json) 的目标为 `module_checklist`。仅处理已粘贴的文件路径文本，不自行运行 Git 或读取目录。先清理和去重，再识别 apps、crates、tools 下的 meapet 模块。宿主用独立的路径拆分和集合统计实现验算。生成器只看到规则与合成例子。安装需要人工确认。

真实 Strata 最终生成任务使用一次推理。桌宠重启和 Strata 卸载权重后，使用新输入离线复测。两次结果均通过作者例、七个宿主例、重复执行和本次输入独立验算。生成过程中早期失败的候选没有安装。用户只保留隔离测试档和可导入 JSON。

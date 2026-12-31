# MeaPet 聊天工具与审批接口

Windows 原生入口在 `apps/meapet-native-panel/src/`，主要看 `chat.rs`、`chat_match.rs`、`tasks.rs` 和 `bridge.rs`。使用方式见[原生面板与桌宠](native-panel.zh-CN.md)。下列调用都通过受信任的面板完成。示例字段放入 `skill_task` 的 `request`，读取 `reply.payload`。失败时显示安全提示并重新查询状态。下文 JavaScript、DOM 标识和旧面板脚本仅供协议对照，原生版不加载网页。

~~~js
const task = (action, fields = {}) =>
  callBackend("skill_task", {request: {action, ...fields}}).then(reply => {
    if (!reply.ok) throw new Error(reply.detail)
    return reply.payload
  })
~~~

## 入口和权限

1. 只有同目录受信任面板、主人作用域、直连聊天且没有图片或文本附件时才识别工具意图。普通 IPC、语音、QQ、MCP、观察及外部消息不能批准工具。此边界依赖可信安装目录。
2. `inspect_harness` 需要用户主动检测。内置 ID 为 `codex`、`claude-code`、`kimi-cli`、`workbuddy`、`hermes`、`antigravity`、`deepseek`。可识别命令别名，例如 `agy` 或 `dsh`。返回 `detected` 只代表发现候选路径。握手、账号会话、计费未核实，检测不启动第三方程序。
3. `manage_plugin(list)` 只将 `kind=cli`、`enabled=true` 且版本摘要通过审核的记录列为可选。新安装、版本更新或回滚先按现有流程审核。正式宿主从同档插件库读取，启用后默认开放版本声明的聊天能力。可选不代表可执行。API 1、API 2 与 Skill 独立管理。
4. `describe_chat_tool` 返回当前版本、别名、用途、绑定状态、限额以及可申请的 `automation` 用途。`manual` 为手动交接，`unbound` 缺少有效绑定，`incompatible` 表示不符合纯文本、新会话要求，`bound` 在每次启动前仍需复核二进制。`can_execute:false` 表示读取信息或授予聊天访问本身不能启动程序。

~~~js
await task("inspect_harness", {id: "hermes", approved: true})
const info = await task("describe_chat_tool", {id})
// 用户切换已审核的工具，直接保存，不经过整页配置。
await task("set_chat_tool_enabled", {id, sha256:info.sha256, enabled})
// 只有旧面板或需要缩小临时范围的调用方才使用以下接口。
await task("grant_chat_tool", {
  id, sha256: info.sha256, scope: "session", approved: true,
  propose: false, consult: ["diagnose", "review"]
})
~~~

`chat_tool_state.access[id].scope="enabled"` 表示已开启的默认范围，支持查询、该版本声明的提议以及可用的 `diagnose / review / plan / explain / ask` 子集。开关校验摘要后原子更新插件库 `cli_chat_off`，原库没有该表时只读发现，无需预迁移。`muted` 列出已关闭项。`revoke_chat_tool` 同样保留关闭选择，重启与重新批准都不代用户打开。不把模板、停用项或校验失败项当可选工具。

兼容接口 `grant_chat_tool` 的 `scope` 只接受 `once` 和 `session`，用于显式的临时范围。不能在打开页面或收到聊天内容时自动发送 `approved:true`。临时授权不增加模板未声明的用途。自动执行另受下文的限次规则约束。

## 工具与插件清单

一级「工具」显示可复用的本机技能，基础能力默认收起。「插件」管理安装、更新、连接器、聊天权限和 MCP 服务。打开页面不会调用模型、启动第三方程序、安装模板或变更授权。

- `skill_task({action:"list"})` 的 `items` 区分 `builtin`、`active`，`drafts` 只计入草稿，`current` 表示任务占用情况。`worker_present` 只检查同目录工作程序是否为普通文件，实际运行仍须预检和按次确认。点「去使用」只选中任务页的技能。用户已有输入或待审核任务时优先保留。
- `harness_templates` 由宿主随 `list` 返回，含 `id`、`label`、`command`、`supports_connection_check`。与 `manage_plugin(list)` 按 ID 去重。连接器读取失败时不推测哪些候选尚未安装。曾自行安装的旧版规则仍由用户管理，不再提供 Gemini CLI 内置模板。
- 已安装项依据 `describe_chat_tool` 与 `chat_tool_state` 核对摘要和授权。手动交接、绑定缺失、未批准、未授权、临时检查分别展示。Claude Code 的 `claude_print / cli_ready` 只核对 `program_version`，ACP 的 `acp / session_ready` 只表示临时会话检查通过。可交接还需 `supports_local_handoff`、版本一致、模型用途和隐私检查。

“工具槽为什么还是空的”“你有哪些工具”由宿主直接答复有效本机工具数和聊天授权数，不列私人技能名、不消费单次授权。“能不能试试看连上claudecodecli”“有权限哦，先试试deepseekharnesscli”只会提出申请。状态问句、否定句和正文不能变成启动许可。普通对话模型不获得通用命令执行接口。

## 从聊天到结果

- 在聊天框直接说目标，材料可以同行或多行。工具发现、选择和连接不依赖命令。点名不存在、已撤销、未授权、同名冲突或版本不匹配时不会改派其他工具。单独的 `/compact` 只用于本机上下文管理。
- “帮我把这些变更整理成一份模块回归清单”附路径先查本机可复用能力。“帮我看看这段代码哪里可能出错”附代码，会检查谁可以接受这类材料。给出了项目名却没提供源码，且工具没有项目访问能力时说明限制，不能声称完成了检查。
- 对明确且合适的候选直接准备提议，确实同等合适时让用户点选。识别和提议不会派发。显式点名、关闭、缺能力和未接入等情况分别处理。MCP 调用使用独立的服务、工具、参数和一次性确认，返回值只作数据。
- 工具请求的多行材料或含敏感标记的请求，在时间线和回合广播中只保留宿主摘要。面板在内存按轮次保存材料。拒绝、释放审核或完成确认才清理材料副本。收起后从任务页继续，不撤销待办。普通聊天沿用原始聊天规则。
- 成功结束、取消和失败后均查 `chat_tool_state`。`access` 是授权表，`automatic` 是有效限次规则，`notice` 是可空的安全提示。`proposal` 为可空卡片，字段包括 `kind, turn_id, adapter, sha256, token, expires_in_ms, mode` 以及 `contract` 或 `purpose`。只有聊天成功交付后才能查看提议，五分钟过期。`token` 不可执行。不要解析对话文本、标题或模型输出推断权限。
- 未预览时拒绝调用 `discard_chat_proposal {token}`。关闭详情不等于同意或拒绝。重开时先校验 `turn_id` 和当前卡片，不覆盖后写的新草稿。提议、预览、权限批准和安装使用不同令牌。只在内存持有，不写日志或广播。

### 按提议类型处理

只有首行参与规则识别和本机检索，正文从第一处换行后开始。对已识别的工具请求，显示文字用宿主的 `turn_started.user_text`。不要在收到 `send_chat` 成功回执时自行向时间线追加原始材料。只在内存按 `turn_id` 保存审核所需的原文。预览请求使用同一轮材料，不能拿输入框后来编辑的草稿补齐旧请求。

| `proposal.kind` | 面板可以做什么 | 下一步 |
| --- | --- | --- |
| `choose` | 展示宿主返回的可用名称与 ID | `select_chat_tool {token,id}` 重新校验并更换令牌，保留轮次和材料 |
| `access` | 按 `step` 区分检测、启用、核对入口和旧版单次授权 | 按下表操作，不能直接执行 |
| `reuse` | 核对已验证的本地能力、版本、参数和输入类型 | `preview_chat_proposal` 后单次 `confirm_chat_reuse` |
| `generate` | 核对本机生成器、模型名、是否允许加载、上限、目标 | 预览和 `confirm_author` 均使用原文字符串 |
| `skill` | 核对 CLI 生成器、版本和交接方式 | 聊天用原文。按预览的 `input_format` 确认，手动回填需要 `reply` |
| `consult` | 核对咨询用途与本次文字 | 预览后按方式 `confirm_consult` |

提议一律 `can_execute:false`、`external_submitted:false`。两者都不能根据标题、模型文字或检测结果推断。所有手动模板均为 `mode:"manual"`、`billing:"unknown"`、`max_calls:0`、`cost:null`。手动预览 `requires_reply:true`，只展示要交接的请求和粘贴外部回执入口。自行操作其他软件可能联网或计费。隔离执行器的 `billing:"isolated"` 是宿主隔离策略，不能作为模型池的计费枚举使用。真实执行必须另按路由确认。

### 兼容接口 · 只申请这一轮

只有明确点名且缺少对应权限的请求才进入这个流程。`scope:"this_request"` 不写入会话授权表，不消耗其他连接器的次数。凭据绑定本轮、工具 ID 和 SHA-256。

| `step` | 用户核对后执行 | 结果 |
| --- | --- | --- |
| `inspect` | `allow_chat_request {id:adapter,token,sha256,approved:true}` | 被动检测。入口存在不代表账户可用 |
| `connect` | 再次核对内置版本并 `allow_chat_request` | 仅核对本机程序，另行批准后才做连接检查 |
| `setup` | 先展示内置 `template`。用户确认后调用 Tauri 的 `manage_plugin {action:"install_cli_template",pluginId:adapter,package:sha256}`。安装后仍禁用，再独立确认 `approve_cli` | 仅启用相同摘要的已审核模板。不要覆盖已有版本。重新查询，原令牌已失效 |
| `allow` | `allow_chat_request {id:adapter,token,sha256,approved:true}` | 仅产生 `proposal_prepared`。重新查询同一轮的新令牌，按新卡片类型继续 |

拒绝可用 `discard_chat_proposal {token}`。不得自动串联批准、预览和启动。换版本、撤权、授权过期或交付被取消时不重试，不改派。预览和授权不会刷新原提议的五分钟期限。

### 本机能力命中

已有匹配能力优先。本轮附带正文时可以直接核对。文本保留内部空白，整数支持单值或与目标匹配的列表，列表可用 JSON 数组、空白或中英文逗号。账目只接受对应的结构化 JSON。没有正文时引导用户在任务页核对。草稿或归档优先重新验收。

~~~js
const p = (await task("chat_tool_state")).proposal
const review = await task("preview_chat_proposal", {token: p.token, input: body})
// 仅在 state 为 confirm_reuse、轮次一致，且用户已核对并点击同意后继续。
const job = await task("confirm_chat_reuse", {seal: review.seal, input: body, approved: true})
~~~

`reuse` 提议和 `confirm_reuse` 都返回 `input_format:"body_text"`、`input_bound:true`。宿主绑定的是整段正文，包含前后空白。如果需要编辑，用 `discard_chat_proposal {token}` 释放旧提议后，把原指令和材料交还给用户重新发送。保留后来输入的新草稿，不要自动替换或重发。用旧提议预览不同内容会使该提议失效，且不会执行。

`skill.sha256` 是原包摘要，`effective_sha256` 对应本次参数。宿主启动前再次检查原文、能力版本与有效参数。二次预览会使旧凭据失效。复用不调用模型，不申请 CLI，不重复安装。使用结果仍需独立核对。

### 新建本机工作流

没有可复用能力且请求符合验收目标时，支持本机生成。模型必须开启 `skill_generation`。已启用的内置本机预设默认支持对话、手动发图和技能生成。旧版千问预设在内存中按原始用途列表补齐一次，用户改动后 `extra.local_model_switches_v1` 随配置保存，避免重启恢复关闭项。自定义受限用途、已关闭模型、云端、带密钥的代理及未知收费服务不自动放行。Strata 必须就绪，Ollama 冷加载仍需 `allow_load:true`。不能匹配时说明原因，不切到付费服务。

`generate` 使用 `input_format:"body_text"`。`input_bound:true` 表示原文已绑定，预览与确认必须提交相同字符串。没有正文时在预览前补充输入。生成只发宿主规则和合成测试，最多生成一次、修复一次。不能自动安装或扩大权限。拒绝用 `drop_author {seal}`，旧任务编辑器的无凭据取消不能清除聊天预览。

`chat_tool_state.skill_job` 提供任务号、轮次、类别、来源、阶段、状态与交接计数，不返回输入、输出、源码或安装凭据。使用 `status {job_id}` 显式读取，`cancel {job_id}` 单独取消。撤销对应 CLI 会取消聊天生成及尚未接受的结果。接受或安装前重新核对版本和本机绑定。普通聊天、关闭窗口或切换标签页不替代任务取消。已安装的能力不会随源连接器撤权被卸载。

### 只读咨询

~~~js
const {proposal} = await task("chat_tool_state")
const preview = await task("preview_chat_proposal", {token: proposal.token, input})
// 在面板展示 preview.prompt、route、requires_review 并等待用户确认。
const fields = {seal: preview.seal, approved: true, input}
if (preview.route.mode === "manual") fields.reply = reviewedReply
const {job_id} = await task("confirm_consult", fields)
const status = await task("status", {job_id})
~~~

`input` 必须是用户核对的字符串，最多 8192 个 UTF-8 字节。预览返回 `state=confirm_consult`。`manual` 需要用户自行交接并粘贴回执，宿主对外提交次数为零，外部费用未知。`offline` 在独立工作区执行已绑定的本机程序，不接受回填。变更输入、凭据过期或版本变更都要求重新审核。已预览后拒绝用 `drop_consult {seal}`。

`chat_tool_state.consultation` 只含最近任务的 `job_id / turn_id / adapter / purpose / state / stage / automatic` 等元数据。`status` 取得运行进度和终态。`cancel {job_id}` 可独立取消任务或清除结果。正文只在 `completed` 时作为不可信文本展示，最多 64 KiB，不放进记忆、模型上下文或下一轮命令。`trusted:false, installable:false`。最近一次结果仅保留在内存，发起下一次咨询、取消清理、退出或 15 分钟后再次访问时清除。崩溃后不会重放。

### 可选的限次自动处理

只有用户明确设置的同版本、同用途、会话级授权可申请。以下两步必须由独立的用户操作分隔。

~~~js
const review = await task("preview_cli_automation", {
  id, sha256: info.sha256, purpose: "diagnose",
  max_calls: 2, minutes: 10, max_bytes: 1024
})
// 核对 review.route、limits、prompt_template、input 和有效期。
await task("confirm_cli_automation", {seal: review.seal, approved: true})
~~~

- Windows 隔离可信绑定，标准输入，独立新会话。限 1–8 次、1–60 分钟、每次 1–8192 字节。每个连接器只有一个有效的限次用途。`ask`、手动交接、恢复旧会话、技能生成、修复、写文件和联网不在此授权内。批准前可用 `drop_consult {seal}` 拒绝。
- 只有本机能唯一确定目标、首行明确委托且正文合规时，才能在聊天成功交付后提交。仅传首行之后去除首尾空白的正文与固定说明。可疑凭据、网址、要求先确认、限额不足都转人工审核。敏感标记检测不能覆盖所有隐私数据。
- 启动成功后扣一次。争抢任务槽失败不会取消前一项，也不会消耗新额度。已启动后的失败、超时或取消均不重试。`revoke_cli_automation {id}` 撤销自动权限并取消对应自动咨询。`revoke_chat_tool {id}` 还会撤销查询、提议和相应咨询。已启动的独立技能任务另用 `cancel`。`chat_tool_audit` 只保留最近 64 条内存元数据，含时间、事件、连接器 ID，不存正文、程序路径或令牌。

### 技能生成

`kind=skill` 用 `preview_chat_proposal {token,input}` 返回 `reuse` 或 `confirm_author`。聊天提议只使用声明式工作流，不授予 Rhai。核对合成任务、模型或程序、权限和调用上限后，`confirm_author {seal,approved:true,input}`，手动模式再加 `reply`。拒绝用 `drop_author {seal}`。原有任务页仍兼容无令牌的取消。独立测试、最多一次修复、安装或升级确认、目录导出和回滚见 [Skill 与 Harness](harness-connectors.zh-CN.md)。任何咨询回执都不能直接安装。

### 预览生效后怎样恢复或拒绝

咨询和技能生成一旦预览，宿主就消耗 `proposal.token`。面板在内存保留本次 `seal`、原始 `input` 和完整审核内容，按 `turn_id` 与 `review_id` 校验。`chat_tool_state.pending_review` 仅含 `kind`（`consult`、`author`、`cli_handoff`）、`turn_id`、`review_id`、`expires_in_ms`。切页或刷新时用这份摘要匹配现有预览。`proposal=null` 可能表示用户正在审核。`reuse` 单独按现有 `proposal.token` 关联，费用取 `route`，宿主隔离执行、模型调用上限为零。

- 有完整预览时，拒绝使用 `drop_consult {seal}` 或 `drop_author {seal}`。窗口重开丢失原文或凭据时，可经用户同意调用 `discard_chat_review {review_id}`。这个编号只能放弃对应审核，不能确认、取回原文、取消后台任务或干预任务编辑器。转换成 CLI 交接后，新编号立即替换旧编号。
- 预览中的材料应只读。若需修改，撤销旧预览后重新发起。确认时必须提交原样数据。聊天适配器和本机生成都接受正文字符串，返回 `input_format:"body_text"`，由宿主独立转换为工作流需要的类型。原有已类型化的数值和数组仍可用。任务编辑器保持 `typed`。
- 已确认的任务通过 `skill_job`、`consultation` 的 `job_id` 查询 `status`。启动应答里的 `running` 可能在首次刷新前已结束。凡状态变化或详情缺失均补读。同一任务的旧请求晚返回时，不得覆盖已核对的新状态。只读回执只在 `status` 中返回，禁止自动执行或解释为 HTML。

### 在 Windows 检查外部 CLI

1. “检查 dsh CLI 状态”只允许被动检查。“可以试试Claudecode”、“连接 dsh CLI”或“帮我接入 Hermes CLI”使用 `request_kind=connection`，可能先走 `step=setup`。启用后重新获取 `step=connect`，按 `allow_chat_request` 明确允许核对。设置页可独立发起 `preview_cli_connection {id,sha256}`。仅支持同版本、已批准的内置 `claude-code`、`deepseek`、`hermes`、`workbuddy`、`antigravity`。
2. 对应的 `chat_tool_state.connection` 有独立 `job_id`。状态从 `checking` 到 `confirm_cli_connection` 时显示 `installation.program`、可选的 `installation.entry`、摘要、`warning` 和方法。此时尚未启动第三方程序。WorkBuddy 同时带 `loopback_listener:true`。不得把本机程序当成零费用或零网络保证。
3. 仅在用户另行确认时传 `confirm_cli_connection {job_id,seal,approved:true}`。轮询 `connection` 到终态，取消使用 `cancel_cli_connection {job_id}`。处理 `authentication_required`、`timeout`、`installation_changed`、`permission_denied`、`cancelled` 等失败，不自动重试。连接检查不用技能的 `status`。
4. `protocol=claude_print` 对应 Claude Code 原生程序。连接检查仅运行 `--version`。`cli_ready` 携带 `program_version`，`initialized=false`、`session=false` 和 `verified_reply=false` 均属正常。它走标准输入和 JSON 输出，不能假设所有程序都使用 ACP。
5. `protocol=acp` 时，`session_ready` 表示在临时环境成功建过一个会话，随即退出。`verified_reply:false` 表明还没验证模型回包。几分钟后记录自动过期。工作目录、启动参数、模型服务地址、登录信息都不能由面板或模型传入。关闭审核、收紧隐私规则、命令行程序或适配器变化时重新检查。

### 在聊天里派发一次并自动收回

正式面板只对 `route.mode=manual`、`allow_rhai=false`、支持本机交接且本轮未限制外部进程的内置 Claude Code、DeepSeek Harness 和 Hermes 启用这条路径。用户点击工具后，宿主按预览绑定材料，检查模型和程序。已有匹配的 `cli_ready` 或 `session_ready` 可复用，否则先被动预览程序，用户确认后才启动检查。普通聊天、发现与折叠均不弹确认。

`model_route` 提供 `status.handoff_models` 和 `check_handoff {model_id}`。前者按本轮模型锁、开启的技能生成用途、最少 4096 上下文和隐私规则过滤。后者核对本机就绪状态，不传工作材料。退出、取消或条件变化时停止，不代发，不另授模型生成权限。

应用内确认只列本次工具、任务、发出范围和可能费用。「允许这次」后按需做一次连接检查，程序与模型仍匹配才提交。取消后可以恢复审核。

~~~js
const job = await task("confirm_chat_handoff", {
  seal: draft.seal, connection_job_id: connection.job_id, input, approved: true,
  model_id: selected.id, model: selected.model, provider: selected.provider,
  allow_load: selected.allow_load === true
})
~~~

- 以 `job_id` 轮询 `status`，自动解析回执，独立验证。验收通过后先把实际 `output` 作为纯文本插入对话，再显示安装选项。每个任务只显示一份，空清单说明允许的路径。关闭或折叠卡片、安装、仅用一次、刷新时间线均不会删除当前面板里的答案。内存缓存至多复原最近 20 个任务。已发送图片使用在内存绘制的缩略图，退出、清屏后只剩宿主原有的文件名和摘要。
- 手动 JSON 只在备用入口导入。旧版 `preview_cli_handoff` 与 `confirm_cli_handoff` 继续接受原来的双阶段凭据，不作为聊天主按钮。变更模型、程序、材料、摘要、轮次或时限时均拒绝旧凭据。

- `route.mode` 是 `manual_cli` 或 `manual_acp`，两种模式都必须单独审批。`route.billing=local`、`cost=0` 仅指宿主安排的一次本机模型请求。`vendor_billing=unknown`、`sandboxed=false`、`network=null` 单独展示。第三方程序拥有当前用户权限，可能自行联网。宿主只向 CLI 传合成任务，不转发原始输入、历史、文件或供应商上下文。
- `skill_job.kind=cli_handoff` 时，`transport` 为 `claude_print` 或 `acp`。`external_submitted` 指合成任务已写入第三方进程，`input_sent=false` 表示实际数据留在本机测试。`local_requests` 表示已进入本机生成流程的请求数，至多 1。相同任务在执行、失败或等待审核时，可从 `status` 取得对应计数、`transport` 与边界字段。`billing=local` 指本机推理，第三方进程仍为 `vendor_billing=unknown`、`network=null`、`sandboxed=false`。不能把本机费用 0 标成整次交接保证免费。回执必须与本机结果一致。此路径禁止自动修复，独立测试和安装确认仍用原有 `status`、`decide`。取消用 `cancel {job_id}`。授权检查和模型请求都不应绑定聊天窗口生命周期。

## 模型费用与隐私规则

`model_route {request:{action:"status"}}` 的 `strategies` 只列 `fast / balanced / deep / custom`。新用户全局 `model_router.free_mode=true`、`model_router.local_only=false`。日常选择器不放仅本地模式。高级设置沿用 `save_config`，已有规则和未知于旧面板的用途应保留。`rules.local_only` 和 `rules.free_mode` 是当前生效值。旧会话、单轮或全局默认可收紧，不能放宽全局限制。

受信任交互面板通过 `model_route {request:{action:"local_switch",model_id,model,api_base,protocol,usage,enabled}}` 即时保存本机开关。模型总开关使用 `usage:null`，用途只接受 `chat / vision / skill_generation`，宿主重新核对固定地址、协议、计费、模型名及密钥限制。它不提交其他未保存的设置，不启用屏幕捕获，不放宽云端和费用限制。预览后若用户关闭生成用途，确认前再次检查并保留材料。

选择工具与调用外部 Agent 分开。使用已授权本机聊天模型或专用 `tool_routing` 用途。云端仅有 `chat` 用途时不能用于工具选择。选择过程强制执行免费模式，按量计费和未知费用不入选，免费额度需要硬限制检查，订阅须明确启用。路由失败不改派给付费服务。

## 本机复测

~~~powershell
cargo build --offline --locked -p meapet-desktop -p meapet-panel -p meapet-skills --bins
cargo build --offline --locked -p meapet-agent --example chat_handoff_fixture
./scripts/test-skills.ps1 -SkipBuild
./scripts/test-growth.ps1
node scripts/test-desktop-actions.mjs target/debug --project-task=tools
node scripts/test-desktop-actions.mjs target/debug --project-task=routing
node scripts/test-desktop-actions.mjs target/debug --project-task=chat-defaults
node scripts/test-desktop-actions.mjs target/debug --project-task=vision
~~~

以下测试要求 Strata 的本机 Qwen4 已加载，图片测试还要求视觉可用。测试用独立的合成材料和临时档。请在隔离的 Windows 测试桌面执行。上面的调试示例程序模拟 Claude Code 和 DeepSeek 的传输层，测试发布构建时仍从 `target/debug/examples` 读取。该程序及 Node 测试脚本均不随客户端发布。

~~~powershell
node scripts/test-desktop-actions.mjs target/debug --project-task=chat-receipts
node scripts/test-desktop-actions.mjs target/debug --project-task=chat-local
node scripts/test-desktop-actions.mjs target/debug --project-task=vision-strata
~~~

`chat-defaults` 覆盖双候选、停用、重启和卡片找回。`chat-receipts` 验证一次确认、自动回执、安装前显示答案与本机复用。`chat-local` 验证关闭用途后禁止旧预览和恢复后的一次生成。`vision` 使用回环模拟服务验证阻塞与草稿，`vision-strata` 使用生成的蓝色图片验证实际推理及气泡。

`--project-task=tools-local` 是另行选择的本机模型集成测试。需要已下载的 Ollama `qwen3.5:4b`，允许在测试中临时加载。只使用合成整数，验证否决、确认、生成、独立验收、测试档安装与不用模型的二次复用。

`tools` 使用回环模型、真实桌宠与 WebView、合成隔离进程、独立技能工作程序和手动合成回执。`--project-task=tools-strata` 另需已加载的 Qwen4，验证一次技能提议和一次双候选咨询提议，均拒绝执行。以上均不代替真实第三方账号或联网任务验收。

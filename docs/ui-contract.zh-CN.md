# 面板接口与交互约束

> 2026-12-29 更新。第二轮接入以[好感度、隐私规则与工具卡片验收单](ui-v2-acceptance.zh-CN.md)和[宿主审批接口](chat-tools.zh-CN.md)为准。`get_growth` 只返回 `affection`。仅本地是可选高级隐私规则，模型选择器不设置同名模式。以下为首轮历史快照。

适用基线 2026-12-28。交接包只含前端和脱敏素材。下文示例是合成数据。第一轮可在独立静态原型中重现状态，不需要访问 Tauri、真实账号、桌宠进程或任何服务。

## 真实界面从哪里开始

原生窗口默认 640×840，最小 460×580。前端采用 HTML、CSS 和原生 ES 模块，Tauri 直接加载 `apps/meapet-panel/ui/`。根目录的图册可以离线打开。直接双击源码入口无法连接 Rust 宿主。

| 文件 | 负责的行为 | 需要保留 |
| --- | --- | --- |
| `index.html` | 导航、对话、表单、弹窗与挂载点 | 元素 ID、label、输入类型、选项值、ARIA 关系和 data 属性 |
| `styles.css` | 样式、主题、缩放、布局 | 主题切换、高对比度、焦点、长文本、减少动效、隐藏状态 |
| `app.js` | 初始化、对话与时间线、配置、IPC、其他页签 | `callBackend`、`handleRuntimeEvent`、`loadConfigIntoWizard`、中文输入与附件逻辑 |
| `settings.js` | `groupSettings()` 运行时把已有字段移动到七个 details | 同一控件只保留一个实例，表单内不克隆，不丢监听器 |
| `model-router.js` | `createModelRouter()`、策略、作用域、模型池和授权 | `refresh / once / accepted / load / serialize`，宿主决定最终可用性 |
| `tasks.js` | 按需加载 `createTaskPanel()`，查找、预览、审批、轮询和结果 | 任务不绑定聊天生命周期，避免重复请求和用旧任务覆盖新结果 |

生产页面脚本只从本地加载。禁止远端脚本、字体、图库、统计、额外框架或后台服务。不放宽 CSP，不引入 Node 或 Python 运行依赖。外部文本用 `textContent` 或等价安全接口，禁止执行外来 HTML、脚本和命令。外部错误只展示安全摘要。授权凭据不进截图、浏览器存储、搜索索引或调试日志。

### 绑定点

- 六个 `data-tab` 固定为 `chat / growth / memory / tasks / wizard / doctor`。保留 `aria-controls` 指向现有页签面板。聊天表单为 `#chat-form`，输入为 `#chat-input`，发送、打断、提示分别为 `#btn-send`、`#btn-cancel-turn`、`#composer-feedback`。组词期间 Enter 只上屏，Shift+Enter 换行。
- `#config-wizard-form` 包含 `#settings-search`、`#settings-empty`、`#settings-sections`、`#btn-cfg-reload`、`#btn-cfg-save` 和 `#cfg-feedback`。分组由脚本创建，原生 `details[name="settings-group"]` 同组互斥。搜索现有实现按组名、简介、标签、标题过滤，按 Enter 展开首个结果。精确定位、未保存提示是改进目标。
- `#group-models` 包含 `#route-settings` 和 `#settings-connection`。其余动态 ID 为 `#group-tools / #group-pet / #group-audio / #group-privacy / #group-messages / #group-checks`。保留 `#settings-cli` 内的 `#cli-settings`。旧版形象相关隐藏字段只做兼容，不激活、不添加素材。
- `#route-open` 打开原生 `#route-dialog`。保留 `#route-free`、`#route-local`、`[name="route-strategy"]`、`#route-model`、`#route-scope`、`#route-apply`、`#route-reset`、`#route-edit`。全局配置另有 `#cfg-route-free / #cfg-route-local / #cfg-route-sub / #cfg-route-classifier / #route-pool`。不要把这两套值直接双向绑定。
- 任务入口 `#task-search`、`#task-query`、`#task-editor`，进度 `#task-stage`，取消 `#task-cancel`，结果 `#task-review`。结果动作如 `#task-once`、`#task-install` 在运行中按条件创建。保留忙碌、禁用和隐藏逻辑，不在多个标签页重复初始化。

## 已实现的调用

面板通过 `window.__TAURI__.core.invoke` 发出下列命令，沿用现有封装。普通 JSON 成功响应包含 `ok / detail / payload`。命令也可能抛出错误，保留原输入，给出可恢复的反馈。

### 一次模型选择与一次回复

读取状态用 `model_route`，参数为 `{"request":{"action":"status"}}`。下面是用于排版的最小合成回包。

~~~json
{
  "ok": true, "detail": "",
  "payload": {
    "mode": "direct", "free_mode": true, "local_only": false,
    "default_choice": {"model":"","strategy":"balanced","free_mode":false,"local_only":false},
    "session": null, "last": null,
    "models": [
      {"id":"demo","model":"本地示例","billing":"local","allowed":true},
      {"id":"metered","model":"按量示例","billing":"pay_as_you_go","allowed":false}
    ]
  }
}
~~~

- `allowed` 仅代表当前策略允许，无法证明模型已加载或服务在线。`last` 表示上次完成的直连回复，可能为空，有值时含 `id / model / billing / scene / reason`。在 `mode=agent` 时禁用直连选择。工具调度独立于直连模型选择。
- `strategy` 枚举为 `fast / balanced / deep / custom`。`model` 存放池内 ID，空字符串自动。计费枚举为 `local / free / free_quota / subscription / pay_as_you_go / unknown`。免费模式排除按量和未知计费，免费额度要求可核验余额与硬性费用限制，订阅还需明确开启。启用仅本地后只允许本机推理。
- 会话锁定调用 `model_route`，参数示例 `{"request":{"action":"session","choice":{"model":"demo","strategy":"balanced","free_mode":false,"local_only":true}}}`。重置用 `{"request":{"action":"session","choice":null}}`。设全局默认用 `action=default` 加 choice。全局保护不能从快速选择器中解除。
- `once` 是面板临时选择，随下一条 `send_chat` 提交。在宿主接受后消耗，不存在 `model_route` 的 once 命令。示例 `{"text":"早上好","motion":null,"attachments":null,"route":{"model":"demo","strategy":"balanced","free_mode":false,"local_only":true}}`。无单次选择时传 `route:null`。
- `send_chat` 返回的 `ok / detail / state / rtt_ms` 是请求受理结果。继续监听 `meapet://runtime-event`，由 `handleRuntimeEvent` 读取消息的 `payload.kind`。分段为 `bubble_update / bubble_finalize`，终态为 `turn_finished / turn_failed / turn_cancelled`。失败显示 `safe_message`。本轮输出后不得静默换模型重发。

### 设置与插件

`get_config` 读现有脱敏配置。保存沿用原序列化流程，`save_config` 传 `{configJson: JSON.stringify(next)}`。保留未知字段和原有密钥占位逻辑，成功后用返回的脱敏配置重填，失败保留输入。模型池增删与修改用途必须经过宿主校验。不要把真实密钥写入文件。不要在页面打开或展开分组时自动触发联网检测。

`manage_plugin` 的参数为 `{action, pluginId, package}`。保留 API 1 互动、API 2 配置和形象、API 3 CLI 适配器。可复用技能走单独的 `skill_task`。不要混用适配器安装、工具授权、技能确认安装和形象插件启用。

### 任务从搜索到确认

`skill_task` 的参数是 `{request:{action,...fields}}`。以下按当前 `tasks.js` 说明，所有确认凭证均由宿主签发，界面不可自行构造、复用或持久化。

| 阶段 | action 与关键参数 | UI 判据 |
| --- | --- | --- |
| 查找 | `list`、`search` 带 query | 本地检索，优先显示已有技能、参数预设或待重新验收的草稿 |
| 运行或导入 | `start` 带 source、input、read_once、preview_once | 只在用户明确允许本次处理后提交。单独处理文件导入，最多 64 KiB |
| 请求预览 | `preview_author` 带 contract、route、input、allow_rhai | 遇到 reuse 返回已有能力。展示实际将发给生成器的请求，区别本机待处理输入 |
| 确认生成 | `confirm_author` 带 seal、input、approved、可选 reply | manual 模式用户自行交接并粘贴 JSON，不自动发起 CLI。取消预览用 `drop_author` |
| 后台进度 | `status` 或 `cancel` 带 job_id | running 显示 stage，轮询异常可恢复。聊天取消与任务取消互不替代 |
| 结果核对 | 读取 report、verified、installable、new_permissions、previous、source | 没有可安装标记时禁止安装。核对失败、取消、验证通过、已有重复能力分别处理 |
| 决定 | `decide` 带 job_id、seal、decision、accepted、可选 preset | 按宿主返回的能力展示 once、later、install、preset、discard。保留草稿七天。导出另行通过 `export` 选择目录 |

## 仅供设计的未接通状态

首轮交接时该挂载点仅供演示。后续 Rust 接口已另行记录。以下均来自开发者隔离协议探测，不能据此写死正式 UI 状态。不要猜测命令名或在加载时启动 CLI。

| 连接器 | 这轮实际观察 | 界面应如何解释 |
| --- | --- | --- |
| WorkBuddy CLI | 握手通过，建会话要求认证 | 检测到工具，需登录 |
| Antigravity CLI | 隔离环境握手通过，建会话要求认证 | 需登录，不推断日常账号状态 |
| Hermes CLI | 握手通过，创建会话返回内部错误 | 会话失败，提供检查路径 |
| DeepSeek Harness | 握手和会话通过，回环模拟服务返回预期文本 | 仅模拟回包验证，不代表真实模型可用 |

未来聊天工具提议中应展示目标、内容、权限、目录、期限与费用，允许拒绝。前端的“允许”必须等待宿主校验。外部回复不能自动变成工具指令或安装许可。尚无数据的状态用“未检测”或“待接入”。不要虚构余额、已授权目录、连接成功或真实回复。

## 回传与联调

首轮把原型和说明放在 `design/` 中，保持源码原样。后续经项目方确认的前端改动以原路径回传。项目方在完整工程重建面板后使用 `scripts/test-desktop-actions.mjs` 的 `--project-task=router` 采集面板截图，`--project-task=routing` 验证回环路由，`--plugins --skills` 检查其他交互。以上脚本和完整工程不随外包包分发。请优先回传变更清单、两档窗口对照、模拟状态说明和待实机验证清单。

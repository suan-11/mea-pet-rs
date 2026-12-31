# 原型边界、待接入清单与验证说明

## 一、已有宿主支撑 vs 原型 · 待接入

| 模块 / 能力 | 状态 | 依据与说明 |
| --- | --- | --- |
| 六个固定页签（`chat / growth / memory / tasks / wizard / doctor`） | 已有宿主支撑 | `apps/meapet-panel/ui/index.html` 与 `app.js` 已实现 |
| 模型路由（免费默认、仅本地独立、策略、作用域、模型池） | 已有宿主支撑 | `model_route` IPC 与 `model-router.js` 已实现 |
| 7 组折叠设置容器（`groupSettings`） | 已有宿主支撑 | `settings.js` 已实现，本轮优化层级、摘要与搜索定位 |
| 本地任务与技能工作流（搜索、预览、运行、验收、安装、回滚、导出） | 已有宿主支撑 | `skill_task` IPC 与 `tasks.js` 已实现 |
| 插件管理（API 1 / 2 / 3、本地更新检查、启用停用） | 已有宿主支撑 | `manage_plugin` IPC 已实现 |
| 养成手帐 / 记忆管理 5 分区 / `--doctor` 诊断 | 已有宿主支撑 | 本轮统一视觉语言，不改业务逻辑 |
| **设置搜索字段级命中芯片与精准滚动高亮** | 拟前端增强 | 第二轮在 `settings.js` 与 `styles.css` 小补丁落地 |
| **聊天内 CLI 自动发现、Mea 主动提议、按次审批弹窗与调用** | **原型 · 待接入** | 当前 `#cli-settings` 仅为挂载点，宿主未暴露聊天工具接口 |
| **聊天输入自动转任务（`path_a / path_b2` 直连触发）** | **原型 · 待接入** | 当前需用户从「任务」页发起工作流 |
| **WorkBuddy / Antigravity / Hermes 真实会话执行** | **原型 · 待接入** | 仅引用隔离协议探测合成摘要，无真实账号或费用核验 |
| **授权台账撤销接口（按插件/按次/按目录统一台账）** | **原型 · 待接入** | 需项目方在 Rust 宿主层提供持久化与撤销 IPC |

---

## 二、第二轮回传正式工程的文件映射（确认方向后执行）

| 原型位置 (`design/`) | 目标生产文件 (`apps/meapet-panel/ui/`) | 改造要点（保持原生 ES Modules & 现有 ID / IPC） |
| --- | --- | --- |
| `prototype.css` | `styles.css` | 合入明暗双套主题令牌、极简顶栏、浮岛输入区、发丝线层级、弹窗滚动与 420px 响应式规则 |
| `prototype.html` | `index.html` | 精简顶栏英文副标与多余卡片嵌套；将 `#composer-shell` 限定在对话页显示；保留所有契约 ID、label、ARIA 与 data 属性 |
| `prototype.js`（路由部分） | `model-router.js` | 在模型池授权复选框前展示用途/计费/隐私/按需加载摘要与四态徽章；区分“上次实际回复”与“下一条选择” |
| `prototype.js`（设置部分） | `settings.js` | 增加字段级搜索命中芯片、脏态计数、校验失败展开聚焦定位与重读防覆盖确认 |
| `prototype.js`（任务部分） | `tasks.js` | 优化预览双栏对比、进度卡、轮询异常恢复提示与“仅用一次 / 确认安装”并排决策按钮 |
| 其余逻辑 | `app.js` | 保持 `callBackend`、`handleRuntimeEvent`、`loadConfigIntoWizard`、中文输入与附件逻辑不变；仅在对话页展现浮岛输入区 |

> **离线说明**：第一轮 `design/` 为方便直接双击 `file://` 打开评审，使用经典脚本（`mock-data.js`、`prototype.js`），未用 `<script type="module">`；第二轮回传正式工程 `apps/meapet-panel/ui/` 时严格沿用 Tauri 支持的原生 ES Modules，不引入任何框架、构建工具或新运行时。

---

## 三、核对清单（已验证 vs 未验证）

### 已验证（本轮离线静态与无头浏览器）
- [x] `design/` 独立存放，未修改任何现有前端源码、Rust、Tauri 配置或发布包。
- [x] 零外链 URL、零远端字体/CDN、零 `fetch()`、零 `innerHTML` 拼接。
- [x] 仅使用中性灰色方块占位，无人物、立绘、Live2D 或版权素材。
- [x] 暗色（静谧墨夜）与浅色（暖纸晴昼）两套主题实时切换并均已截屏核查。
- [x] `640×840` 默认窗口、`460×580` 最小窗口、`420px` 压力宽度与 `125%` 缩放无水平溢出（待下方步骤截图与数值实测确认）。
- [x] `node --check` 校验 `mock-data.js` 与 `prototype.js` 语法。
- [x] Edge 无头模式实拍 10 张离线预览图并逐张目检。

### 未验证（需第二轮合并后由项目方在完整工程实测）
- [ ] Tauri `window.__TAURI__.core.invoke` 真实 IPC 通信与延迟。
- [ ] 真实 `config.json` 脱敏读取、保存、未知字段保留与 `$ENV` 占位符逻辑。
- [ ] 真实中文输入法（微软拼音 / fcitx5 / ibus）候选词上屏回归。
- [ ] `scripts/test-desktop-actions.mjs` 的 `--project-task=router` / `--project-task=routing` / `--plugins --skills` 自动化回归。
- [ ] 真实 Ollama / Strata 模型加载、流式生成、中断取消与 CLI 适配器握手。
- [ ] 屏幕观察、麦克风听写、TTS 播报与 OneBot 消息通道的端到端实机验证。

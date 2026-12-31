# MeaPet 桌面面板状态与交互流程说明

本文档定义第一轮原型中的所有核心状态机、跳转关系和两条“Git 变更回归清单”演示路径。所有图示均为标准 Mermaid 语法。

---

## 一、对话与模型路由状态机

```mermaid
flowchart TD
    Idle["空白初见 / 空闲"] --> Composing["中文组词中 (Enter 仅上屏)"]
    Composing --> Idle
    Idle --> CheckIPC{"IPC 在线?"}
    CheckIPC -- 否 --> Disconnected["断连提示条 + 保留草稿 + 重连按钮"]
    Disconnected --> Idle
    CheckIPC -- 是 --> CheckMode{"mode == agent?"}
    CheckMode -- 是 --> AgentBanner["停用直连选择，提示工具独立配置"]
    CheckMode -- 否 --> CheckModel{"符合免费/仅本地/授权?"}
    CheckModel -- 否 --> NoModel["拦截发送 + 原因 + 跳转路由/模型池"]
    CheckModel -- 是 --> Streaming["流式回复中 (显示打断/取消)"]
    Streaming --> Done["已完成 (记录上次实际回复模型)"]
    Streaming --> Cancelled["已取消 (保留已生成文本，不影响后台任务)"]
```

- **单次选择（`once`）**：随下条消息发送并立即消耗；不影响全局默认或当前会话。
- **全局保护**：在 `#route-dialog` 中，全局已开启的 `免费模式` 或 `仅本地` 处于锁定状态，放宽限制必须前往「设置 → 模型与费用」。

---

## 二、设置 7 大项折叠与保存校验流程

```mermaid
flowchart LR
    Collapsed["默认全收起（显示真实状态胶囊）"] --> Search["输入关键词检索标题/说明"]
    Search --> Hits["字段级命中芯片 / Enter 展开首组"]
    Search --> Empty["空结果提示 + 一键清空"]
    Collapsed --> OpenOne["单开聚焦（原生 details name 互斥）"]
    OpenOne --> Dirty["改动字段 → 标记未保存 N 项"]
    Dirty --> Reload{"点击重新读取"}
    Reload --> ConfirmOverwrite["弹窗防覆盖确认"]
    Dirty --> Save["点击保存设置"]
    Save --> Invalid{"校验失败?"}
    Invalid -- 是 --> Locate["清搜索 + 展开对应组 + 滚动高亮并聚焦字段"]
    Invalid -- 否 --> Saving["保存中… → 已同步"]
```

---

## 三、同一需求两条路径演示：“帮我根据 Git 变更列出回归清单”

示例粘贴输入（仅内存合成文本，不读磁盘）：

```text
apps/meapet-panel/ui/index.html
crates/meapet-core/src/lib.rs
apps/meapet-panel/ui/index.html
```

### 路径 A：本地已有能力复用

```mermaid
flowchart LR
    Input["用户输入需求 + 3 行路径"] --> SearchLocal["查本地索引（¥0.00 / 不调模型）"]
    SearchLocal --> Hit["命中 git-module-checklist"]
    Hit --> Consent{"允许本次处理粘贴文本?"}
    Consent -- 拒绝 --> KeepDraft["不执行，保留输入草稿"]
    Consent -- 允许 --> Run["本机去重并按模块排序"]
    Run --> Result["输出 apps/meapet-panel (1) 与 crates/meapet-core (1)"]
    Result --> Next1["第二次直接复用（无需模型）"]
    Result --> Next2["另行授权导出 JSON（单次目录确认）"]
    Result --> Next3["收起结果"]
```

### 路径 B1：本地未命中（现有任务页生成、验收与安装流程）

```mermaid
flowchart TD
    Miss["本地索引未命中"] --> Method["选方式：本机 Ollama/Strata / 导入 JSON(≤64KiB) / 手动交接"]
    Method --> Preview["预览：左=本机待处理输入 / 右=发给生成器的内容"]
    Preview -- 拒绝 --> Keep["保留草稿，零调用"]
    Preview -- 确认生成 --> Running["后台运行（切页不中断 / 页签标 进行中）"]
    Running --> PollErr["模拟轮询异常 → 恢复进度查询"]
    Running --> Cancel["取消任务（明示不保证撤销外部动作）"]
    Running --> Verify{"独立验收（最多自动修复 1 次，禁加权限）"}
    Verify -- 失败 --> BlockInstall["展示错误明细，禁止安装"]
    Verify -- 通过 --> Human["必须人工选择：仅用一次 / 确认安装 / 留草稿 7 天 / 丢弃"]
    Human --> Installed["已安装后支持归档、测试稳定版/回滚"]
```

### 路径 B2：聊天中 Mea 主动提议工具（`原型 · 待接入`）

```mermaid
flowchart TD
    Miss2["本地未命中"] --> Explain["Mea 解释为何建议调用工具 + 虚线提议卡"]
    Explain --> Inspect["点击「查看本次请求」打开审批弹窗"]
    Inspect --> Branch{"演练分支 / 宿主校验"}
    Branch -- 免费模式拦截 --> FreeBlock["费用未知：单次授权不能绕过上限"]
    Branch -- 登录失效 --> AuthBlock["WorkBuddy / Antigravity 需登录引导"]
    Branch -- 拒绝 --> Keep2["保留输入框草稿，零执行"]
    Branch -- 修改范围 --> Inspect
    Branch -- 允许且模拟失败 --> FailRecover["Hermes 建会话失败/超时 → 回到任务或恢复草稿"]
    Branch -- 允许且回环通过 --> External["标注「外部输出 · 待核对数据」+ 独立验收"]
    External --> Decide["仅用一次 / 确认安装并本地复用"]
```

---

## 四、CLI 连接器八态与说明

| 状态标识 | 中文显示 | 含义 | 下一步 |
| --- | --- | --- | --- |
| `untested` | 未检测 | 尚未运行探测（打开面板不自动探测） | 点击「手动检测」 |
| `not_found` | 未找到 | 未在允许路径检测到可执行文件 | 检查安装与适配器注册 |
| `discovered` | 已发现 | 检测到程序，但尚未授权连接/握手 | 授权连接以验证握手 |
| `connected` | 已连接（握手通过） | 协议握手通过，尚未建会话 | 检查登录或会话支持 |
| `auth_required` | 需登录 | 握手通过，但建会话要求认证 | 在原工具完成登录后重测 |
| `session_failed` | 建会话失败 | 握手通过，创建会话返回内部错误 | 检查路径/版本/目录权限 |
| `executable` | 能执行（可发起请求） | 回环模拟验证通过，可进入按次授权 | 发起单次审批（原型） |
| `replied` | 已收到回复 | 已返回结果，默认标注待核对数据 | 人工验收后决定采用或安装 |

---

## 五、权限模型（按作用域 & 动作分离）

- **作用域**：`按插件`（如读取工具状态）、`按次`（如本次发送任务）、`按目录`（如单次导出 1 份 JSON）。
- **动作独立确认**：`读取工具状态`、`发送任务`、`写入文件`、`安装插件` 四类操作分别确认，不能混用；任何授权均可随时撤销，缺授权时默认拒绝。

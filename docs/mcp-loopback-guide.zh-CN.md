# 本机回环 MCP 服务与实用技能模板指南

本文说明 MeaPet 的出站 MCP 客户端边界、如何接入本机 Streamable HTTP 工具服务，以及如何导入和使用仓库自带的实用技能模板（Skill v1）。

---

## 一、本机回环 MCP 安全边界

MeaPet 在「插件 → MCP 服务」中提供出站 MCP 客户端，采用**显式授权、最小攻击面**原则：

1. **仅限本机回环 Streamable HTTP**：只接受 `http://127.0.0.1:<port>/...` 或 `http://[::1]:<port>/...`（端口 `>= 1024`，且不能连回 MeaPet 自身的 Companion MCP 控制端口），支持 JSON 与 SSE 响应。
2. **禁止隐式进程与高危地址**：不开放 `stdio` 任意命令拉起、不开放远端 HTTPS/公网 URL、拒绝带用户名/密码/Query 参数或片段的地址。
3. **无服务端反向回调**：出站会话仅响应 MeaPet 发起的 POST 调用；服务端不能要求宿主反向采样（sampling）、读取目录根（roots）或执行任意宿主命令。
4. **参数约束与数据隔离**：仅展示扁平、有界标量参数（无参数、文字、整数、数字、开关、固定枚举）；返回内容一律按纯数据处理，默认不交给云端模型读取（可在单项服务中显式勾选「允许云端模型读取结果」）。
5. **显式审批与一次性凭证**：每次经由审批卡确认的工具调用绑定具体服务、工具名、参数摘要与一次性 `seal`，关闭或变更服务配置后旧待办即时作废。

### 快速接入步骤

1. 在本机启动你的 Streamable HTTP MCP 服务（例如监听 `http://127.0.0.1:8765/mcp`）。
2. 打开 MeaPet 原生面板 → **插件** → **MCP 服务**。
3. 在底部「添加本机服务」填写服务名称与地址，点击「添加服务」。
4. 启用后点击「查看工具」，即可直接浏览每个工具的说明及参数清单（必填/可选与参数类型）。
5. 回到 **对话** 页即可由模型按需调用，或按提示在审批卡中核对参数后点击「发送并执行」。

---

## 二、内置与实用技能模板（Skill v1）

所有 Skill v1 工作流都在 Windows **AppContainer + Job Object 隔离工作进程**（`meapet-skill-worker.exe`）内运行，仅持 `input.read` 与 `output.preview` 权限，**零网络、零宿主文件读写、零隐藏模型调用**。

除默认内置的 5 项基础文本/账目技能外，`examples/skills/` 还提供可直接导入并由宿主独立验收的实用模板：

| 模板文件 | 技能名称 | 独立验收标识 | 用途说明 |
| --- | --- | --- | --- |
| `examples/skills/git-module-checklist.json` | Git 模块回归清单 | `module_checklist` | 从 Git 变更路径提取 `meapet-*` 模块并统计文件数 |
| `examples/skills/extract-error-lines.json` | 日志错误行提取 | `log_errors` | 从多行日志中筛选含 `ERROR / WARN / FATAL / PANIC` 的行并去重 |
| `examples/skills/tally-log-levels.json` | 日志级别统计 | `log_levels` | 提取每行首个标准日志级别（`TRACE/DEBUG/INFO/WARN/ERROR/FATAL/PANIC`）并按升序统计频次 |
| `examples/skills/extract-markdown-todos.json` | Markdown 待办提取 | `markdown_todos` | 从笔记/会议纪要提取未勾选 `- [ ]` / `* [ ]` 事项并去重 |
| `examples/skills/extract-markdown-headings.json` | Markdown 标题提取 | `markdown_headings` | 提取 `#` 至 `######` 级 ATX 标题，清理首尾空白并去重 |
| `examples/skills/extract-urls.json` | 链接与 URL 提取 | `extract_urls` | 提取每行首个 `http://` / `https://` 链接并去重（纯文本，零联网） |
| `examples/skills/extract-kv-config.json` | 键值配置项提取 | `key_value_pairs` | 跳过空行与 `#` / `;` 注释，提取合法 `KEY=VALUE` 配置行并去重 |
| `examples/skills/compact-blank-lines.json` | 去除空行与首尾空白 | `compact_lines` | 清理每行首尾空格与制表符并移除纯空白行，保留原有顺序 |
| `examples/skills/tally-tags.json` | 标签频次统计 | `frequency_tally` | 清理首尾空白并忽略空行，按 Unicode 升序统计每项出现次数 |
| `examples/skills/sorted-unique.json` | 去重后排序 | `sorted_unique` | 多行文本去重并按升序排列 |
| `examples/skills/double-rhai.json` | 整数翻倍（Rhai 样例） | `double` | 演示有界隔离 Rhai 整数表达式 |

### 导入与复用方法

1. 打开原生面板 → **工具** → **管理技能**，选择上述任意本地 JSON 模板文件。
2. 宿主会自动使用隔离工作进程运行作者样例与宿主独立保留样例（零模型调用），全部通过后由你手动确认安装。
3. 安装完成后，在聊天中直接粘贴待处理文本并说明需求（如「提取日志错误行」「日志级别统计」「提取标题大纲」「提取链接」「配置项提取」「清理空行」「提取未完成待办」「统计标签频次」），即可在本地 0 Token 确定性复用。

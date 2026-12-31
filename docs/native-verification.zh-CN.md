# Windows 原生版验收记录

2026-12-29 更新。现行 Win32 版的界面、启动、形象切换与回归方法见[原生交互面板与桌宠](native-panel.zh-CN.md)。本机 Cubism 开发版在立绘版基础上增加原生渲染运行库，不附角色模型或贴图。以下各节为原有验收时点的记录。

本次验收以原版 `592ca2c` 和 Rust 基线 `f8c1e27` 为对照。代码修改保留在本地工作区。启动方式和模型来源见[开发说明](development.zh-CN.md)。

当前 Windows 独立包默认使用 128×128 灰色方块。源码保留可选形象接口，发行包不携带原版模型、图片或 Cubism 库。旧目录名保留以便使用原有存档。以下角色资源测试属于早期构建记录。

## 当前任务与形象验收

- Windows 真机桌宠和 WebView2 面板已验证灰块窗口、点击、待机、聊天草稿、插件管理、任务进度、手动交接、确认安装和再次复用。任务输入、CLI 回执和聊天端点使用合成数据。常规管道探针无权批准连接器或操作技能任务。
- Strata 本机真实模型 `qwen4-35b-a3b-ud-iq4_xs` 对整数翻倍、逐行去重并排序分别生成一次，宿主独立验收通过，安装到临时库后两项都未再次请求模型。排序用例通过 8 项检查。Ollama `qwen3.5:4b` 在翻倍任务上同样只请求一次。样本数量不足以比较两者的综合效果。
- 离线 CLI 由独立 Rust 测试程序模拟，使用真实 Windows AppContainer、JSONL、会话校验和工作进程。四种联网 CLI 仅做规则回放与手动交接测试，外部账号、真实 QQ、麦克风和其他系统仍待单独验收。
- 执行步骤见[任务与连接器](harness-connectors.zh-CN.md)。

## 2026-12-28 撤下角色资源前的历史复核

优化版干净目录共 374 个文件，约 2.85 GB。核对了原版微调图、七个中文回听资源、六对参考录音与文本、Live2D 模型、立绘和分区录音，未检出 Python 运行时、脚本或训练权重。下文的早期体积和试听时长作为历史对照。

| 范围 | 实测和限制 |
| --- | --- |
| 中文 GPT-SoVITS | 使用同一份发布版语音程序。Rust 默认参数和原版示例参数各 18/18 通过生成及文件回听。含三种情绪、刻意重复、短句、数字与长句。两轮分别耗时约 231 和 244 秒，长句 11.64 和 11.32 秒。冷启动和重试仍较慢。 |
| 短句与混读 | 另测 18 条短句，含 12 次不同标点的“嗯嗯”，补静音转写均符合预期。不补静音有 4 条少记一声，重听能分辨次数。另有 11 条中英混读与笑声生成成功，字母和笑声的自动转写有误，单独留样。 |
| 时序 | 等完整口播字段后才发起合成，保留原文重复。实际窗口验证中途取消、两段回复三句配音、气泡点击、无模型时退回文字。修正旧版同步开关迁移，避免旧值 false 让整轮静音。 |
| 本机桌面 | Windows 原生窗口和独立 WebView2 验证首次配置、双击、托盘、待机、草稿、回看、窗口恢复、Live2D 裁剪及重启。附件超限保留草稿，8807 字正文完整交给本地测试端，时间线仅保存附件元数据。 |
| 对话和控制 | 本机 Ollama 与 qwen3.5:4b 对话通过。四种直连协议、三种 Agent、OneBot 各传输、视觉授权、联网反馈和 MiMo 使用回环模拟。自建 CA 验证 WSS，临时 MCP 令牌轮换后旧值立即失效。拒绝查看及复制测试没有改动系统剪贴板。 |
| 外观 | 自动化操作真实 WebView2，150% 字号在 390、640、920 像素宽度下通过检查。浅色背景下过浅的正文色自动回退，重启恢复设置。Windows 原生气泡热加载 125% 字号后高度为 74 像素。Wayland 使用的字形绘制只在 Windows 上验证了离屏像素。 |
| 语音和配置 | 仅使用合成样本和离线识别。原版设备编号需重选。用模拟设备验证识别选项保存与重启，OneBot 队列、重连、超时和无通道配置拒绝通过。中日英 VITS 与 GPT-SoVITS 均生成试听音频。 |

工作区串行测试通过 247 项（0 失败，0 跳过），独立语音程序另通过 18 项。最后的外观和兼容性修改后又单独重跑配置与桌面模块，27 和 10 项均通过。这些数字有重叠。

复现命令见[开发说明](development.zh-CN.md)和[中文回听说明](gsv-zh.zh-CN.md)。校验程序和文件复听使用同一个识别模型。自动检查通过不能保证所有文本、语速与参考音频都读准。

## 早期验收记录

| 项目 | 本机结果 |
| --- | --- |
| 构建与隔离 | Windows x64，优化版约 2.46 GB，调试版约 2.58 GB。仅保留 Windows 系统 PATH 运行集成检查。独立目录中没有 Python 解释器、脚本、扩展、字节码或训练权重。 |
| Windows 面板 | 旧版 EXE 有两项同名的应用清单资源。修复后，调试版和优化版各只有一份清单，包含通用控件 v6、长路径支持和以当前用户权限运行的声明。版本、图标资源也通过了检查。 |
| GPT-SoVITS 导出 | 从原版 GPT 第 50 轮的 295 个张量和 SoVITS 第 24 轮第 13704 步的 678 个张量生成 4 个 FP32 ONNX 文件。检查通过，原始权重和导出图的 SHA-256 见 `models/gpt-sovits/mea-weights.json`。 |
| Live2D | Cubism Native SDK 5-r.6，Windows GNU x64 动态链接。原版模型画布 5000×7000。离屏 500×700 渲染有 48,357 个不透明像素，检测到 46,916 个变化像素，没有预乘透明度异常。 |
| 窗口与动作 | 实际 Win32 分层窗口加载原版模型并执行 Idle、Angry。该模型无独立表情文件，情绪由动作映射实现。通过保存配置，在同一进程、同一 IPC 连接上从 Live2D 切到静态立绘再切回，两次均成功应用表情。 |
| 静态立绘和互动 | 已配 260 张原版 WebP、23 条录音。测试了好奇、开心、默认差分，三个点击区域均返回 WAV。中文 VITS 互动缓存首轮生成 8 条，重复执行跳过已有文件。 |
| 聊天与语音 | Ollama 服务配合 `qwen3.5:4b`，窗口切换后收到包含音频的最终气泡与完成事件。补测了流式回复只有显示文本时的本地配音。中文默认使用原版 Mea VITS。GPT-SoVITS 使用原版中日参考音频实测出声，优化版日语试听生成 3.90 秒音频，合成耗时 20.05 秒。 |
| 音频设备 | 用静音 PCM 在实际输出设备完成播放、音量步进、回声门控和中途停止测试。没有修改系统音量。 |
| 语音输入 | 中英 Zipformer 对离线中文样本识别为「你好今天过得怎么样」。Silero 和唤醒模型通过原生加载及静音测试。未用麦克风录音。 |
| IPC | 添加首轮 Ping 协议握手，拒绝错误应答。保留原来 25 ms 最大延迟门槛，单独连续 5 轮各 100 次往返均通过，测得最高 3.966 ms。 |
| 诊断和面板 | 独立包配置副本的 `--doctor` 返回 `overall_ready=true`。补齐 `WebView2Loader.dll` 后，在隔离的 PATH 下启动 Tauri 面板，面板与主程序均以状态码 0 退出。 |
| 工程测试 | PR 第一版通过 185 项。本地版启用 Live2D、日语前端和真实语音模型后，工作区串行测试 205 项全部通过，零失败、零跳过。另通过不启用 Live2D 和日语前端的桌宠编译检查，以及关闭日语前端时的 22 项语音合成模块测试。包含真实语音输入模型、原版配置迁移、流式回复、IPC、记忆、语音和渲染等测试。 |

## 后续本地验收

下列检查使用独立临时数据，不读写用户的记忆数据库。

- `scripts/test-growth.ps1` 启动两次真实桌宠。在同一临时数据库读到的唯一养成字段是好感度。初始 5，喂食、玩耍、休息、伪造奖励和空动作都被拒绝，首次触摸升至 6。重启后换部位触摸仍有反馈，30 秒内维持 6。记忆增删改照常通过。
- Rust 回归覆盖旧档只读兼容、跨日、每日上限、并发、事务失败回滚和 API 2 奖励切换。真实 WebView2 验证插件升级和停用后仍只返回好感度，工具提议及咨询不加分。正式页面的删减仍待 UI 实施方接入。

- `scripts/test-speech.ps1` 使用 Windows 的 Microsoft Huihui Desktop 离线语音、FFmpeg 和本机 Rust 工具链。七个合成样本用于检查唤醒、普通语句误触发、回声门控、Silero 自动分段和手动结束录音。另检查 Mea VITS 输出可以送入本机识别器。VITS 音频每次可能不同，读音质量需要另行判断。
- 最初的连续唤醒测试会因前一条语音的历史状态而漏检。现在长静音结束时重建识别流。免提分段的流式识别补 320 毫秒尾部上下文，手动输入和离线 ASR 保持原有路径。这些测试没有打开麦克风。

## 面板与语音复测

- `scripts/test-panel-window.ps1` 将面板和加载库复制到独立的临时目录。旧版在初次关闭时记录了 820×760，实际客户区只有 640×749。修复后两个构建都能把 809×731 的尺寸准确恢复到下一次启动。使用 `--exit-after-ms` 做诊断时不加载或保存窗口位置。
- 使用真实 WebView2 测试配置向导。390、640、920 像素三种宽度下，54 个可见单行文本框均能完整显示。配置向导和养成页隐藏聊天输入框，切回聊天页后未发送的草稿仍在。语速超出 0.5 到 2 倍时表单会拒绝保存。1.25 倍保存和热重载成功。切换到 Mea VITS 后关掉翻译，在 390、640、920 像素下分别保存日语、英语、中文并点击“试听 TTS”。同一进程三次均返回 `vits_onnx` 合成成功，音频时长依次为 2086、1781、2454 毫秒。未启用播放。
- 同一句日语试听在 1 倍和 1.25 倍时，返回音频分别为 3900 和 3120 毫秒。输出设备保持关闭。220 Hz 测试音在 0.5 至 2 倍范围内音高偏差不超过 3 Hz。原速时变速模块直接返回原始音频。
### 修复前的中文对照

以下为早期排查，保留原始数据以便比较。当前实现见[中文语音说明](gsv-zh.zh-CN.md)。

- 内置中文常规参考录音长 3.14 秒，末尾有一秒多全零填充。推理程序还会为语音编码器补静音。最初的实验仅对这条内置参考录音生成 2.15 秒的临时副本，包括所有非零采样和一小段静音。不会改写原文件、用户设置的参考录音或日语录音。
- 使用相同权重和随机种子，对比了原版和 Rust 的采样参数、参考录音尾部静音和短句标点。第二轮用四句新文本，分别交给本地 Zipformer 和 Whisper 识别。缩短尾部静音后，“我在这里陪着你”从 0.94 秒变为 1.54 秒，Zipformer 能完整识别。天气一例能转写出主要内容，但仍有重复。“现在已经很晚了，早点休息吧”仍有漏字。自动转写会出错，这些对照不能代替试听。保留现有采样设置和中文默认引擎 Mea VITS。
- 优化版对“你好呀，这是语音试听测试。”只生成 1.26 秒音频，后半句缺失。另试了五句按逗号分段合成的文本。两套识别器都能完整转写其中三句的主要内容，但这句试听变成 3.76 秒后出现连续重复，“现在已经很晚了，早点休息吧”也仍缺前半句的词。没有启用自动分段。
- 还做了一次延长参考录音的对照。取两条中文参考音频，缩短多余静音后合成 4.70 秒参考音。五句中有两句只生成了 0.86 秒的语气词。合成过程没有采用这组参考音。

## 修复前的多语言对照

[原版多语言说明](https://github.com/NekoHome-Studio/mea-pet-public/blob/592ca2c/README.md#多语言语音)记录了中文 GPT-SoVITS 的半句和复读问题。原版仅对中文 VITS 做了听感确认。下面的本机检查分别记录音频是否生成和自动转写内容，均未打开扬声器或麦克风。

下表是独立包通过 IPC 调用各语言内置试听句后返回的音频时长。三种语言输入不同，不能根据时长比较语速或清晰度。

| 程序和引擎 | 中文 | 日语 | 英语 |
| --- | ---: | ---: | ---: |
| 优化版 Mea VITS | 2283 ms | 1891 ms | 1777 ms |
| 调试版 Mea VITS | 2311 ms | 2057 ms | 1869 ms |
| 优化版 GPT-SoVITS，1 倍 | 1260 ms | 3900 ms | 2080 ms |

优化版 GPT-SoVITS 改为 1.25 倍后，同一句日语返回 3120 ms。当时中文这句仍有漏读。

- 原先的 Rust 路由只允许 Mea VITS 用中文。新测试关闭翻译和播放，在同一进程按中文、日语、英语、日语、英语、中文的顺序调用原版 Mea VITS 权重。六段 22050 Hz 音频均通过长度、采样和非静音检查。韩语仍按不支持的语种处理。第一句和最后一句中文分别为“你好，欢迎回来”和“今天过得怎么样”。
- 一组样本的时长依次为 1.55、2.05、1.84、1.96、1.99、1.66 秒。将同一组 WAV 仅在末尾补 600 毫秒静音送入本地识别器。Zipformer 能认出两句中文的主要内容，Whisper 能认出两句日语和英语致谢。英语问候中的 “How was your day?” 被识别成 “on with your show”。这段静音只用于识别对照。第二次重新合成这六句时，同样补 600 毫秒后，Whisper 对英语问候和致谢都出现了错词，其中 “Thank you for your help” 被认作 “and keep all your self”。Zipformer 在中文问候中识别到重复音节。模型有随机性，两次结果均留作参考。
- GPT-SoVITS 没有自带英语参考音频，沿用可用参考音频回退逻辑。英语发音未做人工确认。

## 转换与复核

本机一次性导出使用独立 PyTorch 环境及 `../.dev/convert_mea_gsv.py`。保存了 GPT-SoVITS 源码版本 `04a44eb977586645f33594b72af13a035a2056c6`，Rust 推理端版本 `124b4d3eed74f5a0c927790acfb3235039324d0d`。训练权重严格加载后导出 T2S 编码器、首步解码器、后续步解码器以及 VITS，使用 ONNX 检查器和推理端的 v2Pro 非流式模型校验工具复核。程序运行时仅使用原生程序、动态库和转换资源。

在 Rust 仓库根目录执行 `.\scripts\verify-native.ps1`，将本机原始权重和独立包与 `docs/mea-v2pro.json` 中记录的本次导出摘要逐项比较，使用 `docs/mea-vits.json` 复核 Mea VITS 模型、词典和 8 个 NAIST-JDic 文件。删除或截短测试副本里的扩展词典，校验脚本均能报告具体文件。同时比对 8 个 Live2D 文件、260 张立绘、23 条互动录音和 6 对中日文参考音频与文本，检查 Windows 面板资源并排查旧版通用合成图残留。该检查只验证已记录的导出结果。重新导出产生不同字节时需另行核对。

## 仍需验收

- 中文内置音色已覆盖上述用例。部分“晚安”连读较快，混读、人名、自选参考和日英发音仍需听感验收。中文默认继续使用 Mea VITS。
- 尚未验收干净 Windows 环境安装、Linux 会话、Wayland 定位和跨平台发布升级。
- 未验证扬声器听感、实际麦克风、唤醒距离和真实环境回声抑制。未使用真实外部账户测试 QQ、Agent、云模型及云端语音。联网点击反馈没有发出实际请求。
- 原版功能全量验收仍未完成。按 12 月 28 日晚的新安排，互动插件开发并行推进。

## 重跑本机语音测试

以下命令在 Rust 仓库目录运行，沿用本机已有模型和测试 WAV。语音输入文件可替换为其他已知内容的单声道 WAV，需同步修改期望文字。

```powershell
$env:MEAPET_TEST_SHERPA_LIB=(Resolve-Path target/debug/sherpa-onnx/sherpa-onnx-c-api.dll).Path
$env:MEAPET_TEST_ASR_DIR=(Resolve-Path target/debug/models/voice_asr).Path
$env:MEAPET_TEST_SILERO_VAD=(Resolve-Path target/debug/models/voice_vad/silero_vad.onnx).Path
$env:MEAPET_TEST_KWS_DIR=(Resolve-Path target/debug/models/voice_kws).Path
$env:MEAPET_TEST_ASR_WAV=(Resolve-Path ../.dev/gsv-real.wav).Path
$env:MEAPET_TEST_ASR_LANGUAGE='zh'
$env:MEAPET_TEST_ASR_EXPECT='你好'
$env:RUST_TEST_THREADS='1'
.\scripts\test-speech.ps1 -PrepareOnly
.\scripts\dev.ps1 test
.\scripts\test-panel-window.ps1 -BinDir ..\MeaPet-Release
.\scripts\test-growth.ps1 -BinDir ..\MeaPet-Release
.\scripts\verify-native.ps1 -BinDir ..\MeaPet-Release
.\scripts\test-native.ps1 -BinDir ..\MeaPet-Release -Live2D -Panel -OllamaModel qwen3.5:4b
.\scripts\test-native.ps1 -BinDir ..\MeaPet-Release -Window
.\scripts\test-native.ps1 -BinDir ..\MeaPet-Release -Engine vits_onnx -Language ja
.\scripts\test-native.ps1 -BinDir ..\MeaPet-Release -Engine vits_onnx -Language en
.\scripts\test-native.ps1 -BinDir ..\MeaPet-Release -Engine gpt_sovits -Language en
.\scripts\test-native.ps1 -BinDir ..\MeaPet-Release -Engine gpt_sovits -Language jp
.\scripts\test-native.ps1 -BinDir ..\MeaPet-Release -Engine gpt_sovits -Language jp -GsvSpeed 1.25
.\scripts\test-native.ps1 -BinDir ..\MeaPet-Release -Engine gpt_sovits -Language zh
cargo run --offline --locked -p meapet-audio --example audio_smoke -- --silent
```

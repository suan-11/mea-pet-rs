# MeaPet Windows 开发说明

Python 对照版本是 NekoHome-Studio/mea-pet-public 的 `592ca2c`，Rust 基线是 suan-11/mea-pet-rs 的 `f8c1e27`。当前主开发分支为 `main`（早期实验分支为 `dev/rust-plugins`）。两个仓库保留各自的 Git 历史。开发脚本读取原版配置样例做迁移测试，从原版目录复制分区录音和参考音频。可执行程序从自身目录查找资源。

## 在本机启动

双击 Rust 仓库里的 `启动开发版.bat`。首次没有可执行文件时会先构建。已编译的桌宠、面板和插件管理器位于 `target/debug`。改动 Rust 或面板代码后先关闭运行中的开发版，再构建一次。

在 Rust 仓库根目录使用 PowerShell 执行下列命令。

```powershell
.\scripts\dev.ps1 build-gsv
.\scripts\dev.ps1 build
.\scripts\dev.ps1 test
.\scripts\dev.ps1 doctor
.\scripts\dev.ps1 run
```

脚本优先使用相邻 `.dev` 目录内的 Rust、MinGW、CMake 和 Ninja。其他机器可使用自己的 Rust 和本机构建工具。开发数据在仓库内的 `.dev-data`，已排除出 Git。直接启动 `target/debug` 下的程序会使用系统用户数据目录。调试旧数据时请使用副本，配置和 SQLite 数据库可能自动升级。

## Windows 独立版

> **公开发版洁净核心包**：对外发布的零模型/零 WebView 便携核心包请使用 `scripts/package-release-windows.ps1`（由 `.github/workflows/release.yml` 在 `v*` tag 推送时自动执行），产出 `MeaPet-win64-core-v<version>.zip` 与 `SHA256SUMS.txt`（对接内置更新检查），不依赖本机 `.dev` 缓存或旧版 `meapet-panel.exe`。下方 `scripts/portable.ps1` 仅用于本机带完整语音模型缓存的离线开发验收。

双击 `../MeaPet-Lite/meapet-desktop.exe` 或 `../MeaPet-Release/meapet-desktop.exe` 启动 Windows x64 优化构建。开发版在 `target/debug`。旧目录 `../MeaPet-Live2D` 和 `../MeaPet-Native` 仅保留原目录名。各目录分别保存配置和记忆。

独立版默认显示程序生成的纯灰色方块，首次安装形象插件或本机选择立绘/Live2D 时立即生效。现行 Windows 面板为纯原生 Win32/GDI 的 `meapet-native-panel.exe`（零 WebView2、零 `node_modules`，使用说明见[原生面板与桌宠](native-panel.zh-CN.md)）；旧版依赖 Edge WebView2 的 Tauri 面板已退役并归档至 `archive/`。设置了示例模型的开发包使用本机 Ollama 服务 `http://127.0.0.1:11434` 和 `qwen3.5:4b`，可以在面板切换到其他已配置的模型。麦克风、唤醒词、屏幕观察和联网点击反馈默认关闭。

双击桌宠后进入「任务」页。参阅[操作说明](harness-install.zh-CN.md)和[执行、授权与测试边界](harness-connectors.zh-CN.md)。生成技能时可单独选择正在运行的 Strata 或 Ollama。本地能力搜索与执行均不需要运行模型。

在本机缓存、原版资源和 SDK 齐备的情况下，使用 PowerShell 7 构建并验证新的独立目录。目标目录必须尚不存在。构建、资源准备和打包都支持 `-Profile release`，省略时沿用 `debug`。桌宠、面板和语音推理程序需要使用同一个构建版本。

```powershell
.\scripts\dev.ps1 test-gsv -Profile release
.\scripts\dev.ps1 build-gsv -Profile release
.\scripts\dev.ps1 build -Profile release
.\scripts\portable.ps1 -Profile release -Destination ..\MeaPet-Check -OllamaModel qwen3.5:4b
.\scripts\verify-native.ps1 -BinDir ..\MeaPet-Check
.\scripts\test-growth.ps1 -BinDir ..\MeaPet-Check
.\scripts\test-native.ps1 -BinDir ..\MeaPet-Check -Window -Panel -OllamaModel qwen3.5:4b
.\scripts\test-native.ps1 -BinDir ..\MeaPet-Check -Window
.\scripts\test-native.ps1 -BinDir ..\MeaPet-Check -Engine vits_onnx -Language ja
.\scripts\test-native.ps1 -BinDir ..\MeaPet-Check -Engine vits_onnx -Language en
.\scripts\test-native.ps1 -BinDir ..\MeaPet-Check -Engine gpt_sovits -Language jp -GsvSpeed 1.25
.\scripts\test-native.ps1 -BinDir ..\MeaPet-Check -Engine gpt_sovits -Language zh -LegacyDefaults
.\scripts\test-native.ps1 -BinDir ..\MeaPet-Check -Engine gpt_sovits -Language en
.\scripts\test-gsv-zh.ps1 -BinDir ..\MeaPet-Check
.\scripts\test-gsv-zh.ps1 -BinDir ..\MeaPet-Check -LegacyDefaults
node scripts/test-desktop-actions.mjs ..\MeaPet-Check --first-run --plugins --skills
.\scripts\test-skills.ps1
```

`build-gsv` 使用本地的 `../.dev/gsv-rs` 源码、MinGW、libclang 和已经缓存的 Rust 依赖离线编译。它不会下载模型或执行权重转换。打包前会检查面板 EXE 里的清单、图标和版本资源。也可以单独运行 `.\scripts\verify-panel.ps1 -Path .\target\release\meapet-panel.exe`。

检查脚本使用独立的临时目录和命名管道，将 PATH 限制为 Windows 系统目录，禁用扬声器，并检查三处分区 WAV 和真实语音合成。`-Panel` 额外验证实际控制面板的启动和退出，`-Window` 验证灰色方块，`-OllamaModel` 验证本机聊天。如需预生成互动语音，执行 `.\target\release\meapet-desktop.exe --config ..\MeaPet-Check\config.json --precache-interactions`。缓存命令只调用本地引擎，生成原版 8 条中日文互动语音中当前语言对应的版本，已有缓存会跳过。分区自定义 WAV 放在配置所在目录的 `voice_cache/upper`、`lower_left`、`lower_right` 子目录。

桌面操作检查使用 Node.js 22 以上版本、一次性 WebView2 配置、独立的 SQLite 数据库和本机模拟对话服务。`--first-run` 覆盖首次配置、重启和减少动画。`--control` 使用临时生成的令牌和回环端口，拒绝查看及复制，确认轮换，不读写系统剪贴板。`--speech` 验证合成取消、口播与显示分离、分句播放和缺模型回退。运行时会出现专用测试窗口，不需要操作。

## Agent 与 Companion MCP

“Agent 会话与连接”可以设置会话 ID、Hermes 模型、最近对话轮数（0 到 100）、超时和 WSS 证书。OpenClaw 会话键和各令牌会在返回面板前脱敏。导入关闭证书校验的旧配置后，可在这里恢复校验。内网自签名服务可提供受信任的 PEM 格式 CA 文件。默认不允许连接非本机的明文 WebSocket。

控制面板的“Agent 控制地址、令牌与证书”可以设置监听 IP、端口、允许的单一 Agent IP、TLS 证书和私钥，以及要求客户端证书时使用的 CA。默认只监听本机。端口 0 表示自动分配，运行状态会显示实际地址。Agent Link 在已有连接上传递工具，不再开启 MCP 服务。

Windows 上，已保存的控制令牌可以通过设置页或右键菜单查看、复制和重新生成。每次都需本机确认，默认拒绝。新令牌保存成功后旧令牌失效。留空并启用时会自动生成本地令牌。也可使用显式环境变量占位符，或通过 `MEA_PET_CONTROL_TOKEN`、`MEAPET_CONTROL_TOKEN` 提供。显式占位符未设置时拒绝启动。环境变量提供的令牌需在外部更换后重新加载设置。

## 面板和气泡外观

在配置向导里展开“面板和气泡外观”，可选深色或浅色、六位十六进制正文颜色和 80% 到 150% 的字号。保存后应用到面板和桌宠气泡。若字色与三种底色中任一项的对比度低于 4.5，界面保留原设置并显示主题默认字色。原版配置中的旧开关 `tts.sync_with_audio` 按原版加载行为统一为开启。语音总开关仍由 `tts.enabled` 决定。

## 语音输入和 OneBot

语音输入、唤醒词和 OneBot 默认关闭。输入设备只在点击“刷新设备列表”时列出名称。刷新不会开始录音。Windows 旧版使用 PortAudio 设备号，Rust 使用 CPAL。导入配置会保留旧编号，选择本机设备或系统默认麦克风并保存后才清掉编号。找不到指定设备或重名时，不切换到其他麦克风。唤醒和通话共用所选输入。

语音识别支持中文、英语、日语和自动检测选项。实际可识别的语言由模型决定。内置 Zipformer 识别中文和英语。原版的 `voice_input.precision` 迁移到 `voice_input.asr.precision`，优先匹配 INT8 或 FP32 文件。识别模型的精度偏好与 GPT-SoVITS 的回听模型分开设置。HTTP 识别在自动检测时不指定语言。

OneBot 的设置覆盖正反向 WebSocket、HTTP API、事件 POST、Hub 和消息队列。按照原版范围，重连初始等待为 100 到 600000 毫秒，最长等待不低于初始值且不超过 3600000 毫秒。队列上限为 1 到 256，单轮超时为 5 到 3600 秒。HTTP API 和 Hub 推送的最小超时为 0.5 秒。监听默认仅限本机。启用非本机监听时，每项服务都需要自己的令牌。

## 好感度

养成仅保留好感度。面板通过 `get_growth` 读取 `{"affection":42}`，其中 42 是示例。实时事件也只发 `kind` 和绝对值 `affection`，跨档时不再给聊天时间线追加升级卡片。已有总分、当天加分和摸头时间继续生效。旧 `growth_v1` 存档保留，不再更新陪伴天数、照料和各类状态。

主人在直连模式完成普通对话或有效触摸时，默认各增加 1 点。每天最多增加 15 点，总分上限 100。触摸奖励间隔 30 秒，重启和跨午夜仍生效。间隔内仍可触发反馈。失败、取消、观察和工具处理不加分。旧 `care_pet` 请求会返回明确错误，不产生副作用。正式页面删减见[第二版接入单](ui-v2-acceptance.zh-CN.md)。

更新时同时替换桌宠主程序与面板。面板通信里请求本身用 `id`，需要指定记忆、日记、世界书或惦记事项记录时用 `record_id`。

## Mea VITS 日英试用

在控制面板的配置向导里选“Mea VITS · 本地中文（日英试用）”，设置目标配音语言并保存，再点“试听 TTS”。中文仍为默认。日语和英语已能在本机合成，发音、重音和人名仍需试听。需要验证原文时，先关掉跨语言翻译，避免译文影响判断。

- 日语用 Rust 的 `jpreprocess` 读取 `models/gpt-sovits/g2p_ja` 下的 NAIST-JDic，和 GPT-SoVITS 共用一套词典。直接构建桌宠时添加 `--features meapet-desktop/vits-japanese`。本地 `dev.ps1` 已启用此功能，未启用时 Mea VITS 不声明支持日语。
- 英语读取 `models/mea-vits/cmudict.rep`，来自本机 GPT-SoVITS 源码的 `GPT_SoVITS/text/cmudict.rep`，保留词典原始声明。未收录的英文单词逐字母读，数字逐位读。原版把英语交给日语前端，这里改用英语发音词典。
- 打包时从原版词典和音素表生成独立的 `lexicon-ipa.txt`，保留中文映射，并追加 66 个音素的内部代号。程序按需加载日语和英语词典。缺少对应资源时不开放该语种。扩展映射与原词典不匹配时保留中文路径，不改写语音包。
- 本机验证使用 Rust 1.101.0 Windows GNU x64；工作区当前 `rust-version` 已升级为 `1.97`（CI `lint` 固定在 `1.97.1`）。可用 `cargo metadata --offline --locked --filter-platform x86_64-pc-windows-gnu --format-version 1` 查看依赖要求。

## 合成语速与参考录音

配置向导的“语速”仅影响 GPT-SoVITS。填 `1` 使用原始 WAV，填 `1.25` 将时长缩短至原来的 80%。支持 0.5 到 2 倍。Rust 在生成单声道音频后对齐并交叠短片段，保持采样率。旧配置里的 `tts.speed` 和 `tts.timeout` 会分别迁移到 `gsv_speed` 和 `gsv_timeout_seconds`，显式配置的新字段优先。已缓存的录音不会随语速变化。

中文默认使用 Mea VITS。向导里“本地 ONNX 与 Mea VITS 参数”单独控制这两种引擎的语速（0.3 至 3 倍）与推理线程（1 至 16）。Mea VITS 是单说话人模型。自选 ONNX 语音包可在 0 至 1000 范围内指定模型提供的说话人编号。

选择 GPT-SoVITS 中文时，Rust 程序先离线合成，再把候选音频送到本机识别器核对。如果发现缺字、多读、数字变动或多出的循环，会在超时范围内重新生成。重试仍未通过的片段不播放，不把半段语音当作成功。识别器可能拒绝正确录音，也可能分不清同音字、声调和中英混读。详见[中文语音实现与资源](gsv-zh.zh-CN.md)和[验收记录](native-verification.zh-CN.md)。

原版 `tts.ref_dir` 会迁移为 `tts.gsv_ref_dir`。旧配置存在 TTS 段时，沿用原版的分句播放默认值，显式的 `sentence_streaming` 设置优先。桌宠先确认口播文本，再按设置分句合成。显示文字和要朗读的内容可以不同。取消会终止本次合成。

自选录音路径相对配置文件所在目录解析。GPT-SoVITS 优先使用指定语言的录音和原文，原文为空时查找同名 TXT。MiMo 会把合成文本发给所配置的服务。只有开启音色克隆时才选择一段录音发送，依次查找分语言录音、`tts.clone_ref` 和 `tts.clone_dir`。请把获授权的 WAV 或 MP3 单独放在指定目录，使用 `zh_`、`jp_`、`en_` 区分语言。系统不会自动把附带的 GPT-SoVITS 录音加入云端请求。

## 离线模型与依赖

Rust 工作区构建和桌宠运行均无需 Python。训练权重需要事先转换。首次准备 Mea VITS 和 GPT-SoVITS ONNX 时用过独立的 PyTorch 导出环境。一次性导出工具在本机 `../.dev/convert_mea_gsv.py`，独立包无需安装该环境。Git 不包含大型模型、原版素材、第三方 DLL 和外部推理程序。单独克隆源码后需要另外准备这些资源。`scripts/stage-native.ps1` 列出了本机缓存到程序目录的复制关系，缺失的可选模型不会在启动时自动下载。

- `models/mea-vits` 来自原版 `G_latest.pth`，包含 ONNX、音素表和中文词典。保留单说话人，中文多音字和混合语言仍需试听。旧 `vits`、`vits_subprocess` 配置会迁移为 `vits_onnx`。
- `sherpa-onnx` 使用 [sherpa-onnx v2.0.1](https://github.com/k2-fsa/sherpa-onnx/releases/tag/v2.0.1) 的 Windows x64 共享库。输入使用中英 Zipformer、Silero VAD 和 WenetSpeech 3.3M mobile 唤醒词模型。默认唤醒词为梅尔，需手动打开语音和唤醒两个开关。
- `gpt-sovits` 使用 `tools/meapet-gsv` 编译的 `meapet-gsv.exe`、[Rust 推理库](https://github.com/bailu-dev/gpt-sovits-onnx-rs/tree/124b4d3eed74f5a0c927790acfb3235039324d0d) 和 ONNX Runtime。推理用的四张图来自原版 `mea_pro-e50.ckpt` 和 `mea_pro_e24_s13704.pth`。通用前端和特征提取模型来自 [V2Pro-mobile](https://huggingface.co/mikv39/gpt-sovits-onnx-custom/tree/main/V2Pro-mobile)，日语使用 [NAIST-JDic](https://github.com/jpreprocess/jpreprocess/releases/tag/v0.15.0)。中日参考音频取自原版 `GPT-Sovits` 下的 normal、soft 和 clam 三组。手动指定参考音频时优先用自定义配置。内置中文语音的工作进程空闲 30 秒后释放，首次加载和长句重试可能较慢。对外分发前须核对模型、音频和素材的许可。
- 默认构建不启用 Cubism，打包脚本不复制角色资源。只有自行提供 SDK 的开发者才可显式编译可选的 `meapet-desktop/live2d` 功能。普通发行包不需要 SDK，也不从旧配置、工作目录或命令行读取形象。
- 点击反馈默认只用本地素材。另两路需要在向导勾选启用与同意并设置权重。古诗词可用一言和维基文库，检索改写使用 Tavily 和直连模型。网络取文有 8 秒预算，失败时回退，检索改写不带聊天记录。

## 验证插件独立更新

1. 在「诊断与控制 → 插件管理」选择「安装插件」，打开 [greeting-1.json](../examples/plugins/greeting-1.json)。默认保留原声与对应字幕。勾选「插件优先」后，点击桌宠上半部会显示「欢迎回来！」。仅匹配到的部位会覆盖录音。
2. 点「从文件更新」选择 [greeting-2.json](../examples/plugins/greeting-2.json)，或把这个文件复制为配置目录下的 `addons/updates/greeting.json`（开发版为 `.dev-data/addons/updates/greeting.json`，首次手动创建目录）。点「检查本地更新」，核对版本和摘要，再点「更新到 1.1.0」。
3. 等待点击冷却结束，再点同一位置会出现「欢迎回来！今天过得怎么样？」。点「回滚到 1.0.0」可恢复。停用、回滚或升级保留优先设置。卸载需要二次确认，卸载后原始文件仍在。

检查只读取已安装插件对应的 `addons/updates/<id>.json`，不会联网、自动安装或运行脚本。缺失和非新版本跳过，异常文件逐项报告。检查后文件发生变化会拒绝本次更新，需要重新检查。命令行可用 `check` 查看候选版本和完整摘要，再执行 `apply-update greeting <SHA256>`。摘要只能确认文件未变，仍需自己确认来源。

也可以用命令行完成同一流程。以下路径以 Rust 仓库为起点。

```powershell
.\scripts\dev.ps1 plugins install examples/plugins/greeting-1.json
.\scripts\dev.ps1 plugins prefer greeting
.\scripts\dev.ps1 plugins update greeting examples/plugins/greeting-2.json
.\scripts\dev.ps1 plugins fallback greeting
.\scripts\dev.ps1 plugins list
.\scripts\dev.ps1 plugins rollback greeting
.\scripts\dev.ps1 plugins disable greeting
.\scripts\dev.ps1 plugins enable greeting
.\scripts\dev.ps1 plugins remove greeting
```

命令行的 install 和 update 也接受 HTTPS 地址，最后一个参数必须是从可信渠道取得的 SHA-256。哈希只验证字节一致性。当前没有发布者签名、自动发现新版本或后台自动安装。主程序更新检查独立读取 Rust 仓库的 Release 元数据，不会覆盖插件、配置或记忆库。

### 逐个在线更新

选中已安装插件的「在线更新」，粘贴该插件新版 JSON 的 HTTPS 直链和从可信渠道取得的 64 位 SHA-256，点击「校验并更新」。只下载该文件，20 秒超时，最大 64 KiB。ID、类型、版本、内容和摘要校验通过后，事务才会替换当前插件。失败时保留旧版。插件更新不会下载模型权重、执行脚本、修改服务地址或写入账号信息。没有后台轮询或自动安装。

### 运行配置与奖励 API 2

顶层为 `api`、`id`、`version` 和 `profile`。每个文件只配置一种类型，ID 和版本规则同下。以下示例可以直接导入开发版。

| 示例 | 生效范围 |
| --- | --- |
| [语音](../examples/plugins/voice.json) | 选择本地 `gpt_sovits`、`vits_onnx` 或 `sherpa_onnx`。GPT 与 Sherpa 可填 `speed`（0.5–2），Sherpa 可填 `speaker`。可选 `pack` 指向配置目录下 `voice_packs/<名称>`，目录缺失时沿用原配置。仍需开启 TTS 并备齐本地资源。 |
| [直连模型](../examples/plugins/model.json) | 下一轮使用指定模型名。先确认当前直连服务已有这个模型。保留供应商、端点和密钥，Agent 模式不受影响。 |
| [形象](../examples/plugins/sprite.json) | 自动使用配置目录的 `addons/appearances/my-avatar/sprite.png` 或 `sprite.webp`。缺失、损坏、停用时显示灰块。 |
| [可选模型配置](../examples/plugins/live2d.json) | 仅自行启用 Cubism 的构建可解析同目录的 `model.model3.json`。普通包回退到同目录静态资源或灰块。 |
| [好感度 1.0](../examples/plugins/growth-1.json) → [1.1](../examples/plugins/growth-2.json) | API 2 的 `profile.growth` 只配置 `chat` 和 `pet`，整数 0–10。示例升级时聊天由 3 调到 4，摸头由 1 调到 2。历史包的 `care` 只作兼容读取。宿主管理上限、防连点和已有分数。 |

语音、直连模型、形象和养成四类各自互斥。新安装形象会自动启用并替换上一形象，其他三类在已有已启用配置时保持新配置停用。升级与回滚保留这些配置的启停状态。通过面板切换语音时，进行中的对话沿用已有语音实例。外部命令行修改后重启桌宠。API 3 连接器可并存，每个版本独立审核。

### 互动规则 API 1

- 每个文件最多 64 KiB。顶层只接受 `api`、`id`、`version`、`reactions`。不执行脚本或动态库。
- `id` 为 1 到 64 个小写 ASCII 字母、数字、短横线或下划线。版本使用 SemVer，不接受构建元数据。更新要求 ID 一致且版本严格升高。
- `reactions` 可含 1 到 128 条规则。每条指定 `zone`（upper、lower_left 或 lower_right）、`text`（最多 160 个字符）和 `mood`（最多 32 个小写字母或下划线）。同一部位的规则按插件 ID 和文件内顺序排列，使用点击序号轮换。
- 插件保存在配置目录的 `addons/plugins.db`。安装、升级和回滚使用 SQLite 事务。升级保留启停状态和一个可回滚版本。回滚后历史槽清空。卸载会移除该插件的当前及历史版本。数据库不可用时保留内置互动。

## 语音包

```powershell
.\scripts\dev.ps1 plugins onnx
.\scripts\dev.ps1 plugins vits <本地压缩包或HTTPS地址> <可信SHA256>
```

ONNX 使用 Python 原版固定的 AISHELL-3 包和 SHA-256，也可用 `onnx 文件路径` 离线安装。VITS 安装包的 ZIP 根目录须包含非空的 `model.onnx`、`tokens.txt`、`lexicon.txt`。可选文件为 `speakers.txt`、`README.md`、`LICENSE`。安装器拒绝其他文件。校验完成后按哈希在 addons 下并排安装，命令输出模型目录。将对应目录填入控制面板的 ONNX 或 Mea VITS 设置。

## 尚需验收

本地语音合成和识别可使用离线样本测试。实际听感、麦克风及唤醒效果，原版 GPT 微调音色和中日文读音，外部账号和线上服务，Linux 桌面及发布更新流程均须单独验收。上述验收可与插件开发并行。旧交接文档中的 Python 语音子进程说明仅代表上游历史版本。

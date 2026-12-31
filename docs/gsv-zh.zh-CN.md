# 中文 GPT-SoVITS 本地合成与回听

选择 `gpt_sovits` 和中文时，桌宠将合成请求经标准输入交给 `meapet-gsv.exe`，不在命令行传入聊天内容。回听只读取刚合成的音频，不会打开麦克风、上传录音或调用 Python。日语、英语不走中文校验。默认中文引擎仍为 Mea VITS。

## 如何判断一句话读完整了

1. 聊天先等当前回复段的口播字段确认。屏幕上的动作说明和口播可以不同。启用分句时，每句只提交一次，上一句播完才继续。取消会中止当前推理并丢弃未播的句子。一个回复段只生成一个最终气泡。
2. 整段合成保留短句上下文、标点和原文重复。较长段落按句号、逗号等边界分段，每段约 36 个汉字或数字，尽量保留完整的单词、日期和小数。先用原版微调权重和种子 0 合成。整段重试失败时，若中间有合适的停顿，最多再拆一次，两部分都要通过。
3. 只在识别器输入末尾补 600 毫秒静音。SenseVoice 回听后，展开百分比、数字，按普通话音节和英文词对齐。少读一次“快看”、多读一次“欢迎回来”、把“脚下”读成“脚上”都会被拒绝。只有句末的“啦”可以转写成“了”。音节相同的候选按汉字差异排序，优先保留更接近原文的一条。两三个音节的非重复短语优先选未补静音时也能完整识别的录音。未补静音的结果不能推翻纯中文的拒绝判定。
4. 内置音色先用原版 GPT 解码器，最多试三个种子。仍无法确认完整或有多处同音差异时，再试备用语义解码器，纯中文最多四次，中英混读最多六次。混读时补充检查不带静音的原始音频。允许字母间有空格和有限的英文元音拼写差异。不会把任意汉字当作英文词。混读重试可增加停顿、分隔大写缩写，所有词仍须保留。两条路径都用原版 Mea 的参考编码器与 SoVITS 声码器。自选参考录音或自选模型只用自己的解码器，最多五次。
5. 内置语音的单字、独立笑声和部分短混合语句可另用带后续短语的候选。必须检出停顿，核对原文、后续短语和整段，在返回前切除后半段。识别器漏记笑声时额外检查起始脉冲、气声和持续发声。对“嗯嗯”这类连续语气词，先按原文合成。重试时在两个词之间加标点。中间如有至少 480 毫秒的静音，可依次保留其中的 360、480、240 毫秒，再逐个检查有无缺字。两端的声音不裁剪，也不复制任何音节。
6. 相邻普通中文片段拼接后，在总时长不超过 24 秒时再连起来回听。需要修正时只重试有疑问的一段，跳过用过的候选，并复查已确定的相邻片段。混读和特殊笑声保留各自的分段检查。任何必需的检查失败都不交付半段 WAV。超时包括等待前一条合成所花的时间。
7. 同一模型、语言、识别器和采样设置的内置中文语音可以复用工作进程，空闲 30 秒释放。切换情绪时成对更新两条路径的参考音频。仅在工作进程支持切换时启用。自选录音逐次加载。第一次加载和长句重试可能较慢，启用备用图时可能占用数 GiB 内存。

自动回听无法保证声调、同音词、轻声、笑声数量或英语发音完全正确。识别器也可能拒绝正确录音。重试失败时保留文字回复，检查程序日志及测试 WAV。缺少音频会判为失败。

## 资源与复现

原版语音图摘要见 [mea-v2pro.json](mea-v2pro.json)。附加的七个文件合计约 380 MB，位于 `models/gsv-zh`，SHA-256 见 [gsv-zh.json](gsv-zh.json)。第三方模型、SDK、角色和录音需另行取得并核对使用范围。

| 文件 | 取得方式 |
| --- | --- |
| `model.int8.onnx`、`tokens.txt`、`README.md` | 解包 [sherpa-onnx SenseVoice Small Yue int8](https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2025-09-09.tar.bz2)。[模型说明](https://huggingface.co/ASLP-lab/WSYue-ASR/tree/main/sensevoice_small_yue) |
| `t2s_fs_decoder.onnx`、`t2s_s_decoder.onnx` | [V2Pro-mobile](https://huggingface.co/mikv39/gpt-sovits-onnx-custom/tree/main/V2Pro-mobile) 中的通用首步及后续步语义解码图，单独存放，不覆盖 `models/gpt-sovits` 中的微调图 |
| `zh_clear.wav`、`zh_clear.txt` | 用原版 `jp_normal.wav`、同名原文和 Mea 微调权重合成“好啦，我知道了，你也要好好照顾自己。”。参数为 Top K 5、Top P 1、温度 1、重复惩罚 1.35、种子 0。保留前 3.98 秒，单声道 32 kHz、16 位 PCM。用于内置普通情绪的首选参考，备用解码保留原版 `zh_normal.wav` |

本机使用的识别模型压缩包 SHA-256 为 `7305F7905BFCF77FA0B39388A313F3DA35C68D971661A65475B56FB2162C8E63`。在本地工具链、原始素材、导出的 Mea 图、V2Pro-mobile 和解包的识别模型都备好后，用 PowerShell 7 运行下列命令。路径约定见[开发说明](development.zh-CN.md)。准备脚本不会覆盖已有目录，已经有通过检查的 `../.dev/gsv-zh` 时跳过这一步。

```powershell
.\scripts\dev.ps1 build-gsv -Profile release
.\scripts\prepare-gsv-zh.ps1 -RecognizerDir ..\.dev\sensevoice -VerifiedPrompt ..\MeaPet-Release\models\gsv-zh\zh_clear.wav
.\scripts\dev.ps1 build -Profile release
.\scripts\test-gsv-zh.ps1 -BinDir .\target\release
.\scripts\test-gsv-zh.ps1 -BinDir .\target\release -LegacyDefaults
```

请保留原始参考音频。原版声码器含 `RandomNormalLike`，固定文字解码种子不能保证每次合成的 PCM 逐字节一致。可用 `-VerifiedPrompt` 指向已验收的 3.98 秒 WAV，例如从已有独立包恢复。若保存了生成该 WAV 的完整原始录音，也可改用 `-ReferenceTake` 指向该录音。此次截取用的 FFmpeg 包含 `Lavf63.16.100` 的编码器标记。重新编码也可能改变文件摘要。脚本会在创建目标目录前校验全部输入，复制后再校验一次。

回归脚本通过桌面后端生成 18 条 WAV，再打开文件做整段回听和比较。`-LegacyDefaults` 只读取相邻原版仓库 `config.example.json` 的参考目录和三项采样设置。两个步骤使用同一份识别模型，无法替代独立试听。

- `sentences.json` 和逐条编号的 WAV 可用于复听原文、情绪与真实输出。
- `transcripts.jsonl` 中 `text` 为补充结尾静音后的转写，`raw_text` 为相同 WAV 未补静音的转写。两者不同会单独列出，主比较保留完整字序和重复次数。测试工具对流式 Zipformer 不附加这段静音。
- `worker.jsonl` 记录加载时间、合成时间、分段数、尝试次数、拼接重试、备用段数和情绪切换。检查脚本会核对回执序号及切换标记。纯工作区测试不会自动执行这批录音。

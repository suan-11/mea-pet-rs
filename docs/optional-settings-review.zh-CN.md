# 可选功能与设置保存检查

2026-12-29。以下区分现行 Win32 版和保留的网页对照版。这里只记录有明确触发条件的问题及验证结果。

## 已验证的行为

- **OneBot 没开通道可以静默空闲。** `crates/meapet-onebot/src/validation.rs` 的 `validate_onebot_config` 在总开关关掉或无通信通道时返回空问题列表。测试 `master_switch_without_channels_is_idle` 通过。真正启用通道后仍检查实际地址、端口、凭据和可访问范围。
- **未启用的输入项不阻断其他修改。** `apps/meapet-native-panel/src/settings.rs` 的 `merge` 只解析生效且被修改的字段。测试 `disabled_values_and_idle_onebot_do_not_block_other_settings` 同时留下无效的语音速度、空的反向连接端口并修改帧率，保存成功。开启反向连接后空端口才产生错误。
- **离线与未启用分开。** 原生诊断页使用 `doctor.rs` 中的状态摘要。配置齐全只说明已配置，不代表已发过消息。向量服务默认可选，不属于五类用途。基础文字操作可以直接在本机处理。已通过隔离窗口测试，模型失败时保留文字和图片。

## 仍需留意的两处宿主行为

| 触发条件 | 用户受到的影响 | 位置和建议 |
| --- | --- | --- |
| 旧模型池有无效地址、悬空模型标识或重复排序，保存外观等其他设置 | 可能阻塞保存。单纯离线不会触发此校验 | `crates/meapet-core/src/lib.rs` 的 `reload_config` 调用 `crates/meapet-config/src/router.rs` 的 `RouterConfig::validate`。后续可区分未变的历史问题和本次修改，继续禁止实际使用无效模型。 |
| 正在回复时修改设置，或后续写盘失败 | 可能中断本轮回复。该风险来自执行顺序，未在用户档测试 | `reload_config` 在 `save` 前调用 `cancel_current_turn`。后续可让无关设置热更新，并在写盘成功后再重建受影响的后端。涉及撤权与目标变更时仍须阻止旧请求继续发送。 |

这两处属于源码审阅结论，未擅自变更授权或重载顺序。

## 旧版对照

`apps/meapet-panel/ui/app.js` 保存向导在约 2814 行无条件遍历语音模型参数，在约 2875 行比较 OneBot 前向重连上下限。若留下无效值，网页可能阻断无关保存。这些逻辑不在原生客户端的执行路径。已按要求停止对旧网页界面追加改造。

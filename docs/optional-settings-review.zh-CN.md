# 可选功能与设置保存检查

2026-12-29。以下区分现行 Win32 版和保留的网页对照版。这里只记录有明确触发条件的问题及验证结果。

## 已验证的行为

- **OneBot 没开通道可以静默空闲。** `crates/meapet-onebot/src/validation.rs` 的 `validate_onebot_config` 在总开关关掉或无通信通道时返回空问题列表。测试 `master_switch_without_channels_is_idle` 通过。真正启用通道后仍检查实际地址、端口、凭据和可访问范围。
- **未启用的输入项不阻断其他修改。** `apps/meapet-native-panel/src/settings.rs` 的 `merge` 只解析生效且被修改的字段。测试 `disabled_values_and_idle_onebot_do_not_block_other_settings` 同时留下无效的语音速度、空的反向连接端口并修改帧率，保存成功。开启反向连接后空端口才产生错误。
- **离线与未启用分开。** 原生诊断页使用 `doctor.rs` 中的状态摘要。配置齐全只说明已配置，不代表已发过消息。向量服务默认可选，不属于五类用途。基础文字操作可以直接在本机处理。已通过隔离窗口测试，模型失败时保留文字和图片。

## 两处宿主行为的修复记录（2026-12-31）

| 触发条件 | 原风险 | 修复情况与回归验证 |
| --- | --- | --- |
| 旧模型池含已保存的 `sealed_key`、无 `provider_id` 虚拟提供商及无效地址 / 悬空排序，保存外观或音量等其他设置 | `restore_redacted_secrets` 还原密钥后与 `redacted_for_panel()` 不相等，可能误触发 `RouterConfig::validate` 阻塞无关保存 | **已修复**：`crates/meapet-core/src/lib.rs` 的 `reload_config` 改为同时比对已还原密钥的面板基线，未改动模型池时跳过校验；主动修改模型池仍严格校验。由 `stale_model_pool_with_sealed_key_and_virtual_provider_does_not_block_unrelated_save` 覆盖。 |
| 正在回复时修改无关设置，或写盘失败 | 原先在 `save` 前无条件调用 `cancel_current_turn`，且 `rebuild_other_backends` 无条件重建全部后端，会误中断当前回复 | **已修复**：`reload_config` 改为先落盘、写盘失败直接返回不中断当前回合；仅在涉及回复/模型/权限/出站目标的段变化时取消当前回合，且 `rebuild_other_backends` 改为按变更子系统增量重建。由 `reload_preserves_active_turn_on_unrelated_or_failed_save_and_cancels_on_llm_change` 覆盖。 |

## 旧版对照

原 `apps/meapet-panel`、`design/`、`design-v2/` 已归档至 `archive/` 目录，不再纳入默认 Cargo Workspace 构建。

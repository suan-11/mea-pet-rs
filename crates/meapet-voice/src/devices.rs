//! The recorder and wake-word listener must use the same explicit input.
//! Listing a device never opens a capture stream.

use cpal::traits::{DeviceTrait, HostTrait};
use meapet_config::VoiceInputConfig;

fn named_inputs() -> Result<Vec<(String, cpal::Device)>, String> {
    Ok(cpal::default_host()
        .input_devices()
        .map_err(|e| format!("无法枚举麦克风设备: {e}"))?
        .filter_map(|d| {
            let name = d.name().ok()?.trim().to_string();
            (!name.is_empty()).then_some((name, d))
        })
        .collect())
}

pub fn input_device_names() -> Result<Vec<String>, String> {
    Ok(named_inputs()?.into_iter().map(|(name, _)| name).collect())
}

fn choose<T>(needle: &str, devices: Vec<(String, T)>) -> Result<T, String> {
    let needle = needle.trim().to_ascii_lowercase();
    let mut choices: Vec<_> = devices
        .into_iter()
        .filter(|(s, _)| s.to_ascii_lowercase().contains(&needle))
        .collect();
    // Preserve existing partial names only if unambiguous. Do not substitute
    // another microphone if a USB headset or a virtual device disappears.
    if choices.iter().any(|(s, _)| s.eq_ignore_ascii_case(&needle)) {
        choices.retain(|(s, _)| s.eq_ignore_ascii_case(&needle));
    }
    match choices.len() {
        0 => Err("找不到指定麦克风，请重新选择输入设备。".into()),
        1 => Ok(choices.pop().unwrap().1),
        _ => Err("多个麦克风名称匹配，请指定唯一的设备名或选择系统默认设备。".into()),
    }
}

pub(crate) fn input_device(cfg: &VoiceInputConfig) -> Result<cpal::Device, String> {
    if !cfg.input_device_name.trim().is_empty() {
        return choose(&cfg.input_device_name, named_inputs()?);
    }
    if let Some(index) = cfg.input_device_index {
        return Err(format!(
            "原版麦克风编号 {index} 不能直接使用，请在语音设置中重新选择。"
        ));
    }
    cpal::default_host()
        .default_input_device()
        .ok_or_else(|| "未检测到可用的麦克风输入设备。".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_prefer_exact_matches_and_never_fall_back_to_another_device() {
        let devices = || {
            vec![
                ("USB Pro".to_string(), 1),
                ("USB".to_string(), 2),
                ("内置麦克风".to_string(), 3),
            ]
        };
        assert_eq!(choose("usb", devices()).unwrap(), 2);
        assert_eq!(choose(" Pro ", devices()).unwrap(), 1);
        assert_eq!(choose("内置", devices()).unwrap(), 3);
        assert!(choose("us", devices()).is_err());
        assert!(choose("gone", devices()).is_err());
        assert!(choose("USB", vec![("USB".into(), 1), ("USB".into(), 2)]).is_err());
    }

    #[test]
    fn legacy_portaudio_index_is_never_used_as_a_cpal_device() {
        let cfg = VoiceInputConfig {
            input_device_index: Some(0),
            ..Default::default()
        };
        assert!(matches!(input_device(&cfg), Err(e) if e.contains("编号 0")));
    }
}

//! The native editor encrypts before IPC. A profile never stores a plaintext
//! provider key and a settings read returns only its random revision.
use crate::providers::Provider;

const KEY_ERROR: &str =
    "无法读取此提供商的 API 密钥。请用保存它的 Windows 账户打开，或在「模型提供商」里更新密钥。";

impl Provider {
    fn binding(&self, revision: &str) -> Vec<u8> {
        format!(
            "MeaPet/provider/v1\0{}\0{}\0{}\0{revision}",
            self.id,
            self.protocol,
            self.api_base.trim_end_matches('/')
        )
        .into_bytes()
    }
    pub fn protect_api_key(&mut self, raw: &str) -> Result<(), &'static str> {
        let key = raw.trim();
        if key.is_empty() || key.len() > 8192 || key.chars().any(char::is_control) {
            return Err("请检查 API 密钥是否完整，不能包含换行。");
        }
        let mut nonce = [0; 16];
        getrandom::getrandom(&mut nonce).map_err(|_| "暂时无法保护 API 密钥，请重试。")?;
        let revision = format!("{:032x}", u128::from_le_bytes(nonce));
        let data = protect(key.as_bytes(), &self.binding(&revision))?;
        self.sealed_key = format!("dpapi1:{revision}:{data}");
        self.key_env.clear();
        self.legacy_model.clear();
        Ok(())
    }
    pub fn open_api_key(&self) -> Result<String, &'static str> {
        let (revision, data) = self
            .sealed_key
            .strip_prefix("dpapi1:")
            .and_then(|s| s.split_once(':'))
            .ok_or(KEY_ERROR)?;
        if !self.key_format_ok() {
            return Err(KEY_ERROR);
        }
        unprotect(data, &self.binding(revision))
    }
    pub(crate) fn key_format_ok(&self) -> bool {
        let valid = |rev: &str| rev.len() == 32 && rev.bytes().all(|c| c.is_ascii_hexdigit());
        if let Some(rev) = self.sealed_key.strip_prefix("saved:") {
            return valid(rev);
        }
        self.sealed_key
            .strip_prefix("dpapi1:")
            .and_then(|s| s.split_once(':'))
            .is_some_and(|(rev, blob)| valid(rev) && (8..=16384).contains(&blob.len()))
    }
    pub(crate) fn mask_key(&mut self) {
        if self.sealed_key.is_empty() || self.sealed_key.starts_with("saved:") {
            return;
        }
        let rev = self
            .sealed_key
            .split(':')
            .nth(1)
            .filter(|r| r.len() == 32 && r.bytes().all(|b| b.is_ascii_hexdigit()))
            .unwrap_or("unavailable");
        self.sealed_key = format!("saved:{rev}");
    }
    pub(crate) fn restore_key(&mut self, old: Option<&Provider>) -> Result<(), &'static str> {
        if self.sealed_key.is_empty() {
            return Ok(());
        }
        if self.sealed_key.starts_with("saved:") {
            let prior = old.ok_or(KEY_ERROR)?;
            if self.protocol != prior.protocol
                || self.api_base.trim_end_matches('/') != prior.api_base.trim_end_matches('/')
            {
                self.sealed_key.clear();
                return Ok(());
            }
            let mut expected = prior.clone();
            expected.mask_key();
            if self.sealed_key != expected.sealed_key {
                return Err("这项 API 密钥已更改，请重新读取提供商。");
            }
            self.sealed_key.clone_from(&prior.sealed_key);
        } else if old.is_none_or(|p| {
            p.sealed_key != self.sealed_key
                || p.api_base != self.api_base
                || p.protocol != self.protocol
        }) {
            // An edited or imported blob must belong to this account, ID and endpoint.
            self.open_api_key()?;
        }
        Ok(())
    }
}

#[cfg(windows)]
fn crypt(input: &[u8], entropy: &[u8], encrypt: bool) -> Result<Vec<u8>, &'static str> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        },
    };
    let blob = |v: &[u8]| CRYPT_INTEGER_BLOB {
        cbData: v.len() as u32,
        pbData: v.as_ptr() as *mut u8,
    };
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    // SAFETY: both input buffers live through the synchronous call. The only
    // allocation from Windows is copied and released with LocalFree below.
    unsafe {
        let ok = if encrypt {
            CryptProtectData(
                &blob(input),
                null(),
                &blob(entropy),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &blob(input),
                null_mut(),
                &blob(entropy),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 || out.pbData.is_null() {
            return Err(if encrypt {
                "Windows 未能保护这项 API 密钥，尚未保存。"
            } else {
                KEY_ERROR
            });
        }
        let result = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        if !encrypt {
            for i in 0..out.cbData as usize {
                std::ptr::write_volatile(out.pbData.add(i), 0);
            }
        }
        LocalFree(out.pbData.cast());
        Ok(result)
    }
}
#[cfg(windows)]
fn protect(key: &[u8], entropy: &[u8]) -> Result<String, &'static str> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    Ok(STANDARD.encode(crypt(key, entropy, true)?))
}
#[cfg(windows)]
fn unprotect(data: &str, entropy: &[u8]) -> Result<String, &'static str> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let blob = STANDARD.decode(data).map_err(|_| KEY_ERROR)?;
    String::from_utf8(crypt(&blob, entropy, false)?).map_err(|_| KEY_ERROR)
}
#[cfg(not(windows))]
fn protect(_: &[u8], _: &[u8]) -> Result<String, &'static str> {
    Err("请使用环境变量配置 API 密钥。")
}
#[cfg(not(windows))]
fn unprotect(_: &str, _: &[u8]) -> Result<String, &'static str> {
    Err(KEY_ERROR)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    #[test]
    fn provider_key_is_masked_bound_and_rotatable() {
        let mut p: Provider = serde_json::from_value(serde_json::json!({
            "id":"a","protocol":"openai_chat","name":"Test","api_base":"https://a.invalid/v1"
        }))
        .unwrap();
        let synthetic = "generated-sample-value-only";
        p.protect_api_key(synthetic).unwrap();
        let disk = serde_json::to_string(&p).unwrap();
        assert!(!disk.contains(synthetic));
        let mut shown: Provider = serde_json::from_str(&disk).unwrap();
        shown.mask_key();
        assert!(shown.sealed_key.starts_with("saved:") && shown.open_api_key().is_err());
        let mut keep = shown.clone();
        keep.restore_key(Some(&p)).unwrap();
        assert!(keep.open_api_key().unwrap() == synthetic);
        let mut moved = p.clone();
        moved.id = "b".to_owned();
        assert!(moved.open_api_key().is_err());
        moved = p.clone();
        moved.api_base = "https://b.invalid/v1".into();
        assert!(moved.open_api_key().is_err());
        let mut new_key = p.clone();
        new_key.protect_api_key("rotated-synthetic").unwrap();
        assert!(shown.restore_key(Some(&new_key)).is_err());
        shown.api_base = moved.api_base;
        shown.restore_key(Some(&p)).unwrap();
        assert!(shown.sealed_key.is_empty());
    }
}

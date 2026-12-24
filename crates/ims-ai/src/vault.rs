//! 模型密钥加密与日志脱敏。
//!
//! 主密钥由部署密钥派生，不落源码、不进配置表；每次写入使用独立随机计数器，
//! 密文与模型主键绑定，避免把一行密文挪到另一个模型下解密。保留 `sk-` 前缀便于管理端识别，
//! 其余内容整体加密。错误与日志中所有疑似密钥片段统一掩码。

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use base64::Engine;
use rand::RngCore;
use regex::Regex;
use sha2::{Digest, Sha256};
use std::sync::OnceLock;

/// 主密钥派生标记，避免与其他模块的密钥派生结果重合。
const DERIVE_LABEL: &str = "ims-ai:model-keys:v1";

/// 派生 32 字节主密钥；调用方传入部署密钥（通常来自环境变量）。
fn master_key(secret: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(DERIVE_LABEL.as_bytes());
    hasher.update(b"\0");
    hasher.update(secret.as_bytes());
    let digest = hasher.finalize();
    let mut key = [0u8; 32];
    key.copy_from_slice(&digest);
    key
}

/// 模型密钥保险箱。
#[derive(Clone)]
pub struct KeyVault {
    key: [u8; 32],
}

/// 模型密钥的加密与解密，密文与模型主键绑定。
impl KeyVault {
    /// 用部署密钥构造保险箱；空密钥在初始化阶段由调用方拒绝。
    pub fn new(secret: &str) -> Self {
        Self { key: master_key(secret) }
    }

    /// 加密模型密钥，返回可直接入库的字节文本。
    pub fn encrypt(&self, id: &str, api_key: &str) -> Result<Vec<u8>, String> {
        let prefix = if api_key.starts_with("sk-") { "sk-" } else { "" };
        let body = &api_key[prefix.len()..];
        let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&self.key));
        let mut nonce = [0u8; 12];
        rand::rngs::OsRng.fill_bytes(&mut nonce);
        let aad = format!("{}:{}", id, prefix);
        let sealed = cipher
            .encrypt(Nonce::from_slice(&nonce), aes_gcm::aead::Payload { msg: body.as_bytes(), aad: aad.as_bytes() })
            .map_err(|_| "无法保存模型密钥，请检查服务配置".to_string())?;
        let mut payload = Vec::with_capacity(nonce.len() + sealed.len());
        payload.extend_from_slice(&nonce);
        payload.extend_from_slice(&sealed);
        Ok(format!("{}v1:{}", prefix, base64::engine::general_purpose::STANDARD.encode(payload)).into_bytes())
    }

    /// 解密模型密钥；密文损坏或主密钥不一致时返回业务语言提示。
    pub fn decrypt(&self, id: &str, encrypted: &[u8]) -> Result<String, String> {
        let stored = std::str::from_utf8(encrypted).map_err(|_| "无法读取模型密钥，请重新填写密钥".to_string())?;
        let prefix = if stored.starts_with("sk-") { "sk-" } else { "" };
        let version = format!("{}v1:", prefix);
        let payload_b64 = stored.strip_prefix(&version).ok_or_else(|| "无法读取模型密钥，请重新填写密钥".to_string())?;
        let payload = base64::engine::general_purpose::STANDARD
            .decode(payload_b64)
            .map_err(|_| "无法读取模型密钥，请重新填写密钥".to_string())?;
        if payload.len() < 29 {
            return Err("无法读取模型密钥，请重新填写密钥".to_string());
        }
        let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&self.key));
        let aad = format!("{}:{}", id, prefix);
        let plain = cipher
            .decrypt(
                Nonce::from_slice(&payload[..12]),
                aes_gcm::aead::Payload { msg: &payload[12..], aad: aad.as_bytes() },
            )
            .map_err(|_| "无法读取模型密钥，请重新填写密钥".to_string())?;
        let body = String::from_utf8(plain).map_err(|_| "无法读取模型密钥，请重新填写密钥".to_string())?;
        Ok(format!("{}{}", prefix, body))
    }
}

// ---- 日志与错误脱敏 ----
/// 对任意文本做保守脱敏，兼顾常见密钥赋值形态与裸令牌。
pub fn redact(text: &str) -> String {
    let mut out = ims_common::util::redact(text);
    /// 裸 `sk-` 令牌片段的正则缓存。
    static SK_PATTERN: OnceLock<Option<Regex>> = OnceLock::new();
    let pattern = SK_PATTERN.get_or_init(|| Regex::new(r"sk-[A-Za-z0-9_\-]{6,}").ok());
    if let Some(pattern) = pattern.as_ref() {
        out = pattern.replace_all(&out, "sk-[已隐藏]").to_string();
    }
    /// 常见密钥赋值形态的正则缓存。
    static TOKEN_PATTERN: OnceLock<Option<Regex>> = OnceLock::new();
    let token = TOKEN_PATTERN.get_or_init(|| Regex::new(r#"(?i)(x-api-key|api[-_]?key|authorization|secret)\s*[:=]\s*([^\s,;}"']{4,})"#).ok());
    match token.as_ref() {
        Some(token) => token.replace_all(&out, "$1=[已隐藏]").to_string(),
        None => out,
    }
}

/// 密钥加解密与日志脱敏的单元测试。
#[cfg(test)]
mod tests {
    use super::*;

    /// 校验密文往返、AAD 绑定模型主键且不泄漏明文。
    #[test]
    fn encrypt_decrypt_roundtrip_and_aad() {
        let vault = KeyVault::new("unit-test-deploy-secret");
        let key = "sk-secretValue1234567890";
        let sealed = vault.encrypt("model-1", key).unwrap();
        let text = String::from_utf8(sealed.clone()).unwrap();
        assert!(text.starts_with("sk-v1:"));
        assert!(!text.contains("secretValue1234567890"));
        assert_eq!(vault.decrypt("model-1", &sealed).unwrap(), key);
        assert!(vault.decrypt("model-2", &sealed).is_err());
    }

    /// 校验非 sk- 前缀令牌同样可加解密且不泄漏明文。
    #[test]
    fn non_sk_token_roundtrip() {
        let vault = KeyVault::new("another-deploy-secret");
        let key = "plainTokenABC987654321";
        let sealed = vault.encrypt("model-1", key).unwrap();
        assert!(String::from_utf8(sealed.clone()).unwrap().starts_with("v1:"));
        assert_eq!(vault.decrypt("model-1", &sealed).unwrap(), key);
        assert!(!String::from_utf8(sealed).unwrap().contains("plainToken"));
    }

    /// 校验日志文本中的多种密钥形态均被掩码。
    #[test]
    fn redacts_keys_in_logs_and_errors() {
        let text = "request failed with sk-abcdef1234567890 x-api-key: realSecretValue Bearer sk-zzzzz999999";
        let clean = redact(text);
        assert!(!clean.contains("abcdef1234567890"));
        assert!(!clean.contains("realSecretValue"));
        assert!(!clean.contains("zzzzz999999"));
    }

    /// 校验主密钥随部署密钥变化。
    #[test]
    fn master_key_depends_on_secret() {
        assert_ne!(master_key("secret-a"), master_key("secret-b"));
    }
}

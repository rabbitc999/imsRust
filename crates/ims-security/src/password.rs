//! 密码单向散列：PBKDF2-HMAC-SHA256 210000 次迭代加每用户随机盐。
//!
//! 存储格式为 `pbkdf2$迭代次数$Base64盐$Base64散列`，迭代次数随记录保存，
//! 登录成功时按需要静默升级旧哈希，不影响用户密码。

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use pbkdf2::pbkdf2_hmac;
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::Sha256;
use subtle::ConstantTimeEq;

/// 当前迭代次数，与 OWASP 对 PBKDF2-SHA256 的推荐值一致。
const ITERATIONS: u32 = 210_000;
/// 派生密钥长度（字节）。
const KEY_LENGTH: usize = 32;
/// 随机盐长度（字节）。
const SALT_BYTES: usize = 16;

/// 密码哈希器。
pub struct PasswordHasher;

/// 密码散列生成、恒定时间校验与旧参数升级判定。
impl PasswordHasher {
    /// 生成密码散列；空密码由调用方校验，散列本身不会因输入为空而失败。
    pub fn hash(raw: &str) -> String {
        let mut salt = [0u8; SALT_BYTES];
        OsRng.fill_bytes(&mut salt);
        let derived = derive(raw, &salt, ITERATIONS);
        format!(
            "pbkdf2${}${}${}",
            ITERATIONS,
            STANDARD.encode(salt),
            STANDARD.encode(derived)
        )
    }

    /// 校验明文密码；格式损坏或盐不合法一律返回 `false`。
    pub fn matches(raw: &str, stored: &str) -> bool {
        let parts: Vec<&str> = stored.split('$').collect();
        if parts.len() != 4 || parts[0] != "pbkdf2" {
            return false;
        }
        let Ok(iterations) = parts[1].parse::<u32>() else {
            return false;
        };
        if iterations == 0 || iterations > 10_000_000 {
            return false;
        }
        let (Ok(salt), Ok(expected)) = (STANDARD.decode(parts[2]), STANDARD.decode(parts[3]))
        else {
            return false;
        };
        let actual = derive(raw, &salt, iterations);
        bool::from(expected.as_slice().ct_eq(actual.as_slice()))
    }

    /// 判断旧哈希是否需要按当前参数升级。
    pub fn needs_upgrade(stored: &str) -> bool {
        let parts: Vec<&str> = stored.split('$').collect();
        if parts.len() != 4 || parts[0] != "pbkdf2" {
            return true;
        }
        parts[1].parse::<u32>().map(|n| n < ITERATIONS).unwrap_or(true)
    }
}

// ---- 派生 ----

/// 执行 PBKDF2-HMAC-SHA256 派生，输出固定 32 字节密钥。
fn derive(password: &str, salt: &[u8], iterations: u32) -> Vec<u8> {
    let mut out = vec![0u8; KEY_LENGTH];
    pbkdf2_hmac::<Sha256>(password.as_bytes(), salt, iterations, &mut out);
    out
}

/// 密码哈希的单元测试。
#[cfg(test)]
mod tests {
    use super::*;

    /// 校验正确密码、错误密码与迭代次数升级判定。
    #[test]
    fn hash_and_verify() {
        let hash = PasswordHasher::hash("123456");
        assert!(PasswordHasher::matches("123456", &hash));
        assert!(!PasswordHasher::matches("654321", &hash));
        assert!(!PasswordHasher::needs_upgrade(&hash));
        assert!(PasswordHasher::needs_upgrade("pbkdf2$1000$AAAA$AAAA"));
    }
}

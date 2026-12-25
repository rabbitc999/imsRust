//! 无状态签名令牌：载荷只放 `uid / ver / exp`，角色与权限每次请求从库重建。

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use hmac::{Hmac, Mac};
use ims_common::ApiError;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::Sha256;

/// 令牌签名使用的 HMAC-SHA256 类型别名。
type HmacSha256 = Hmac<Sha256>;

/// 令牌载荷，管理端兼容旧版 `uid / ver / exp` 三字段；用户侧附加侧别与入口编号。
#[derive(Debug, Clone, Serialize, Deserialize)]
/// 令牌载荷；管理端只含 uid/ver/exp，用户侧额外标记 side 与 portal。
pub struct Claims {
    /// 用户主键，不包含账号与权限信息。
    pub uid: String,
    /// 签发时的令牌失效版本，与库中当前版本比对。
    pub ver: i64,
    /// 过期时间戳（秒），校验时按服务器当前时间判断。
    pub exp: i64,
    /// 侧别标记，用户侧为 `portal`，管理端省略以兼容旧版载荷。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<String>,
    /// 用户侧入口编号，取 `teacher` 或 `student`，管理端省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub portal: Option<String>,
}

/// 令牌签发与校验服务。
pub struct TokenService {
    secret: Vec<u8>,
    ttl_seconds: i64,
}

/// 无状态令牌的签发、侧别判定与签名校验。
impl TokenService {
    /// 以签名密钥和有效小时数构造令牌服务，密钥不得落到日志。
    pub fn new(secret: &str, ttl_hours: i64) -> Self {
        Self {
            secret: secret.as_bytes().to_vec(),
            ttl_seconds: ttl_hours.max(1).saturating_mul(3600),
        }
    }

    /// 签发管理端令牌，格式为 `base64url(payload).base64url(HMAC-SHA256)`，
    /// 载荷保持 `uid / ver / exp` 三字段以兼容现网。
    pub fn issue(&self, uid: &str, version: i64) -> String {
        self.issue_with(uid, version, None, None)
    }

    /// 签发用户侧令牌，明确标记侧别与入口编号，跨端口不可混用。
    pub fn issue_portal(&self, uid: &str, version: i64, portal: &str) -> String {
        self.issue_with(uid, version, Some("portal".to_string()), Some(portal.to_string()))
    }

    /// 组装载荷并签名；签名不可用时记录警告并返回空签名，由校验阶段拒绝。
    fn issue_with(
        &self,
        uid: &str,
        version: i64,
        side: Option<String>,
        portal: Option<String>,
    ) -> String {
        let exp = chrono::Utc::now().timestamp().saturating_add(self.ttl_seconds);
        let mut payload = Map::new();
        payload.insert("uid".into(), Value::String(uid.to_string()));
        payload.insert("ver".into(), Value::from(version));
        payload.insert("exp".into(), Value::from(exp));
        if let Some(side) = side {
            payload.insert("side".into(), Value::String(side));
        }
        if let Some(portal) = portal {
            payload.insert("portal".into(), Value::String(portal));
        }
        let encoded = URL_SAFE_NO_PAD.encode(Value::Object(payload).to_string());
        let signature = match self.sign(&encoded) {
            Ok(signature) => signature,
            Err(_) => {
                tracing::warn!("[ims] 令牌签名不可用，登录凭据可能校验失败");
                Vec::new()
            }
        };
        format!("{}.{}", encoded, URL_SAFE_NO_PAD.encode(signature))
    }

    /// 是否为管理端令牌；缺省侧别按管理端处理，兼容历史令牌。
    pub fn is_admin(claims: &Claims) -> bool {
        claims.side.as_deref().unwrap_or("admin") == "admin"
    }

    /// 是否为指定入口的用户侧令牌。
    pub fn is_portal(claims: &Claims, portal: &str) -> bool {
        claims.side.as_deref() == Some("portal") && claims.portal.as_deref() == Some(portal)
    }

    /// 校验签名与有效期；格式不对、签名不符或过期均返回 401。
    pub fn verify(&self, token: &str) -> Result<Claims, ApiError> {
        let parts: Vec<&str> = token.split('.').collect();
        if parts.len() != 2 {
            return Err(ApiError::unauthorized("登录状态已失效，请重新登录"));
        }
        let signature = URL_SAFE_NO_PAD
            .decode(parts[1])
            .map_err(|_| ApiError::unauthorized("登录状态已失效，请重新登录"))?;
        let expected = self.sign(parts[0])
            .map_err(|_| ApiError::unauthorized("登录状态已失效，请重新登录"))?;
        if !constant_time_eq(&expected, &signature) {
            return Err(ApiError::unauthorized("登录状态已失效，请重新登录"));
        }
        let raw = URL_SAFE_NO_PAD
            .decode(parts[0])
            .map_err(|_| ApiError::unauthorized("登录状态已失效，请重新登录"))?;
        let claims: Claims = serde_json::from_slice(&raw)
            .map_err(|_| ApiError::unauthorized("登录状态已失效，请重新登录"))?;
        if claims.uid.is_empty() || claims.exp < chrono::Utc::now().timestamp() {
            return Err(ApiError::unauthorized("登录状态已失效，请重新登录"));
        }
        Ok(claims)
    }

    /// 计算载荷的 HMAC-SHA256 摘要；密钥为空时返回错误。
    fn sign(&self, payload: &str) -> Result<Vec<u8>, String> {
        let mut mac = HmacSha256::new_from_slice(&self.secret)
            .map_err(|_| "签名密钥不可用".to_string())?;
        mac.update(payload.as_bytes());
        Ok(mac.finalize().into_bytes().to_vec())
    }
}

// ---- 常量时间比较 ----

/// 常量时间字节比较，避免通过响应耗时推测签名内容。
fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

/// 令牌签发与校验的单元测试。
#[cfg(test)]
mod tests {
    use super::*;

    /// 校验正常往返、篡改后缀与非法格式均被拒绝。
    #[test]
    fn roundtrip_and_tamper() {
        let svc = TokenService::new("test-secret-not-for-production", 12);
        let token = svc.issue("0a488ea4-718e-494c-985e-64d8f8b1f318", 3);
        let claims = svc.verify(&token).unwrap();
        assert_eq!(claims.uid, "0a488ea4-718e-494c-985e-64d8f8b1f318");
        assert_eq!(claims.ver, 3);
        assert!(svc.verify(&format!("{}x", token)).is_err());
        assert!(svc.verify("bad.token").is_err());
    }

    /// 校验用户侧令牌保留侧别与入口编号，且不被视为管理端令牌。
    #[test]
    fn portal_token_keeps_side_and_portal() {
        let svc = TokenService::new("test-secret-not-for-production", 12);
        let token = svc.issue_portal("0a488ea4-718e-494c-985e-64d8f8b1f318", 3, "buyer");
        let claims = svc.verify(&token).unwrap();
        assert!(TokenService::is_portal(&claims, "buyer"));
        assert!(!TokenService::is_admin(&claims));
    }
}

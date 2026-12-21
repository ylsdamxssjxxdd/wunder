//! Short-lived signed tickets for browser-native workspace downloads.
//!
//! Large workspace files must be streamed straight to disk by the browser
//! download manager; `Bearer` headers cannot be attached to a navigation or
//! anchor download. The cloud frontend therefore asks an authenticated API for
//! a scoped ticket and hands the resulting URL to the browser. The signing key
//! is process-local, so tickets expire on restart as well as by TTL.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Sha256;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

type HmacSha256 = Hmac<Sha256>;

pub const TOKEN_KIND_FILE: &str = "workspace_download_file";
pub const TOKEN_KIND_ARCHIVE: &str = "workspace_download_archive";
pub const TOKEN_TTL_S: u64 = 2 * 60 * 60;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceDownloadToken {
    pub kind: String,
    pub user_id: String,
    pub workspace_id: String,
    /// Workspace-relative path; empty for an archive of the whole workspace root.
    pub relative_path: String,
    /// Whether the path was supplied as a `/workspaces/<id>/...` public path.
    pub public_path: bool,
    pub exp: u64,
}

fn signing_secret() -> &'static str {
    static SECRET: OnceLock<String> = OnceLock::new();
    SECRET.get_or_init(|| {
        format!(
            "{}{}",
            Uuid::new_v4().simple(),
            Uuid::new_v4().simple()
        )
    })
}

pub fn now_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn sign_json(secret: &str, payload: &Value) -> anyhow::Result<String> {
    let header = json!({ "alg": "HS256", "typ": "JWT" });
    let header_segment = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&header)?);
    let payload_segment = URL_SAFE_NO_PAD.encode(serde_json::to_vec(payload)?);
    let signing_input = format!("{header_segment}.{payload_segment}");
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes())?;
    mac.update(signing_input.as_bytes());
    let signature = mac.finalize().into_bytes();
    Ok(format!(
        "{signing_input}.{}",
        URL_SAFE_NO_PAD.encode(signature)
    ))
}

fn verify_json(secret: &str, token: &str) -> anyhow::Result<Value> {
    let mut parts = token.trim().split('.');
    let Some(header_segment) = parts.next() else {
        return Err(anyhow::anyhow!("invalid token"));
    };
    let Some(payload_segment) = parts.next() else {
        return Err(anyhow::anyhow!("invalid token"));
    };
    let Some(signature_segment) = parts.next() else {
        return Err(anyhow::anyhow!("invalid token"));
    };
    if parts.next().is_some() {
        return Err(anyhow::anyhow!("invalid token"));
    }
    let signing_input = format!("{header_segment}.{payload_segment}");
    let signature = URL_SAFE_NO_PAD.decode(signature_segment)?;
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes())?;
    mac.update(signing_input.as_bytes());
    mac.verify_slice(&signature)
        .map_err(|_| anyhow::anyhow!("invalid token signature"))?;
    let header_bytes = URL_SAFE_NO_PAD.decode(header_segment)?;
    let header: Value = serde_json::from_slice(&header_bytes)?;
    if !header
        .get("alg")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .eq_ignore_ascii_case("HS256")
    {
        return Err(anyhow::anyhow!("unsupported token algorithm"));
    }
    let payload_bytes = URL_SAFE_NO_PAD.decode(payload_segment)?;
    Ok(serde_json::from_slice(&payload_bytes)?)
}

pub fn sign_token(token: &WorkspaceDownloadToken) -> anyhow::Result<String> {
    sign_json(signing_secret(), &serde_json::to_value(token)?)
}

pub fn verify_token(token: &str, expected_kind: &str) -> anyhow::Result<WorkspaceDownloadToken> {
    let payload = verify_json(signing_secret(), token)?;
    let parsed: WorkspaceDownloadToken = serde_json::from_value(payload)?;
    if parsed.kind != expected_kind {
        return Err(anyhow::anyhow!("invalid token kind"));
    }
    if parsed.exp <= now_s() {
        return Err(anyhow::anyhow!("token expired"));
    }
    if parsed.user_id.trim().is_empty() || parsed.workspace_id.trim().is_empty() {
        return Err(anyhow::anyhow!("invalid token payload"));
    }
    if expected_kind == TOKEN_KIND_FILE && parsed.relative_path.trim().is_empty() {
        return Err(anyhow::anyhow!("invalid token payload"));
    }
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::{
        sign_token, verify_token, WorkspaceDownloadToken, TOKEN_KIND_ARCHIVE, TOKEN_KIND_FILE,
    };

    fn sample(kind: &str, exp: u64) -> WorkspaceDownloadToken {
        WorkspaceDownloadToken {
            kind: kind.to_string(),
            user_id: "user".to_string(),
            workspace_id: "user__c__1".to_string(),
            relative_path: "docs/report.pdf".to_string(),
            public_path: false,
            exp,
        }
    }

    #[test]
    fn token_roundtrips_and_rejects_kind_mismatch() {
        let token = sign_token(&sample(TOKEN_KIND_FILE, super::now_s() + 60)).expect("sign");
        let parsed = verify_token(&token, TOKEN_KIND_FILE).expect("verify");
        assert_eq!(parsed.relative_path, "docs/report.pdf");
        assert!(verify_token(&token, TOKEN_KIND_ARCHIVE).is_err());
    }

    #[test]
    fn expired_or_tampered_token_is_rejected() {
        let expired = sign_token(&sample(TOKEN_KIND_FILE, super::now_s().saturating_sub(1)))
            .expect("sign");
        assert!(verify_token(&expired, TOKEN_KIND_FILE).is_err());

        let token = sign_token(&sample(TOKEN_KIND_FILE, super::now_s() + 60)).expect("sign");
        let mut tampered = token.clone();
        tampered.push('x');
        assert!(verify_token(&tampered, TOKEN_KIND_FILE).is_err());
    }
}

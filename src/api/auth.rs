use std::time::{SystemTime, UNIX_EPOCH};

use actix_web::HttpRequest;
use actix_web::HttpResponse;
use actix_web::http::header::{AUTHORIZATION, COOKIE, HeaderMap};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::config::Config;

pub const AUTH_COOKIE_NAME: &str = "localdiff_token";
pub const MEDIA_TOKEN_TTL_SECS: u64 = 15 * 60;

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn configured_token(config: &Config) -> Option<&str> {
    config
        .server
        .auth_token
        .as_deref()
        .filter(|token| !token.is_empty())
}

pub fn auth_enabled(config: &Config) -> bool {
    configured_token(config).is_some()
}

/// Compare two tokens in constant time by hashing both to fixed-size digests first.
pub fn token_matches(expected: &str, presented: &str) -> bool {
    let expected = Sha256::digest(expected.as_bytes());
    let presented = Sha256::digest(presented.as_bytes());
    bool::from(expected.as_slice().ct_eq(presented.as_slice()))
}

pub fn bearer_token(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?.trim();
    let (scheme, token) = value.split_once(char::is_whitespace)?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    (!token.is_empty()).then(|| token.to_string())
}

pub fn cookie_token(headers: &HeaderMap, name: &str) -> Option<String> {
    for value in headers.get_all(COOKIE) {
        let Ok(text) = value.to_str() else {
            continue;
        };
        for pair in text.split(';') {
            let pair = pair.trim();
            if let Some((key, value)) = pair.split_once('=')
                && key.trim() == name
            {
                return Some(percent_decode(value.trim().trim_matches('"')));
            }
        }
    }
    None
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) =
                (hex_nibble(bytes[index + 1]), hex_nibble(bytes[index + 2]))
        {
            out.push((high << 4) | low);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut key_block = [0u8; 64];
    if key.len() > key_block.len() {
        let digest = Sha256::digest(key);
        key_block[..digest.len()].copy_from_slice(&digest);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    let mut ipad = [0x36u8; 64];
    for (slot, byte) in ipad.iter_mut().zip(key_block) {
        *slot ^= byte;
    }
    inner.update(ipad);
    inner.update(data);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    let mut opad = [0x5cu8; 64];
    for (slot, byte) in opad.iter_mut().zip(key_block) {
        *slot ^= byte;
    }
    outer.update(opad);
    outer.update(&inner_digest);
    outer.finalize().into()
}

fn media_signing_payload(job_id: &str, file: &str, expires: u64) -> String {
    format!("{job_id}/{file}:{expires}")
}

pub fn sign_media_token(secret: &str, job_id: &str, file: &str, expires: u64) -> String {
    let signature = hmac_sha256(
        secret.as_bytes(),
        media_signing_payload(job_id, file, expires).as_bytes(),
    );
    format!("{expires}.{}", hex_encode(&signature))
}

pub fn verify_media_token(secret: &str, job_id: &str, file: &str, token: &str, now: u64) -> bool {
    let Some((expires, signature)) = token.split_once('.') else {
        return false;
    };
    let Ok(expires) = expires.parse::<u64>() else {
        return false;
    };
    if now >= expires {
        return false;
    }
    let expected = hmac_sha256(
        secret.as_bytes(),
        media_signing_payload(job_id, file, expires).as_bytes(),
    );
    let Some(presented) = hex_decode(signature) else {
        return false;
    };
    if presented.len() != expected.len() {
        return false;
    }
    bool::from(expected.as_slice().ct_eq(presented.as_slice()))
}

pub fn media_url(job_id: &str, file: &str, auth_token: Option<&str>) -> String {
    let expires = now_unix_secs().saturating_add(MEDIA_TOKEN_TTL_SECS);
    media_url_with_expiry(job_id, file, auth_token, expires)
}

pub fn media_url_with_expiry(
    job_id: &str,
    file: &str,
    auth_token: Option<&str>,
    expires: u64,
) -> String {
    let base = format!("/media/{job_id}/{file}");
    match auth_token.filter(|token| !token.is_empty()) {
        Some(secret) => format!(
            "{base}?token={}",
            sign_media_token(secret, job_id, file, expires)
        ),
        None => base,
    }
}

pub fn is_connect_authorized(config: &Config, req: &HttpRequest) -> bool {
    let Some(expected) = configured_token(config) else {
        return true;
    };
    if let Some(token) = bearer_token(req.headers())
        && token_matches(expected, &token)
    {
        return true;
    }
    if let Some(token) = cookie_token(req.headers(), AUTH_COOKIE_NAME)
        && token_matches(expected, &token)
    {
        return true;
    }
    false
}

pub fn media_authorized(
    config: &Config,
    req: &HttpRequest,
    job_id: &str,
    file: &str,
    signed_token: Option<&str>,
) -> bool {
    let Some(expected) = configured_token(config) else {
        return true;
    };
    if let Some(token) = bearer_token(req.headers())
        && token_matches(expected, &token)
    {
        return true;
    }
    if let Some(token) = cookie_token(req.headers(), AUTH_COOKIE_NAME)
        && token_matches(expected, &token)
    {
        return true;
    }
    if let Some(token) = signed_token
        && verify_media_token(expected, job_id, file, token, now_unix_secs())
    {
        return true;
    }
    false
}

pub fn unauthorized_response() -> HttpResponse {
    HttpResponse::Unauthorized()
        .content_type("application/json")
        .body(r#"{"code":"unauthenticated","message":"authentication required"}"#)
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn hex_decode(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let high = hex_nibble(pair[0])?;
        let low = hex_nibble(pair[1])?;
        out.push((high << 4) | low);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use actix_web::test::TestRequest;

    #[test]
    fn hmac_sha256_matches_rfc4231_case_1() {
        let mac = hmac_sha256(&[0x0b; 20], b"Hi There");
        assert_eq!(
            hex_encode(&mac),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
    }

    #[test]
    fn media_tokens_verify_bind_to_path_and_expire() {
        let token = sign_media_token("secret", "job-1", "output.png", 1_000);
        assert!(verify_media_token(
            "secret",
            "job-1",
            "output.png",
            &token,
            999
        ));
        assert!(!verify_media_token(
            "secret",
            "job-1",
            "output.png",
            &token,
            1_000
        ));
        assert!(!verify_media_token(
            "secret",
            "job-1",
            "other.png",
            &token,
            999
        ));
        assert!(!verify_media_token(
            "other",
            "job-1",
            "output.png",
            &token,
            999
        ));
        assert!(!verify_media_token(
            "secret",
            "job-1",
            "output.png",
            "garbage",
            999
        ));
        let expired = media_url_with_expiry("job-1", "output.png", Some("secret"), 1);
        assert!(expired.starts_with("/media/job-1/output.png?token=1."));
    }

    #[test]
    fn media_url_is_canonical_without_auth() {
        assert_eq!(
            media_url("job-1", "output.png", None),
            "/media/job-1/output.png"
        );
        assert_eq!(
            media_url("job-1", "output.png", Some("")),
            "/media/job-1/output.png"
        );
        let signed = media_url("job-1", "output.png", Some("secret"));
        assert!(signed.starts_with("/media/job-1/output.png?token="));
    }

    #[test]
    fn parses_bearer_and_cookie_credentials() {
        let request = TestRequest::default()
            .insert_header(("authorization", "bEaReR  abc-def "))
            .insert_header(("cookie", "other=1; localdiff_token=a%20b%26c; flag=2"))
            .to_http_request();
        assert_eq!(bearer_token(request.headers()).as_deref(), Some("abc-def"));
        assert_eq!(
            cookie_token(request.headers(), AUTH_COOKIE_NAME).as_deref(),
            Some("a b&c")
        );
        assert_eq!(cookie_token(request.headers(), "missing"), None);
    }

    #[test]
    fn configured_token_is_constant_time_compared() {
        let mut config = Config::default();
        config.server.auth_token = Some("secret".to_string());
        assert!(auth_enabled(&config));
        let ok = TestRequest::default()
            .insert_header(("authorization", "Bearer secret"))
            .to_http_request();
        let cookie = TestRequest::default()
            .insert_header(("cookie", "localdiff_token=secret"))
            .to_http_request();
        let bad = TestRequest::default()
            .insert_header(("authorization", "Bearer nope"))
            .to_http_request();
        assert!(is_connect_authorized(&config, &ok));
        assert!(is_connect_authorized(&config, &cookie));
        assert!(!is_connect_authorized(&config, &bad));
        assert!(!is_connect_authorized(
            &config,
            &TestRequest::default().to_http_request()
        ));

        config.server.auth_token = None;
        assert!(!auth_enabled(&config));
        assert!(is_connect_authorized(
            &config,
            &TestRequest::default().to_http_request()
        ));
    }
}

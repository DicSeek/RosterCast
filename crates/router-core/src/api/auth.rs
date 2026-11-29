use axum::http::{HeaderMap, StatusCode};

use crate::api::errors::GatewayError;
use crate::config::{Protocol, SecretString};

/// Validates inbound local gateway token.
/// - Rejects if both `Authorization: Bearer` and `x-api-key` are present with differing values.
/// - For `Responses`, requires `Authorization: Bearer`.
/// - For `Messages` (or shared endpoints), accepts either `Authorization: Bearer` or `x-api-key`.
pub fn authenticate_request(
    headers: &HeaderMap,
    expected: &SecretString,
    protocol: Protocol,
    allow_x_api_key: bool,
) -> Result<(), GatewayError> {
    let bearer = match headers.get(axum::http::header::AUTHORIZATION) {
        Some(val) => {
            let s = val.to_str().map_err(|_| {
                GatewayError::new(
                    protocol,
                    StatusCode::UNAUTHORIZED,
                    "unauthorized",
                    "invalid Authorization header encoding",
                )
            })?;
            // RFC 7235: the auth scheme is case-insensitive ("Bearer", "bearer", "BEARER", ...).
            let token = if s.len() >= 7 && s[..7].eq_ignore_ascii_case("bearer ") {
                &s[7..]
            } else {
                return Err(GatewayError::new(
                    protocol,
                    StatusCode::UNAUTHORIZED,
                    "unauthorized",
                    "Authorization header must use Bearer scheme",
                ));
            };
            Some(token.trim())
        }
        None => None,
    };

    let x_api_key = match headers.get("x-api-key") {
        Some(val) => {
            let s = val.to_str().map_err(|_| {
                GatewayError::new(
                    protocol,
                    StatusCode::UNAUTHORIZED,
                    "unauthorized",
                    "invalid x-api-key header encoding",
                )
            })?;
            Some(s.trim())
        }
        None => None,
    };

    if let (Some(b), Some(x)) = (bearer, x_api_key) {
        if !ct_eq(b.as_bytes(), x.as_bytes()) {
            tracing::warn!(
                protocol = ?protocol,
                code = "conflicting_auth_headers",
                "rejected request due to conflicting Authorization and x-api-key headers"
            );
            return Err(GatewayError::new(
                protocol,
                StatusCode::UNAUTHORIZED,
                "conflicting_auth_headers",
                "conflicting Authorization and x-api-key credentials",
            ));
        }
    }

    let candidate = if allow_x_api_key {
        bearer.or(x_api_key)
    } else {
        bearer
    };

    match candidate {
        Some(tok) if !tok.is_empty() && ct_eq(tok.as_bytes(), expected.expose().as_bytes()) => {
            Ok(())
        }
        _ => {
            tracing::warn!(
                protocol = ?protocol,
                has_bearer = bearer.is_some(),
                has_x_api_key = x_api_key.is_some(),
                allow_x_api_key,
                "rejected request with 401 unauthorized: missing or invalid local gateway token"
            );
            Err(GatewayError::new(
                protocol,
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "missing or invalid local gateway token",
            ))
        }
    }
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

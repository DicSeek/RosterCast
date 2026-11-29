use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

use crate::config::Protocol;
use crate::routing::{RouteError, RouteErrorKind};

#[derive(Debug, Clone)]
pub struct GatewayError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
    pub protocol: Protocol,
    /// Upstream backoff advice (429 `Retry-After`), forwarded verbatim when the
    /// value is a valid header. Only this field is passed through; no other
    /// upstream header is ever mirrored.
    pub retry_after: Option<HeaderValue>,
}

impl GatewayError {
    pub fn new(
        protocol: Protocol,
        status: StatusCode,
        code: &'static str,
        message: impl Into<String>,
    ) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            protocol,
            retry_after: None,
        }
    }

    /// Attaches upstream `Retry-After` advice so the client can back off correctly.
    pub fn with_retry_after(mut self, retry_after: Option<HeaderValue>) -> Self {
        self.retry_after = retry_after;
        self
    }

    /// Re-emits this error in another protocol's envelope, keeping status, code,
    /// message and the `Retry-After` advice.
    pub fn rewrap(&self, protocol: Protocol) -> Self {
        Self {
            status: self.status,
            code: self.code,
            message: self.message.clone(),
            protocol,
            retry_after: self.retry_after.clone(),
        }
    }

    pub fn from_route_error(protocol: Protocol, err: RouteError) -> Self {
        let status = match err.kind {
            RouteErrorKind::UnsupportedCapability => StatusCode::BAD_REQUEST,
            RouteErrorKind::ContextLimit => StatusCode::BAD_REQUEST,
            RouteErrorKind::BudgetLimit => StatusCode::PAYMENT_REQUIRED,
            RouteErrorKind::BudgetUnestimable => StatusCode::UNPROCESSABLE_ENTITY,
            RouteErrorKind::StateExpiredOrUnknown => StatusCode::CONFLICT,
            RouteErrorKind::StateConflict => StatusCode::CONFLICT,
            RouteErrorKind::AffinityAliasConflict => StatusCode::BAD_REQUEST,
            RouteErrorKind::ClassifierFailed => StatusCode::BAD_GATEWAY,
            RouteErrorKind::NoQualifiedCandidate | RouteErrorKind::UnsupportedProtocol => {
                StatusCode::SERVICE_UNAVAILABLE
            }
        };
        Self::new(protocol, status, err.kind.code(), err.message)
    }

    fn anthropic_error_type(&self) -> &'static str {
        match self.status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => "authentication_error",
            StatusCode::TOO_MANY_REQUESTS => "rate_limit_error",
            StatusCode::BAD_GATEWAY
            | StatusCode::SERVICE_UNAVAILABLE
            | StatusCode::GATEWAY_TIMEOUT => "overloaded_error",
            _ if self.status.is_client_error() => "invalid_request_error",
            _ => "api_error",
        }
    }

    fn openai_error_type(&self) -> &'static str {
        match self.status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => "authentication_error",
            StatusCode::TOO_MANY_REQUESTS => "rate_limit_error",
            StatusCode::BAD_REQUEST
            | StatusCode::PAYLOAD_TOO_LARGE
            | StatusCode::UNPROCESSABLE_ENTITY
            | StatusCode::CONFLICT
            | StatusCode::PAYMENT_REQUIRED => "invalid_request_error",
            _ => "server_error",
        }
    }
}

impl IntoResponse for GatewayError {
    fn into_response(self) -> Response {
        let body = match self.protocol {
            Protocol::Responses => Json(json!({
                "error": {
                    "message": self.message,
                    "type": self.openai_error_type(),
                    "code": self.code,
                }
            })),
            Protocol::Messages => Json(json!({
                "type": "error",
                "error": {
                    "type": self.anthropic_error_type(),
                    "message": format!("[{}] {}", self.code, self.message),
                }
            })),
        };
        let mut resp = (self.status, body).into_response();
        if let Ok(val) = HeaderValue::from_str(self.code) {
            resp.headers_mut().insert("x-router-error-code", val);
        }
        if let Some(retry_after) = self.retry_after {
            resp.headers_mut()
                .insert(axum::http::header::RETRY_AFTER, retry_after);
        }
        resp
    }
}

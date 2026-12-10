//! HTTP error and JSON response helpers matching the Node server's contract:
//! every failure is `400 { "error": "<message>" }`, unknown API paths are 404.

use axum::body::Body;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

/// An error whose message is shown to the client.
#[derive(Debug)]
pub struct ApiError(pub String);

impl ApiError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(error: anyhow::Error) -> Self {
        Self(error.to_string())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let message = if self.0.is_empty() { "Request failed.".to_string() } else { self.0 };
        json_response(StatusCode::BAD_REQUEST, &json!({ "error": message }))
    }
}

pub type ApiResult<T = Response> = Result<T, ApiError>;

pub fn json_response(status: StatusCode, payload: &Value) -> Response {
    let mut response = Response::new(Body::from(payload.to_string()));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json; charset=utf-8"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

pub fn ok_json(payload: &Value) -> Response {
    json_response(StatusCode::OK, payload)
}

pub fn not_found() -> Response {
    json_response(StatusCode::NOT_FOUND, &json!({ "error": "Not found." }))
}

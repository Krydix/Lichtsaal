//! Direct session service in the app, with an HTTP adapter for standalone gateways.
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use reqwest::Method;
use serde_json::{Value, json};

use crate::jsutil::js_string;

#[derive(Clone)]
pub struct Connector {
    http: reqwest::Client,
    base: String,
    pub embedded: std::sync::Arc<std::sync::OnceLock<ytsession::YtSession>>,
}

impl Connector {
    pub fn new(http: reqwest::Client, base_url: &str) -> Self {
        Self { embedded: Default::default(), http, base: base_url.strip_suffix('/').unwrap_or(base_url).to_string() }
    }

    pub async fn session(&self) -> Result<Value> {
        if let Some(service) = self.embedded.get() {
            return Ok(service.session_info());
        }
        self.get("/api/ytsync/session").await
    }
    pub async fn home(&self, token: &str) -> Result<Value> {
        if let Some(service) = self.embedded.get() {
            return service.home(token).await;
        }
        if token.is_empty() {
            return self.get("/api/ytsync/home").await;
        }
        self.get(&format!("/api/ytsync/home?continuation={}", crate::jsutil::encode_uri_component(token))).await
    }
    pub async fn context(&self, id: &str) -> Result<Value> {
        if let Some(service) = self.embedded.get() {
            return service.watch_context(id).await;
        }
        self.get(&format!("/api/ytsync/watch-context?id={id}")).await
    }
    pub async fn comments(&self, body: &Value) -> Result<Value> {
        if let Some(service) = self.embedded.get() {
            return service.comments(body).await;
        }
        self.post("/api/ytsync/watch-context/continuation", body).await
    }
    pub async fn watch(&self, body: &Value) -> Result<Value> {
        if let Some(service) = self.embedded.get() {
            return service.record_watch(body).await;
        }
        self.post("/api/ytsync/watch", body).await
    }

    pub async fn health(&self) -> bool {
        if self.embedded.get().is_some() {
            return true;
        }
        self.http
            .get(format!("{}/health", self.base))
            .timeout(Duration::from_secs(1))
            .send()
            .await
            .is_ok_and(|response| response.status().is_success())
    }

    /// JSON request; non-2xx responses become errors carrying the
    /// connector's `error` message.
    pub async fn request(&self, method: Method, path: &str, body: Option<&Value>) -> Result<Value> {
        let mut request = self
            .http
            .request(method, format!("{}{path}", self.base))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .timeout(Duration::from_secs(10));
        if let Some(body) = body {
            request = request.body(body.to_string());
        }
        let response = request.send().await.map_err(unreachable)?;
        let status = response.status();
        let payload: Value = response.json().await.unwrap_or_else(|_| json!({}));
        if !status.is_success() {
            match payload.get("error").filter(|error| !error.is_null()) {
                Some(error) => bail!("{}", js_string(error)),
                None => bail!("YouTube account service returned {}.", status.as_u16()),
            }
        }
        Ok(payload)
    }

    pub async fn get(&self, path: &str) -> Result<Value> {
        self.request(Method::GET, path, None).await
    }

    pub async fn post(&self, path: &str, body: &Value) -> Result<Value> {
        self.request(Method::POST, path, Some(body)).await
    }

    /// Disconnect the account. Returns (upstream ok, upstream JSON).
    pub async fn delete_session(&self) -> Result<(bool, Value)> {
        if let Some(service) = self.embedded.get() {
            service.disconnect().await?;
            return Ok((true, json!({"ok":true})));
        }
        let response = self
            .http
            .delete(format!("{}/api/ytsync/session", self.base))
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .map_err(unreachable)?;
        let ok = response.status().is_success();
        let payload = response.json().await.map_err(|_| anyhow!("YouTube account service returned an invalid response."))?;
        Ok((ok, payload))
    }

    /// Hand browser cookies to the connector, which stores them encrypted.
    pub async fn import_session(&self, cookies: &[Value]) -> Result<Value> {
        let body = json!({
            "label": "Local browser session",
            "cookieHeader": serde_json::to_string(cookies).unwrap_or_else(|_| "[]".into()),
        });
        if let Some(service) = self.embedded.get() {
            return service.import(&body).await;
        }
        let response = self
            .http
            .post(format!("{}/api/ytsync/session/import", self.base))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .timeout(Duration::from_secs(20))
            .body(body.to_string())
            .send()
            .await
            .map_err(unreachable)?;
        let status = response.status();
        let payload: Value = response.json().await.unwrap_or_else(|_| json!({}));
        if !status.is_success() {
            match payload.get("error").filter(|error| !error.is_null()) {
                Some(error) => bail!("{}", js_string(error)),
                None => bail!("The YouTube session could not be imported."),
            }
        }
        Ok(payload)
    }
}

fn unreachable(error: reqwest::Error) -> anyhow::Error {
    if error.is_timeout() {
        anyhow!("YouTube account service did not respond in time.")
    } else {
        anyhow!("YouTube account service is unavailable.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::{get, post};

    #[tokio::test]
    async fn requests_and_error_mapping() {
        let router = axum::Router::new()
            .route("/health", get(|| async { "ok" }))
            .route(
                "/api/ytsync/session",
                get(|| async { axum::Json(json!({ "connected": true })) })
                    .delete(|| async { (StatusCode::CONFLICT, axum::Json(json!({ "error": "busy" }))) }),
            )
            .route(
                "/api/ytsync/fails",
                get(|| async { (StatusCode::UNAUTHORIZED, axum::Json(json!({ "error": "Sign in first." }))) }),
            )
            .route("/api/ytsync/plain", get(|| async { (StatusCode::BAD_GATEWAY, "nope") }))
            .route(
                "/api/ytsync/watch",
                post(|headers: HeaderMap, body: String| async move {
                    let content_type = headers.get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                    axum::Json(
                        json!({ "contentType": content_type, "echo": serde_json::from_str::<Value>(&body).unwrap_or(Value::Null) }),
                    )
                }),
            );
        let base = crate::testutil::serve(router).await;
        let connector = Connector::new(reqwest::Client::new(), &format!("{base}/"));
        assert!(connector.health().await);
        assert_eq!(connector.get("/api/ytsync/session").await.unwrap(), json!({ "connected": true }));
        assert_eq!(connector.get("/api/ytsync/fails").await.unwrap_err().to_string(), "Sign in first.");
        assert_eq!(connector.get("/api/ytsync/plain").await.unwrap_err().to_string(), "YouTube account service returned 502.");
        let echoed = connector.post("/api/ytsync/watch", &json!({ "eventType": "start" })).await.unwrap();
        assert_eq!(echoed, json!({ "contentType": "application/json", "echo": { "eventType": "start" } }));
        assert_eq!(connector.delete_session().await.unwrap(), (false, json!({ "error": "busy" })));

        let down = Connector::new(reqwest::Client::new(), "http://127.0.0.1:1");
        assert!(!down.health().await);
        assert_eq!(down.get("/x").await.unwrap_err().to_string(), "YouTube account service is unavailable.");
    }
}

//! Small HTTP/1.1 client whose every byte travels through a [`Net`].

use std::{io::Read, net::SocketAddr, sync::Arc, time::Duration};

use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Method, Request, StatusCode, header};
use http_body_util::{BodyExt, Full, Limited};
use hyper_util::rt::TokioIo;
use tokio_rustls::TlsConnector;
use url::Url;

use crate::{Resolver, SharedNet, TcpConn};

const USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36";

#[derive(Debug)]
pub enum HttpError {
    Url(String),
    Network(std::io::Error),
    Timeout,
    Protocol(String),
    TooLarge,
    Status(StatusCode),
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Url(m) => write!(f, "invalid URL: {m}"),
            Self::Network(e) => write!(f, "network error: {e}"),
            Self::Timeout => write!(f, "request timed out"),
            Self::Protocol(m) => write!(f, "HTTP error: {m}"),
            Self::TooLarge => write!(f, "response is too large"),
            Self::Status(s) => write!(f, "unexpected HTTP status {s}"),
        }
    }
}
impl std::error::Error for HttpError {}
impl From<std::io::Error> for HttpError {
    fn from(e: std::io::Error) -> Self {
        Self::Network(e)
    }
}

pub struct HttpResponse {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Bytes,
    pub url: Url,
}

impl HttpResponse {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    pub fn ok(self) -> Result<Self, HttpError> {
        if self.status.is_success() { Ok(self) } else { Err(HttpError::Status(self.status)) }
    }
}

#[derive(Clone)]
pub struct HttpClient {
    net: SharedNet,
    resolver: Resolver,
    tls: TlsConnector,
    timeout: Duration,
    max_body: usize,
}

impl HttpClient {
    pub fn new(net: SharedNet) -> Self {
        let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        #[allow(deprecated)]
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .expect("ring supports the default TLS versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        Self {
            resolver: Resolver::new(net.clone()),
            net,
            tls: TlsConnector::from(Arc::new(config)),
            timeout: Duration::from_secs(20),
            max_body: 16 << 20,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn with_max_body(mut self, max_body: usize) -> Self {
        self.max_body = max_body;
        self
    }

    pub fn resolver(&self) -> &Resolver {
        &self.resolver
    }

    pub async fn get(&self, url: &str) -> Result<HttpResponse, HttpError> {
        self.request(Method::GET, url, &[], None).await
    }

    /// Sends a request, following up to five redirects. Redirects only ever
    /// leave through the same tunnel-bound network.
    pub async fn request(
        &self,
        method: Method,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<Bytes>,
    ) -> Result<HttpResponse, HttpError> {
        let mut url = Url::parse(url).map_err(|e| HttpError::Url(e.to_string()))?;
        let mut method = method;
        let mut body = body;
        tokio::time::timeout(self.timeout, async {
            for _ in 0..6 {
                let response = self.send_once(&method, &url, headers, body.clone()).await?;
                if response.status.is_redirection()
                    && let Some(location) = response.headers.get(header::LOCATION).and_then(|v| v.to_str().ok())
                {
                    url = url.join(location).map_err(|e| HttpError::Url(e.to_string()))?;
                    if response.status != StatusCode::TEMPORARY_REDIRECT && response.status != StatusCode::PERMANENT_REDIRECT {
                        method = Method::GET;
                        body = None;
                    }
                    continue;
                }
                return Ok(response);
            }
            Err(HttpError::Protocol("too many redirects".into()))
        })
        .await
        .map_err(|_| HttpError::Timeout)?
    }

    async fn connect(&self, url: &Url) -> Result<TcpConn, HttpError> {
        let host = url.host_str().ok_or_else(|| HttpError::Url("missing host".into()))?;
        let tls = match url.scheme() {
            "https" => true,
            "http" => false,
            other => return Err(HttpError::Url(format!("unsupported scheme {other}"))),
        };
        let port = url.port_or_known_default().unwrap_or(if tls { 443 } else { 80 });
        let addrs = self.resolver.resolve(host).await?;
        let mut last = std::io::Error::new(std::io::ErrorKind::NotFound, "host has no address");
        for ip in addrs.into_iter().take(3) {
            match tokio::time::timeout(Duration::from_secs(8), self.net.tcp_connect(SocketAddr::new(ip.into(), port))).await {
                Ok(Ok(stream)) => {
                    if !tls {
                        return Ok(stream);
                    }
                    let name = rustls::pki_types::ServerName::try_from(host.to_string())
                        .map_err(|e| HttpError::Url(e.to_string()))?;
                    return Ok(Box::new(self.tls.connect(name, stream).await?));
                }
                Ok(Err(e)) => last = e,
                Err(_) => last = std::io::Error::new(std::io::ErrorKind::TimedOut, "connect timed out"),
            }
        }
        Err(last.into())
    }

    async fn send_once(
        &self,
        method: &Method,
        url: &Url,
        headers: &[(&str, &str)],
        body: Option<Bytes>,
    ) -> Result<HttpResponse, HttpError> {
        let stream = self.connect(url).await?;
        let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|e| HttpError::Protocol(e.to_string()))?;
        let driver = tokio::spawn(async move {
            let _ = connection.await;
        });
        let host = url.host_str().unwrap_or_default();
        let host_header = match url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_string(),
        };
        let mut path = url.path().to_string();
        if let Some(query) = url.query() {
            path.push('?');
            path.push_str(query);
        }
        let mut builder = Request::builder()
            .method(method.clone())
            .uri(path)
            .header(header::HOST, host_header)
            .header(header::USER_AGENT, USER_AGENT)
            .header(header::ACCEPT, "*/*")
            .header(header::ACCEPT_ENCODING, "gzip")
            .header(header::CONNECTION, "close");
        for (name, value) in headers {
            builder = builder.header(*name, HeaderValue::from_str(value).map_err(|e| HttpError::Protocol(e.to_string()))?);
        }
        let request = builder
            .body(Full::new(body.unwrap_or_default()))
            .map_err(|e| HttpError::Protocol(e.to_string()))?;
        let response = sender.send_request(request).await.map_err(|e| HttpError::Protocol(e.to_string()))?;
        let (parts, incoming) = response.into_parts();
        let collected = Limited::new(incoming, self.max_body).collect().await.map_err(|e| {
            if e.downcast_ref::<http_body_util::LengthLimitError>().is_some() {
                HttpError::TooLarge
            } else {
                HttpError::Protocol(e.to_string())
            }
        })?;
        driver.abort();
        let mut bytes = collected.to_bytes();
        let gzipped = parts
            .headers
            .get(header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("gzip"));
        if gzipped {
            let mut decoded = Vec::new();
            flate2::read::GzDecoder::new(&bytes[..])
                .take(self.max_body as u64 + 1)
                .read_to_end(&mut decoded)
                .map_err(|e| HttpError::Protocol(format!("gzip: {e}")))?;
            if decoded.len() > self.max_body {
                return Err(HttpError::TooLarge);
            }
            bytes = Bytes::from(decoded);
        }
        Ok(HttpResponse { status: parts.status, headers: parts.headers, body: bytes, url: url.clone() })
    }
}

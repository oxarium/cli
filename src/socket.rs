//! WebSockets to the API, for what is more than a question and its answer: `db tunnel` and `exec`. They carry the token
//! and use the TLS settings of every other request.

use std::time::Duration;

use futures_util::{Sink, SinkExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderValue, header};
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{WebSocketStream, client_async_with_config};

use crate::api::Client;
use crate::brand;
use crate::error::{ClientCode, Error, Result};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// TCP, TLS and the upgrade together.
const OPEN_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a goodbye may take.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
/// Largest WebSocket frame and message accepted from the API.
const MAX_MESSAGE: usize = 4 << 20;

pub trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

pub type Ws = WebSocketStream<Box<dyn Io>>;

/// Where and how WebSockets are opened.
pub struct Endpoint {
    /// `ws(s)://host[:port][/prefix]/v1/…`.
    url: String,
    host: String,
    port: u16,
    tls: Option<(tokio_rustls::TlsConnector, rustls::pki_types::ServerName<'static>)>,
    authorization: HeaderValue,
    subprotocol: &'static str,
}

impl Endpoint {
    /// `path` starts with `/v1/`.
    pub fn new(client: &Client, path: &str, subprotocol: &'static str) -> Result<Self> {
        let base = client.base().as_str();
        let (scheme, rest) = base.split_once("://").ok_or_else(|| Error::config("invalid API URL"))?;
        let secure = scheme == "https";
        let authority = rest.split('/').next().unwrap_or(rest);
        let (host, port) = split_authority(authority, if secure { 443 } else { 80 })
            .ok_or_else(|| Error::config(format!("invalid API URL {base:?}")))?;
        let url = format!("{}://{rest}{path}", if secure { "wss" } else { "ws" });
        let tls = if secure {
            let name = rustls::pki_types::ServerName::try_from(host.clone())
                .map_err(|_| Error::config(format!("invalid API host {host:?}")))?;
            Some((tokio_rustls::TlsConnector::from(crate::tls::websocket_client_config()?), name))
        } else {
            None
        };
        Ok(Self { url, host, port, tls, authorization: client.authorization()?.clone(), subprotocol })
    }

    /// TCP, TLS and the upgrade. What the API refuses it with is [`Error::Api`].
    pub async fn open(&self) -> Result<Ws> {
        timeout(OPEN_TIMEOUT, self.upgraded())
            .await
            .unwrap_or_else(|_| Err(Error::client(ClientCode::Timeout, "the API did not answer in time")))
    }

    async fn upgraded(&self) -> Result<Ws> {
        let host = &self.host;
        let tcp = timeout(CONNECT_TIMEOUT, TcpStream::connect((host.as_str(), self.port)))
            .await
            .map_err(|_| Error::client(ClientCode::Timeout, format!("connecting to {host} timed out")))?
            .map_err(|e| Error::client(ClientCode::Network, format!("cannot connect to {host}: {e}")))?;
        let _ = tcp.set_nodelay(true);
        let stream: Box<dyn Io> = match &self.tls {
            Some((connector, name)) => {
                Box::new(connector.connect(name.clone(), tcp).await.map_err(|e| tls_error(&e, host))?)
            }
            None => Box::new(tcp),
        };
        let mut request = self
            .url
            .as_str()
            .into_client_request()
            .map_err(|e| Error::config(format!("invalid WebSocket URL: {e}")))?;
        let headers = request.headers_mut();
        headers.insert(header::AUTHORIZATION, self.authorization.clone());
        headers.insert(header::SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static(self.subprotocol));
        if let Ok(agent) = HeaderValue::from_str(&brand::user_agent()) {
            headers.insert(header::USER_AGENT, agent);
        }
        let config = WebSocketConfig::default().max_frame_size(Some(MAX_MESSAGE)).max_message_size(Some(MAX_MESSAGE));
        let (ws, response) =
            client_async_with_config(request, stream, Some(config)).await.map_err(|e| upgrade_error(e, host))?;
        // tungstenite checks that the API chose a subprotocol we offered; there is only one.
        let chosen = response.headers().get(header::SEC_WEBSOCKET_PROTOCOL).and_then(|v| v.to_str().ok());
        if chosen != Some(self.subprotocol) {
            return Err(Error::invalid_response(format!(
                "the API did not accept the {} subprotocol",
                self.subprotocol
            )));
        }
        Ok(ws)
    }
}

/// Says goodbye, or answers the goodbye of the API (`None`). Nobody waits long for it.
pub async fn close(socket: &mut (impl Sink<Message> + Unpin), frame: Option<CloseFrame>) {
    let goodbye = async {
        if frame.is_some() {
            let _ = socket.send(Message::Close(frame)).await;
        }
        // The answer is ready since the API's goodbye was read, and leaves with this.
        let _ = socket.close().await;
    };
    let _ = timeout(CLOSE_TIMEOUT, goodbye).await;
}

/// `host`, `host:port`, `[v6]` or `[v6]:port` (the API URL was validated).
fn split_authority(authority: &str, default_port: u16) -> Option<(String, u16)> {
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        let port = match after.strip_prefix(':') {
            Some(p) => p.parse().ok()?,
            None if after.is_empty() => default_port,
            None => return None,
        };
        return Some((host.to_owned(), port));
    }
    match authority.rsplit_once(':') {
        Some((host, port)) => Some((host.to_owned(), port.parse().ok()?)),
        None => Some((authority.to_owned(), default_port)),
    }
}

fn tls_error(err: &std::io::Error, host: &str) -> Error {
    let message = match err.get_ref().and_then(|e| e.downcast_ref::<rustls::Error>()) {
        Some(rustls::Error::InvalidCertificate(cert)) => {
            format!("the TLS certificate of {host} was rejected ({cert:?})")
        }
        Some(other) => format!("TLS connection to {host} failed: {other}"),
        None => format!("TLS connection to {host} failed: {err}"),
    };
    Error::client(ClientCode::Network, message)
}

fn upgrade_error(err: WsError, host: &str) -> Error {
    match err {
        WsError::Http(response) => {
            let status = response.status().as_u16();
            let retry_after = response
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse().ok());
            let body = response.body().as_deref().and_then(|b| serde_json::from_slice(b).ok());
            Error::from_response(status, body, retry_after)
        }
        WsError::Protocol(p) => Error::invalid_response(format!("the WebSocket upgrade failed: {p}")),
        WsError::Io(e) => Error::client(ClientCode::Network, format!("the connection to {host} failed: {e}")),
        other => Error::client(ClientCode::Network, format!("the connection to {host} failed: {other}")),
    }
}

#[cfg(test)]
pub mod testing {
    use tokio_tungstenite::tungstenite::protocol::Role;

    use super::*;

    pub async fn socket(io: impl Io + 'static, role: Role) -> Ws {
        WebSocketStream::from_raw_socket(Box::new(io) as Box<dyn Io>, role, None).await
    }

    /// Two ends of a WebSocket that holds next to nothing: this side's and the API's.
    pub async fn sockets() -> (Ws, Ws) {
        let (here, there) = tokio::io::duplex(1024);
        (socket(here, Role::Client).await, socket(there, Role::Server).await)
    }
}

#[cfg(test)]
mod tests {
    use futures_util::StreamExt;

    use super::testing::sockets;
    use super::*;

    #[test]
    fn authorities() {
        assert_eq!(split_authority("api.example.com", 443), Some(("api.example.com".into(), 443)));
        assert_eq!(split_authority("127.0.0.1:8482", 80), Some(("127.0.0.1".into(), 8482)));
        assert_eq!(split_authority("[::1]:8080", 80), Some(("::1".into(), 8080)));
        assert_eq!(split_authority("[::1]", 443), Some(("::1".into(), 443)));
        assert_eq!(split_authority("[::1]x", 443), None);
    }

    #[tokio::test]
    async fn a_goodbye_is_answered() {
        let (mut ws, mut api) = sockets().await;
        let api = async move {
            api.send(Message::Close(None)).await.unwrap();
            // The end of the stream, and no error: the answer has come.
            assert!(matches!(api.next().await, Some(Ok(Message::Close(_)))));
            assert!(api.next().await.is_none());
        };
        let here = async move {
            assert!(matches!(ws.next().await, Some(Ok(Message::Close(None)))));
            close(&mut ws, None).await;
        };
        tokio::join!(api, here);
    }
}

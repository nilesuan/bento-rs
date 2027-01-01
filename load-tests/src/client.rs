//! A connection to the server, for one request at a time.

use std::{net::SocketAddr, time::Duration};

use anyhow::{Context, bail};
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{Method, Request, StatusCode, client::conn::http1};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use tokio::{net::TcpStream, time::timeout};

use crate::operations::request;

/// How long an answer may take: longer than the server gives a request, 30
/// seconds, so that its own word on one that took too long is heard.
const ANSWER_WITHIN: Duration = Duration::from_secs(40);

pub struct Connection {
    sender: http1::SendRequest<Full<Bytes>>,
}

impl Connection {
    pub async fn open(address: SocketAddr) -> anyhow::Result<Self> {
        let stream = TcpStream::connect(address).await?;
        // A request goes out at once, not once more fills its packet.
        stream.set_nodelay(true)?;
        let (sender, connection) = http1::handshake(TokioIo::new(stream)).await?;
        // It ends with the sender, or when the server closes the connection,
        // which the next request on it then says.
        tokio::spawn(connection);
        Ok(Self { sender })
    }

    /// The answer to `request`, read in full.
    pub async fn send(
        &mut self,
        request: Request<Full<Bytes>>,
    ) -> anyhow::Result<(StatusCode, Bytes)> {
        let answer = async {
            self.sender.ready().await?;
            let response = self.sender.send_request(request).await?;
            let status = response.status();
            let body = response.into_body().collect().await?.to_bytes();
            Ok::<_, hyper::Error>((status, body))
        };
        Ok(timeout(ANSWER_WITHIN, answer)
            .await
            .with_context(|| format!("nothing within {} s", ANSWER_WITHIN.as_secs()))??)
    }

    /// The JSON that a request answers, which must succeed.
    pub async fn json(
        &mut self,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<&Value>,
    ) -> anyhow::Result<Value> {
        let what = format!("{method} {}", path.split('?').next().unwrap_or(path));
        let (status, body) = self.send(request(method, path, token, body)).await?;
        if !status.is_success() {
            // A problem says no secret, and a success may: only a problem is
            // ever shown.
            bail!(
                "{what} answered {status}: {}",
                String::from_utf8_lossy(&body)
            );
        }
        serde_json::from_slice(&body).with_context(|| format!("{what} answered no JSON"))
    }
}

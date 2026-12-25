use super::Handler;
use crate::wol::{self, WakeOptions};
use anyhow::{anyhow, bail, Context, Result};
use futures_util::{SinkExt, StreamExt};
use prost::Message;
use serde::Deserialize;
use std::{
    collections::HashMap,
    path::Path,
    time::{Duration, Instant},
};
use tokio_tungstenite::{connect_async, tungstenite::Message as WsMessage};

// Wire field numbers follow the official SDK's pbbp2.proto (proto2).
#[derive(Clone, PartialEq, Message)]
struct Header {
    #[prost(string, required, tag = "1")]
    key: String,
    #[prost(string, required, tag = "2")]
    value: String,
}
#[derive(Clone, PartialEq, Message)]
struct Frame {
    #[prost(uint64, required, tag = "1")]
    seq_id: u64,
    #[prost(uint64, required, tag = "2")]
    log_id: u64,
    #[prost(int32, required, tag = "3")]
    service: i32,
    #[prost(int32, required, tag = "4")]
    method: i32,
    #[prost(message, repeated, tag = "5")]
    headers: Vec<Header>,
    #[prost(string, optional, tag = "6")]
    payload_encoding: Option<String>,
    #[prost(string, optional, tag = "7")]
    payload_type: Option<String>,
    #[prost(bytes = "vec", optional, tag = "8")]
    payload: Option<Vec<u8>>,
    #[prost(string, optional, tag = "9")]
    log_id_new: Option<String>,
}
impl Frame {
    fn header(&self, key: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|h| h.key == key)
            .map(|h| h.value.as_str())
    }
}
#[derive(Clone, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct ClientConfig {
    ping_interval: u64,
    reconnect_interval: u64,
    reconnect_nonce: u64,
    reconnect_count: i64,
}
impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            ping_interval: 120,
            reconnect_interval: 120,
            reconnect_nonce: 30,
            reconnect_count: -1,
        }
    }
}
#[derive(Deserialize)]
struct EndpointResponse {
    code: i64,
    data: Option<Endpoint>,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Endpoint {
    #[serde(rename = "URL")]
    url: String,
    client_config: Option<ClientConfig>,
}

#[derive(Debug)]
struct EndpointRejected(i64);
impl std::fmt::Display for EndpointRejected {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "Feishu endpoint rejected request (code {})",
            self.0
        )
    }
}
impl std::error::Error for EndpointRejected {}

struct PartialMessage {
    updated: Instant,
    chunks: Vec<Option<Vec<u8>>>,
}
#[derive(Default)]
struct Fragments(HashMap<String, PartialMessage>);
impl Fragments {
    fn combine(&mut self, frame: &Frame) -> Result<Option<Vec<u8>>> {
        self.0
            .retain(|_, entry| entry.updated.elapsed() < Duration::from_secs(5));
        let total = frame
            .header("sum")
            .context("Missing fragment count")?
            .parse::<usize>()?;
        let sequence = frame
            .header("seq")
            .context("Missing fragment sequence")?
            .parse::<usize>()?;
        if total == 0 || total > 1024 || sequence >= total {
            bail!("Invalid fragment indices");
        }
        let bytes = frame.payload.clone().unwrap_or_default();
        if bytes.len() > 8 * 1024 * 1024 {
            bail!("Event too large");
        }
        if total == 1 {
            return Ok(Some(bytes));
        }
        let id = frame
            .header("message_id")
            .context("Missing fragment message ID")?;
        if self.0.len() >= 128 && !self.0.contains_key(id) {
            bail!("Too many fragmented events");
        }
        let entry = self
            .0
            .entry(id.to_owned())
            .or_insert_with(|| PartialMessage {
                updated: Instant::now(),
                chunks: vec![None; total],
            });
        if entry.chunks.len() != total {
            bail!("Inconsistent fragment count");
        }
        entry.updated = Instant::now();
        entry.chunks[sequence] = Some(bytes);
        if entry.chunks.iter().flatten().map(Vec::len).sum::<usize>() > 8 * 1024 * 1024 {
            self.0.remove(id);
            bail!("Event too large");
        }
        if !entry.chunks.iter().all(Option::is_some) {
            return Ok(None);
        }
        let entry = self.0.remove(id).unwrap();
        Ok(Some(entry.chunks.into_iter().flatten().flatten().collect()))
    }
}

async fn discover(
    client: &reqwest::Client,
    app_id: &str,
    secret: &str,
    config: &mut ClientConfig,
) -> Result<String> {
    let response = client
        .post("https://open.feishu.cn/callback/ws/endpoint")
        .header("locale", "zh")
        .json(&serde_json::json!({"AppID": app_id, "AppSecret": secret}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)?
        .error_for_status()
        .map_err(reqwest::Error::without_url)?
        .json::<EndpointResponse>()
        .await
        .map_err(reqwest::Error::without_url)?;
    if response.code != 0 {
        return Err(EndpointRejected(response.code).into());
    }
    let endpoint = response.data.context("Missing Feishu endpoint")?;
    if let Some(updated) = endpoint.client_config {
        *config = updated;
    }
    Ok(endpoint.url)
}

async fn session(
    url: &str,
    handler: &mut Handler,
    target: &WakeOptions,
    config: &mut ClientConfig,
    failures: &mut i64,
) -> Result<()> {
    // Never include this URL or a tungstenite error in logs: query parameters contain credentials.
    let parsed = url::Url::parse(url).map_err(|_| anyhow!("Invalid WebSocket endpoint"))?;
    if parsed.scheme() != "wss" {
        bail!("Feishu endpoint must use TLS");
    }
    let service: i32 = parsed
        .query_pairs()
        .find(|(key, _)| key == "service_id")
        .context("Missing service ID")?
        .1
        .parse()
        .context("Invalid service ID")?;
    let (mut socket, _) = tokio::time::timeout(Duration::from_secs(30), connect_async(url))
        .await
        .context("WebSocket connection timeout")?
        .map_err(|_| anyhow!("WebSocket handshake failed"))?;
    log::info!("Connected to Feishu");
    *failures = 0;
    let mut fragments = Fragments::default();
    let mut next_ping = tokio::time::Instant::now();
    let mut last_received = Instant::now();
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(next_ping) => {
                let seconds = config.ping_interval.clamp(1, 3600);
                if last_received.elapsed() > Duration::from_secs(seconds * 2 + 30) { bail!("Feishu heartbeat timed out"); }
                let ping = Frame { service, headers: vec![Header { key: "type".into(), value: "ping".into() }], ..Default::default() };
                write(&mut socket, ping).await?;
                next_ping = tokio::time::Instant::now() + Duration::from_secs(seconds);
            }
            message = socket.next() => {
                let message = message.context("WebSocket closed")?.map_err(|_| anyhow!("WebSocket receive failed"))?;
                last_received = Instant::now();
                match message {
                    WsMessage::Binary(bytes) => {
                        let mut frame = match Frame::decode(bytes) {
                            Ok(frame) => frame,
                            Err(_) => { log::warn!("Ignored malformed Feishu frame"); continue; }
                        };
                        if frame.method == 0 {
                            if frame.header("type") == Some("pong") {
                                if let Some(payload) = frame.payload.as_deref().filter(|p| !p.is_empty()) {
                                    if let Ok(updated) = serde_json::from_slice::<ClientConfig>(payload) {
                                        *config = updated;
                                        next_ping = tokio::time::Instant::now() + Duration::from_secs(config.ping_interval.clamp(1, 3600));
                                    }
                                }
                            }
                            continue;
                        }
                        if frame.method != 1 || frame.header("type") != Some("event") { continue; }
                        let payload = match fragments.combine(&frame) {
                            Ok(Some(payload)) => payload,
                            Ok(None) => continue,
                            Err(_) => { log::warn!("Ignored invalid Feishu fragments"); continue; }
                        };
                        let started = Instant::now();
                        let code = match handler.handle(&payload, || wol::send(target).map(|_| ())) {
                            Ok(()) => 200,
                            Err(_) => { log::error!("Feishu event processing failed; returning retry response"); 500 }
                        };
                        frame.headers.push(Header { key: "biz_rt".into(), value: started.elapsed().as_millis().to_string() });
                        frame.payload = Some(serde_json::to_vec(&serde_json::json!({"code":code}))?);
                        write(&mut socket, frame).await?;
                    }
                    WsMessage::Ping(_) => { socket.flush().await.map_err(|_| anyhow!("WebSocket pong failed"))?; }
                    WsMessage::Close(_) => bail!("Feishu closed the connection"),
                    _ => {}
                }
            }
        }
    }
}

async fn write<S>(socket: &mut S, frame: Frame) -> Result<()>
where
    S: futures_util::Sink<WsMessage> + Unpin,
{
    tokio::time::timeout(
        Duration::from_secs(30),
        socket.send(WsMessage::Binary(frame.encode_to_vec().into())),
    )
    .await
    .context("WebSocket send timeout")?
    .map_err(|_| anyhow!("WebSocket send failed"))
}

pub async fn listen(
    directory: &Path,
    app_id: &str,
    secret: &str,
    target: &WakeOptions,
) -> Result<()> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()?;
    let mut handler = Handler::new(directory);
    let mut config = ClientConfig::default();
    let mut failures = 0i64;
    loop {
        let result = match discover(&client, app_id, secret, &mut config).await {
            Ok(url) => session(&url, &mut handler, target, &mut config, &mut failures).await,
            Err(error) => Err(error),
        };
        // Endpoint errors contain no secret, URL or remote response body.
        if let Err(error) = result {
            if let Some(rejected) = error.downcast_ref::<EndpointRejected>() {
                // Official SDK treats only system-busy and internal errors as retryable.
                if !matches!(rejected.0, 1 | 1000040343) {
                    return Err(error);
                }
            }
            log::warn!("Feishu connection ended: {error}");
        }
        failures += 1;
        if config.reconnect_count >= 0 && failures > config.reconnect_count {
            bail!("Feishu reconnect limit exceeded");
        }
        let jitter = rand::random::<f64>() * config.reconnect_nonce.min(300) as f64;
        let delay = Duration::from_secs(config.reconnect_interval.clamp(1, 3600))
            + Duration::from_secs_f64(jitter);
        log::info!("Reconnecting in {} seconds", delay.as_secs());
        tokio::time::sleep(delay).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fragment(sequence: usize, payload: &[u8]) -> Frame {
        Frame {
            method: 1,
            payload: Some(payload.to_vec()),
            headers: vec![
                Header {
                    key: "message_id".into(),
                    value: "id".into(),
                },
                Header {
                    key: "sum".into(),
                    value: "2".into(),
                },
                Header {
                    key: "seq".into(),
                    value: sequence.to_string(),
                },
            ],
            ..Default::default()
        }
    }
    #[test]
    fn fragments_support_reordering_and_repeats() {
        let mut cache = Fragments::default();
        assert_eq!(cache.combine(&fragment(1, b"world")).unwrap(), None);
        assert_eq!(cache.combine(&fragment(1, b"world")).unwrap(), None);
        assert_eq!(
            cache.combine(&fragment(0, b"hello ")).unwrap(),
            Some(b"hello world".to_vec())
        );
        assert!(cache.0.is_empty());
        assert!(cache.combine(&fragment(2, b"invalid")).is_err());
    }
    #[test]
    fn expired_fragments_are_discarded() {
        let mut cache = Fragments::default();
        cache.combine(&fragment(0, b"old")).unwrap();
        cache.0.get_mut("id").unwrap().updated = Instant::now() - Duration::from_secs(6);
        assert_eq!(cache.combine(&fragment(1, b"new")).unwrap(), None);
    }
    #[test]
    fn ping_matches_official_proto2_wire_format() {
        let frame = Frame {
            service: 1,
            headers: vec![Header {
                key: "type".into(),
                value: "ping".into(),
            }],
            ..Default::default()
        };
        assert_eq!(
            frame.encode_to_vec(),
            b"\x08\x00\x10\x00\x18\x01\x20\x00\x2a\x0c\x0a\x04type\x12\x04ping"
        );
    }
}

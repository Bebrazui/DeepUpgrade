use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::process::Child;
use tokio::sync::{broadcast, mpsc, oneshot, Mutex};
use tokio_tungstenite::tungstenite::Message;

#[derive(Debug, Clone)]
pub struct CdpEvent {
    pub method: String,
    pub params: Value,
    pub session_id: Option<String>,
}

pub struct CdpClient {
    next_id: AtomicU64,
    tx: mpsc::UnboundedSender<String>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>,
    events_tx: broadcast::Sender<CdpEvent>,
    closed: Arc<AtomicBool>,
    reader_handle: tokio::task::JoinHandle<()>,
    writer_handle: tokio::task::JoinHandle<()>,
}

impl CdpClient {
    pub async fn connect(ws_url: &str) -> Result<Arc<Self>, String> {
        let (ws_stream, _) = tokio_tungstenite::connect_async(ws_url)
            .await
            .map_err(|e| format!("CDP WebSocket connect failed: {e}"))?;
        let (mut write, mut read) = ws_stream.split();

        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let (events_tx, _) = broadcast::channel::<CdpEvent>(8192);
        let pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let closed = Arc::new(AtomicBool::new(false));

        let closed_writer = Arc::clone(&closed);
        let writer_handle = tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                if write.send(Message::Text(msg.into())).await.is_err() {
                    break;
                }
            }
            closed_writer.store(true, Ordering::Relaxed);
        });

        let pending_reader = Arc::clone(&pending);
        let events_reader = events_tx.clone();
        let closed_reader = Arc::clone(&closed);
        let reader_handle = tokio::spawn(async move {
            while let Some(item) = read.next().await {
                let Ok(msg) = item else {
                    break;
                };
                let text = match msg {
                    Message::Text(t) => t.to_string(),
                    Message::Close(_) => break,
                    _ => continue,
                };
                let Ok(val) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                if let Some(id) = val.get("id").and_then(|v| v.as_u64()) {
                    if let Some(tx_res) = pending_reader.lock().await.remove(&id) {
                        if let Some(err) = val.get("error") {
                            let msg = err
                                .get("message")
                                .and_then(|m| m.as_str())
                                .unwrap_or("CDP error")
                                .to_string();
                            let _ = tx_res.send(Err(msg));
                        } else {
                            let res = val.get("result").cloned().unwrap_or(Value::Null);
                            let _ = tx_res.send(Ok(res));
                        }
                    }
                    continue;
                }
                if let Some(method) = val.get("method").and_then(|m| m.as_str()) {
                    let event = CdpEvent {
                        method: method.to_string(),
                        params: val.get("params").cloned().unwrap_or(Value::Null),
                        session_id: val
                            .get("sessionId")
                            .and_then(|s| s.as_str())
                            .map(|s| s.to_string()),
                    };
                    let _ = events_reader.send(event);
                }
            }
            closed_reader.store(true, Ordering::Relaxed);
            let mut map = pending_reader.lock().await;
            for (_, sender) in map.drain() {
                let _ = sender.send(Err("CDP connection closed".to_string()));
            }
        });

        Ok(Arc::new(Self {
            next_id: AtomicU64::new(1),
            tx,
            pending,
            events_tx,
            closed,
            reader_handle,
            writer_handle,
        }))
    }

    pub fn subscribe(&self) -> broadcast::Receiver<CdpEvent> {
        self.events_tx.subscribe()
    }

    pub async fn send(
        &self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
    ) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut payload = json!({
            "id": id,
            "method": method,
            "params": params,
        });
        if let Some(sid) = session_id {
            payload["sessionId"] = Value::String(sid.to_string());
        }

        let (res_tx, res_rx) = oneshot::channel();
        self.pending.lock().await.insert(id, res_tx);
        if self.tx.send(payload.to_string()).is_err() {
            self.pending.lock().await.remove(&id);
            return Err("CDP send channel closed".to_string());
        }

        match tokio::time::timeout(Duration::from_secs(30), res_rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(format!("{method}: CDP response channel dropped")),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(format!("{method}: CDP timeout"))
            }
        }
    }

    pub async fn wait_for<F>(
        &self,
        method: &str,
        session_id: Option<&str>,
        timeout: Duration,
        predicate: F,
    ) -> Result<CdpEvent, String>
    where
        F: Fn(&CdpEvent) -> bool,
    {
        let mut rx = self.subscribe();
        let deadline = Instant::now() + timeout;
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(format!("Timeout waiting for {method}"));
            }
            let remain = deadline - now;
            match tokio::time::timeout(remain, rx.recv()).await {
                Ok(Ok(ev)) => {
                    if ev.method == method
                        && session_id.map_or(true, |s| ev.session_id.as_deref() == Some(s))
                        && predicate(&ev)
                    {
                        return Ok(ev);
                    }
                }
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                Ok(Err(broadcast::error::RecvError::Closed)) => {
                    return Err("CDP event stream closed".to_string())
                }
                Err(_) => return Err(format!("Timeout waiting for {method}")),
            }
        }
    }

    pub fn is_alive(&self) -> bool {
        !self.closed.load(Ordering::Relaxed)
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        self.reader_handle.abort();
        self.writer_handle.abort();
    }
}

fn parse_content_length(headers: &str) -> Option<usize> {
    for line in headers.lines().skip(1) {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case("content-length") {
            if let Ok(len) = value.trim().parse::<usize>() {
                return Some(len);
            }
        }
    }
    None
}

pub async fn fetch_json_version(port: u16) -> Result<Value, String> {
    let addr = format!("127.0.0.1:{port}");
    let mut stream = tokio::time::timeout(Duration::from_millis(1200), TcpStream::connect(&addr))
        .await
        .map_err(|_| "connect timeout".to_string())?
        .map_err(|e| format!("connect failed: {e}"))?;

    let req = format!(
        "GET /json/version HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|e| format!("write failed: {e}"))?;

    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    let deadline = Instant::now() + Duration::from_millis(1500);
    let mut header_end = None;
    let mut expected_len = None;

    loop {
        if let Some(hend) = header_end {
            let body_len = buf.len().saturating_sub(hend);
            if let Some(cl) = expected_len {
                if body_len >= cl {
                    break;
                }
            } else if let Ok(v) = serde_json::from_slice::<Value>(&buf[hend..]) {
                return Ok(v);
            }
        }
        let now = Instant::now();
        if now >= deadline {
            return Err("read timeout".to_string());
        }
        let n = tokio::time::timeout(deadline - now, stream.read(&mut chunk))
            .await
            .map_err(|_| "read timeout".to_string())?
            .map_err(|e| format!("read failed: {e}"))?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if header_end.is_none() {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let hend = pos + 4;
                let head_str = String::from_utf8_lossy(&buf[..pos]);
                let status_line = head_str.lines().next().unwrap_or("");
                if !status_line.contains("200") {
                    return Err(format!("CDP HTTP error: {status_line}"));
                }
                expected_len = parse_content_length(&head_str);
                header_end = Some(hend);
            }
        }
    }

    let Some(hend) = header_end else {
        return Err("Invalid HTTP response from CDP".to_string());
    };
    let end = expected_len.map(|cl| (hend + cl).min(buf.len())).unwrap_or(buf.len());
    serde_json::from_slice::<Value>(&buf[hend..end]).map_err(|e| format!("Invalid CDP JSON: {e}"))
}

#[cfg(test)]
mod tests {
    use super::parse_content_length;

    #[test]
    fn parses_http_content_length_case_insensitive() {
        let headers = "HTTP/1.1 200 OK\r\ncontent-length: 234\r\nContent-Type: application/json";
        assert_eq!(parse_content_length(headers), Some(234));
    }
}

pub async fn wait_for_debugger(
    port: u16,
    child: &mut Child,
    timeout: Duration,
) -> Result<Value, String> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!(
                "Браузер завершился до запуска отладчика ({status}). Закройте фоновый Chrome с тем же профилем и попробуйте снова."
            ));
        }
        if let Ok(version) = fetch_json_version(port).await {
            if version.get("webSocketDebuggerUrl").and_then(|v| v.as_str()).is_some() {
                return Ok(version);
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    Err(format!("Таймаут ожидания DevTools на порту {port}."))
}

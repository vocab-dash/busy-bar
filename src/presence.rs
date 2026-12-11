//! Tiny zero-dependency HTTP webhook listener for Home Assistant presence updates.
//!
//! Home Assistant pushes `{"home": true|false}` or `{"state": "home"|"not_home"}` to
//! `POST /presence` (or `POST /presence/home`, `POST /presence/away`), so the companion never
//! needs any Home Assistant credentials or API access.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Result;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

const MAX_REQUEST_BYTES: usize = 4096;

pub fn spawn_presence_server(
    port: u16,
    secret: Option<String>,
    tx: mpsc::Sender<bool>,
) -> Result<()> {
    let addr = SocketAddr::from(([0, 0, 0, 0], port));
    let std_listener = std::net::TcpListener::bind(addr)?;
    std_listener.set_nonblocking(true)?;
    let listener = TcpListener::from_std(std_listener)?;
    let secret = secret.filter(|s| !s.is_empty()).map(Arc::new);
    let is_home = Arc::new(AtomicBool::new(true));
    tracing::info!(%addr, auth = secret.is_some(), "listening for Home Assistant presence webhooks");

    tokio::spawn(async move {
        loop {
            let Ok((stream, peer)) = listener.accept().await else {
                continue;
            };
            let secret = secret.clone();
            let is_home = is_home.clone();
            let tx = tx.clone();
            tokio::spawn(async move {
                if let Err(e) =
                    handle_conn(stream, secret.as_deref().map(String::as_str), &is_home, &tx).await
                {
                    tracing::debug!(%peer, err = %e, "presence webhook connection error");
                }
            });
        }
    });
    Ok(())
}

async fn handle_conn(
    mut stream: TcpStream,
    secret: Option<&str>,
    is_home: &AtomicBool,
    tx: &mpsc::Sender<bool>,
) -> Result<()> {
    let mut buf = vec![0u8; MAX_REQUEST_BYTES];
    let n = tokio::time::timeout(
        Duration::from_secs(5),
        read_http_request(&mut stream, &mut buf),
    )
    .await??;
    let raw = std::str::from_utf8(&buf[..n]).unwrap_or("");
    let (status, body) = process_request(raw, secret, is_home, tx).await;
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(resp.as_bytes()).await?;
    Ok(())
}

async fn read_http_request(stream: &mut TcpStream, buf: &mut [u8]) -> Result<usize> {
    let mut total = 0;
    let mut header_end = None;
    let mut content_len = 0usize;
    while total < buf.len() {
        let n = stream.read(&mut buf[total..]).await?;
        if n == 0 {
            break;
        }
        total += n;
        if header_end.is_none()
            && let Some(pos) = buf[..total].windows(4).position(|w| w == b"\r\n\r\n")
        {
            let end = pos + 4;
            header_end = Some(end);
            if let Ok(head) = std::str::from_utf8(&buf[..pos]) {
                for line in head.lines().skip(1) {
                    if let Some((k, v)) = line.split_once(':')
                        && k.trim().eq_ignore_ascii_case("content-length")
                    {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
            }
        }
        if let Some(end) = header_end
            && total >= end + content_len
        {
            break;
        }
    }
    Ok(total)
}

async fn process_request(
    raw: &str,
    secret: Option<&str>,
    is_home: &AtomicBool,
    tx: &mpsc::Sender<bool>,
) -> (&'static str, String) {
    let Some((head, body)) = raw.split_once("\r\n\r\n") else {
        return ("400 Bad Request", r#"{"error":"malformed http"}"#.into());
    };
    let mut lines = head.lines();
    let Some(req_line) = lines.next() else {
        return ("400 Bad Request", r#"{"error":"empty request"}"#.into());
    };
    let mut parts = req_line.split_whitespace();
    let (Some(method), Some(path)) = (parts.next(), parts.next()) else {
        return ("400 Bad Request", r#"{"error":"bad request line"}"#.into());
    };
    let path = path.split('?').next().unwrap_or(path);

    if let Some(expected) = secret {
        let provided = lines.find_map(|line| {
            let (k, v) = line.split_once(':')?;
            let key = k.trim();
            let val = v.trim();
            if key.eq_ignore_ascii_case("x-presence-secret") {
                Some(val)
            } else if key.eq_ignore_ascii_case("authorization") {
                val.strip_prefix("Bearer ")
                    .or_else(|| val.strip_prefix("bearer "))
            } else {
                None
            }
        });
        if !provided.is_some_and(|p| constant_time_eq(p.as_bytes(), expected.as_bytes())) {
            return ("401 Unauthorized", r#"{"error":"unauthorized"}"#.into());
        }
    }

    match (method, path) {
        ("GET", "/presence") => {
            let home = is_home.load(Ordering::Relaxed);
            ("200 OK", format!(r#"{{"home":{home}}}"#))
        }
        ("POST", "/presence/home") => update_presence(true, is_home, tx).await,
        ("POST", "/presence/away") => update_presence(false, is_home, tx).await,
        ("POST", "/presence") => match parse_presence_body(body) {
            Some(home) => update_presence(home, is_home, tx).await,
            None => (
                "400 Bad Request",
                r#"{"error":"expected {\"home\":true|false} or {\"state\":\"home\"|\"not_home\"}"}"#
                    .into(),
            ),
        },
        _ => ("404 Not Found", r#"{"error":"not found"}"#.into()),
    }
}

async fn update_presence(
    home: bool,
    is_home: &AtomicBool,
    tx: &mpsc::Sender<bool>,
) -> (&'static str, String) {
    is_home.store(home, Ordering::Relaxed);
    let _ = tx.send(home).await;
    ("200 OK", format!(r#"{{"home":{home}}}"#))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn parse_presence_body(body: &str) -> Option<bool> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        if let Some(b) = v.get("home").and_then(Value::as_bool) {
            return Some(b);
        }
        if let Some(s) = v
            .get("state")
            .or_else(|| v.get("home"))
            .and_then(Value::as_str)
        {
            return parse_state_str(s);
        }
    }
    parse_state_str(trimmed)
}

fn parse_state_str(s: &str) -> Option<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "home" | "true" | "on" | "1" | "yes" => Some(true),
        "not_home" | "away" | "false" | "off" | "0" | "no" => Some(false),
        // Any named zone outside "home" (e.g. "work", "gym") counts as away.
        other if !other.is_empty() && !other.starts_with('{') => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_json_and_ha_person_states() {
        assert_eq!(parse_presence_body(r#"{"home":true}"#), Some(true));
        assert_eq!(parse_presence_body(r#"{"home":false}"#), Some(false));
        assert_eq!(parse_presence_body(r#"{"state":"home"}"#), Some(true));
        assert_eq!(parse_presence_body(r#"{"state":"not_home"}"#), Some(false));
        assert_eq!(parse_presence_body(r#"{"state":"Work"}"#), Some(false));
        assert_eq!(parse_presence_body("home"), Some(true));
        assert_eq!(parse_presence_body("not_home"), Some(false));
        assert_eq!(parse_presence_body(""), None);
    }
}

//! Vocab Dash HTTP + SSE client (`reqwest` + `eventsource-stream`).

use std::time::Duration;

use anyhow::{Context, Result, bail};
use eventsource_stream::Eventsource;
use futures::StreamExt;
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue, USER_AGENT};
use serde_json::json;
use tokio::sync::mpsc;

use crate::model::BusybarState;

const UA: &str = concat!("vocab-dash-busybar/", env!("CARGO_PKG_VERSION"));

#[derive(Clone)]
pub struct VocabDashClient {
    base_url: String,
    http: reqwest::Client,
    sse_http: reqwest::Client,
}

impl VocabDashClient {
    pub fn new(base_url: &str, token: &str) -> Result<Self> {
        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static(UA));
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {}", token.trim()))
                .context("invalid VOCAB_DASH_TOKEN")?,
        );
        let http = reqwest::Client::builder()
            .default_headers(headers.clone())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .build()?;
        let sse_http = reqwest::Client::builder()
            .default_headers(headers)
            .connect_timeout(Duration::from_secs(10))
            .build()?;
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            http,
            sse_http,
        })
    }

    pub async fn fetch_state(&self) -> Result<BusybarState> {
        let url = format!("{}/api/v1/busybar/state", self.base_url);
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .with_context(|| format!("GET {url}"))?;
        if !resp.status().is_success() {
            bail!(
                "GET {url} failed ({}): {}",
                resp.status(),
                resp.text().await.unwrap_or_default()
            );
        }
        resp.json().await.with_context(|| format!("decoding {url}"))
    }

    pub async fn fetch_bytes(&self, path: &str) -> Result<Vec<u8>> {
        let url = format!("{}{path}", self.base_url);
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .with_context(|| format!("GET {url}"))?;
        if !resp.status().is_success() {
            bail!(
                "GET {url} failed ({}): {}",
                resp.status(),
                resp.text().await.unwrap_or_default()
            );
        }
        Ok(resp.bytes().await?.to_vec())
    }

    pub async fn snooze_nudge(&self, minutes: u16) -> Result<BusybarState> {
        let url = format!("{}/api/v1/busybar/nudge/snooze", self.base_url);
        let resp = self
            .http
            .post(&url)
            .json(&json!({ "minutes": minutes }))
            .send()
            .await
            .with_context(|| format!("POST {url}"))?;
        if !resp.status().is_success() {
            bail!(
                "POST {url} failed ({}): {}",
                resp.status(),
                resp.text().await.unwrap_or_default()
            );
        }
        resp.json().await.with_context(|| format!("decoding {url}"))
    }

    pub fn spawn_sse(&self, tx: mpsc::Sender<Option<BusybarState>>) {
        let client = self.clone();
        tokio::spawn(async move {
            let mut backoff = Duration::from_secs(2);
            loop {
                match client.listen_sse(&tx).await {
                    Ok(()) => backoff = Duration::from_secs(2),
                    Err(e) => tracing::warn!("SSE disconnected: {e:#}; retrying in {backoff:?}"),
                }
                if tx.is_closed() {
                    break;
                }
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(30));
            }
        });
    }

    async fn listen_sse(&self, tx: &mpsc::Sender<Option<BusybarState>>) -> Result<()> {
        let url = format!("{}/api/v1/busybar/events", self.base_url);
        let resp = self
            .sse_http
            .get(&url)
            .header("Accept", "text/event-stream")
            .send()
            .await
            .with_context(|| format!("GET {url}"))?;
        if !resp.status().is_success() {
            bail!(
                "GET {url} failed ({}): {}",
                resp.status(),
                resp.text().await.unwrap_or_default()
            );
        }
        tracing::info!("connected to Vocab Dash SSE at {url}");
        let mut stream = resp.bytes_stream().eventsource();
        while let Some(ev) = stream.next().await {
            let Ok(ev) = ev else { continue };
            if tx.send(BusybarState::from_event(&ev.data)).await.is_err() {
                return Ok(());
            }
        }
        Ok(())
    }
}

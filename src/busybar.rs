//! Minimal Flipper BUSY Bar HTTP + WebSocket client (firmware v27 API).

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use futures::{SinkExt, StreamExt};
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderName, HeaderValue};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

pub const APP_NAME: &str = "vocab-dash";
/// Above the 50 the app on the bar itself (`app/`) draws at, so the companion takes its place.
pub const DRAW_PRIORITY: u8 = 60;
/// How often the bar is asked whether it's still there, and how long it may say nothing.
const WS_PING_EVERY: Duration = Duration::from_secs(3);
const WS_SILENCE: Duration = Duration::from_secs(10);
/// The app on the bar itself.
pub const BAR_APP: &str = "com.vocabdash.bar";

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Transport {
    /// USB Virtual LAN (`http://10.0.4.20`).
    Usb,
    /// Local Wi-Fi LAN (`http://busybar.local`, optional `X-API-Token`).
    Lan,
    /// BUSY Cloud relay (`https://api.busy.app/busybar`, `Authorization: Bearer`).
    Cloud,
}

impl Transport {
    pub fn default_url(self) -> &'static str {
        match self {
            Self::Usb => "http://10.0.4.20",
            Self::Lan => "http://busybar.local",
            Self::Cloud => "https://api.busy.app/busybar",
        }
    }

    pub fn api_prefix(self) -> &'static str {
        match self {
            Self::Usb | Self::Lan => "/api",
            Self::Cloud => "",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputEvent {
    /// The connection to the bar opened, or was lost (unplugged).
    Connected,
    Disconnected,
    ButtonPress,
    ButtonRelease,
    ButtonShort,
    ButtonLong,
    Back,
    SwitchMode(u32),
    WheelNext,
    WheelPrev,
    WheelPress,
    WheelRelease,
    WheelClick,
    WheelHoldStart,
    WheelHoldEnd,
}

pub struct BusybarClient {
    base_url: String,
    transport: Transport,
    api_token: Option<String>,
    http: reqwest::Client,
    uploaded: Mutex<HashSet<String>>,
}

impl BusybarClient {
    pub fn new(base_url: &str, transport: Transport, api_token: Option<String>) -> Result<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(10))
            .build()?;
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            transport,
            api_token,
            http,
            uploaded: Mutex::new(HashSet::new()),
        })
    }

    fn url(&self, suffix: &str) -> String {
        format!("{}{}{suffix}", self.base_url, self.transport.api_prefix())
    }

    fn auth_headers(&self) -> Result<HeaderMap> {
        let mut h = HeaderMap::new();
        if let Some(tok) = &self.api_token {
            match self.transport {
                Transport::Cloud => {
                    h.insert(
                        AUTHORIZATION,
                        HeaderValue::from_str(&format!("Bearer {tok}"))?,
                    );
                }
                Transport::Lan => {
                    h.insert(
                        HeaderName::from_static("x-api-token"),
                        HeaderValue::from_str(tok)?,
                    );
                }
                Transport::Usb => {}
            }
        }
        Ok(h)
    }

    pub async fn upload_asset(&self, name: &str, bytes: &[u8]) -> Result<()> {
        if self.uploaded.lock().unwrap().contains(name) {
            return Ok(());
        }
        self.upload_asset_force(name, bytes).await?;
        let mut guard = self.uploaded.lock().unwrap();
        if guard.len() > 256 {
            guard.clear();
        }
        guard.insert(name.to_string());
        Ok(())
    }

    /// Always uploads `bytes` under `name` (bypassing the uploaded-name cache) for rotating slots.
    pub async fn upload_asset_force(&self, name: &str, bytes: &[u8]) -> Result<()> {
        let url = format!(
            "{}?application_name={APP_NAME}&file={name}",
            self.url("/assets/upload")
        );
        let resp = self
            .http
            .post(&url)
            .headers(self.auth_headers()?)
            .header("Content-Type", "application/octet-stream")
            .body(bytes.to_vec())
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
        Ok(())
    }

    pub async fn draw(&self, elements: Vec<Value>, led_color: Option<&str>) -> Result<()> {
        let url = self.url("/display/draw");
        let mut body = json!({
            "application_name": APP_NAME,
            "priority": DRAW_PRIORITY,
            "elements": elements,
        });
        if let Some(led) = led_color {
            body["led_notification_color"] = json!(led);
        }

        let resp = self
            .http
            .post(&url)
            .headers(self.auth_headers()?)
            .json(&body)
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
        Ok(())
    }

    /// Best-effort query of the current physical mode switch position on startup.
    /// `0 = BUSY, 1 = CUSTOM, 2 = OFF, 3 = APPS, 4 = SETTINGS`.
    pub async fn fetch_switch_pos(&self) -> Option<u32> {
        let headers = self.auth_headers().ok()?;
        for suffix in ["/input/switch", "/status"] {
            let url = self.url(suffix);
            let Ok(resp) = self.http.get(&url).headers(headers.clone()).send().await else {
                continue;
            };
            if !resp.status().is_success() {
                continue;
            }
            let Ok(val) = resp.json::<Value>().await else {
                continue;
            };
            tracing::info!(endpoint = suffix, body = %val, "queried BUSY Bar status");
            if let Some(pos) = extract_switch_pos(&val) {
                return Some(pos);
            }
        }
        None
    }

    pub fn invalidate_asset(&self, name: &str) {
        self.uploaded.lock().unwrap().remove(name);
    }

    pub async fn play_audio(&self, asset_name: &str) -> Result<()> {
        self.post_audio(json!({ "application_name": APP_NAME, "path": asset_name }))
            .await
    }

    pub async fn play_stock_audio(&self, stock_path: &str) -> Result<()> {
        self.post_audio(json!({ "application_name": APP_NAME, "stock_path": stock_path }))
            .await
    }

    pub async fn stop_audio(&self) {
        if let Ok(headers) = self.auth_headers() {
            let request = self.http.delete(self.url("/audio/play")).headers(headers);
            let _ = request.send().await;
        }
    }

    /// Plays an asset once what is playing is over, rather than cutting it off.
    pub async fn play_after(&self, asset_name: &str) -> Result<()> {
        self.start_audio(json!({ "application_name": APP_NAME, "path": asset_name }))
            .await
    }

    async fn post_audio(&self, body: Value) -> Result<()> {
        // Stop any currently playing sound and pause briefly so the audio task is ready.
        self.stop_audio().await;
        tokio::time::sleep(Duration::from_millis(30)).await;
        self.start_audio(body).await
    }

    async fn start_audio(&self, body: Value) -> Result<()> {
        let url = self.url("/audio/play");
        let resp = self
            .http
            .post(&url)
            .headers(self.auth_headers()?)
            .json(&body)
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
        Ok(())
    }

    /// Whether `app` has the bar's screen.
    pub async fn is_showing(&self, app: &str) -> bool {
        // With nothing drawn the bar answers every name alike, so one nobody has tells that apart.
        self.may_be_showing(app).await && !self.may_be_showing("vocab-dash-nobody").await
    }

    /// Whether the app on the bar is set to stay on the screen while this runs.
    pub async fn app_stays_on(&self) -> bool {
        let Ok(headers) = self.auth_headers() else {
            return false;
        };
        let url = format!("{}?app_id={BAR_APP}", self.url("/apps/settings"));
        let Ok(resp) = self.http.get(url).headers(headers).send().await else {
            return false;
        };
        resp.json::<Value>()
            .await
            .is_ok_and(|settings| settings["values"]["stay_on"] == true)
    }

    /// Asking to remove an element that no app has changes nothing, and the bar complains of the
    /// element if `app` has the screen or nothing does, and of the app if another has it.
    async fn may_be_showing(&self, app: &str) -> bool {
        let Ok(headers) = self.auth_headers() else {
            return false;
        };
        let request = self
            .http
            .delete(self.url("/display/draw"))
            .headers(headers)
            .json(&json!({ "application_name": app, "element_ids": ["none"] }));
        match request.send().await {
            Ok(resp) => resp
                .text()
                .await
                .is_ok_and(|body| body.contains("non-existent")),
            Err(_) => false,
        }
    }

    pub async fn clear_all(&self) {
        let url = format!("{}?application_name={APP_NAME}", self.url("/display/draw"));
        if let Ok(h) = self.auth_headers() {
            let _ = self.http.delete(&url).headers(h).send().await;
        }
    }

    pub fn spawn_ws_listener(&self, tx: mpsc::Sender<InputEvent>) {
        let http_url = self.url("/status/ws");
        let ws_url = http_url
            .replacen("https://", "wss://", 1)
            .replacen("http://", "ws://", 1);
        let headers = self.auth_headers().unwrap_or_default();
        tokio::spawn(async move {
            let mut backoff = Duration::from_secs(2);
            loop {
                match listen_ws(&ws_url, &headers, &tx).await {
                    Ok(()) => backoff = Duration::from_secs(2),
                    Err(e) => tracing::debug!("BUSY Bar WS ({ws_url}) unavailable: {e:#}"),
                }
                if tx.send(InputEvent::Disconnected).await.is_err() {
                    break;
                }
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(30));
            }
        });
    }
}

async fn listen_ws(ws_url: &str, headers: &HeaderMap, tx: &mpsc::Sender<InputEvent>) -> Result<()> {
    let mut req = ws_url.into_client_request()?;
    for (k, v) in headers {
        req.headers_mut().insert(k.clone(), v.clone());
    }
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await?;
    ws.send(Message::Text(r#"{"enable": true}"#.into())).await?;
    tracing::info!("connected to BUSY Bar WebSocket at {ws_url}");
    let _ = tx.send(InputEvent::Connected).await;
    let mut tracker = ButtonTracker;
    // A bar that restarts or loses power says nothing, and the connection would look open for good:
    // no button would be heard again. So it's asked to answer.
    let mut ping = tokio::time::interval(WS_PING_EVERY);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut heard = tokio::time::Instant::now();
    loop {
        let msg = tokio::select! {
            msg = ws.next() => msg,
            _ = ping.tick() => {
                if heard.elapsed() > WS_SILENCE {
                    bail!("the bar stopped answering");
                }
                tokio::time::timeout(WS_PING_EVERY, ws.send(Message::Ping(Vec::new().into())))
                    .await
                    .context("the bar stopped answering")??;
                continue;
            }
        };
        let Some(msg) = msg else { break };
        heard = tokio::time::Instant::now();
        match msg? {
            Message::Binary(bytes) => {
                let inputs = parse_state_protobuf_inputs(&bytes);
                if inputs.is_empty() {
                    tracing::debug!(len = bytes.len(), "WS binary frame without input events");
                }
                for raw_ev in inputs {
                    if let Some(ev) = tracker.map(raw_ev) {
                        tracing::info!(?ev, "received BUSY Bar hardware input");
                        if tx.send(ev).await.is_err() {
                            return Ok(());
                        }
                    }
                }
            }
            Message::Text(text) => {
                tracing::debug!(%text, "WS text frame");
                if let Some(ev) = parse_ws_input(&text) {
                    tracing::info!(?ev, "received BUSY Bar JSON input");
                    if tx.send(ev).await.is_err() {
                        return Ok(());
                    }
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RawPbInput {
    Button { button: u32, released: bool },
    Switch(u32),
    Encoder(i32),
}

#[derive(Default)]
struct ButtonTracker;

impl ButtonTracker {
    fn map(&mut self, raw: RawPbInput) -> Option<InputEvent> {
        match raw {
            RawPbInput::Encoder(delta) if delta > 0 => Some(InputEvent::WheelNext),
            RawPbInput::Encoder(delta) if delta < 0 => Some(InputEvent::WheelPrev),
            RawPbInput::Encoder(_) => None,
            RawPbInput::Switch(pos) => Some(InputEvent::SwitchMode(pos)),
            RawPbInput::Button {
                button: 0,
                released: false,
            } => Some(InputEvent::WheelPress),
            RawPbInput::Button {
                button: 0,
                released: true,
            } => Some(InputEvent::WheelRelease),
            RawPbInput::Button {
                button: 1,
                released: true,
            } => Some(InputEvent::Back),
            RawPbInput::Button {
                button: 2,
                released: false,
            } => Some(InputEvent::ButtonPress),
            RawPbInput::Button {
                button: 2,
                released: true,
            } => Some(InputEvent::ButtonRelease),
            RawPbInput::Button { .. } => None,
        }
    }
}

/// Minimal proto3 wire decoder for `BSB_State.State` → `updates (2)` → `input (11)`.
fn parse_state_protobuf_inputs(data: &[u8]) -> Vec<RawPbInput> {
    let mut out = Vec::new();
    for (field, val) in PbFields(data) {
        if field == 2
            && let PbVal::Bytes(update) = val
        {
            for (uf, uv) in PbFields(update) {
                if uf == 11
                    && let PbVal::Bytes(input) = uv
                {
                    parse_input_pb(input, &mut out);
                }
            }
        }
    }
    out
}

fn parse_input_pb(data: &[u8], out: &mut Vec<RawPbInput>) {
    for (field, val) in PbFields(data) {
        let PbVal::Bytes(sub) = val else { continue };
        match field {
            1 => {
                let (mut button, mut action) = (0u32, 0u32);
                for (bf, bv) in PbFields(sub) {
                    if let PbVal::Varint(v) = bv {
                        match bf {
                            1 => button = v as u32,
                            2 => action = v as u32,
                            _ => {}
                        }
                    }
                }
                out.push(RawPbInput::Button {
                    button,
                    released: action == 1,
                });
            }
            2 => {
                let mut pos = 0u32;
                for (sf, sv) in PbFields(sub) {
                    if sf == 1
                        && let PbVal::Varint(v) = sv
                    {
                        pos = v as u32;
                    }
                }
                out.push(RawPbInput::Switch(pos));
            }
            3 => {
                let mut delta = 0i32;
                for (ef, ev) in PbFields(sub) {
                    if ef == 1
                        && let PbVal::Varint(v) = ev
                    {
                        delta = ((v >> 1) as i64 ^ -((v & 1) as i64)) as i32;
                    }
                }
                if delta != 0 {
                    out.push(RawPbInput::Encoder(delta));
                }
            }
            _ => {}
        }
    }
}

enum PbVal<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
    Skip,
}

struct PbFields<'a>(&'a [u8]);

fn read_varint(buf: &mut &[u8]) -> Option<u64> {
    let (mut val, mut shift) = (0u64, 0u32);
    for _ in 0..10 {
        let (&b, rest) = buf.split_first()?;
        *buf = rest;
        val |= u64::from(b & 0x7F) << shift;
        if b & 0x80 == 0 {
            return Some(val);
        }
        shift += 7;
    }
    None
}

impl<'a> Iterator for PbFields<'a> {
    type Item = (u32, PbVal<'a>);

    fn next(&mut self) -> Option<Self::Item> {
        let tag = read_varint(&mut self.0)?;
        let field = (tag >> 3) as u32;
        let val = match tag & 7 {
            0 => PbVal::Varint(read_varint(&mut self.0)?),
            1 => {
                let (_, rest) = self.0.split_at_checked(8)?;
                self.0 = rest;
                PbVal::Skip
            }
            2 => {
                let len = read_varint(&mut self.0)? as usize;
                let (bytes, rest) = self.0.split_at_checked(len)?;
                self.0 = rest;
                PbVal::Bytes(bytes)
            }
            5 => {
                let (_, rest) = self.0.split_at_checked(4)?;
                self.0 = rest;
                PbVal::Skip
            }
            _ => {
                self.0 = &[];
                return None;
            }
        };
        Some((field, val))
    }
}

pub fn parse_ws_input(raw: &str) -> Option<InputEvent> {
    let v: Value = serde_json::from_str(raw).ok()?;
    if let Some(ev) = v.get("event").and_then(Value::as_str) {
        return match ev.to_ascii_lowercase().as_str() {
            "button_short" | "start_short" | "start_press" | "pause_press" => {
                Some(InputEvent::ButtonShort)
            }
            "button_long" | "start_long" | "pause_long" => Some(InputEvent::ButtonLong),
            "wheel_up" | "wheel_cw" | "scroll_up" | "scroll_next" => Some(InputEvent::WheelNext),
            "wheel_down" | "wheel_ccw" | "scroll_down" | "scroll_prev" => {
                Some(InputEvent::WheelPrev)
            }
            "wheel_click" | "encoder_click" => Some(InputEvent::WheelClick),
            _ => None,
        };
    }
    if let Some(delta) = v.get("delta").and_then(Value::as_i64) {
        return (delta != 0).then_some(if delta > 0 {
            InputEvent::WheelNext
        } else {
            InputEvent::WheelPrev
        });
    }
    let key = v
        .get("input")
        .or_else(|| v.get("key"))
        .and_then(Value::as_str)?;
    let act = v
        .get("action")
        .or_else(|| v.get("state"))
        .and_then(Value::as_str)?;
    match (
        key.to_ascii_lowercase().as_str(),
        act.to_ascii_lowercase().as_str(),
    ) {
        ("button" | "start" | "start_pause", "long" | "long_press" | "hold") => {
            Some(InputEvent::ButtonLong)
        }
        ("button" | "start" | "start_pause", "short" | "short_press" | "press" | "click") => {
            Some(InputEvent::ButtonShort)
        }
        ("ok" | "wheel" | "encoder" | "scroll", "short" | "click" | "press") => {
            Some(InputEvent::WheelClick)
        }
        ("wheel" | "encoder" | "scroll", "cw" | "up" | "next") => Some(InputEvent::WheelNext),
        ("wheel" | "encoder" | "scroll", "ccw" | "down" | "prev") => Some(InputEvent::WheelPrev),
        _ => None,
    }
}

fn extract_switch_pos(v: &Value) -> Option<u32> {
    let parse_val = |x: &Value| -> Option<u32> {
        if let Some(n) = x.as_u64() {
            return Some(n as u32);
        }
        match x.as_str()?.to_ascii_lowercase().as_str() {
            "busy" => Some(0),
            "custom" => Some(1),
            "off" => Some(2),
            "apps" => Some(3),
            "settings" => Some(4),
            _ => None,
        }
    };
    for key in ["position", "switch", "switch_position", "mode"] {
        if let Some(p) = v.get(key).and_then(parse_val) {
            return Some(p);
        }
    }
    if let Some(sys) = v.get("system").or_else(|| v.get("input")) {
        for key in ["position", "switch", "switch_position", "mode"] {
            if let Some(p) = sys.get(key).and_then(parse_val) {
                return Some(p);
            }
        }
    }
    None
}

pub fn rect(id: &str, display: &str, x: i32, y: i32, w: u32, h: u32, color: &str) -> Value {
    json!({
        "id": id, "display": display, "type": "rectangle",
        "x": x, "y": y, "align": "top_left",
        "width": w, "height": h, "radius": 0,
        "fill": "solid", "fill_colors": [color], "border_width": 0
    })
}

pub fn scrolling_text(id: &str, x: i32, y: i32, width: u32, s: &str, color: &str) -> Value {
    json!({
        "id": id, "display": "front", "type": "text",
        "x": x, "y": y, "align": "mid_left", "width": width,
        "text": s, "font": "global", "color": color, "scroll_rate": 780,
        // Time to read the start, each time round.
        "scroll_start_delay": 2000, "scroll_repeat_delay": 2000
    })
}

/// The whole front screen as XPM text (`render::xpm`).
pub fn frame(xpm: &str) -> Value {
    json!({ "id": "front", "display": "front", "type": "xpmbitmap", "x": 0, "y": 0, "align": "top_left", "data": xpm })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ws_events() {
        assert_eq!(
            parse_ws_input(r#"{"event":"button_short"}"#),
            Some(InputEvent::ButtonShort)
        );
        assert_eq!(
            parse_ws_input(r#"{"input":"wheel","delta":1}"#),
            Some(InputEvent::WheelNext)
        );
        assert_eq!(
            parse_ws_input(r#"{"key":"ok","action":"short"}"#),
            Some(InputEvent::WheelClick)
        );
    }

    #[test]
    fn parses_protobuf_encoder_and_button_events() {
        // State { updates: [StateUpdate { input(11): InputEvent { encoder(3): EncoderEvent { delta(1): -1 (zigzag 1) } } }] }
        let enc_minus = [0x12, 0x06, 0x5A, 0x04, 0x1A, 0x02, 0x08, 0x01];
        assert_eq!(
            parse_state_protobuf_inputs(&enc_minus),
            vec![RawPbInput::Encoder(-1)]
        );
        // State { updates: [StateUpdate { input(11): InputEvent { button(1): ButtonEvent { button(1): START(2), action(2): RELEASE(1) } } }] }
        let start_rel = [0x12, 0x08, 0x5A, 0x06, 0x0A, 0x04, 0x08, 0x02, 0x10, 0x01];
        assert_eq!(
            parse_state_protobuf_inputs(&start_rel),
            vec![RawPbInput::Button {
                button: 2,
                released: true
            }]
        );
        // Empty ButtonEvent (proto3 zero defaults: OK=0, PRESS=0)
        let ok_press = [0x12, 0x04, 0x5A, 0x02, 0x0A, 0x00];
        assert_eq!(
            parse_state_protobuf_inputs(&ok_press),
            vec![RawPbInput::Button {
                button: 0,
                released: false
            }]
        );

        let mut tracker = ButtonTracker;
        assert_eq!(
            tracker.map(RawPbInput::Button {
                button: 0,
                released: false
            }),
            Some(InputEvent::WheelPress)
        );
        assert_eq!(
            tracker.map(RawPbInput::Button {
                button: 0,
                released: true
            }),
            Some(InputEvent::WheelRelease)
        );
        assert_eq!(
            tracker.map(RawPbInput::Button {
                button: 1,
                released: true
            }),
            Some(InputEvent::Back)
        );
        assert_eq!(
            tracker.map(RawPbInput::Button {
                button: 2,
                released: false
            }),
            Some(InputEvent::ButtonPress)
        );
        assert_eq!(
            tracker.map(RawPbInput::Button {
                button: 2,
                released: true
            }),
            Some(InputEvent::ButtonRelease)
        );
    }
}

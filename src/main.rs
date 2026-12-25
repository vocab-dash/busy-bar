//! CLI entrypoint for `vocab-dash-busybar`.

use std::time::Duration;

use anyhow::Result;
use clap::Parser;
use tokio::sync::mpsc;
use tracing_subscriber::EnvFilter;

use vocab_dash_busybar::audio::{DEFAULT_SAMPLE_RATE, resolve_sample_rate};
use vocab_dash_busybar::busybar::{BusybarClient, InputEvent, Transport};
use vocab_dash_busybar::engine::{Engine, Options};
use vocab_dash_busybar::presence::spawn_presence_server;
use vocab_dash_busybar::server::VocabDashClient;

/// Companion daemon connecting a Flipper BUSY Bar to your Vocab Dash account.
#[derive(Debug, Parser)]
#[command(name = "vocab-dash-busybar", version, about)]
struct Cli {
    /// Vocab Dash server origin.
    #[arg(
        long,
        env = "VOCAB_DASH_SERVER",
        default_value = "https://vocabdash.com"
    )]
    server: String,
    /// Personal BUSY Bar device token (`vdu_...`) from Vocab Dash Settings.
    #[arg(long, env = "VOCAB_DASH_TOKEN")]
    token: String,
    /// Transport mode for talking to the BUSY Bar.
    #[arg(long, env = "BUSYBAR_TRANSPORT", value_enum, default_value_t = Transport::Usb)]
    transport: Transport,
    /// Override BUSY Bar base URL (defaults per `--transport`).
    #[arg(long, env = "BUSYBAR_URL")]
    busybar_url: Option<String>,
    /// BUSY Bar API token (`X-API-Token` for LAN, Bearer token for Cloud).
    #[arg(long, env = "BUSYBAR_TOKEN")]
    busybar_token: Option<String>,
    /// Fallback polling interval in seconds (SSE delivers `<1s` updates).
    #[arg(long, env = "BUSYBAR_POLL_SECS", default_value_t = 30)]
    poll_secs: u64,
    /// Pronunciation WAV sample rate (`16000`, `22050`, or `44100` Hz).
    #[arg(long, env = "BUSYBAR_AUDIO_RATE", default_value_t = DEFAULT_SAMPLE_RATE)]
    audio_rate: u32,
    /// Hide the ambient right-edge next-nudge countdown wick.
    #[arg(long, env = "BUSYBAR_NO_COUNTDOWN")]
    no_countdown: bool,
    /// Disable the repeating attention chime when a review nudge is due.
    #[arg(long, env = "BUSYBAR_NO_NUDGE_SOUND")]
    no_nudge_sound: bool,
    /// Blank both displays outside the configured active hours.
    #[arg(long, env = "BUSYBAR_BLANK_OUTSIDE_ACTIVE_HOURS")]
    blank_outside_active_hours: bool,
    /// Optional TCP port for Home Assistant presence webhooks (`POST /presence`).
    #[arg(long, env = "BUSYBAR_PRESENCE_PORT")]
    presence_port: Option<u16>,
    /// Optional shared secret required on presence webhooks (`X-Presence-Secret` / `Bearer`).
    #[arg(long, env = "BUSYBAR_PRESENCE_SECRET")]
    presence_secret: Option<String>,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    let bar_url = cli
        .busybar_url
        .unwrap_or_else(|| cli.transport.default_url().into());
    let opts = Options {
        audio_rate: resolve_sample_rate(cli.audio_rate),
        show_countdown: !cli.no_countdown,
        nudge_sound: !cli.no_nudge_sound,
        blank_outside_active_hours: cli.blank_outside_active_hours,
    };

    tracing::info!(server = %cli.server, transport = ?cli.transport, busybar = %bar_url, audio_rate = opts.audio_rate, "starting vocab-dash-busybar");

    let server = VocabDashClient::new(&cli.server, &cli.token)?;
    let bar = BusybarClient::new(&bar_url, cli.transport, cli.busybar_token)?;

    let (sse_tx, mut sse_rx) = mpsc::channel(32);
    let (input_tx, mut input_rx) = mpsc::channel::<InputEvent>(64);
    let (presence_tx, mut presence_rx) = mpsc::channel::<bool>(16);
    server.spawn_sse(sse_tx);
    bar.spawn_ws_listener(input_tx);
    if let Some(port) = cli.presence_port {
        spawn_presence_server(port, cli.presence_secret.clone(), presence_tx)?;
    }

    let mut engine = Engine::new(server, bar, opts);
    engine.clear_display().await;
    engine.init_switch_pos().await;
    if let Err(e) = engine.sync_state().await {
        tracing::warn!("initial sync failed (will retry): {e:#}");
    }

    let mut poll = tokio::time::interval(Duration::from_secs(cli.poll_secs.max(5)));
    let mut sec = tokio::time::interval(Duration::from_secs(1));
    let flash = tokio::time::sleep(Duration::ZERO);
    tokio::pin!(flash);
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    sec.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    poll.tick().await;
    sec.tick().await;

    // The first click moves at once; a spin moves on every WHEEL_STEP by the clicks since, rather
    // than waiting for the wheel to rest.
    const WHEEL_STEP: Duration = Duration::from_millis(80);
    let mut last_step = tokio::time::Instant::now();
    let mut pending_wheel_delta: isize = 0;
    let wheel_timer = tokio::time::sleep(Duration::from_secs(86_400));
    tokio::pin!(wheel_timer);

    let mut ok_pressed = false;
    let mut ok_holding = false;
    let ok_hold_timer = tokio::time::sleep(Duration::from_secs(86_400));
    tokio::pin!(ok_hold_timer);

    let mut btn_pressed = false;
    let mut btn_holding = false;
    let btn_hold_timer = tokio::time::sleep(Duration::from_secs(86_400));
    tokio::pin!(btn_hold_timer);

    // Ctrl-C, or a service manager's stop. What is left on the bar would cover the app on it.
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let stop = async move {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = terminate.recv() => {}
        }
    };
    tokio::pin!(stop);

    loop {
        let chime_at = engine.next_chime().unwrap_or_else(std::time::Instant::now);
        tokio::select! {
            _ = &mut stop => {
                tracing::info!("shutting down; clearing BUSY Bar display");
                engine.clear_display().await;
                break;
            }
            Some(state) = sse_rx.recv() => {
                if let Err(e) = engine.handle_event(state).await {
                    tracing::warn!("SSE sync failed: {e:#}");
                }
            }
            Some(home) = presence_rx.recv() => {
                if let Err(e) = engine.set_home(home).await {
                    tracing::warn!("presence update failed: {e:#}");
                }
            }
            Some(ev) = input_rx.recv() => match ev {
                InputEvent::WheelNext => {
                    if pending_wheel_delta == 0 {
                        wheel_timer.as_mut().reset(last_step + WHEEL_STEP);
                    }
                    pending_wheel_delta = (pending_wheel_delta + 1).clamp(-12, 12);
                }
                InputEvent::WheelPrev => {
                    if pending_wheel_delta == 0 {
                        wheel_timer.as_mut().reset(last_step + WHEEL_STEP);
                    }
                    pending_wheel_delta = (pending_wheel_delta - 1).clamp(-12, 12);
                }
                InputEvent::WheelPress => {
                    ok_pressed = true;
                    ok_holding = false;
                    ok_hold_timer.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(280));
                }
                InputEvent::WheelRelease => {
                    let was_holding = ok_holding;
                    ok_pressed = false;
                    ok_holding = false;
                    let mapped = if was_holding { InputEvent::WheelHoldEnd } else { InputEvent::WheelClick };
                    if let Err(e) = engine.handle_input(mapped).await {
                        tracing::warn!("input {mapped:?} failed: {e:#}");
                    }
                }
                InputEvent::ButtonPress => {
                    btn_pressed = true;
                    btn_holding = false;
                    btn_hold_timer.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(550));
                }
                InputEvent::ButtonRelease => {
                    let was_holding = btn_holding;
                    btn_pressed = false;
                    btn_holding = false;
                    if !was_holding
                        && let Err(e) = engine.handle_input(InputEvent::ButtonShort).await
                    {
                        tracing::warn!("button short failed: {e:#}");
                    }
                }
                other => {
                    if let Err(e) = engine.handle_input(other).await {
                        tracing::warn!("input {other:?} failed: {e:#}");
                    }
                }
            },
            () = &mut ok_hold_timer, if ok_pressed && !ok_holding => {
                ok_holding = true;
                if let Err(e) = engine.handle_input(InputEvent::WheelHoldStart).await {
                    tracing::warn!("wheel hold start failed: {e:#}");
                }
            }
            () = &mut btn_hold_timer, if btn_pressed && !btn_holding => {
                btn_holding = true;
                if let Err(e) = engine.handle_input(InputEvent::ButtonLong).await {
                    tracing::warn!("button hold failed: {e:#}");
                }
            }
            () = &mut wheel_timer, if pending_wheel_delta != 0 => {
                let delta = std::mem::take(&mut pending_wheel_delta);
                if let Err(e) = engine.step_delta(delta).await {
                    tracing::warn!("wheel delta {delta} failed: {e:#}");
                }
                last_step = tokio::time::Instant::now();
            }
            _ = poll.tick() => {
                if let Err(e) = engine.sync_state().await {
                    tracing::warn!("poll sync failed: {e:#}");
                }
            }
            _ = sec.tick() => {
                let res = if engine.next_nudge_due_now() { engine.sync_state().await } else { engine.tick_1s().await };
                if let Err(e) = res {
                    tracing::warn!("1s tick failed: {e:#}");
                }
                if let Err(e) = engine.tick_handover().await {
                    tracing::warn!("handover failed: {e:#}");
                }
            }
            () = tokio::time::sleep_until(chime_at.into()), if engine.next_chime().is_some() => {
                engine.chime().await;
            }
            () = &mut flash, if engine.flash_every().is_some() => {
                if let Some(next) = engine.flash_every() {
                    flash.as_mut().reset(tokio::time::Instant::now() + next);
                }
                if let Err(e) = engine.tick_flash().await {
                    tracing::warn!("flash tick failed: {e:#}");
                }
            }
        }
    }
    Ok(())
}

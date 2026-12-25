//! Display state machine coordinating ambient vocab cards, countdown wick/beat, due-nudge
//! alarm, live review progress, celebration, and spoken pronunciation audio.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use anyhow::Result;
use chrono::{DateTime, Timelike, Utc};

use crate::alarm::{self, Mood, Sound, phrase};
use crate::audio::ogg_opus_to_wav;
use crate::busybar::{APP_NAME, BAR_APP, BusybarClient, InputEvent, frame, rect, scrolling_text};
use crate::model::{BusybarButtonAction, BusybarMode, BusybarState, BusybarWord};
use crate::render::{FrontView, LedRenderer, WickPixels, has_square_letters, xpm};
use crate::server::VocabDashClient;

const STALL_AFTER: Duration = Duration::from_secs(120);
/// Stop screaming if the user still hasn't graded a card 5 min after `STALL_AFTER` (7 min total).
const STALL_GIVE_UP_AFTER: Duration = Duration::from_secs(420);
const SNOOZE_MINS: u16 = 5;
/// How long the reminder asks before it is upset.
const PATIENCE: Duration = Duration::from_secs(90);
/// How long the light stays on, and then off, as a reminder starts and right after a review. Left on
/// for longer than a second it blinks by itself.
const FLASH_SLOWEST: Duration = Duration::from_millis(750);
const FLASH_REVIEWED: Duration = Duration::from_millis(1000);
/// And when no time is left: faster than three flashes a second can cause seizures.
const FLASH_FASTEST: Duration = Duration::from_millis(170);
const NOTICE_FOR: Duration = Duration::from_millis(1500);
const MAX_SNOOZES: u8 = 3;
/// Physical mode switch position for the Apps switcher (`0=BUSY, 1=CUSTOM, 2=OFF, 3=APPS, 4=SETTINGS`).
const APPS_SWITCH_POS: u32 = 3;
const BLACK: &str = "#000000FF";
const TRANSPARENT: &str = "#00000000";
const AMBER: &str = "#F59E0BFF";
const GOLD: &str = "#FCD34DFF";
const RED: &str = "#FF1800FF";
const ORANGE_RED: &str = "#FF5500FF";
const EMERALD: &str = "#10B981FF";

const RGB_BLACK: [u8; 3] = [0, 0, 0];
const RGB_WHITE: [u8; 3] = [255, 247, 237];
const RGB_AMBER: [u8; 3] = [245, 158, 11];
const RGB_GOLD: [u8; 3] = [252, 211, 77];
const RGB_RED: [u8; 3] = [255, 24, 0];
const RGB_DARK_RED: [u8; 3] = [69, 10, 10];
const RGB_EMERALD: [u8; 3] = [16, 185, 129];

#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub audio_rate: u32,
    pub show_countdown: bool,
    pub nudge_sound: bool,
    pub blank_outside_active_hours: bool,
}

pub struct Engine {
    server: VocabDashClient,
    bar: BusybarClient,
    renderer: LedRenderer,
    opts: Options,
    state: Option<BusybarState>,
    clock_offset_secs: i64,
    word_idx: usize,
    view: FrontView,
    last_rotate: Instant,
    show_countdown_text: bool,
    last_countdown_sec: Option<i64>,
    last_wick_state: Option<WickPixels>,
    yielded: bool,
    away: bool,
    switch_pos: Option<u32>,
    in_other_app: bool,
    flash_bright: bool,
    notes: VecDeque<(Sound, Duration)>,
    alarm_started: Option<Instant>,
    next_chime: Option<Instant>,
    last_review_progress: Option<(u32, Instant)>,
    stalled_gave_up: bool,
    snooze_count: u8,
    celebrated_at: Option<DateTime<Utc>>,
    celebration_started: Option<Instant>,
    celebration_dismissed: bool,
    due_fetched_for: Option<DateTime<Utc>>,
    wav_cache: HashMap<String, Vec<u8>>,
    /// A word on the screen for a moment, such as what a snooze did.
    notice: Option<(String, Instant)>,
    /// When the display was last given up, and whether that was only the bar being unplugged.
    yielded_at: Instant,
    unplugged: bool,
}

/// With `left` (1 to 0) of the time left: from `slowest`, faster and faster.
fn flash_duration(left: f64, slowest: Duration) -> Duration {
    let ratio = slowest.as_secs_f64() / FLASH_FASTEST.as_secs_f64();
    FLASH_FASTEST.mul_f64(ratio.powf(left.clamp(0.0, 1.0)))
}

impl Engine {
    pub fn new(server: VocabDashClient, bar: BusybarClient, opts: Options) -> Self {
        let now = Instant::now();
        Self {
            server,
            bar,
            renderer: LedRenderer::new(),
            opts,
            state: None,
            clock_offset_secs: 0,
            word_idx: 0,
            view: FrontView::Word,
            last_rotate: now,
            show_countdown_text: false,
            last_countdown_sec: None,
            last_wick_state: None,
            yielded: true,
            away: false,
            switch_pos: None,
            in_other_app: false,
            flash_bright: true,
            notes: VecDeque::new(),
            alarm_started: None,
            next_chime: None,
            last_review_progress: None,
            stalled_gave_up: false,
            snooze_count: 0,
            celebrated_at: None,
            celebration_started: None,
            celebration_dismissed: false,
            due_fetched_for: None,
            wav_cache: HashMap::new(),
            notice: None,
            yielded_at: now,
            unplugged: false,
        }
    }

    fn is_stalled_timed_out(&self, st: &BusybarState) -> bool {
        st.mode == BusybarMode::Nudging
            && st.nudge.done >= 1
            && self
                .last_review_progress
                .is_some_and(|(_, at)| at.elapsed() >= STALL_GIVE_UP_AFTER)
    }

    pub fn is_stalled_mid_session(&self) -> bool {
        !self.yielded
            && !self.away
            && self
                .state
                .as_ref()
                .is_some_and(|s| s.mode == BusybarMode::Nudging && s.nudge.done >= 1)
            && self.last_review_progress.is_some_and(|(_, at)| {
                let e = at.elapsed();
                e >= STALL_AFTER && e < STALL_GIVE_UP_AFTER
            })
    }

    pub fn is_nudging_alarm_active(&self) -> bool {
        if self.yielded || self.away {
            return false;
        }
        let unanswered = self
            .state
            .as_ref()
            .is_some_and(|s| s.mode == BusybarMode::Nudging && s.nudge.done == 0);
        unanswered || self.is_stalled_mid_session()
    }

    fn notice_label(&self) -> Option<String> {
        self.notice
            .as_ref()
            .filter(|(_, at)| at.elapsed() < NOTICE_FOR)
            .map(|(label, _)| label.clone())
    }

    async fn show_notice(&mut self, label: String) -> Result<()> {
        self.notice = Some((label, Instant::now()));
        self.redraw().await
    }

    /// Gives the display up, without touching what is on it.
    fn yield_display(&mut self) {
        self.yielded = true;
        self.yielded_at = Instant::now();
        self.show_countdown_text = false;
        self.notice = None;
        self.alarm_started = None;
        self.next_chime = None;
        self.notes.clear();
    }

    async fn take_display(&mut self) -> Result<()> {
        self.yielded = false;
        if self.is_nudging_alarm_active() {
            self.alarm_started = Some(Instant::now());
            self.next_chime = None;
            self.notes.clear();
        }
        self.last_rotate = Instant::now();
        self.redraw().await?;
        self.maybe_chime();
        Ok(())
    }

    /// Takes over from the app on the bar itself when that is opened: this has the voices and
    /// Home Assistant, and the app goes quiet while something draws over it. It carries on by
    /// itself once the bar is unplugged.
    pub async fn tick_handover(&mut self) -> Result<()> {
        // Set to stay on, the app draws over this once it's opened, and has the bar until it's closed.
        if !self.yielded && self.bar.is_showing(BAR_APP).await {
            tracing::info!("the app on the bar drew over this; leaving the bar to it");
            self.yield_display();
            return Ok(());
        }
        if !self.yielded
            || self.unplugged
            || self.yielded_at.elapsed() < Duration::from_secs(3)
            || self.switch_pos.is_some_and(|pos| pos != APPS_SWITCH_POS)
            || self.state.is_none()
            || !self.bar.is_showing(BAR_APP).await
        {
            return Ok(());
        }
        if self.bar.app_stays_on().await {
            // Asked again in a while, in case that is turned off.
            self.yielded_at = Instant::now();
            return Ok(());
        }
        tracing::info!("the app on the bar is open; taking its place");
        self.take_display().await
    }

    pub fn is_yielded(&self) -> bool {
        self.yielded
    }

    pub async fn set_home(&mut self, home: bool) -> Result<()> {
        let was_away = self.away;
        self.away = !home;
        if was_away == self.away {
            return Ok(());
        }
        tracing::info!(home, "Home Assistant presence updated");
        if self.away {
            self.alarm_started = None;
            self.next_chime = None;
            self.notes.clear();
            if !self.yielded {
                self.redraw().await?;
            }
        } else if !self.yielded {
            if self.is_nudging_alarm_active() {
                self.alarm_started = Some(Instant::now());
                self.next_chime = None;
                self.notes.clear();
            }
            self.redraw().await?;
            self.maybe_chime();
        }
        Ok(())
    }

    pub async fn init_switch_pos(&mut self) {
        self.switch_pos = self.bar.fetch_switch_pos().await;
        tracing::info!(switch_pos = ?self.switch_pos, "initial BUSY Bar switch position (yielded until Apps + Start hold)");
    }

    fn server_now(&self) -> DateTime<Utc> {
        Utc::now() + chrono::Duration::seconds(self.clock_offset_secs)
    }

    fn effective_mode(&self, st: &BusybarState) -> BusybarMode {
        let celebration_done = st.mode == BusybarMode::Celebrating
            && (self.celebration_dismissed
                || self
                    .celebration_started
                    .is_some_and(|t| t.elapsed() >= Duration::from_secs(6)));
        if self.is_stalled_timed_out(st) || celebration_done {
            BusybarMode::Ambient
        } else {
            st.mode
        }
    }

    fn remaining_secs(&self, st: &BusybarState) -> Option<i64> {
        if !self.opts.show_countdown
            || !st.config.nudge_enabled
            || self.effective_mode(st) != BusybarMode::Ambient
        {
            return None;
        }
        Some((st.nudge.next_nudge_at? - self.server_now()).num_seconds())
    }

    pub fn next_nudge_due_now(&mut self) -> bool {
        let Some(st) = &self.state else { return false };
        let Some(next_at) = st.nudge.next_nudge_at else {
            return false;
        };
        if !st.config.nudge_enabled
            || st.mode != BusybarMode::Ambient
            || self.due_fetched_for == Some(next_at)
        {
            return false;
        }
        if (next_at - self.server_now()).num_seconds() <= 0 {
            self.due_fetched_for = Some(next_at);
            return true;
        }
        false
    }

    fn current_word(&self) -> Option<&BusybarWord> {
        let st = self.state.as_ref()?;
        st.words.get(self.word_idx % st.words.len().max(1))
    }

    fn is_showing_bar_text(&self) -> bool {
        !self.show_countdown_text
            && self
                .current_word()
                .is_some_and(|w| bar_text(w, self.view).is_some())
    }

    pub async fn sync_state(&mut self) -> Result<()> {
        let next = self.server.fetch_state().await?;
        self.apply_state(next).await
    }

    /// Shows what an event carries at once, then fetches the whole state for its words.
    pub async fn handle_event(&mut self, event: Option<BusybarState>) -> Result<()> {
        if let (Some(mut next), Some(now)) = (event, &self.state)
            && next.server_time >= now.server_time
        {
            next.words.clone_from(&now.words);
            tracing::debug!(done = next.nudge.done, "event carried the state");
            self.apply_state(next).await?;
        }
        self.sync_state().await
    }

    async fn apply_state(&mut self, next: BusybarState) -> Result<()> {
        let prev_mode = self.state.as_ref().map(|s| s.mode);
        let prev_enabled = self.state.as_ref().map(|s| s.config.enabled);
        let prev_id = self.current_word().map(|w| w.vocab_id);
        self.clock_offset_secs = (next.server_time - Utc::now()).num_seconds();

        if next.words.is_empty() {
            self.word_idx = 0;
        } else if let Some(pos) =
            prev_id.and_then(|id| next.words.iter().position(|w| w.vocab_id == id))
        {
            self.word_idx = pos;
        } else {
            self.word_idx %= next.words.len();
        }

        let entering_alarm = next.mode == BusybarMode::Nudging
            && next.nudge.done == 0
            && prev_mode != Some(BusybarMode::Nudging);
        let entering_done = next.mode == BusybarMode::Celebrating
            && (prev_mode != Some(BusybarMode::Celebrating)
                || next.nudge.completed_at != self.celebrated_at);

        if next.mode != BusybarMode::Nudging {
            self.alarm_started = None;
            self.last_review_progress = None;
            self.stalled_gave_up = false;
            self.flash_bright = true;
        } else if next.nudge.done == 0 {
            self.last_review_progress = None;
            self.stalled_gave_up = false;
            if entering_alarm {
                self.alarm_started = Some(Instant::now());
                self.flash_bright = true;
                self.show_countdown_text = false;
            }
        } else {
            let progressed = self
                .last_review_progress
                .is_none_or(|(prev_done, _)| prev_done != next.nudge.done);
            if progressed {
                self.last_review_progress = Some((next.nudge.done, Instant::now()));
                self.stalled_gave_up = false;
                self.alarm_started = None;
                self.flash_bright = true;
            }
        }
        if entering_done {
            self.celebrated_at = next.nudge.completed_at;
            self.celebration_started = Some(Instant::now());
            self.celebration_dismissed = false;
            self.snooze_count = 0;
        } else if next.mode != BusybarMode::Celebrating {
            self.celebration_started = None;
            self.celebration_dismissed = false;
        }
        // Used up snoozes come back with the next reminder, not only once a session is done.
        if next.nudge.due_count == 0
            || (next.mode == BusybarMode::Ambient && next.nudge.snoozed_until.is_none())
        {
            self.snooze_count = 0;
        }

        let next_mode = next.mode;
        let next_enabled = next.config.enabled;
        let was_ringing = self.next_chime.is_some() && !self.yielded;
        self.state = Some(next);
        if self.yielded {
            return Ok(());
        }
        if was_ringing && !self.is_nudging_alarm_active() {
            self.next_chime = None;
            self.notes.clear();
            self.bar.stop_audio().await;
        }
        let next_id = self.current_word().map(|w| w.vocab_id);
        let same_ambient_card = prev_mode == Some(BusybarMode::Ambient)
            && next_mode == BusybarMode::Ambient
            && prev_enabled == Some(next_enabled)
            && prev_id == next_id
            && prev_id.is_some();
        if same_ambient_card {
            // Avoid interrupting an active marquee scroll on periodic 30s fallback polls when
            // the displayed card and mode haven't changed; update only the wick if it moved.
            if let Some(st) = self.state.clone() {
                let rem = self.remaining_secs(&st).filter(|&r| r > 0);
                let wick_state = rem.map(|r| compute_wick(r, countdown_span_secs(&st)));
                if wick_state != self.last_wick_state {
                    self.last_wick_state = wick_state;
                    if self.is_showing_bar_text() {
                        let front = frame(&xpm(&self.renderer.render_chrome(wick_state)));
                        self.bar.draw(vec![front], None).await?;
                    } else {
                        self.redraw().await?;
                    }
                }
            }
        } else {
            self.redraw().await?;
        }

        if entering_done {
            self.play_alarm(alarm::DONE).await;
        } else if entering_alarm {
            self.maybe_chime();
        }
        Ok(())
    }

    pub async fn tick_1s(&mut self) -> Result<()> {
        if self.yielded || self.away {
            return Ok(());
        }
        if self.notice.is_some() && self.notice_label().is_none() {
            self.notice = None;
            self.redraw().await?;
        }
        let Some(st) = self.state.clone() else {
            return Ok(());
        };
        if !st.config.enabled || self.outside_active_hours(&st) {
            return Ok(());
        }
        if st.mode == BusybarMode::Celebrating && !self.celebration_dismissed {
            if self
                .celebration_started
                .is_some_and(|t| t.elapsed() >= Duration::from_secs(6))
            {
                self.celebration_dismissed = true;
                self.last_rotate = Instant::now();
                self.redraw().await?;
            }
            return Ok(());
        }
        if self.is_stalled_timed_out(&st) && !self.stalled_gave_up {
            tracing::info!("stalled review alarm timed out after 5m; returning to Ambient");
            self.stalled_gave_up = true;
            self.alarm_started = None;
            self.next_chime = None;
            self.notes.clear();
            self.last_rotate = Instant::now();
            self.redraw().await?;
            return Ok(());
        }
        if self.effective_mode(&st) != BusybarMode::Ambient {
            return Ok(());
        }
        let now = Instant::now();
        let rem = self.remaining_secs(&st).filter(|&r| r > 0);

        if self.show_countdown_text {
            if rem.is_none() {
                self.show_countdown_text = false;
                self.last_countdown_sec = None;
                self.redraw().await?;
            } else if rem != self.last_countdown_sec {
                self.last_countdown_sec = rem;
                self.redraw().await?;
            }
            return Ok(());
        }

        if st.words.len() > 1
            && now.duration_since(self.last_rotate)
                >= Duration::from_secs(u64::from(st.config.rotate_secs.max(5)))
        {
            return self.step_word(1).await;
        }
        let span_secs = countdown_span_secs(&st);
        let wick_state = rem.map(|r| compute_wick(r, span_secs));
        if wick_state != self.last_wick_state {
            self.last_wick_state = wick_state;
            if self.is_showing_bar_text() {
                // Update only the `"front"` chrome PNG so `"overlay_text"` keeps scrolling smoothly
                // without resetting back to pixel 0 on every wick tick.
                let front = frame(&xpm(&self.renderer.render_chrome(wick_state)));
                self.bar.draw(vec![front], None).await?;
            } else {
                self.redraw().await?;
            }
        }
        Ok(())
    }

    pub async fn tick_flash(&mut self) -> Result<()> {
        if self.flash_every().is_none() {
            return Ok(());
        }
        self.flash_bright = !self.flash_bright;
        self.redraw().await?;
        self.maybe_chime();
        Ok(())
    }

    pub async fn handle_input(&mut self, ev: InputEvent) -> Result<()> {
        match ev {
            InputEvent::Disconnected => {
                if !self.yielded {
                    tracing::info!("the bar was unplugged");
                    self.yield_display();
                    self.unplugged = true;
                }
                return Ok(());
            }
            InputEvent::Connected => {
                // Still on the screen: only the connection dropped.
                if std::mem::take(&mut self.unplugged) && self.bar.is_showing(APP_NAME).await {
                    return self.take_display().await;
                }
                return Ok(());
            }
            InputEvent::Back => {
                self.in_other_app = false;
                if !self.yielded {
                    tracing::info!("Back pressed; yielding display to BUSY Bar");
                    self.yield_display();
                    self.bar.clear_all().await;
                }
                self.yielded_at = Instant::now();
                return Ok(());
            }
            InputEvent::SwitchMode(pos) => {
                // 0 = BUSY, 1 = CUSTOM, 2 = OFF, 3 = APPS, 4 = SETTINGS
                self.switch_pos = Some(pos);
                self.in_other_app = false;
                if pos != APPS_SWITCH_POS && !self.yielded {
                    tracing::info!(pos, "mode switch left Apps; yielding display");
                    self.yield_display();
                    self.bar.clear_all().await;
                }
                return Ok(());
            }
            InputEvent::WheelClick if self.yielded && self.switch_pos == Some(APPS_SWITCH_POS) => {
                self.in_other_app = true;
                return Ok(());
            }
            InputEvent::ButtonLong if self.yielded => {
                if self.switch_pos == Some(APPS_SWITCH_POS)
                    && !self.in_other_app
                    && !self.bar.is_showing(BAR_APP).await
                {
                    tracing::info!("Start held on Apps switcher; launching Vocab Dash display");
                    return self.take_display().await;
                }
                tracing::info!(
                    switch_pos = ?self.switch_pos,
                    in_other_app = self.in_other_app,
                    "Start held while yielded outside Apps switcher; ignoring"
                );
                return Ok(());
            }
            _ if self.yielded => return Ok(()),
            _ => {}
        }

        let Some(st) = self.state.clone() else {
            return Ok(());
        };
        let mode = self.effective_mode(&st);
        if mode == BusybarMode::Celebrating {
            if matches!(
                ev,
                InputEvent::WheelHoldEnd
                    | InputEvent::WheelPress
                    | InputEvent::WheelRelease
                    | InputEvent::ButtonPress
                    | InputEvent::ButtonRelease
            ) {
                return Ok(());
            }
            self.celebration_dismissed = true;
            let delta = if ev == InputEvent::WheelPrev { -1 } else { 1 };
            return self.step_word(delta).await;
        }
        match ev {
            InputEvent::WheelNext => {
                self.show_countdown_text = false;
                self.step_word(1).await?;
            }
            InputEvent::WheelPrev => {
                self.show_countdown_text = false;
                self.step_word(-1).await?;
            }
            InputEvent::WheelClick => {
                self.show_countdown_text = false;
                self.cycle_view();
                self.redraw().await?;
            }
            InputEvent::WheelHoldStart if mode == BusybarMode::Nudging => {
                self.try_snooze().await?;
            }
            InputEvent::WheelHoldStart => {
                if let Some(r) = self.remaining_secs(&st).filter(|&r| r > 0) {
                    self.show_countdown_text = true;
                    self.last_countdown_sec = Some(r);
                    self.redraw().await?;
                }
            }
            InputEvent::WheelHoldEnd => {
                if self.show_countdown_text {
                    self.show_countdown_text = false;
                    self.last_countdown_sec = None;
                    self.redraw().await?;
                }
            }
            InputEvent::ButtonShort if mode == BusybarMode::Nudging => self.sync_state().await?,
            InputEvent::ButtonShort => match st.config.button_action {
                BusybarButtonAction::PlayAudio => {
                    if let Err(e) = self.play_current_audio().await {
                        tracing::warn!("audio playback failed: {e:#}");
                    }
                }
                BusybarButtonAction::ToggleMeaning => {
                    self.show_countdown_text = false;
                    self.cycle_view();
                    self.redraw().await?;
                }
                BusybarButtonAction::NextWord => {
                    self.show_countdown_text = false;
                    self.step_word(1).await?;
                }
            },
            InputEvent::ButtonLong if mode == BusybarMode::Nudging => {
                self.try_snooze().await?;
            }
            InputEvent::ButtonLong => {
                self.show_countdown_text = false;
                self.cycle_view();
                self.redraw().await?;
            }
            InputEvent::Back
            | InputEvent::SwitchMode(_)
            | InputEvent::Connected
            | InputEvent::Disconnected
            | InputEvent::ButtonPress
            | InputEvent::ButtonRelease
            | InputEvent::WheelPress
            | InputEvent::WheelRelease => {}
        }
        Ok(())
    }

    async fn try_snooze(&mut self) -> Result<()> {
        if self.snooze_count >= MAX_SNOOZES {
            tracing::info!(
                snooze_count = self.snooze_count,
                max = MAX_SNOOZES,
                "max snoozes reached; refusing snooze"
            );
            return self.show_notice("NO SNOOZE".into()).await;
        }
        self.snooze_count += 1;
        tracing::info!(
            snooze = self.snooze_count,
            max = MAX_SNOOZES,
            mins = SNOOZE_MINS,
            "snoozing nudge"
        );
        // Quiet and shown before asking the server, so the hold is seen to have worked.
        self.bar.stop_audio().await;
        self.show_notice(format!("SNOOZE {}/{MAX_SNOOZES}", self.snooze_count))
            .await?;
        let next = self.server.snooze_nudge(SNOOZE_MINS).await?;
        self.apply_state(next).await
    }

    pub async fn step_delta(&mut self, delta: isize) -> Result<()> {
        if self.yielded || self.away {
            return Ok(());
        }
        let Some(st) = self.state.clone() else {
            return Ok(());
        };
        if self.effective_mode(&st) == BusybarMode::Celebrating {
            self.celebration_dismissed = true;
        }
        self.show_countdown_text = false;
        self.step_word(delta).await
    }

    pub async fn clear_display(&self) {
        self.bar.clear_all().await;
    }

    async fn step_word(&mut self, delta: isize) -> Result<()> {
        let Some(len) = self
            .state
            .as_ref()
            .map(|s| s.words.len())
            .filter(|&n| n > 0)
        else {
            return Ok(());
        };
        self.word_idx = (self.word_idx as isize + delta).rem_euclid(len as isize) as usize;
        self.view = FrontView::Word;
        self.last_rotate = Instant::now();
        self.redraw().await?;
        Ok(())
    }

    fn cycle_view(&mut self) {
        let has_reading = self
            .current_word()
            .is_some_and(|w| !w.reading.is_empty() && w.reading != w.spelling);
        self.view = match self.view {
            FrontView::Word if has_reading => FrontView::Reading,
            FrontView::Word | FrontView::Reading => FrontView::Meaning,
            FrontView::Meaning => FrontView::Word,
        };
        self.last_rotate = Instant::now();
    }

    async fn play_current_audio(&mut self) -> Result<()> {
        let Some(word) = self.current_word().cloned() else {
            return Ok(());
        };
        let Some(path) = word.audio_ogg_path() else {
            tracing::info!(vocab_id = word.vocab_id, spelling = %word.spelling, "word has no audio clip");
            return Ok(());
        };
        let rate = self.opts.audio_rate;
        let name = format!("word-{}-{rate}.wav", word.vocab_id);
        let wav = if let Some(cached) = self.wav_cache.get(&name) {
            cached.clone()
        } else {
            let ogg = self.server.fetch_bytes(&path).await?;
            let decoded =
                tokio::task::spawn_blocking(move || ogg_opus_to_wav(&ogg, rate)).await??;
            if self.wav_cache.len() >= 128 {
                self.wav_cache.clear();
            }
            self.wav_cache.insert(name.clone(), decoded.clone());
            decoded
        };
        tracing::info!(asset = %name, bytes = wav.len(), spelling = %word.spelling, "playing word audio");
        self.bar.upload_asset(&name, &wav).await?;
        if let Err(first_err) = self.bar.play_audio(&name).await {
            tracing::warn!(asset = %name, err = %first_err, "audio play failed; re-uploading and retrying once");
            self.bar.invalidate_asset(&name);
            tokio::time::sleep(Duration::from_millis(60)).await;
            self.bar.upload_asset(&name, &wav).await?;
            self.bar.play_audio(&name).await?;
        }
        Ok(())
    }

    async fn play_alarm(&mut self, sound: Sound) {
        let name = sound.name;
        let Ok(wav) = sound.wav() else { return };
        if self.bar.upload_asset(name, &wav).await.is_ok()
            && self.bar.play_after(name).await.is_err()
        {
            self.bar.invalidate_asset(name);
            tokio::time::sleep(Duration::from_millis(60)).await;
            if self.bar.upload_asset(name, &wav).await.is_ok() {
                let _ = self.bar.play_after(name).await;
            }
        }
    }

    fn maybe_chime(&mut self) {
        if self.next_chime.is_none() && self.opts.nudge_sound && self.is_nudging_alarm_active() {
            self.next_chime = Some(Instant::now());
        }
    }

    /// When the alarm's next noise is due.
    pub fn next_chime(&self) -> Option<Instant> {
        self.next_chime
    }

    /// Plays the alarm's next noise: a bell now and then, a few chirps more often after 30 s, and
    /// once out of patience, or when a session is left half done, anything at all with hardly a
    /// pause.
    pub async fn chime(&mut self) {
        if !self.is_nudging_alarm_active() {
            self.next_chime = None;
            self.notes.clear();
            return;
        }
        let now = Instant::now();
        let elapsed = now - *self.alarm_started.get_or_insert(now);
        if self.notes.is_empty() {
            let mood = if self.is_stalled_mid_session() || elapsed >= PATIENCE {
                Mood::Upset
            } else if elapsed >= Duration::from_secs(30) {
                Mood::Impatient
            } else {
                Mood::Asking
            };
            self.notes = phrase(mood, &mut rand::rng()).into();
        }
        if let Some((sound, rest)) = self.notes.pop_front() {
            self.next_chime = Some(now + sound.length() + rest);
            self.play_alarm(sound).await;
        }
    }

    /// How long until the light changes, less the less time is left: before the reminder is out of
    /// patience, or in a session before it's taken for left half done. `None` when it doesn't flash.
    pub fn flash_every(&self) -> Option<Duration> {
        if self.is_stalled_mid_session() {
            return Some(flash_duration(0.0, FLASH_SLOWEST));
        }
        let left = |spent: Duration, of: Duration| 1.0 - spent.as_secs_f64() / of.as_secs_f64();
        if self.is_nudging_alarm_active() {
            let spent = self.alarm_started.map_or(Duration::ZERO, |at| at.elapsed());
            return Some(flash_duration(left(spent, PATIENCE), FLASH_SLOWEST));
        }
        let in_session = !self.yielded
            && !self.away
            && self
                .state
                .as_ref()
                .is_some_and(|s| s.mode == BusybarMode::Nudging);
        let (_, reviewed) = self.last_review_progress.filter(|_| in_session)?;
        (reviewed.elapsed() < STALL_AFTER)
            .then(|| flash_duration(left(reviewed.elapsed(), STALL_AFTER), FLASH_REVIEWED))
    }

    fn outside_active_hours(&self, st: &BusybarState) -> bool {
        if !self.opts.blank_outside_active_hours
            || st.config.nudge_from_hour == st.config.nudge_until_hour
        {
            return false;
        }
        let h = chrono::Local::now().hour() as u8;
        let (from, until) = (st.config.nudge_from_hour, st.config.nudge_until_hour);
        if from < until {
            !(from..until).contains(&h)
        } else {
            !(h >= from || h < until)
        }
    }

    async fn redraw(&mut self) -> Result<()> {
        let Some(st) = self.state.clone() else {
            return Ok(());
        };
        let back = rect("back_blank", "back", 0, 0, 160, 80, BLACK);
        let blank_overlay = scrolling_text("overlay_text", 3, 8, 66, " ", TRANSPARENT);

        // Every mode renders into the exact same `["front", "overlay_text", "back_blank"]` layout
        // so `BusybarClient::draw` updates in place with zero `DELETE` and zero screen flash.
        let (rgb, overlay, led): (Vec<u8>, _, Option<String>) = if !st.config.enabled
            || self.away
            || self.outside_active_hours(&st)
        {
            let rgb = self.renderer.render_banner(RGB_BLACK, RGB_BLACK, "", None);
            (rgb, blank_overlay, Some(BLACK.to_string()))
        } else if let Some(label) = self.notice_label() {
            let rgb = self
                .renderer
                .render_banner(RGB_BLACK, RGB_GOLD, &label, None);
            (rgb, blank_overlay, Some(BLACK.to_string()))
        } else {
            match self.effective_mode(&st) {
                BusybarMode::Nudging if st.nudge.done == 0 => {
                    let (bg, fg, led) = if self.flash_bright {
                        (RGB_AMBER, RGB_BLACK, GOLD)
                    } else {
                        (RGB_BLACK, RGB_GOLD, AMBER)
                    };
                    let label = format!("REVIEW 0/{}", st.nudge.target.max(1));
                    let rgb = self.renderer.render_banner(bg, fg, &label, None);
                    (rgb, blank_overlay, Some(led.to_string()))
                }
                BusybarMode::Nudging => {
                    let target = st.nudge.target.max(1);
                    let fill_w = ((u64::from(st.nudge.done.min(target)) * 72) / u64::from(target))
                        .max(2) as u32;
                    let (bg, fg, trk, fil, label, led) = if self.is_stalled_mid_session() {
                        let (bg, fg, fil, led) = if self.flash_bright {
                            (RGB_RED, RGB_BLACK, RGB_BLACK, RED)
                        } else {
                            (RGB_BLACK, RGB_RED, RGB_RED, ORANGE_RED)
                        };
                        (
                            bg,
                            fg,
                            RGB_DARK_RED,
                            fil,
                            format!("FINISH {}/{target}", st.nudge.done),
                            led.to_string(),
                        )
                    } else {
                        let accent = st.config.language.accent_rgb();
                        let track = [accent[0] / 4, accent[1] / 4, accent[2] / 4];
                        (
                            RGB_BLACK,
                            RGB_WHITE,
                            track,
                            accent,
                            format!("{}/{target}", st.nudge.done),
                            if self.flash_bright {
                                st.config.language.accent_rgba()
                            } else {
                                BLACK.to_string()
                            },
                        )
                    };
                    let rgb = self
                        .renderer
                        .render_banner(bg, fg, &label, Some((trk, fil, fill_w)));
                    (rgb, blank_overlay, Some(led))
                }
                BusybarMode::Celebrating => {
                    let label = format!("DONE {}/{}", st.nudge.done, st.nudge.target.max(1));
                    let rgb = self
                        .renderer
                        .render_banner(RGB_EMERALD, RGB_BLACK, &label, None);
                    (rgb, blank_overlay, Some(EMERALD.to_string()))
                }
                BusybarMode::Ambient => {
                    let rem = self.remaining_secs(&st).filter(|&r| r > 0);
                    let span_secs = countdown_span_secs(&st);
                    let wick_px = rem.map(|r| compute_wick(r, span_secs));
                    self.last_wick_state = wick_px;

                    if self.show_countdown_text
                        && let Some(r) = rem
                        && let Some(wp) = wick_px
                    {
                        let rgb =
                            self.renderer
                                .render_countdown(&format_countdown(r), wp.fill_rgb, wp);
                        (rgb, blank_overlay, Some(BLACK.to_string()))
                    } else if let Some(word) = self.current_word().cloned() {
                        if let Some(text) = bar_text(&word, self.view) {
                            let color = rgba_hex(self.view.color_rgb(word.language));
                            let rgb = self.renderer.render_chrome(wick_px);
                            let overlay = scrolling_text(
                                "overlay_text",
                                3,
                                8,
                                if rem.is_some() { 66 } else { 68 },
                                &text,
                                &color,
                            );
                            (rgb, overlay, Some(BLACK.to_string()))
                        } else {
                            let rgb = self.renderer.render_front(
                                word.language,
                                &word.spelling,
                                &word.reading,
                                &word.meaning,
                                self.view,
                                wick_px,
                            );
                            (rgb, blank_overlay, Some(BLACK.to_string()))
                        }
                    } else {
                        let rgb = self.renderer.render_front(
                            st.config.language,
                            "",
                            "",
                            "ALL CAUGHT UP",
                            FrontView::Meaning,
                            wick_px,
                        );
                        (rgb, blank_overlay, Some(BLACK.to_string()))
                    }
                }
            }
        };
        self.bar
            .draw(vec![frame(&xpm(&rgb)), overlay, back], led.as_deref())
            .await
    }
}

fn countdown_span_secs(st: &BusybarState) -> f32 {
    if st.nudge.snoozed_until.is_some() {
        f32::from(SNOOZE_MINS) * 60.0
    } else {
        f32::from(st.config.nudge_every_mins.max(1)) * 60.0
    }
}

/// Smooth Green → Yellow → Red RGB triplet tuned for saturated RGB LED primaries as remaining time
/// drains from `100%` → `50%` → `0%`.
fn countdown_rgb(remaining_secs: i64, span_secs: f32) -> [u8; 3] {
    let frac = (remaining_secs as f32 / span_secs.max(1.0)).clamp(0.0, 1.0);
    let lerp = |a: u8, b: u8, t: f32| -> u8 {
        (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u8
    };
    const GREEN: [u8; 3] = [0, 230, 64]; // #00E640
    const YELLOW: [u8; 3] = [255, 208, 0]; // #FFD000
    const RED: [u8; 3] = [255, 24, 0]; // #FF1800
    let (from, to, t) = if frac >= 0.5 {
        (YELLOW, GREEN, (frac - 0.5) * 2.0)
    } else {
        (RED, YELLOW, frac * 2.0)
    };
    [
        lerp(from[0], to[0], t),
        lerp(from[1], to[1], t),
        lerp(from[2], to[2], t),
    ]
}

fn rgba_hex([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02X}{g:02X}{b:02X}FF")
}

pub fn countdown_color(remaining_secs: i64, span_secs: f32) -> String {
    rgba_hex(countdown_rgb(remaining_secs, span_secs))
}

pub fn format_countdown(remaining_secs: i64) -> String {
    let rem = remaining_secs.max(0);
    if rem >= 3600 {
        format!("{}h{:02}", rem / 3600, (rem % 3600) / 60)
    } else {
        format!("{:02}:{:02}", rem / 60, rem % 60)
    }
}

fn compute_wick(remaining_secs: i64, span_secs: f32) -> WickPixels {
    let exact_h = ((remaining_secs as f32) / span_secs.max(1.0)).clamp(0.0, 1.0) * 16.0;
    let rgb = countdown_rgb(remaining_secs, span_secs);
    let full_h = (exact_h.floor() as u32).min(16);
    let frac = exact_h - (full_h as f32);
    // Gamma-curved sub-pixel brightness for the single transitioning LED above `full_h`
    // (quantized in 1/8 steps so updates happen smoothly without spamming redraws every second).
    let tip_rgb = if full_h < 16 {
        let level = ((frac.powf(1.8) * 8.0).round() / 8.0).clamp(0.0, 1.0);
        let min_visible = if full_h == 0 && remaining_secs > 0 {
            0.25
        } else {
            0.0
        };
        let bright = level.max(min_visible);
        if bright > 0.0 {
            Some([
                (f32::from(rgb[0]) * bright).round() as u8,
                (f32::from(rgb[1]) * bright).round() as u8,
                (f32::from(rgb[2]) * bright).round() as u8,
            ])
        } else {
            None
        }
    } else {
        None
    };
    WickPixels {
        full_h,
        fill_rgb: rgb,
        tip_rgb,
    }
}

/// What the bar shows in its own font, scrolling if it's wider than the screen, rather than drawn
/// here: a long meaning, and a word over five letters, which would have to be drawn too small to
/// read. The font's square letters are 11 pixels wide, so six stay still.
fn bar_text(word: &BusybarWord, view: FrontView) -> Option<String> {
    let text = match view {
        FrontView::Meaning => {
            let meaning = sanitize_scroll_ascii(&word.meaning);
            return (meaning.is_ascii() && meaning.len() > 10)
                .then(|| format!("{meaning}   --   "));
        }
        FrontView::Reading if !word.reading.is_empty() => word.reading.trim(),
        _ => word.spelling.trim(),
    };
    let letters = text.chars().count();
    match letters {
        _ if !has_square_letters(text) => None,
        0..=5 => None,
        6 => Some(text.to_string()),
        _ => Some(format!("{text}   ")),
    }
}

fn sanitize_scroll_ascii(s: &str) -> String {
    s.trim()
        .replace(['\u{2018}', '\u{2019}'], "'")
        .replace(['\u{201C}', '\u{201D}'], "\"")
        .replace(['\u{2013}', '\u{2014}'], "-")
        .replace('\u{2026}', "...")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_words_use_the_bars_font() {
        let shown = |spelling: &str, reading: &str, view| {
            let word = BusybarWord {
                vocab_id: 1,
                language: crate::model::Language::Japanese,
                spelling: spelling.into(),
                reading: reading.into(),
                meaning: "don\u{2019}t worry about it".into(),
                clip_id: None,
            };
            bar_text(&word, view)
        };
        use FrontView::{Meaning, Reading, Word};
        assert_eq!(shown("恥ずかしい", "はずかしい", Word), None);
        assert_eq!(
            shown("飛行機雲六字", "", Word).as_deref(),
            Some("飛行機雲六字")
        );
        assert_eq!(
            shown("気になさらないで", "", Reading).as_deref(),
            Some("気になさらないで   ")
        );
        // The reading is judged by its own length.
        assert!(shown("図書館", "としょかん", Reading).is_none());
        assert!(shown("飛行機雲", "ひこうきぐも", Reading).is_some());
        assert_eq!(shown("bibliothèque", "", Word), None);
        assert_eq!(
            shown("日", "", Meaning).as_deref(),
            Some("don't worry about it   --   ")
        );
    }

    #[test]
    fn flashes_faster_the_less_time_is_left() {
        let flashes: Vec<u128> = [1.0, 0.75, 0.5, 0.25, 0.0, -1.0]
            .map(|left| flash_duration(left, FLASH_SLOWEST).as_millis())
            .to_vec();
        assert_eq!((flashes[0], flashes[4], flashes[5]), (750, 170, 170));
        assert!(flashes[..5].is_sorted_by(|a, b| a > b));
    }

    #[test]
    fn countdown_gradient_and_subpixel_wick() {
        assert_eq!(countdown_color(3600, 3600.0), "#00E640FF");
        assert_eq!(countdown_color(1800, 3600.0), "#FFD000FF");
        assert_eq!(countdown_color(0, 3600.0), "#FF1800FF");
        assert_eq!(format_countdown(147), "02:27");
        assert_eq!(format_countdown(3720), "1h02");
        let mid = compute_wick(1012, 3600.0); // 4.5 LEDs -> 4 full + 1 dimmed tip
        assert_eq!(mid.full_h, 4);
        assert!(mid.tip_rgb.is_some());
        assert_eq!(
            sanitize_scroll_ascii("don\u{2019}t \u{2014} wait\u{2026}"),
            "don't - wait..."
        );
    }
}

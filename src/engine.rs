//! Display state machine coordinating ambient vocab cards, countdown wick/beat, due-nudge
//! alarm, live review progress, celebration, and spoken pronunciation audio.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use anyhow::Result;
use chrono::{DateTime, Timelike, Utc};

use crate::audio::{
    ogg_opus_to_wav, synth_done_wav, synth_nudge_stage1_wav, synth_nudge_stage2_wav,
    synth_nudge_stage3_variant_wav,
};
use crate::busybar::{BusybarClient, InputEvent, image, rect, scrolling_text};
use crate::model::{BusybarButtonAction, BusybarMode, BusybarState, BusybarWord};
use crate::render::{FrontView, LedRenderer, WickPixels, has_square_letters};
use crate::server::VocabDashClient;

const STALL_AFTER: Duration = Duration::from_secs(120);
/// Stop screaming if the user still hasn't graded a card 5 min after `STALL_AFTER` (7 min total).
const STALL_GIVE_UP_AFTER: Duration = Duration::from_secs(420);
const SNOOZE_MINS: u16 = 5;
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
enum ChimeKind {
    Stage1,
    Stage2,
    Stage3(usize),
    Done,
}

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
    alarm_started: Option<Instant>,
    chime_count: u32,
    last_nudge_chime: Option<Instant>,
    last_review_progress: Option<(u32, Instant)>,
    stalled_gave_up: bool,
    snooze_count: u8,
    celebrated_at: Option<DateTime<Utc>>,
    celebration_started: Option<Instant>,
    celebration_dismissed: bool,
    due_fetched_for: Option<DateTime<Utc>>,
    png_cache: HashMap<String, Vec<u8>>,
    wav_cache: HashMap<String, Vec<u8>>,
    front_slot: bool,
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
            alarm_started: None,
            chime_count: 0,
            last_nudge_chime: None,
            last_review_progress: None,
            stalled_gave_up: false,
            snooze_count: 0,
            celebrated_at: None,
            celebration_started: None,
            celebration_dismissed: false,
            due_fetched_for: None,
            png_cache: HashMap::new(),
            wav_cache: HashMap::new(),
            front_slot: false,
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
            self.chime_count = 0;
            self.last_nudge_chime = None;
            if !self.yielded {
                self.redraw().await?;
            }
        } else if !self.yielded {
            if self.is_nudging_alarm_active() {
                self.alarm_started = Some(Instant::now());
                self.chime_count = 0;
                self.last_nudge_chime = None;
            }
            self.redraw().await?;
            self.maybe_chime().await;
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
            self.chime_count = 0;
            self.last_nudge_chime = None;
            self.last_review_progress = None;
            self.stalled_gave_up = false;
            self.flash_bright = true;
        } else if next.nudge.done == 0 {
            self.last_review_progress = None;
            self.stalled_gave_up = false;
            if entering_alarm {
                self.alarm_started = Some(Instant::now());
                self.chime_count = 0;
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
                self.chime_count = 0;
                self.last_nudge_chime = None;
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
        if next.nudge.due_count == 0 {
            self.snooze_count = 0;
        }

        let next_mode = next.mode;
        let next_enabled = next.config.enabled;
        self.state = Some(next);
        if self.yielded {
            return Ok(());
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
                        let slot = self.render_chrome_png_slot(wick_state).await?;
                        self.bar.draw(vec![image("front", slot)], None).await?;
                    } else {
                        self.redraw().await?;
                    }
                }
            }
        } else {
            self.redraw().await?;
        }

        if entering_done {
            self.play_synth_chime(ChimeKind::Done).await;
        } else if entering_alarm {
            self.maybe_chime().await;
        }
        self.prefetch_next().await;
        Ok(())
    }

    pub async fn tick_1s(&mut self) -> Result<()> {
        if self.yielded || self.away {
            return Ok(());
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
                self.prefetch_next().await;
            }
            return Ok(());
        }
        if self.is_stalled_timed_out(&st) && !self.stalled_gave_up {
            tracing::info!("stalled review alarm timed out after 5m; returning to Ambient");
            self.stalled_gave_up = true;
            self.alarm_started = None;
            self.chime_count = 0;
            self.last_nudge_chime = None;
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
                let slot = self.render_chrome_png_slot(wick_state).await?;
                self.bar.draw(vec![image("front", slot)], None).await?;
            } else {
                self.redraw().await?;
            }
        }
        Ok(())
    }

    pub async fn tick_nudge_flash(&mut self) -> Result<()> {
        if !self.is_nudging_alarm_active() {
            return Ok(());
        }
        self.flash_bright = !self.flash_bright;
        self.redraw().await?;
        self.maybe_chime().await;
        Ok(())
    }

    pub async fn handle_input(&mut self, ev: InputEvent) -> Result<()> {
        match ev {
            InputEvent::Back => {
                if !self.yielded {
                    tracing::info!("Back pressed; yielding display to BUSY Bar");
                    self.yielded = true;
                    self.show_countdown_text = false;
                    self.in_other_app = false;
                    self.alarm_started = None;
                    self.chime_count = 0;
                    self.last_nudge_chime = None;
                    self.bar.clear_all().await;
                } else {
                    self.in_other_app = false;
                }
                return Ok(());
            }
            InputEvent::SwitchMode(pos) => {
                // 0 = BUSY, 1 = CUSTOM, 2 = OFF, 3 = APPS, 4 = SETTINGS
                self.switch_pos = Some(pos);
                self.in_other_app = false;
                if pos != APPS_SWITCH_POS && !self.yielded {
                    tracing::info!(pos, "mode switch left Apps; yielding display");
                    self.yielded = true;
                    self.show_countdown_text = false;
                    self.alarm_started = None;
                    self.chime_count = 0;
                    self.last_nudge_chime = None;
                    self.bar.clear_all().await;
                }
                return Ok(());
            }
            InputEvent::WheelClick if self.yielded && self.switch_pos == Some(APPS_SWITCH_POS) => {
                self.in_other_app = true;
                return Ok(());
            }
            InputEvent::ButtonLong if self.yielded => {
                if self.switch_pos == Some(APPS_SWITCH_POS) && !self.in_other_app {
                    tracing::info!("Start held on Apps switcher; launching Vocab Dash display");
                    self.yielded = false;
                    if self.is_nudging_alarm_active() {
                        self.alarm_started = Some(Instant::now());
                        self.chime_count = 0;
                        self.last_nudge_chime = None;
                    }
                    self.redraw().await?;
                    self.maybe_chime().await;
                    return Ok(());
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
            if self.opts.nudge_sound {
                let v = (self.chime_count as usize) % 5;
                self.chime_count = self.chime_count.saturating_add(1);
                self.play_synth_chime(ChimeKind::Stage3(v)).await;
            }
            return Ok(());
        }
        self.snooze_count += 1;
        tracing::info!(
            snooze = self.snooze_count,
            max = MAX_SNOOZES,
            mins = SNOOZE_MINS,
            "snoozing nudge"
        );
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
        self.prefetch_next().await;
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

    async fn upload_live_front_png(&mut self, png: &[u8]) -> Result<&'static str> {
        self.front_slot = !self.front_slot;
        let slot = if self.front_slot {
            "live-a.png"
        } else {
            "live-b.png"
        };
        self.bar.upload_asset_force(slot, png).await?;
        Ok(slot)
    }

    async fn render_word_png_slot(
        &mut self,
        word: &BusybarWord,
        view: FrontView,
        wick: Option<WickPixels>,
    ) -> Result<&'static str> {
        let key = format!("f2-{}-{}-{wick:?}", word.vocab_id, view.as_str());
        let png = if let Some(cached) = self.png_cache.get(&key) {
            cached.clone()
        } else {
            let rendered = self.renderer.render_front_png(
                word.language,
                &word.spelling,
                &word.reading,
                &word.meaning,
                view,
                wick,
            )?;
            if self.png_cache.len() >= 256 {
                self.png_cache.clear();
            }
            self.png_cache.insert(key, rendered.clone());
            rendered
        };
        self.upload_live_front_png(&png).await
    }

    async fn render_chrome_png_slot(&mut self, wick: Option<WickPixels>) -> Result<&'static str> {
        let key = format!("chrome2-{wick:?}");
        let png = if let Some(cached) = self.png_cache.get(&key) {
            cached.clone()
        } else {
            let rendered = self.renderer.render_chrome_png(wick)?;
            if self.png_cache.len() >= 256 {
                self.png_cache.clear();
            }
            self.png_cache.insert(key, rendered.clone());
            rendered
        };
        self.upload_live_front_png(&png).await
    }

    async fn prefetch_next(&mut self) {
        let Some(st) = self.state.clone() else { return };
        if st.mode == BusybarMode::Ambient && st.words.len() > 1 {
            let next = st.words[(self.word_idx + 1) % st.words.len()].clone();
            let wick = self
                .remaining_secs(&st)
                .filter(|&r| r > 0)
                .map(|r| compute_wick(r, countdown_span_secs(&st)));
            let key = format!("f2-{}-word-{wick:?}", next.vocab_id);
            if !self.png_cache.contains_key(&key)
                && let Ok(rendered) = self.renderer.render_front_png(
                    next.language,
                    &next.spelling,
                    &next.reading,
                    &next.meaning,
                    FrontView::Word,
                    wick,
                )
            {
                if self.png_cache.len() >= 256 {
                    self.png_cache.clear();
                }
                self.png_cache.insert(key, rendered);
            }
        }
    }

    async fn play_synth_chime(&mut self, kind: ChimeKind) {
        let rate = self.opts.audio_rate;
        let name = match kind {
            ChimeKind::Stage1 => format!("chime-s1-{rate}.wav"),
            ChimeKind::Stage2 => format!("chime-s2-{rate}.wav"),
            ChimeKind::Stage3(v) => format!("chime-s3-{v}-{rate}.wav"),
            ChimeKind::Done => format!("chime-done-{rate}.wav"),
        };
        let wav = if let Some(cached) = self.wav_cache.get(&name) {
            cached.clone()
        } else {
            let synth = match kind {
                ChimeKind::Stage1 => synth_nudge_stage1_wav(rate),
                ChimeKind::Stage2 => synth_nudge_stage2_wav(rate),
                ChimeKind::Stage3(v) => synth_nudge_stage3_variant_wav(rate, v),
                ChimeKind::Done => synth_done_wav(rate),
            };
            let Ok(bytes) = synth else { return };
            if self.wav_cache.len() >= 128 {
                self.wav_cache.clear();
            }
            self.wav_cache.insert(name.clone(), bytes.clone());
            bytes
        };
        if self.bar.upload_asset(&name, &wav).await.is_ok()
            && self.bar.play_audio(&name).await.is_err()
        {
            self.bar.invalidate_asset(&name);
            tokio::time::sleep(Duration::from_millis(60)).await;
            if self.bar.upload_asset(&name, &wav).await.is_ok() {
                let _ = self.bar.play_audio(&name).await;
            }
        }
    }

    async fn maybe_chime(&mut self) {
        if !self.opts.nudge_sound || !self.is_nudging_alarm_active() {
            return;
        }
        let now = Instant::now();
        let started = *self.alarm_started.get_or_insert(now);
        let elapsed = now.duration_since(started);
        let stalled = self.is_stalled_mid_session();

        // 3-stage escalation with varied Stage 3 motifs + unpredictable cadence:
        //   Stage 1 (0–30 s):   crisp bell chime every ~10 s
        //   Stage 2 (30–90 s):  loud bright triple-chirp every ~6 s
        //   Stage 3 (90 s+ or stalled mid-session): 5 distinct 1.9–3.45 kHz motifs at 2.4–4.5 s
        const S3_ORDER: [usize; 10] = [0, 3, 1, 4, 2, 1, 3, 0, 4, 2];
        const S3_GAPS_MS: [u64; 7] = [2_400, 3_900, 2_800, 4_500, 3_150, 2_550, 4_150];

        let count = self.chime_count as usize;
        let (kind, interval) = if stalled || elapsed >= Duration::from_secs(90) {
            (
                ChimeKind::Stage3(S3_ORDER[count % S3_ORDER.len()]),
                Duration::from_millis(S3_GAPS_MS[count % S3_GAPS_MS.len()]),
            )
        } else if elapsed >= Duration::from_secs(30) {
            let jitter_ms = [0u64, 500, 950][count % 3];
            (ChimeKind::Stage2, Duration::from_millis(5_500 + jitter_ms))
        } else {
            let jitter_ms = [0u64, 650, 1_100][count % 3];
            (ChimeKind::Stage1, Duration::from_millis(9_400 + jitter_ms))
        };
        if self
            .last_nudge_chime
            .is_some_and(|t| now.duration_since(t) < interval)
        {
            return;
        }
        self.last_nudge_chime = Some(now);
        self.chime_count = self.chime_count.saturating_add(1);
        self.play_synth_chime(kind).await;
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
        let (slot, overlay, led): (&'static str, _, Option<String>) = if !st.config.enabled
            || self.away
            || self.outside_active_hours(&st)
        {
            let png = self
                .renderer
                .render_banner_png(RGB_BLACK, RGB_BLACK, "", None)?;
            (
                self.upload_live_front_png(&png).await?,
                blank_overlay,
                Some(BLACK.to_string()),
            )
        } else {
            match self.effective_mode(&st) {
                BusybarMode::Nudging if st.nudge.done == 0 => {
                    let (bg, fg, led) = if self.flash_bright {
                        (RGB_AMBER, RGB_BLACK, GOLD)
                    } else {
                        (RGB_BLACK, RGB_GOLD, AMBER)
                    };
                    let label = format!("REVIEW 0/{}", st.nudge.target.max(1));
                    let png = self.renderer.render_banner_png(bg, fg, &label, None)?;
                    (
                        self.upload_live_front_png(&png).await?,
                        blank_overlay,
                        Some(led.to_string()),
                    )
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
                            st.config.language.accent_rgba(),
                        )
                    };
                    let png = self.renderer.render_banner_png(
                        bg,
                        fg,
                        &label,
                        Some((trk, fil, fill_w)),
                    )?;
                    (
                        self.upload_live_front_png(&png).await?,
                        blank_overlay,
                        Some(led),
                    )
                }
                BusybarMode::Celebrating => {
                    let label = format!("DONE {}/{}", st.nudge.done, st.nudge.target.max(1));
                    let png =
                        self.renderer
                            .render_banner_png(RGB_EMERALD, RGB_BLACK, &label, None)?;
                    (
                        self.upload_live_front_png(&png).await?,
                        blank_overlay,
                        Some(EMERALD.to_string()),
                    )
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
                        let png = self.renderer.render_countdown_png(
                            &format_countdown(r),
                            wp.fill_rgb,
                            wp,
                        )?;
                        (
                            self.upload_live_front_png(&png).await?,
                            blank_overlay,
                            Some(BLACK.to_string()),
                        )
                    } else if let Some(word) = self.current_word().cloned() {
                        if let Some(text) = bar_text(&word, self.view) {
                            let color = rgba_hex(self.view.color_rgb(word.language));
                            let slot = self.render_chrome_png_slot(wick_px).await?;
                            let overlay = scrolling_text(
                                "overlay_text",
                                3,
                                8,
                                if rem.is_some() { 66 } else { 68 },
                                &text,
                                &color,
                            );
                            (slot, overlay, Some(BLACK.to_string()))
                        } else {
                            let slot = self.render_word_png_slot(&word, self.view, wick_px).await?;
                            (slot, blank_overlay, Some(BLACK.to_string()))
                        }
                    } else {
                        let png = self.renderer.render_front_png(
                            st.config.language,
                            "",
                            "",
                            "ALL CAUGHT UP",
                            FrontView::Meaning,
                            wick_px,
                        )?;
                        (
                            self.upload_live_front_png(&png).await?,
                            blank_overlay,
                            Some(BLACK.to_string()),
                        )
                    }
                }
            }
        };
        self.bar
            .draw(vec![image("front", slot), overlay, back], led.as_deref())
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

//! Wire DTOs for Vocab Dash's `/api/v1/busybar/*` JSON + SSE API.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    #[serde(rename = "ja")]
    Japanese,
    #[serde(rename = "he")]
    Hebrew,
    #[serde(rename = "es")]
    Spanish,
    #[serde(rename = "fr")]
    French,
    #[serde(rename = "ko")]
    Korean,
    #[serde(rename = "zh")]
    Chinese,
    #[serde(rename = "te")]
    Telugu,
    #[serde(rename = "hi")]
    Hindi,
    #[serde(rename = "ase")]
    Asl,
    #[serde(rename = "tlh")]
    Klingon,
}

impl Language {
    pub fn code(self) -> &'static str {
        match self {
            Self::Japanese => "ja",
            Self::Hebrew => "he",
            Self::Spanish => "es",
            Self::French => "fr",
            Self::Korean => "ko",
            Self::Chinese => "zh",
            Self::Telugu => "te",
            Self::Hindi => "hi",
            Self::Asl => "ase",
            Self::Klingon => "tlh",
        }
    }

    pub fn accent_rgb(self) -> [u8; 3] {
        match self {
            Self::Japanese => [129, 140, 248],
            Self::Hebrew => [245, 158, 11],
            Self::Spanish => [20, 184, 166],
            Self::French => [167, 139, 250],
            Self::Korean => [251, 113, 133],
            Self::Chinese => [250, 204, 21],
            Self::Telugu => [52, 211, 153],
            Self::Hindi => [56, 189, 248],
            Self::Asl => [96, 165, 250],
            Self::Klingon => [249, 115, 22],
        }
    }

    pub fn accent_rgba(self) -> String {
        let [r, g, b] = self.accent_rgb();
        format!("#{r:02X}{g:02X}{b:02X}FF")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BusybarButtonAction {
    #[default]
    PlayAudio,
    ToggleMeaning,
    NextWord,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BusybarMode {
    #[default]
    Ambient,
    Nudging,
    Celebrating,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusybarConfig {
    pub enabled: bool,
    pub language: Language,
    pub rotate_secs: u16,
    pub button_action: BusybarButtonAction,
    pub nudge_enabled: bool,
    pub nudge_every_mins: u16,
    pub nudge_from_hour: u8,
    pub nudge_until_hour: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusybarWord {
    pub vocab_id: i64,
    pub language: Language,
    pub spelling: String,
    pub reading: String,
    pub meaning: String,
    #[serde(default)]
    pub clip_id: Option<String>,
}

impl BusybarWord {
    pub fn audio_ogg_path(&self) -> Option<String> {
        self.clip_id
            .as_deref()
            .map(|id| format!("/audio/{}/{id}.ogg", self.language.code()))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusybarNudgeState {
    pub target: u32,
    pub done: u32,
    #[serde(default)]
    pub next_nudge_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub snoozed_until: Option<DateTime<Utc>>,
    #[serde(default)]
    pub completed_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub due_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusybarState {
    pub mode: BusybarMode,
    pub nudge: BusybarNudgeState,
    /// Only in `/state`: an event leaves them out.
    #[serde(default)]
    pub words: Vec<BusybarWord>,
    pub config: BusybarConfig,
    pub server_time: DateTime<Utc>,
}

impl BusybarState {
    /// The state an event carries, without its words. `None` from a server before 0.11.5, whose
    /// events say only that something changed.
    pub fn from_event(data: &str) -> Option<Self> {
        serde_json::from_str(data).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_carry_the_state_from_0_11_5() {
        let new = r#"{"kind":"review","at":"2026-12-25T03:30:00.123456789Z","mode":"nudging",
            "nudge":{"target":5,"done":2,"started_at":"2026-12-25T03:29:00Z","next_nudge_at":null,
                "snoozed_until":null,"completed_at":null,"due_count":24,"streak_days":3,"reviews_today":7},
            "config":{"enabled":true,"language":"ja","word_pool":"due","rotate_secs":30,
                "button_action":"play_audio","nudge_enabled":true,"nudge_every_mins":30,
                "nudge_session_size":5,"nudge_from_hour":11,"nudge_until_hour":24},
            "server_time":"2026-12-25T03:30:00.123456789Z"}"#;
        let state = BusybarState::from_event(new).expect("a state");
        assert_eq!((state.nudge.done, state.nudge.target), (2, 5));
        assert!(state.words.is_empty());
        let old = r#"{"kind":"review","at":"2026-12-25T03:30:00Z"}"#;
        assert_eq!(BusybarState::from_event(old), None);
    }
}

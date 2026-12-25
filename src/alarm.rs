//! The reminder's alarm: single noises, the ones the app on the bar plays (`app/scripts/sounds.mjs`
//! makes them), strung together at random so it can't be got used to. `phrase` in
//! `app/src/logic.ts` does the same.

use std::ops::Range;
use std::time::Duration;

use anyhow::Result;
use rand::seq::IndexedRandom;
use rand::{Rng, RngExt};

use crate::audio::{DEFAULT_SAMPLE_RATE, encode_mono_wav};

/// Raw 16-bit mono at 44.1 kHz.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sound {
    pub name: &'static str,
    snd: &'static [u8],
}

macro_rules! sounds {
    ($($name:literal),*) => {
        &[$(Sound {
            name: concat!("alarm-", $name, ".wav"),
            snd: include_bytes!(concat!("../app/src/sounds/", $name, ".snd")),
        }),*]
    };
}

const BELLS: &[Sound] = sounds!["bell0", "bell1", "bell2", "bell3", "bell4", "bell5"];
const CHIRPS: &[Sound] = sounds!["chirp0", "chirp1", "chirp2", "chirp3", "chirp4", "chirp5"];
const BEEPS: &[Sound] = sounds![
    "beep0", "beep1", "beep2", "beep3", "beep4", "beep5", "beep6", "beep7"
];
const BLIPS: &[Sound] = sounds!["blip0", "blip1", "blip2"];
const WHOOPS: &[Sound] = sounds!["whoop0", "whoop1", "whoop2", "whoop3", "whoop4", "whoop5"];
const BUZZES: &[Sound] = sounds!["buzz0", "buzz1", "buzz2", "buzz3"];
const CLASHES: &[Sound] = sounds!["clash0", "clash1", "clash2"];
pub const DONE: Sound = sounds!["done"][0];

impl Sound {
    /// How long it takes. The bar ends one on a boundary of its buffer.
    pub fn length(self) -> Duration {
        let samples = self.snd.len() as f64 / 2.0;
        Duration::from_secs_f64(samples / f64::from(DEFAULT_SAMPLE_RATE))
            + Duration::from_millis(50)
    }

    pub fn wav(self) -> Result<Vec<u8>> {
        let bytes = self.snd.as_chunks().0.iter();
        let samples: Vec<i16> = bytes.map(|b| i16::from_le_bytes(*b)).collect();
        encode_mono_wav(&samples, DEFAULT_SAMPLE_RATE)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mood {
    Asking,
    Impatient,
    Upset,
}

/// The next few noises, each with the silence after it: which, how many, how far apart and how long
/// until the next few are all random.
pub fn phrase(mood: Mood, rng: &mut impl Rng) -> Vec<(Sound, Duration)> {
    let ms =
        |rng: &mut _, range: Range<u64>| Duration::from_millis(RngExt::random_range(rng, range));
    let kinds: &[&[Sound]] = match mood {
        Mood::Asking => &[BELLS],
        Mood::Impatient => &[CHIRPS],
        // Now and then a volley of beeps, or else anything.
        Mood::Upset if rng.random_bool(0.35) => &[BEEPS, BLIPS],
        Mood::Upset => &[BEEPS, BLIPS, WHOOPS, BUZZES, CLASHES],
    };
    let sounds = kinds.concat();
    let count = match mood {
        Mood::Asking => rng.random_range(2..4),
        Mood::Impatient => rng.random_range(2..6),
        Mood::Upset => rng.random_range(1..10),
    };
    let mut notes: Vec<(Sound, Duration)> = Vec::new();
    while notes.len() < count {
        let last = notes.last().map(|(sound, _)| *sound);
        let rest = if mood == Mood::Upset { 0..130 } else { 20..90 };
        match sounds.choose(rng) {
            Some(sound) if last != Some(*sound) => notes.push((*sound, ms(rng, rest))),
            _ => {}
        }
    }
    let wait = match mood {
        Mood::Asking => 7_000..12_500,
        Mood::Impatient => 3_500..7_500,
        Mood::Upset if rng.random_bool(0.8) => 60..600,
        // Long enough to seem over.
        Mood::Upset => 1_200..3_500,
    };
    if let Some((_, rest)) = notes.last_mut() {
        *rest = ms(rng, wait);
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_two_phrases_are_alike_and_an_upset_one_hardly_pauses() {
        let mut rng = rand::rng();
        for mood in [Mood::Asking, Mood::Impatient, Mood::Upset] {
            let mut waits = Vec::new();
            let mut heard = Vec::new();
            for _ in 0..300 {
                let notes = phrase(mood, &mut rng);
                assert!(notes.windows(2).all(|n| n[0].0 != n[1].0));
                waits.push(notes.last().unwrap().1);
                heard.push(notes);
            }
            assert!(heard.windows(2).all(|p| p[0] != p[1]));
            waits.sort();
            if mood == Mood::Upset {
                assert!(waits[150] < Duration::from_millis(700));
            } else {
                assert!(waits[0] > Duration::from_secs(3));
            }
        }
    }

    #[test]
    fn every_sound_is_as_loud_as_its_stage() {
        let rms = |sound: &Sound| {
            let samples = sound.snd.as_chunks().0;
            let sum: f64 = samples
                .iter()
                .map(|b| (f64::from(i16::from_le_bytes(*b)) / 32_768.0).powi(2))
                .sum();
            (sum / samples.len() as f64).sqrt()
        };
        assert!(BELLS.iter().all(|s| rms(s) < 0.5));
        assert!(CHIRPS.iter().all(|s| rms(s) > 0.5));
        for sound in [BEEPS, BLIPS, WHOOPS, BUZZES, CLASHES].concat() {
            assert!(rms(&sound) > 0.6, "{} {}", sound.name, rms(&sound));
        }
    }
}
